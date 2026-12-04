use rayon::prelude::*;

use crate::{
    Result,
    color::{Pixel, Raster},
};

#[derive(Clone, Copy)]
struct AxisCoverage {
    start: u32,
    end: u32,
    unit: u32,
}

impl AxisCoverage {
    fn new(index: u32, input: u32, output: u32) -> Self {
        // Each destination cell spans exactly input/output source pixels.
        // Keep the endpoints as integer numerators so adjacent areas join exactly.
        Self {
            start: index * input,
            end: (index + 1) * input,
            unit: output,
        }
    }

    fn cells(self) -> std::ops::Range<u32> {
        self.start / self.unit..self.end.div_ceil(self.unit)
    }

    fn weight(self, cell: u32) -> f64 {
        let left = (cell * self.unit).max(self.start);
        let right = ((cell + 1) * self.unit).min(self.end);
        f64::from(right - left)
    }
}

pub(crate) fn area(
    source: &Raster,
    width: u32,
    height: u32,
    mut checkpoint: impl FnMut() -> Result<()>,
) -> Result<Raster> {
    debug_assert!((1..=source.width).contains(&width) && (1..=source.height).contains(&height));
    let horizontal: Vec<_> = (0..width)
        .map(|x| AxisCoverage::new(x, source.width, width))
        .collect();
    let mut pixels = vec![[0.0; 4]; width as usize * height as usize];
    let normalization = 1.0 / (f64::from(source.width) * f64::from(source.height));
    // Process bands without a second image-size intermediate and yield between bands.
    let rows_per_band =
        (262_144 * u64::from(height) / source.pixels.len() as u64).clamp(1, 32) as usize;
    for (band, output) in pixels
        .chunks_mut(rows_per_band * width as usize)
        .enumerate()
    {
        checkpoint()?;
        output
            .par_chunks_exact_mut(width as usize)
            .enumerate()
            .for_each(|(y, row)| {
                let y = (band * rows_per_band + y) as u32;
                let vertical = AxisCoverage::new(y, source.height, height);
                for (out, &horizontal) in row.iter_mut().zip(&horizontal) {
                    let mut sum = [0.0; 4];
                    for sy in vertical.cells() {
                        let offset = sy as usize * source.width as usize;
                        let yw = vertical.weight(sy);
                        for sx in horizontal.cells() {
                            let weight = horizontal.weight(sx) * yw;
                            let pixel: Pixel = source.pixels[offset + sx as usize];
                            for (value, sample) in sum.iter_mut().zip(pixel) {
                                *value += f64::from(sample) * weight;
                            }
                        }
                    }
                    *out = sum.map(|value| (value * normalization) as f32);
                }
            });
    }
    Ok(Raster {
        width,
        height,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn area_preview_averages_high_frequency_detail_in_linear_light() {
        let source = Raster {
            width: 12,
            height: 2,
            pixels: (0..24)
                .map(|i| {
                    if (i / 3) % 2 == 0 {
                        [1.0; 4]
                    } else {
                        [0.0, 0.0, 0.0, 1.0]
                    }
                })
                .collect(),
        };
        let raster = area(&source, 2, 1, || Ok(())).unwrap();
        assert_eq!(raster.pixels, [[0.5, 0.5, 0.5, 1.0]; 2]);
    }

    #[test]
    fn fractional_area_preview_preserves_premultiplied_color() {
        let source = Raster {
            width: 3,
            height: 1,
            pixels: vec![[0.0; 4], [2.0, 0.0, 0.0, 1.0], [0.0, 0.0, 0.5, 0.5]],
        };
        let raster = area(&source, 2, 1, || Ok(())).unwrap();
        assert_eq!(
            raster.pixels,
            [
                [2.0 / 3.0, 0.0, 0.0, 1.0 / 3.0],
                [2.0 / 3.0, 0.0, 1.0 / 3.0, 2.0 / 3.0]
            ]
        );
    }
}
