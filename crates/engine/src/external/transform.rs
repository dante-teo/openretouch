use rayon::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Result, color::Raster, pipeline, resource};

use super::invalid;

type XY = [f64; 2];

/// Maps content-local candidate pixel coordinates to placement-local stage pixels.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PatchTransform {
    pub matrix: [[f64; 3]; 2],
}

impl PatchTransform {
    pub(super) const IDENTITY: Self = Self {
        matrix: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
    };

    pub(super) fn scale(x: f64, y: f64) -> Self {
        Self {
            matrix: [[x, 0.0, 0.0], [0.0, y, 0.0]],
        }
    }

    pub(super) fn map(self, [x, y]: XY) -> XY {
        self.matrix.map(|[a, b, c]| a * x + b * y + c)
    }

    pub(super) fn then(self, next: Self) -> Self {
        Self {
            matrix: next.matrix.map(|[a, b, c]| {
                std::array::from_fn(|i| {
                    a * self.matrix[0][i] + b * self.matrix[1][i] + if i == 2 { c } else { 0.0 }
                })
            }),
        }
    }

    fn determinant(self) -> f64 {
        let [[a, b, _], [d, e, _]] = self.matrix;
        a * e - b * d
    }

    pub(super) fn inverse(self) -> Self {
        let [[a, b, c], [d, e, f]] = self.matrix;
        let det = self.determinant();
        Self {
            matrix: [
                [e / det, -b / det, (b * f - e * c) / det],
                [-d / det, a / det, (d * c - a * f) / det],
            ],
        }
    }

    pub(super) fn validate(self) -> Result<()> {
        let [[a, b, c], [d, e, f]] = self.matrix;
        if !self.matrix.iter().flatten().all(|v| v.is_finite())
            || self.determinant() <= 1e-10
            || a.hypot(d).max(b.hypot(e)) > 128.0
            || a.hypot(d).min(b.hypot(e)) < 1.0 / 128.0
            || self
                .inverse()
                .matrix
                .iter()
                .any(|[a, b, _]| a.hypot(*b) > 128.0)
            || c.abs().max(f.abs()) > 1e7
        {
            return Err(invalid(
                "patch transform must be finite, orientation-preserving and nonsingular with bounded scale",
            ));
        }
        Ok(())
    }
}

pub(super) fn nominal(input: (u32, u32), width: u32, height: u32) -> PatchTransform {
    PatchTransform::scale(
        f64::from(width) / f64::from(input.0),
        f64::from(height) / f64::from(input.1),
    )
}

fn lanczos(x: f64) -> f32 {
    let sinc = |x: f64| {
        let x = std::f64::consts::PI * x;
        if x == 0.0 { 1.0 } else { x.sin() / x }
    };
    (sinc(x) * sinc(x / 3.0)) as f32
}

const KERNEL_STEPS: usize = 4096;

fn kernel(table: &[f32], x: f64) -> f32 {
    let at = x.abs() * (KERNEL_STEPS as f64 / 3.0);
    let i = at as usize;
    if i >= KERNEL_STEPS {
        return 0.0;
    }
    table[i] + (table[i + 1] - table[i]) * (at - i as f64) as f32
}

fn resampling_parameters(
    input: (u32, u32),
    matrix: PatchTransform,
    width: u32,
    height: u32,
) -> Result<(PatchTransform, f64, f64)> {
    matrix.validate()?;
    let inverse = matrix.inverse();
    let [[a, b, _], [d, e, _]] = inverse.matrix;
    let (sx, sy) = (a.hypot(b).max(1.0), d.hypot(e).max(1.0));
    if (inverse != PatchTransform::IDENTITY || input != (width, height))
        && f64::from(width) * f64::from(height) * sx * sy > 60_000_000.0
    {
        return Err(invalid(
            "patch resampling exceeds its filter budget; narrow the placement or import a smaller result",
        ));
    }
    Ok((inverse, sx, sy))
}

pub(super) fn check_resampling(
    input: (u32, u32),
    matrix: Option<PatchTransform>,
    width: u32,
    height: u32,
) -> Result<()> {
    let matrix = matrix.unwrap_or_else(|| nominal(input, width, height));
    resampling_parameters(input, matrix, width, height).map(|_| ())
}

pub(super) fn resample(
    input: Raster,
    matrix: PatchTransform,
    width: u32,
    height: u32,
) -> Result<Raster> {
    let (inverse, sx, sy) =
        resampling_parameters((input.width, input.height), matrix, width, height)?;
    let [[a, b, c], [d, e, f]] = inverse.matrix;
    // Preserve exact samples for grid-aligned placement and crop shifts.
    let integer =
        a == 1.0 && e == 1.0 && b == 0.0 && d == 0.0 && c.fract() == 0.0 && f.fract() == 0.0;
    if inverse == PatchTransform::IDENTITY && (input.width, input.height) == (width, height) {
        return Ok(input);
    }
    let table: Vec<_> = (0..=KERNEL_STEPS)
        .map(|i| lanczos(3.0 * i as f64 / KERNEL_STEPS as f64))
        .collect();
    pipeline::check_size(width, height)?;
    resource::check_pixels(width, height, 16)?;
    let mut output = Raster {
        width,
        height,
        pixels: vec![[0.0; 4]; width as usize * height as usize],
    };
    let (iw, ih) = (i64::from(input.width), i64::from(input.height));
    output
        .pixels
        .par_chunks_mut(width as usize)
        .enumerate()
        .for_each(|(row, pixels)| {
            let mut horizontal = Vec::new();
            for (col, out) in pixels.iter_mut().enumerate() {
                let [x, y] = inverse.map([col as f64 + 0.5, row as f64 + 0.5]);
                if x < 0.0 || y < 0.0 || x >= iw as f64 || y >= ih as f64 {
                    continue;
                }
                if integer {
                    *out = input.pixels[y as usize * iw as usize + x as usize];
                    continue;
                }
                let (x, y) = (x - 0.5, y - 0.5);
                horizontal.clear();
                for j in ((x - 3.0 * sx).ceil() as i64)..=((x + 3.0 * sx).floor() as i64) {
                    horizontal.push((
                        (j.clamp(0, iw - 1)) as usize,
                        kernel(&table, (j as f64 - x) / sx),
                    ));
                }
                let mut mass = 0.0;
                let mut sum = [0.0; 4];
                for j in ((y - 3.0 * sy).ceil() as i64)..=((y + 3.0 * sy).floor() as i64) {
                    let wy = kernel(&table, (j as f64 - y) / sy);
                    let start = j.clamp(0, ih - 1) as usize * iw as usize;
                    for &(col, wx) in &horizontal {
                        let w = wx * wy;
                        for (s, v) in sum.iter_mut().zip(input.pixels[start + col]) {
                            *s += w * v;
                        }
                        mass += w;
                    }
                }
                if mass > 0.0 && sum[3] > 1e-6 {
                    // Work in premultiplied project color. Keep extended RGB and normalize alpha independently.
                    let alpha = (sum[3] / mass).clamp(0.0, 1.0);
                    *out = sum.map(|v| v * (alpha / sum[3]));
                    out[3] = alpha;
                }
            }
        });
    Ok(output)
}
