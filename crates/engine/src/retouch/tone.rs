use rayon::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Error, ErrorCode, LocalMask, Project, Result,
    adjustment::{from_oklab, luminance, oklab, set_luminance},
    color::{Pixel, Raster},
    error::SkinSampleFailure,
};

use super::{
    Area, Coverage, Patch, Stroke, invalid, mix, one, pixel, rgb, smooth, weights, with_rgb,
};

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FixedFrequency {
    /// Source pixels. Choose a scale just above the texture to retain.
    #[schemars(range(min = 1, max = 64))]
    pub radius: u32,
    #[serde(default)]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub smoothing: f32,
    #[serde(default = "one")]
    #[schemars(range(min = 0.0, max = 2.0))]
    pub texture: f32,
    /// Even low-frequency luminance while preserving the base color ratios.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub luminance_only: bool,
    /// Low-frequency correction in Oklab coordinates.
    #[serde(default)]
    pub low_oklab: [f32; 3],
}

impl FixedFrequency {
    pub(super) fn validate(&self, masks: Option<&LocalMask>) -> Result<()> {
        if masks.is_none()
            || !(1..=64).contains(&self.radius)
            || !(0.0..=1.0).contains(&self.smoothing)
            || !(0.0..=2.0).contains(&self.texture)
            || self.low_oklab.iter().any(|v| !(-0.25..=0.25).contains(v))
        {
            return Err(invalid(
                "frequency edits require a local mask, radius 1–64 px, smoothing 0–1, texture 0–2 and Oklab offsets within ±0.25",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SkinReference {
    Oklab { value: [f32; 3] },
    NamedSample { id: Uuid },
    Region { mask: Uuid },
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SkinCorrection {
    Harmonize {
        #[serde(default)]
        settings: super::Harmonization,
    },
    ChromaMatch {
        /// May be supplied by the enclosing compound edit's reference_mask.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reference: Option<SkinReference>,
        #[serde(default = "chroma_limit")]
        limit: f32,
    },
    /// Compress localized specular highlights while retaining skin color and detail.
    GlareReduce {
        /// Reviewed coverage of nearby skin under the same light, clear of reflections.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reference_mask: Option<Uuid>,
    },
    RednessReduce {
        #[serde(default = "redness_threshold")]
        threshold: f32,
        #[serde(default = "chroma_limit")]
        limit: f32,
    },
    Brighten {
        ev: f32,
    },
    Saturation {
        amount: f32,
    },
}

fn chroma_limit() -> f32 {
    0.035
}
fn redness_threshold() -> f32 {
    0.04
}

impl SkinCorrection {
    pub(super) fn validate(&self, masks: Option<&LocalMask>) -> Result<()> {
        if masks.is_none() {
            return Err(invalid("skin correction requires a verified local mask"));
        }
        let valid = match self {
            Self::Harmonize { settings } => return settings.validate(),
            Self::GlareReduce { .. } => true,
            Self::ChromaMatch { reference, limit } => {
                (0.0..=0.15).contains(limit)
                    && match reference {
                        Some(SkinReference::Oklab { value: [l, a, b] }) => {
                            (0.0..=2.0).contains(l)
                                && (-0.5..=0.5).contains(a)
                                && (-0.5..=0.5).contains(b)
                        }
                        None => return Err(invalid("chroma_match requires a skin reference")),
                        _ => true,
                    }
            }
            Self::RednessReduce { threshold, limit } => {
                (-0.1..=0.25).contains(threshold) && (0.0..=0.15).contains(limit)
            }
            Self::Brighten { ev } => (0.0..=2.0).contains(ev),
            Self::Saturation { amount } => (-1.0..=1.0).contains(amount),
        };
        if !valid {
            return Err(invalid(
                "skin correction parameters are outside the supported bounds",
            ));
        }
        Ok(())
    }

    pub(crate) fn harmonization(&self) -> Option<&super::Harmonization> {
        match self {
            Self::Harmonize { settings } => Some(settings),
            _ => None,
        }
    }

    pub(crate) fn reference(&self) -> Option<&SkinReference> {
        match self {
            Self::ChromaMatch { reference, .. } => reference.as_ref(),
            _ => None,
        }
    }

    pub(crate) fn region_reference(&self) -> Option<Uuid> {
        match self {
            Self::GlareReduce { reference_mask } => *reference_mask,
            Self::ChromaMatch {
                reference: Some(SkinReference::Region { mask }),
                ..
            } => Some(*mask),
            _ => None,
        }
    }
}

pub(super) fn reference_mask(target: Uuid) -> LocalMask {
    LocalMask {
        target,
        exclusions: vec![],
        protections: vec![],
        use_frozen: false,
        accept_review: false,
    }
}

fn exposure(input: Pixel, ev: f32, tonal_gate: impl Fn(f32) -> f32) -> Pixel {
    let y = luminance(rgb(input));
    let gate = tonal_gate(y)
        * if ev > 0.0 {
            1.0 - smooth((y - 0.55) / 0.6)
        } else {
            1.0
        };
    let scale = (ev * gate).exp2();
    [
        input[0] * scale,
        input[1] * scale,
        input[2] * scale,
        input[3],
    ]
}

pub(super) fn dodge_burn(
    input: &Raster,
    patch: &mut Patch,
    coverage: &Coverage,
    strokes: &[Stroke],
    range: Option<[f32; 2]>,
    ev: f32,
    strength: f32,
) {
    let gate = |value: f32| {
        range.map_or(1.0, |[low, high]| {
            let feather = (high - low) * 0.2;
            smooth((value - low) / feather) * smooth((high - value) / feather)
        })
    };
    let size = (input.width, input.height);
    // Tracks exposure in stops, composited by opacity to avoid adding EV at every dab.
    let mut ink = vec![if strokes.is_empty() { 1.0 } else { 0.0 }; patch.area.len()];
    for stroke in strokes.iter().filter(|s| s.active()) {
        let Some(area) = stroke.area(size).and_then(|a| a.intersection(patch.area)) else {
            continue;
        };
        for (i, w) in stroke.rasterize(area, size).into_iter().enumerate() {
            let (x, y) = area.xy(i);
            let j = patch.area.index(x, y).unwrap();
            ink[j] += (1.0 - ink[j]) * w;
        }
    }
    for (i, w) in ink.into_iter().enumerate() {
        let (x, y) = patch.area.xy(i);
        let w = w * coverage.at(x, y) * strength;
        if w > 0.0 {
            patch.pixels[i] = exposure(patch.pixels[i], ev * w, gate);
            patch.mark(i, w * gate(luminance(rgb(pixel(input, x, y)))));
        }
    }
}

pub(super) fn insufficient_sample(message: &str, details: SkinSampleFailure) -> Error {
    Error::new(ErrorCode::InsufficientSkinSample, message)
        .with_context(|context| context.skin_sample = Some(details))
}

pub(super) fn eligible_samples<T>(
    area: Area,
    stride: usize,
    minimum: usize,
    sample: impl Fn(u32, u32) -> Option<T>,
) -> Vec<T> {
    let collect = |stride: usize| {
        let sample = &sample;
        (area.y..area.y + area.height)
            .step_by(stride)
            .flat_map(move |y| {
                (area.x..area.x + area.width)
                    .step_by(stride)
                    .filter_map(move |x| sample(x, y))
            })
    };
    let samples: Vec<_> = collect(stride).collect();
    if samples.len() < minimum && stride > 1 {
        // Count exactly before rejecting a sparse sample missed by subsampling.
        collect(1).take(60_000).collect()
    } else {
        samples
    }
}

fn robust_lab(input: &Raster, cov: &Coverage, mask: Option<Uuid>) -> Result<[f32; 3]> {
    const MINIMUM: usize = 8;
    let stride = (cov.area.len() / 60_000).max(1).isqrt().max(1);
    let samples = eligible_samples(cov.area, stride, MINIMUM, |x, y| {
        if cov.at(x, y) < 0.75 {
            return None;
        }
        let p = pixel(input, x, y);
        let lab = oklab(rgb(p));
        (p[3] >= 0.95 && (0.12..1.12).contains(&lab[0])).then_some(lab)
    });
    if samples.len() < MINIMUM {
        return Err(insufficient_sample(
            "the skin sample has fewer than eight eligible pixels",
            SkinSampleFailure {
                mask,
                named_sample: None,
                bounds: Some(cov.area.into()),
                eligible_pixels: samples.len(),
                minimum_pixels: MINIMUM,
            },
        ));
    }
    let mut values = [vec![], vec![], vec![]];
    for sample in samples {
        for (channel, value) in values.iter_mut().zip(sample) {
            channel.push(value);
        }
    }
    Ok(values.map(|mut v| {
        v.sort_unstable_by(f32::total_cmp);
        let n = v.len() / 8;
        let trimmed = &v[n..v.len() - n];
        (trimmed.iter().map(|&x| f64::from(x)).sum::<f64>() / trimmed.len() as f64) as f32
    }))
}

fn match_delta(
    input: &Raster,
    coverage: &Coverage,
    reference: &SkinReference,
    project: &Project,
    limit: f32,
) -> Result<[f32; 2]> {
    let current = robust_lab(input, coverage, None)?;
    let target = match reference {
        SkinReference::Oklab { value } => *value,
        SkinReference::NamedSample { id } => {
            let sample = project.named_sample(*id)?;
            let stats = sample.statistics;
            if stats.opaque_or_translucent_pixels < 8 {
                return Err(insufficient_sample(
                    "named reference needs at least eight visible samples",
                    SkinSampleFailure {
                        mask: None,
                        named_sample: Some(*id),
                        bounds: match sample.region {
                            crate::SampleRegion::Pixel { x, y } => Some(crate::PixelRegion {
                                x,
                                y,
                                width: 1,
                                height: 1,
                            }),
                            crate::SampleRegion::Rectangle { rect } => Some(rect),
                            _ => None,
                        },
                        eligible_pixels: stats.opaque_or_translucent_pixels as usize,
                        minimum_pixels: 8,
                    },
                ));
            }
            if matches!(stats.space, crate::SampleSpace::Oklab) {
                stats.channels.map(|c| c.median)
            } else {
                stats.average_oklab.map(|v| v as f32)
            }
        }
        SkinReference::Region { mask } => {
            let record = crate::selection::mask_in(&project.db, *mask)?;
            let area = record.bounds.ok_or_else(|| {
                insufficient_sample(
                    "skin reference region is empty",
                    SkinSampleFailure {
                        mask: Some(*mask),
                        named_sample: None,
                        bounds: None,
                        eligible_pixels: 0,
                        minimum_pixels: 8,
                    },
                )
            })?;
            let mask = reference_mask(*mask);
            let cov = weights(
                project,
                Some(&mask),
                area.into(),
                (input.width, input.height),
            )?;
            robust_lab(input, &cov, Some(mask.target))?
        }
    };
    let (a, b) = (target[1] - current[1], target[2] - current[2]);
    let scale = (limit / a.hypot(b).max(1e-9)).min(1.0);
    Ok([a * scale, b * scale])
}

pub(super) fn skin(
    input: &Raster,
    patch: &mut Patch,
    coverage: &Coverage,
    project: &Project,
    correction: &SkinCorrection,
    strength: f32,
    preflight: bool,
) -> Result<()> {
    if let Some(settings) = correction.harmonization() {
        return super::harmonize::apply(input, patch, coverage, project, settings, strength);
    }
    if let SkinCorrection::GlareReduce { reference_mask } = correction {
        return super::glare::apply(
            input,
            patch,
            coverage,
            project,
            *reference_mask,
            strength,
            preflight,
        );
    }
    let delta = if let SkinCorrection::ChromaMatch { reference, limit } = correction {
        match_delta(
            input,
            coverage,
            reference
                .as_ref()
                .ok_or_else(|| invalid("chroma_match requires a skin reference"))?,
            project,
            *limit,
        )?
    } else {
        [0.0; 2]
    };
    patch
        .pixels
        .par_iter_mut()
        .zip(patch.ink.par_iter_mut())
        .enumerate()
        .for_each(|(i, (p, ink))| {
            let (x, y) = patch.area.xy(i);
            let w = coverage.at(x, y) * strength;
            if w == 0.0 {
                return;
            }
            if let SkinCorrection::Brighten { ev } = correction {
                let gate = |y| smooth((y - 0.03) / 0.14);
                *p = exposure(*p, ev * w, gate);
            } else {
                let original = rgb(*p);
                let [l, a, b] = oklab(original);
                let (da, db) = match correction {
                    SkinCorrection::ChromaMatch { .. } => (delta[0], delta[1]),
                    SkinCorrection::RednessReduce { threshold, limit } => {
                        (-((a - threshold).max(0.0) * 0.65).min(*limit), 0.0)
                    }
                    SkinCorrection::Saturation { amount } => (a * amount, b * amount),
                    _ => unreachable!(),
                };
                if da != 0.0 || db != 0.0 {
                    let corrected = from_oklab([l, a + w * da, b + w * db]);
                    let result =
                        set_luminance(corrected, luminance(corrected), luminance(original));
                    *p = with_rgb(result, p[3]);
                }
            }
            *ink = w;
        });
    Ok(())
}

// Multiscale edge-aware separation. The original luminance guides every pass
// and zero-coverage or transparent neighbors cannot bleed into the low band.
pub(super) fn low_band(
    input: &Raster,
    coverage: &Coverage,
    area: Area,
    radius: u32,
) -> Vec<[f32; 3]> {
    let mut base: Vec<_> = (0..area.len())
        .map(|i| {
            let (x, y) = area.xy(i);
            rgb(pixel(input, x, y))
        })
        .collect();
    let guide: Vec<_> = base.iter().map(|&p| luminance(p).max(0.0).cbrt()).collect();
    let sample_weight: Vec<_> = (0..area.len())
        .map(|i| {
            let (x, y) = area.xy(i);
            coverage.at(x, y) * pixel(input, x, y)[3]
        })
        .collect();
    let mut next = vec![[0.0; 3]; area.len()];
    let mut remaining = radius;
    let mut step = 1;
    while remaining > 0 {
        let distance = step.min(remaining);
        for horizontal in [true, false] {
            for (i, result) in next.iter_mut().enumerate() {
                let (x, y) = area.xy(i);
                let mut sum = base[i];
                let mut total = 1.0;
                for offset in [-i64::from(distance), i64::from(distance)] {
                    let sx = if horizontal {
                        i64::from(x) + offset
                    } else {
                        i64::from(x)
                    };
                    let sy = if horizontal {
                        i64::from(y)
                    } else {
                        i64::from(y) + offset
                    };
                    let Some(j) = area.index(sx as u32, sy as u32) else {
                        continue;
                    };
                    let delta = (guide[i] - guide[j]) / 0.045;
                    let weight = 0.5 * sample_weight[j] / (1.0 + delta.powi(4));
                    for (channel, neighbor) in sum.iter_mut().zip(base[j]) {
                        *channel += neighbor * weight;
                    }
                    total += weight;
                }
                *result = sum.map(|v| v / total);
            }
            std::mem::swap(&mut base, &mut next);
        }
        remaining -= distance;
        step *= 2;
    }
    base
}

pub(super) fn frequency_edit(
    input: &Raster,
    patch: &mut Patch,
    coverage: &Coverage,
    settings: &FixedFrequency,
    strength: f32,
) -> Result<()> {
    if settings.smoothing == 0.0 && settings.texture == 1.0 && settings.low_oklab == [0.0; 3] {
        return Ok(());
    }
    let size = (input.width, input.height);
    let area = patch.area;
    let rows = 96_u32;
    let chunk = rows as usize * area.width as usize;
    let count = area
        .height
        .div_ceil(rows)
        .min(rayon::current_num_threads() as u32);
    let halo = 3 * settings.radius;
    let scratch =
        u64::from(area.width + 2 * halo) * u64::from(rows + 2 * halo) * u64::from(count) * 42;
    crate::resource::check_bytes(
        16 * input.pixels.len() as u64 + 24 * area.len() as u64 + scratch,
    )?;
    patch
        .pixels
        .par_chunks_mut(chunk)
        .zip(patch.ink.par_chunks_mut(chunk))
        .enumerate()
        .for_each(|(band, (pixels, ink))| {
            let tile = Area {
                y: area.y + band as u32 * rows,
                height: (pixels.len() / area.width as usize) as u32,
                ..area
            };
            let expanded = tile.grow(halo, size);
            let low = low_band(input, coverage, expanded, settings.radius);
            let smooth = (settings.smoothing > 0.0)
                .then(|| low_band(input, coverage, expanded, settings.radius * 3));
            for (i, (p, ink)) in pixels.iter_mut().zip(ink).enumerate() {
                let (x, y) = tile.xy(i);
                let w = coverage.at(x, y) * strength;
                if w == 0.0 || p[3] <= 1e-8 {
                    continue;
                }
                let j = expanded.index(x, y).unwrap();
                let base = low[j];
                let mut corrected = base;
                if let Some(smooth) = &smooth {
                    let target = if settings.luminance_only {
                        set_luminance(base, luminance(base), luminance(smooth[j]))
                    } else {
                        smooth[j]
                    };
                    corrected = std::array::from_fn(|c| {
                        base[c] + (target[c] - base[c]) * settings.smoothing
                    });
                }
                if settings.low_oklab != [0.0; 3] {
                    let base_lab = oklab(corrected);
                    corrected =
                        from_oklab(std::array::from_fn(|c| base_lab[c] + settings.low_oklab[c]));
                }
                let original = rgb(*p);
                // The high band is the signed residual. The delta form keeps the neutral case bit-exact.
                let result = std::array::from_fn(|c| {
                    original[c]
                        + (corrected[c] - base[c])
                        + (settings.texture - 1.0) * (original[c] - base[c])
                });
                *p = mix(*p, with_rgb(result, p[3]), w);
                *ink = w;
            }
        });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frequency_residual_recombines_and_keeps_fine_texture_inside_the_mask() {
        let size = (72, 48);
        let image = Raster {
            width: size.0,
            height: size.1,
            pixels: (0..size.1)
                .flat_map(|y| {
                    (0..size.0).map(move |x| {
                        let gradient = 0.35 + 0.025 * (x as f32 * 0.09).sin();
                        let texture = if (x + y) % 2 == 0 { 0.012 } else { -0.012 };
                        let light = if x >= 54 { 0.22 } else { 0.0 };
                        with_rgb(
                            [
                                gradient + texture + light,
                                gradient + texture + light,
                                gradient + texture + light,
                            ],
                            1.0,
                        )
                    })
                })
                .collect(),
        };
        let area = Area {
            x: 0,
            y: 0,
            width: size.0,
            height: size.1,
        };
        let coverage = Coverage {
            area,
            weights: (0..area.len())
                .map(|i| f32::from(area.xy(i).0 < 54))
                .collect(),
        };
        let low = low_band(&image, &coverage, area, 8);
        for (pixel, base) in image.pixels.iter().zip(low) {
            for c in 0..3 {
                let recombined = (pixel[c] - base[c]) + base[c];
                assert!((recombined - pixel[c]).abs() <= f32::EPSILON);
            }
        }
        let mut patch = Patch::new(&image, area);
        let settings = FixedFrequency {
            luminance_only: false,
            radius: 7,
            smoothing: 0.75,
            texture: 1.0,
            low_oklab: [0.0; 3],
        };
        frequency_edit(&image, &mut patch, &coverage, &settings, 1.0).unwrap();
        for i in 0..area.len() {
            let (x, y) = area.xy(i);
            if x >= 54 {
                assert_eq!(image.pixels[i], patch.pixels[i]);
            }
            if x == 35 && y > 6 && y < 42 {
                let delta = |pixels: &[Pixel]| (pixels[i][0] - pixels[i + 1][0]).abs();
                assert!(delta(&patch.pixels) >= 0.90 * delta(&image.pixels));
            }
        }
    }

    #[test]
    fn local_exposure_respects_ev_luminance_gate_and_alpha() {
        let original = with_rgb([0.3, 0.19, 0.11], 0.5);
        let dodged = exposure(original, 1.0, |_| 1.0);
        assert_eq!(
            dodged,
            [original[0] * 2.0, original[1] * 2.0, original[2] * 2.0, 0.5]
        );
        assert_eq!(original, exposure(original, -1.0, |_| 0.0));
        assert_eq!(exposure(original, -1.0, |_| 1.0)[1], original[1] * 0.5);
    }
}
