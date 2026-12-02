use rayon::prelude::*;

use crate::{Result, adjustment::luminance, color::Raster};

use super::{Coverage, Patch, Stroke, mix, pixel, rgb, with_rgb};
use crate::retouch::review;

pub(super) fn apply(
    input: &Raster,
    patch: &mut Patch,
    coverage: &Coverage,
    strokes: &[Stroke],
    strength: f32,
) -> Result<()> {
    let size = (input.width, input.height);
    let area = patch.area;
    let mut alpha = vec![0.0_f32; area.len()];
    for stroke in strokes.iter().filter(|s| s.active()) {
        let Some(part) = stroke.area(size).and_then(|brush| brush.intersection(area)) else {
            continue;
        };
        for (i, w) in stroke.rasterize(part, size).into_iter().enumerate() {
            let (x, y) = part.xy(i);
            let j = area.index(x, y).unwrap();
            alpha[j] += (1.0 - alpha[j]) * w;
        }
    }
    let domain: Vec<_> = alpha
        .iter_mut()
        .enumerate()
        .filter_map(|(i, w)| {
            let (x, y) = area.xy(i);
            *w *= coverage.at(x, y);
            (*w >= 0.04).then_some(i)
        })
        .collect();
    if domain.is_empty() {
        return Ok(());
    }
    if domain.len() > 250_000 {
        return Err(review(
            "harmonic reconstruction requires a narrow stroke or small spot",
        ));
    }
    let blocked = |x, y| area.index(x, y).is_some_and(|i| alpha[i] >= 0.04);
    let mut boundary_sum = [0.0_f64; 3];
    let mut boundary_count = 0_u64;
    for &i in &domain {
        let (x, y) = area.xy(i);
        if x == 0 || y == 0 || x + 1 == size.0 || y + 1 == size.1 || pixel(input, x, y)[3] < 0.98 {
            return Err(review(
                "harmonic reconstruction needs a complete opaque boundary",
            ));
        }
        let mut minimum = f32::INFINITY;
        let mut maximum = f32::NEG_INFINITY;
        for (px, py) in adjacent(x, y) {
            if blocked(px, py) {
                continue;
            }
            let source = pixel(input, px, py);
            if source[3] < 0.98 {
                return Err(review(
                    "harmonic reconstruction is uncertain next to transparency",
                ));
            }
            let color = rgb(source);
            let luma = luminance(color);
            minimum = minimum.min(luma);
            maximum = maximum.max(luma);
            for (sum, sample) in boundary_sum.iter_mut().zip(color) {
                *sum += f64::from(sample);
            }
            boundary_count += 1;
        }
        if maximum - minimum > 0.20 {
            return Err(review(
                "harmonic reconstruction crosses a strong edge; shorten the stroke or choose a checked donor",
            ));
        }
    }
    if boundary_count == 0 {
        return Err(review("harmonic reconstruction has no visible boundary"));
    }
    let mean = boundary_sum.map(|sum| (sum / boundary_count as f64) as f32);
    let mut values = vec![mean; area.len()];
    let mut updates = vec![[0.0; 3]; domain.len()];
    // Solve the discrete Laplace equation with fixed original pixels on the boundary.
    let mut final_delta = f32::INFINITY;
    for _ in 0..160 {
        final_delta = updates
            .par_iter_mut()
            .zip(domain.par_iter())
            .map(|(next, &i)| {
                let (x, y) = area.xy(i);
                let mut sum = [0.0; 3];
                for (px, py) in adjacent(x, y) {
                    let neighbor = if blocked(px, py) {
                        values[area.index(px, py).unwrap()]
                    } else {
                        rgb(pixel(input, px, py))
                    };
                    for (out, channel) in sum.iter_mut().zip(neighbor) {
                        *out += channel * 0.25;
                    }
                }
                *next = sum;
                next.iter()
                    .zip(values[i])
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0, f32::max)
            })
            .reduce(|| 0.0, f32::max);
        for (&i, &next) in domain.iter().zip(&updates) {
            values[i] = next;
        }
        if final_delta <= 0.0002 {
            break;
        }
    }
    if final_delta > 0.002 {
        return Err(review(
            "harmonic reconstruction did not converge; shorten the path or choose a checked donor",
        ));
    }
    for &i in &domain {
        let old = patch.pixels[i];
        let amount = alpha[i] * strength;
        patch.pixels[i] = mix(old, with_rgb(values[i], old[3]), amount);
        patch.mark(i, amount);
    }
    Ok(())
}

fn adjacent(x: u32, y: u32) -> [(u32, u32); 4] {
    [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::retouch::Area;
    use crate::{
        Point,
        retouch::{Brush, BrushPoint},
    };

    #[test]
    fn harmonic_repair_recovers_a_smooth_ramp_and_preserves_outside_pixels() {
        let area = Area {
            x: 0,
            y: 0,
            width: 32,
            height: 24,
        };
        let ramp = |x: u32, y: u32| [0.31 + x as f32 * 0.003, 0.31 + y as f32 * 0.001, 0.31, 1.0];
        let input = Raster {
            width: 32,
            height: 24,
            pixels: (0..area.len())
                .map(|i| {
                    let (x, y) = area.xy(i);
                    if x == 15 && (8..=15).contains(&y) {
                        [0.12, 0.1, 0.1, 1.0]
                    } else {
                        ramp(x, y)
                    }
                })
                .collect(),
        };
        let brush = Stroke {
            id: uuid::Uuid::new_v4(),
            enabled: true,
            strength: 1.0,
            brush: Brush {
                radius: 2.0,
                hardness: 1.0,
                opacity: 1.0,
                flow: 1.0,
                spacing: 0.25,
            },
            path: vec![
                BrushPoint {
                    point: Point { x: 15.5, y: 8.5 },
                    pressure: 1.0,
                    radius: None,
                },
                BrushPoint {
                    point: Point { x: 15.5, y: 15.5 },
                    pressure: 1.0,
                    radius: None,
                },
            ],
        };
        let coverage = Coverage {
            area,
            weights: vec![1.0; area.len()],
        };
        let mut patch = Patch::new(&input, area);
        apply(&input, &mut patch, &coverage, &[brush], 1.0).unwrap();
        for y in 8..=15 {
            assert!((patch.pixels[area.index(15, y).unwrap()][0] - ramp(15, y)[0]).abs() < 0.002);
            assert_eq!(patch.pixels[area.index(12, y).unwrap()], ramp(12, y));
        }
    }
}
