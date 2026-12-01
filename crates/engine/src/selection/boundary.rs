use rayon::prelude::*;

use super::{
    BoundaryProfile, PixelRegion, Result, argument,
    evaluate::{Grid, guided, rgb},
};
use crate::{adjustment::oklab, color::Raster, resource};

impl BoundaryProfile {
    fn radius(self) -> u32 {
        match self {
            Self::Silhouette | Self::Clothing => 24,
            Self::Skin => 32,
            Self::Hair => 8,
            Self::Detail => 10,
        }
    }
}

pub(super) struct Locks<'a> {
    pub explicit: Option<&'a [f32]>,
    pub manual: Option<&'a [bool]>,
}

pub(super) fn guide_area(
    grid: &Grid,
    profile: BoundaryProfile,
    radius: Option<u32>,
    roi: PixelRegion,
) -> Result<PixelRegion> {
    let radius = radius.unwrap_or_else(|| profile.radius());
    if !(1..=64).contains(&radius) {
        return Err(argument("boundary radius must be 1–64 source pixels"));
    }
    Ok(with_halo(grid, grid.checked_roi(roi)?, 2 * radius))
}

fn with_halo(grid: &Grid, roi: PixelRegion, halo: u32) -> PixelRegion {
    let x = roi.x.saturating_sub(halo);
    let y = roi.y.saturating_sub(halo);
    let right = (roi.x + roi.width + halo).min(grid.width as u32);
    let bottom = (roi.y + roi.height + halo).min(grid.height as u32);
    PixelRegion {
        x,
        y,
        width: right - x,
        height: bottom - y,
    }
}

pub(super) fn refine(
    grid: &Grid,
    values: Vec<f32>,
    raster: &Raster,
    profile: BoundaryProfile,
    radius: Option<u32>,
    roi: Option<PixelRegion>,
    locks: Locks<'_>,
) -> Result<Vec<f32>> {
    let roi = roi.unwrap_or(PixelRegion {
        x: 0,
        y: 0,
        width: grid.width as u32,
        height: grid.height as u32,
    });
    let guide = guide_area(grid, profile, radius, roi)?;
    let radius = radius.unwrap_or_else(|| profile.radius());
    // Every tile reads the same unmodified mask. The guided filter needs two
    // neighborhoods, so its halo extends by twice the radius in each direction.
    const TILE_SIZE: u32 = 384;
    let right = roi.x + roi.width;
    let bottom = roi.y + roi.height;
    let mask_bytes = (values.len() * size_of::<f32>()) as u64;
    let resident = size_of_val(raster.pixels.as_slice()) as u64
        + 2 * mask_bytes // input and output
        + locks.explicit.map_or(0, |mask| size_of_val(mask) as u64)
        + locks.manual.map_or(0, |mask| size_of_val(mask) as u64);
    resource::check_bytes(resident)?;
    let mut output = values.clone();
    for y in (roi.y..bottom).step_by(TILE_SIZE as usize) {
        for x in (roi.x..right).step_by(TILE_SIZE as usize) {
            let core = PixelRegion {
                x,
                y,
                width: TILE_SIZE.min(right - x),
                height: TILE_SIZE.min(bottom - y),
            };
            let area = with_halo(grid, core, 2 * radius);
            let tile = Grid::new(area.width, area.height);
            let rows = area.y..area.y + area.height;
            let mask_row = |row: u32| {
                let start = row as usize * grid.width + area.x as usize;
                &values[start..start + tile.width]
            };
            let first = mask_row(area.y)[0];
            if rows
                .clone()
                .all(|row| mask_row(row).iter().all(|&value| value == first))
            {
                continue;
            }
            resource::check_bytes(resident + tile_bytes(&tile, profile, radius))?;
            let mut source = Vec::with_capacity(tile.len());
            let mut pixels = Vec::with_capacity(tile.len());
            for row in rows {
                source.extend_from_slice(mask_row(row));
                let start =
                    (row - guide.y) as usize * guide.width as usize + (area.x - guide.x) as usize;
                pixels.extend_from_slice(&raster.pixels[start..start + tile.width]);
            }
            let image = Raster {
                width: area.width,
                height: area.height,
                pixels,
            };
            let fitted = fit_tile(&tile, source, &image, profile, radius)?;
            for row in y..y + core.height {
                let offset = (row - area.y) as usize * tile.width + (x - area.x) as usize;
                let start = row as usize * grid.width + x as usize;
                for (dx, &value) in fitted[offset..offset + core.width as usize]
                    .iter()
                    .enumerate()
                {
                    let i = start + dx;
                    if image.pixels[offset + dx][3] > 0.0
                        && locks.explicit.is_none_or(|mask| mask[i] < 0.5)
                        && locks.manual.is_none_or(|mask| !mask[i])
                    {
                        output[i] = value;
                    }
                }
            }
        }
    }
    Ok(output)
}

fn tile_bytes(tile: &Grid, profile: BoundaryProfile, radius: u32) -> u64 {
    // The guided estimate includes the tile image and its scalar planes.
    // Clothing keeps a color fit through the guided pass, and detail keeps a
    // copy of the source mask. Hair uses a color guide with a validity flag.
    let bytes_per_pixel = match profile {
        BoundaryProfile::Hair => 40,
        BoundaryProfile::Silhouette | BoundaryProfile::Skin => 56,
        BoundaryProfile::Clothing | BoundaryProfile::Detail => 60,
    };
    let mut bytes = tile.len() as u64 * bytes_per_pixel;
    if !matches!(profile, BoundaryProfile::Hair) {
        let queue_capacity = (2 * radius as usize + 1).next_power_of_two().max(4);
        let workers = rayon::current_num_threads().min(tile.width.max(tile.height));
        bytes += (workers * queue_capacity * size_of::<(usize, f32)>()) as u64;
    }
    bytes
}

fn fit_tile(
    grid: &Grid,
    source: Vec<f32>,
    image: &Raster,
    profile: BoundaryProfile,
    radius: u32,
) -> Result<Vec<f32>> {
    const EPSILON: f32 = 0.002;
    match profile {
        BoundaryProfile::Silhouette | BoundaryProfile::Skin => {
            guided(grid, source, image, radius, EPSILON)
        }
        BoundaryProfile::Clothing => {
            let local = color_boundary(grid, &source, image, (radius / 2).max(1) as usize, 0.8);
            let mut fitted = guided(grid, source, image, radius, EPSILON)?;
            fitted.par_iter_mut().zip(local).for_each(|(value, color)| {
                *value += (color - *value) * 0.35;
            });
            Ok(fitted)
        }
        BoundaryProfile::Detail => {
            let mut fitted = guided(grid, source.clone(), image, radius, EPSILON)?;
            fitted
                .par_iter_mut()
                .zip(source)
                .for_each(|(value, prior)| {
                    // Keep a solid narrow feature above the hard-protection threshold.
                    *value = value.max(prior * 0.55);
                });
            Ok(fitted)
        }
        BoundaryProfile::Hair => Ok(color_boundary(grid, &source, image, radius as usize, 0.65)),
    }
}

fn color_boundary(
    grid: &Grid,
    values: &[f32],
    image: &Raster,
    radius: usize,
    strength: f32,
) -> Vec<f32> {
    let guide: Vec<_> = image
        .pixels
        .par_iter()
        .map(|&pixel| rgb(pixel).map(oklab))
        .collect();
    values
        .par_iter()
        .enumerate()
        .map(|(i, &prior)| {
            let Some(color) = guide[i] else { return prior };
            let x = i % grid.width;
            let y = i / grid.width;
            let index = |x, y| y * grid.width + x;
            let sample = |x: f32, y: f32| {
                index(
                    (x.round() as usize).min(grid.width - 1),
                    (y.round() as usize).min(grid.height - 1),
                )
            };
            // Estimate the boundary normal from the coarse mask. A fit needs
            // support on both sides, which keeps thin features without core
            // samples from being averaged away.
            let dx = values[index((x + radius).min(grid.width - 1), y)]
                - values[index(x.saturating_sub(radius), y)];
            let dy = values[index(x, (y + radius).min(grid.height - 1))]
                - values[index(x, y.saturating_sub(radius))];
            let length = dx.hypot(dy);
            if length < 0.10 {
                return prior;
            }
            let nx = dx / length;
            let ny = dy / length;
            let mut foreground = [0.0; 3];
            let mut background = [0.0; 3];
            let mut counts = [0, 0];
            let distance = radius as f32;
            for offset in [-0.5_f32, 0.0, 0.5] {
                for sign in [-1.0_f32, 1.0] {
                    let j = sample(
                        x as f32 + distance * (sign * nx - offset * ny),
                        y as f32 + distance * (sign * ny + offset * nx),
                    );
                    if let Some(reference) = guide[j] {
                        let (sum, count) = if values[j] >= 0.85 {
                            (&mut foreground, &mut counts[0])
                        } else if values[j] <= 0.15 {
                            (&mut background, &mut counts[1])
                        } else {
                            continue;
                        };
                        *count += 1;
                        for c in 0..3 {
                            sum[c] += reference[c];
                        }
                    }
                }
            }
            if counts.contains(&0) {
                return prior;
            }
            let foreground = foreground.map(|v| v / counts[0] as f32);
            let background = background.map(|v| v / counts[1] as f32);
            let delta = std::array::from_fn::<_, 3, _>(|c| foreground[c] - background[c]);
            let contrast: f32 = delta.iter().map(|v| v * v).sum();
            if contrast < 0.0001 {
                return prior;
            }
            let alpha = ((0..3)
                .map(|c| (color[c] - background[c]) * delta[c])
                .sum::<f32>()
                / contrast)
                .clamp(0.0, 1.0);
            let confidence = contrast / (contrast + 0.001);
            prior + (alpha - prior) * strength * confidence
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_boundary_can_follow_chroma_at_nearly_equal_lightness() {
        let grid = Grid::new(16, 8);
        // Isoluminant working colors with clearly different chroma.
        let foreground = [0.4, 0.2, 0.12, 1.0];
        let background = [0.15, 0.29, 0.2, 1.0];
        let photo = Raster {
            width: 16,
            height: 8,
            pixels: (0..grid.len())
                .map(|i| if i % 16 < 8 { foreground } else { background })
                .collect(),
        };
        let values: Vec<_> = (0..grid.len())
            .map(|i| match i % 16 {
                0..=6 => 1.0,
                7 => 0.66,
                8 => 0.54,
                _ => 0.0,
            })
            .collect();
        let fitted = fit_tile(&grid, values, &photo, BoundaryProfile::Hair, 4).unwrap();
        assert!(fitted[3 * 16 + 7] > 0.66);
        assert!(fitted[3 * 16 + 8] < 0.5);
        assert_eq!(fitted[3 * 16], 1.0);
        assert_eq!(fitted[3 * 16 + 15], 0.0);
    }
}
