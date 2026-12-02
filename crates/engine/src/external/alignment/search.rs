use rayon::prelude::*;

use crate::color::Raster;

use super::{Pair, PatchTransform, XY, luminance};

pub(super) struct Grid {
    pub width: usize,
    pub height: usize,
    pub luma: Vec<f32>,
    pub stable: Vec<bool>,
}

impl Grid {
    pub(super) fn sample(
        raster: &Raster,
        stable: Option<&[f32]>,
        width: usize,
        height: usize,
    ) -> Self {
        let w = raster.width as usize;
        let h = raster.height as usize;
        let cells: Vec<_> = (0..width * height)
            .into_par_iter()
            .map(|i| {
                let (x, y) = (i % width, i / width);
                let (left, right) = (x * w / width, ((x + 1) * w).div_ceil(width));
                let (top, bottom) = (y * h / height, ((y + 1) * h).div_ceil(height));
                let (mut sum, mut valid, mut mass) = (0.0, true, 0.0);
                for row in top..bottom {
                    for col in left..right {
                        let index = row * w + col;
                        let pixel = raster.pixels[index];
                        valid &= pixel[3] > 0.95 && stable.is_none_or(|v| v[index] >= 0.5);
                        let area = |j: usize, dst: usize, src: usize, scale: usize| {
                            ((j + 1) * dst).min((scale + 1) * src) - (j * dst).max(scale * src)
                        };
                        let weight = (area(col, width, w, x) * area(row, height, h, y)) as f32;
                        sum += luminance(pixel).max(0.0) * weight;
                        mass += weight;
                    }
                }
                // Log luminance limits the influence of highlights. NCC handles the remaining gain/bias.
                ((0.02 + sum / mass).ln(), valid)
            })
            .collect();
        let (luma, stable) = cells.into_iter().unzip();
        Self {
            width,
            height,
            luma,
            stable,
        }
    }

    fn at(&self, x: usize, y: usize) -> f32 {
        self.luma[y * self.width + x]
    }

    fn bilinear(&self, [x, y]: XY) -> Option<f32> {
        let (x, y) = (x - 0.5, y - 0.5);
        if x < 0.0 || y < 0.0 || x >= (self.width - 1) as f64 || y >= (self.height - 1) as f64 {
            return None;
        }
        let i = x as usize + y as usize * self.width;
        let indices = [i, i + 1, i + self.width, i + self.width + 1];
        if !indices.iter().all(|&j| self.stable[j]) {
            return None;
        }
        let [a, b, c, d] = indices.map(|j| self.luma[j]);
        let (u, v) = (x.fract() as f32, y.fract() as f32);
        Some((a + (b - a) * u) * (1.0 - v) + (c + (d - c) * u) * v)
    }

    pub(super) fn features(&self, coarse: bool) -> Vec<XY> {
        if self.width < 13 || self.height < 13 {
            return vec![];
        }
        let mut tiles = vec![Vec::new(); 64];
        let step = if coarse { 2 } else { 3 };
        for y in (6..self.height - 6).step_by(step) {
            for x in (6..self.width - 6).step_by(step) {
                if !(-4..=4).all(|dy| {
                    (-4..=4).all(|dx| {
                        self.stable
                            [(y as isize + dy) as usize * self.width + (x as isize + dx) as usize]
                    })
                }) {
                    continue;
                }
                let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
                for v in y - 2..=y + 2 {
                    for u in x - 2..=x + 2 {
                        let gx = self.at(u + 1, v) - self.at(u - 1, v);
                        let gy = self.at(u, v + 1) - self.at(u, v - 1);
                        xx += gx * gx;
                        xy += gx * gy;
                        yy += gy * gy;
                    }
                }
                // Shi–Tomasi minimum eigenvalue rejects featureless windows and straight lines.
                let score = 0.5 * (xx + yy - (xx - yy).hypot(2.0 * xy));
                if score > 0.002 {
                    tiles[(y * 8 / self.height) * 8 + x * 8 / self.width]
                        .push((score, [x as f64 + 0.5, y as f64 + 0.5]));
                }
            }
        }
        let mut features = Vec::<XY>::new();
        for tile in &mut tiles {
            tile.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
            let mut count = 0;
            for &(_, point) in tile.iter() {
                if features
                    .iter()
                    .any(|p| (p[0] - point[0]).hypot(p[1] - point[1]) < 7.0)
                {
                    continue;
                }
                features.push(point);
                count += 1;
                if count == 4 {
                    break;
                }
            }
        }
        features
    }
}

struct Template {
    offsets: [XY; 25],
    values: [f32; 25],
    norm: f32,
}

impl Template {
    fn new(reference: &Grid, at: XY, inverse: PatchTransform) -> Option<Self> {
        let increments = [-4.0, -2.0, 0.0, 2.0, 4.0];
        let offsets = std::array::from_fn(|i| [increments[i % 5], increments[i / 5]]);
        let mut values = [0.0; 25];
        for (i, [dx, dy]) in offsets.into_iter().enumerate() {
            values[i] = reference.bilinear([at[0] + dx, at[1] + dy])?;
        }
        let mean = values.iter().sum::<f32>() / 25.0;
        values.iter_mut().for_each(|v| *v -= mean);
        let norm = values.iter().map(|v| v * v).sum::<f32>();
        (norm > 0.009).then(|| Self {
            offsets: offsets.map(|p| {
                let start = inverse.map([0.0, 0.0]);
                let end = inverse.map(p);
                [end[0] - start[0], end[1] - start[1]]
            }),
            values,
            norm,
        })
    }

    fn score(&self, candidate: &Grid, at: XY) -> f32 {
        let (mut sum, mut squares, mut cross) = (0.0, 0.0, 0.0);
        for (&[dx, dy], &value) in self.offsets.iter().zip(&self.values) {
            let Some(other) = candidate.bilinear([at[0] + dx, at[1] + dy]) else {
                return -1.0;
            };
            sum += other;
            squares += other * other;
            cross += value * other;
        }
        let variance = squares - sum * sum / 25.0;
        if variance <= 0.006 {
            -1.0
        } else {
            cross / (self.norm * variance).sqrt()
        }
    }
}

pub(super) struct Matches {
    pub pairs: Vec<Pair>,
    pub ambiguous: usize,
}

pub(super) fn matches(
    reference: &Grid,
    candidate: &Grid,
    features: &[XY],
    initial: PatchTransform,
    radius: i32,
    coarse: bool,
) -> Matches {
    let inverse = initial.inverse();
    let observations: Vec<_> = features
        .par_iter()
        .filter_map(|&at| {
            let template = Template::new(reference, at, inverse)?;
            let center = inverse.map(at);
            let side = (radius * 2 + 1) as usize;
            let mut peaks = vec![-1.0; side * side];
            let point = |i| {
                let x: usize = i % side;
                let y: usize = i / side;
                [
                    center[0] + x as f64 - f64::from(radius),
                    center[1] + y as f64 - f64::from(radius),
                ]
            };
            let mut best = 0;
            for i in 0..peaks.len() {
                peaks[i] = template.score(candidate, point(i));
                if peaks[i] > peaks[best] {
                    best = i;
                }
            }
            let score = peaks[best];
            if score < if coarse { 0.81 } else { 0.80 } {
                return None;
            }
            let x = best % side;
            let y = best / side;
            if x == 0 || x + 1 == side || y == 0 || y + 1 == side {
                return None;
            }
            let second = peaks
                .iter()
                .enumerate()
                .filter(|(i, _)| (i % side).abs_diff(x).max((i / side).abs_diff(y)) > 2)
                .map(|(_, &s)| s)
                .fold(-1.0, f32::max);
            if score - second < if coarse { 0.045 } else { 0.035 } {
                return Some(None);
            }
            let subpixel = |left: usize, right: usize| {
                let (a, b) = (peaks[left], peaks[right]);
                let curvature = a + b - 2.0 * score;
                if score < 0.99995 && curvature < -0.0001 && a > -0.99 && b > -0.99 {
                    f64::from((0.5 * (a - b) / curvature).clamp(-0.5, 0.5))
                } else {
                    0.0
                }
            };
            let [cx, cy] = point(best);
            Some(Some(Pair {
                candidate: [
                    cx + subpixel(best - 1, best + 1),
                    cy + subpixel(best - side, best + side),
                ],
                reference: at,
                score: Some(score.min(1.0)),
            }))
        })
        .collect();
    Matches {
        ambiguous: observations.iter().filter(|p| p.is_none()).count(),
        pairs: observations.into_iter().flatten().collect(),
    }
}
