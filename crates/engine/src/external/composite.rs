use rayon::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Result,
    adjustment::{from_oklab, oklab, set_luminance},
    color::{Pixel, Raster},
};

use super::{
    PatchRestoration, invalid,
    patch::{low_pass, luminance},
};

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PatchSeam {
    #[default]
    Alpha,
    EdgeAware,
    Multiband,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PatchColorMatch {
    #[schemars(range(min = 0.0, max = 1.0))]
    pub exposure: f32,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub luminance: f32,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub white_balance: f32,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub local_color: f32,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub contrast: f32,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub hue: f32,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub chroma: f32,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub illumination: f32,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PatchComposite {
    pub color: PatchColorMatch,
    pub seam: PatchSeam,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub seam_strength: f32,
    #[schemars(range(min = 0.0, max = 64.0))]
    pub seam_radius: f32,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub sharpness_match: f32,
    pub detail_restore: Option<PatchRestoration>,
}

impl PatchComposite {
    pub(super) fn validate(&self) -> Result<()> {
        let c = self.color;
        if ![
            c.exposure,
            c.luminance,
            c.white_balance,
            c.local_color,
            c.contrast,
            c.hue,
            c.chroma,
            c.illumination,
            self.seam_strength,
            self.sharpness_match,
        ]
        .into_iter()
        .all(|v| (0.0..=1.0).contains(&v))
            || !(0.0..=64.0).contains(&self.seam_radius)
        {
            return Err(invalid("invalid patch matching strength or seam radius"));
        }
        if let Some(rule) = &self.detail_restore {
            rule.masks.validate()?;
            if !(0.0..=1.0).contains(&rule.strength)
                || !(0.0..=512.0).contains(&rule.feather_pixels)
            {
                return Err(invalid(
                    "invalid patch detail restoration strength or feather",
                ));
            }
        }
        Ok(())
    }
}

const GRID: usize = 4;
const TILE_COUNT: usize = GRID * GRID;

#[derive(Clone, Copy, Default)]
struct Difference {
    exposure: f32,
    luminance: f32,
    red: f32,
    blue: f32,
    contrast: f32,
    hue: f32,
    chroma: f32,
    detail: f32,
}

#[derive(Clone, Copy, Default)]
struct Match {
    global: Difference,
    tiles: [Difference; TILE_COUNT],
    pivot: f32,
}

fn median(mut values: Vec<f32>) -> f32 {
    values.retain(|v| v.is_finite());
    if values.is_empty() {
        return 0.0;
    }
    let index = values.len() / 2;
    *values.select_nth_unstable_by(index, f32::total_cmp).1
}

impl Difference {
    fn median(samples: &[Self]) -> Self {
        let field = |f: fn(&Self) -> f32| median(samples.iter().map(f).collect());
        Self {
            exposure: field(|s| s.exposure),
            luminance: field(|s| s.luminance),
            red: field(|s| s.red),
            blue: field(|s| s.blue),
            contrast: field(|s| s.contrast),
            hue: field(|s| s.hue),
            chroma: field(|s| s.chroma),
            detail: field(|s| s.detail),
        }
    }
}

fn gradient(r: &Raster, i: usize) -> [f32; 2] {
    let w = r.width as usize;
    [
        luminance(r.pixels[i + 1]) - luminance(r.pixels[i - 1]),
        luminance(r.pixels[i + w]) - luminance(r.pixels[i - w]),
    ]
}

impl Match {
    fn estimate(source: &Raster, candidate: &Raster, stable: &[f32]) -> Self {
        let (w, h) = (source.width as usize, source.height as usize);
        let step = (w.saturating_mul(h) / 36_000).isqrt().max(1);
        let mut bins: [Vec<Difference>; TILE_COUNT] = std::array::from_fn(|_| Vec::new());
        let mut pivots = Vec::new();
        let ratio = |a: f32, b: f32| (a.max(0.008) / b.max(0.008)).ln().clamp(-0.8, 0.8);
        for y in (1..h.saturating_sub(1)).step_by(step) {
            for x in (1..w.saturating_sub(1)).step_by(step) {
                let i = y * w + x;
                let sb = source.pixels[i];
                let cb = candidate.pixels[i];
                if [i, i - 1, i + 1, i - w, i + w].into_iter().any(|j| {
                    stable[j] < 0.85
                        || source.pixels[j][3] < 0.999
                        || candidate.pixels[j][3] < 0.999
                }) {
                    continue;
                }
                let a = luminance(sb);
                let b = luminance(cb);
                if !(0.012..0.95).contains(&a) || !(0.012..0.95).contains(&b) {
                    continue;
                }
                let g = gradient(source, i);
                let k = gradient(candidate, i);
                let gn = g[0].hypot(g[1]);
                let kn = k[0].hypot(k[1]);
                let strong = gn.max(kn) > 0.015;
                if strong
                    && (g[0] * k[0] + g[1] * k[1] < 0.8 * gn * kn || gn.min(kn) < 0.30 * gn.max(kn))
                {
                    continue;
                }
                let lab_a = oklab([sb[0], sb[1], sb[2]]);
                let lab_b = oklab([cb[0], cb[1], cb[2]]);
                let ca = lab_a[1].hypot(lab_a[2]);
                let cb_chroma = lab_b[1].hypot(lab_b[2]);
                let hue = if ca.min(cb_chroma) > 0.018 {
                    (lab_b[1] * lab_a[2] - lab_b[2] * lab_a[1])
                        .atan2(lab_a[1] * lab_b[1] + lab_a[2] * lab_b[2])
                        .clamp(-0.25, 0.25)
                } else {
                    0.0
                };
                let exposure = ratio(a, b);
                let detail = |r: &Raster, p: Pixel| {
                    (luminance(p) - luminance(std::array::from_fn(|c| low_pass(r, i, c)))).abs()
                };
                bins[(y * GRID / h) * GRID + x * GRID / w].push(Difference {
                    exposure,
                    luminance: (a - b).clamp(-0.16, 0.16),
                    red: ratio(sb[0], cb[0]) - ratio(sb[1], cb[1]),
                    blue: ratio(sb[2], cb[2]) - ratio(sb[1], cb[1]),
                    contrast: if strong {
                        ratio(gn, kn) - exposure
                    } else {
                        f32::NAN
                    },
                    hue,
                    chroma: ratio(ca, cb_chroma) / 2.0,
                    detail: if strong {
                        (detail(source, sb).max(0.0015) / detail(candidate, cb).max(0.0015))
                            .ln()
                            .clamp(-0.8, 0.8)
                            - exposure
                    } else {
                        f32::NAN
                    },
                });
                pivots.push(b);
            }
        }
        let samples: Vec<_> = bins.iter().flatten().copied().collect();
        // A small isolated island cannot establish a reliable correction for the patch.
        if samples.len() < 48 || bins.iter().filter(|b| b.len() >= 12).count() < 2 {
            return Self::default();
        }
        let global = Difference::median(&samples);
        Self {
            global,
            tiles: bins.map(|b| {
                if b.len() >= 24 {
                    Difference::median(&b)
                } else {
                    global
                }
            }),
            pivot: median(pivots),
        }
    }

    fn local(&self, x: f32, y: f32, field: fn(Difference) -> f32) -> f32 {
        let grid = |v: f32| (v * GRID as f32 - 0.5).clamp(0.0, (GRID - 1) as f32);
        let (u, v) = (grid(x), grid(y));
        let (col, row) = (u as usize, v as usize);
        let right = (col + 1).min(GRID - 1);
        let bottom = (row + 1).min(GRID - 1);
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        lerp(
            lerp(
                field(self.tiles[row * GRID + col]),
                field(self.tiles[row * GRID + right]),
                u.fract(),
            ),
            lerp(
                field(self.tiles[bottom * GRID + col]),
                field(self.tiles[bottom * GRID + right]),
                u.fract(),
            ),
            v.fract(),
        )
    }

    fn correct(&self, rgb: [f32; 3], x: f32, y: f32, c: PatchColorMatch) -> [f32; 3] {
        let g = self.global;
        let luma = luminance([rgb[0], rgb[1], rgb[2], 1.0]);
        let red = (g.red * c.white_balance + (self.local(x, y, |t| t.red) - g.red) * c.local_color)
            .clamp(-0.5, 0.5);
        let blue = (g.blue * c.white_balance
            + (self.local(x, y, |t| t.blue) - g.blue) * c.local_color)
            .clamp(-0.5, 0.5);
        let balanced = [rgb[0] * red.exp(), rgb[1], rgb[2] * blue.exp()];
        let balance_luma = luminance([balanced[0], balanced[1], balanced[2], 1.0]);
        let exposure = (g.exposure * c.exposure
            + (self.local(x, y, |t| t.exposure) - g.exposure) * c.illumination)
            .clamp(-0.7, 0.7);
        let bias = (g.luminance - self.pivot * (g.exposure * c.exposure).exp_m1()) * c.luminance;
        let slope = (g.contrast * c.contrast).clamp(-0.32, 0.32).exp();
        let desired = (luma + (luma - self.pivot) * (slope - 1.0)) * exposure.exp() + bias;
        // Taper increases near reference white and decreases near black. Preserve HDR headroom.
        let change = desired - luma;
        let limited = if change > 0.0 && luma < 1.0 {
            change.min((1.0 - luma).max(0.0) * 0.92)
        } else if change < 0.0 && luma > 0.0 {
            change.max(-luma * 0.92)
        } else {
            change
        };
        let mut adjusted = set_luminance(balanced, balance_luma, luma + limited);
        if c.hue > 0.0 || c.chroma > 0.0 {
            let [l, a, b] = oklab(adjusted);
            let (sin, cos) = (g.hue * c.hue).sin_cos();
            let saturation = (g.chroma * c.chroma).clamp(-0.22, 0.22).exp();
            adjusted = from_oklab([
                l,
                saturation * (a * cos - b * sin),
                saturation * (a * sin + b * cos),
            ]);
        }
        adjusted
    }
}

fn preserve_headroom(before: [f32; 3], corrected: [f32; 3]) -> [f32; 3] {
    let mut permitted = 1.0_f32;
    for (&original, &new) in before.iter().zip(&corrected) {
        let upper = original.max(1.0);
        let lower = original.min(0.0);
        if new > upper {
            permitted = permitted.min((upper - original) / (new - original));
        } else if new < lower {
            permitted = permitted.min((lower - original) / (new - original));
        }
    }
    std::array::from_fn(|i| before[i] + (corrected[i] - before[i]) * permitted)
}

fn opaque_taps(raster: &Raster, i: usize) -> bool {
    let width = raster.width as usize;
    let x = i % width;
    let y = i / width;
    let right = usize::from(x + 1 < width);
    let down = width * usize::from(y + 1 < raster.height as usize);
    [
        i,
        i - usize::from(x > 0),
        i + right,
        i - width * usize::from(y > 0),
        i + down,
    ]
    .into_iter()
    .all(|j| raster.pixels[j][3] > 0.999)
}

pub(super) fn change_candidate(
    source: &Raster,
    candidate: &mut Raster,
    stable: &[f32],
    settings: &PatchComposite,
    detail: Option<(&Raster, &[f32], f32)>,
) {
    let color = settings.color;
    let use_color = color != PatchColorMatch::default();
    let use_sharpness = settings.sharpness_match > 0.0;
    if !use_color && !use_sharpness && detail.is_none() {
        return;
    }
    let matched = if use_color || use_sharpness {
        Match::estimate(source, candidate, stable)
    } else {
        Match::default()
    };
    let original_detail = (use_sharpness || detail.is_some())
        .then(|| candidate.pixels.clone())
        .map(|pixels| Raster {
            width: candidate.width,
            height: candidate.height,
            pixels,
        });
    let width = candidate.width as usize;
    let height = candidate.height as usize;
    candidate
        .pixels
        .par_iter_mut()
        .enumerate()
        .for_each(|(i, out)| {
            let alpha = out[3];
            if alpha <= 0.0 {
                return;
            }
            let original = [out[0] / alpha, out[1] / alpha, out[2] / alpha];
            let (x, y) = (
                (i % width) as f32 / width as f32,
                (i / width) as f32 / height as f32,
            );
            let mut rgb = if use_color {
                matched.correct(original, x, y, color)
            } else {
                original
            };
            if let Some(raster) = &original_detail
                && use_sharpness
                && opaque_taps(raster, i)
            {
                let amount = ((matched.local(x, y, |t| t.detail) * settings.sharpness_match).exp()
                    - 1.0)
                    .clamp(-0.35, 0.45);
                for (channel, value) in rgb.iter_mut().enumerate() {
                    *value += (raster.pixels[i][channel] - low_pass(raster, i, channel)) * amount;
                }
            }
            if let Some((pinned, weights, strength)) = detail
                && weights[i] > 0.0
                && opaque_taps(pinned, i)
                && opaque_taps(original_detail.as_ref().unwrap(), i)
            {
                let scale = weights[i] * strength;
                for (channel, value) in rgb.iter_mut().enumerate() {
                    let original = pinned.pixels[i][channel] - low_pass(pinned, i, channel);
                    let current =
                        out[channel] - low_pass(original_detail.as_ref().unwrap(), i, channel);
                    *value += (original - current).clamp(-0.035, 0.035) * scale;
                }
            }
            if rgb != original {
                let rgb = preserve_headroom(original, rgb);
                *out = [rgb[0] * alpha, rgb[1] * alpha, rgb[2] * alpha, alpha];
            }
        });
}

/// Two-band blend of the patch residual. Both bands use the declared support;
/// the high band keeps a narrower transition around existing structures.
pub(super) fn multiband(
    output: &mut Raster,
    source: &Raster,
    weights: &[f32],
    transition: &[f32],
    strength: f32,
) {
    let (w, h) = (output.width as usize, output.height as usize);
    let residual: Vec<_> = output
        .pixels
        .iter()
        .zip(&source.pixels)
        .map(|(a, b)| [a[0] - b[0], a[1] - b[1], a[2] - b[2]])
        .collect();
    let mut horizontal = vec![[0.0; 4]; residual.len()];
    horizontal.par_iter_mut().enumerate().for_each(|(i, out)| {
        let x = i % w;
        let row = i - x;
        for j in x.saturating_sub(3)..=(x + 3).min(w - 1) {
            if weights[row + j] <= 0.0 || source.pixels[row + j][3] < 0.999 {
                continue;
            }
            let k = (4 - x.abs_diff(j)) as f32;
            for (c, dst) in out[..3].iter_mut().enumerate() {
                *dst += residual[row + j][c] * k;
            }
            out[3] += k;
        }
    });
    output.pixels.par_iter_mut().enumerate().for_each(|(i, p)| {
        if weights[i] <= 0.0 || transition[i] >= 1.0 || p[3] < 0.999 || source.pixels[i][3] < 0.999
        {
            return;
        }
        let (x, y) = (i % w, i / w);
        let mut low = [0.0; 4];
        for j in y.saturating_sub(3)..=(y + 3).min(h - 1) {
            let k = (4 - y.abs_diff(j)) as f32;
            for (dst, value) in low.iter_mut().zip(horizontal[j * w + x]) {
                *dst += value * k;
            }
        }
        let t = strength * (1.0 - transition[i]);
        for (c, dst) in p[..3].iter_mut().enumerate() {
            *dst -= if low[3] > 0.0 {
                low[c] / low[3] * t
            } else {
                0.0
            };
        }
    });
}
