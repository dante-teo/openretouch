use rayon::prelude::*;
use uuid::Uuid;

use crate::{
    Project, Result,
    adjustment::{from_oklab, luminance, oklab, set_luminance},
    color::Raster,
    error::SkinSampleFailure,
};

use super::{Coverage, Patch, pixel, rgb, smooth, tone, weights, with_rgb};

struct DiffuseSkin {
    knee: f32,
    chroma: Option<[f32; 2]>,
}

const MINIMUM: usize = 16;

fn diffuse_skin(
    input: &Raster,
    coverage: &Coverage,
    explicit: bool,
) -> std::result::Result<DiffuseSkin, usize> {
    let area = coverage.area;
    let stride = (area.len() / 24_000).max(1).isqrt();
    let mut samples = tone::eligible_samples(area, stride, MINIMUM, |x, y| {
        let p = pixel(input, x, y);
        if p[3] < 0.95 || coverage.at(x, y) < 0.65 {
            return None;
        }
        let color = rgb(p);
        let y = luminance(color);
        let [l, a, b] = oklab(color);
        ((0.018..0.95).contains(&y)
            && l > 0.0
            && a.is_finite()
            && b.is_finite()
            && !crate::sampling::clipping(color).1)
            .then_some((y, [a / l, b / l]))
    });
    if samples.len() < MINIMUM {
        return Err(samples.len());
    }
    samples.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let n = samples.len();
    // Use the lower-middle band of the target when no clean skin was specified.
    let (lo, hi) = if explicit {
        (n / 8, n * 7 / 8)
    } else {
        (n / 8, n * 7 / 16)
    };
    let diffuse = &samples[lo..=hi];
    let mut chroma = [0.0; 2];
    for &(_, c) in diffuse {
        chroma[0] += c[0];
        chroma[1] += c[1];
    }
    chroma = chroma.map(|c| c / diffuse.len() as f32);
    let spread = diffuse
        .iter()
        .map(|(_, c)| (c[0] - chroma[0]).hypot(c[1] - chroma[1]))
        .sum::<f32>()
        / diffuse.len() as f32;
    let reliable = spread <= 0.025 && (0.012..=0.30).contains(&chroma[0].hypot(chroma[1]));
    Ok(DiffuseSkin {
        knee: samples[hi].0 * 1.12,
        chroma: reliable.then_some(chroma),
    })
}

pub(super) fn apply(
    input: &Raster,
    patch: &mut Patch,
    coverage: &Coverage,
    project: &Project,
    reference: Option<Uuid>,
    strength: f32,
    preflight: bool,
) -> Result<()> {
    let size = (input.width, input.height);
    let reference = if let Some(id) = reference {
        let mask = crate::selection::mask_in(&project.db, id)?;
        let sample = if let Some(bounds) = mask.bounds {
            let coverage = weights(
                project,
                Some(&tone::reference_mask(id)),
                bounds.into(),
                size,
            )?;
            diffuse_skin(input, &coverage, true)
        } else {
            Err(0)
        };
        match sample {
            Ok(sample) if sample.chroma.is_some() => Some(sample),
            Err(eligible_pixels) if preflight => {
                return Err(tone::insufficient_sample(
                    "the glare reference has fewer than sixteen eligible pixels",
                    SkinSampleFailure {
                        mask: Some(id),
                        named_sample: None,
                        bounds: mask.bounds,
                        eligible_pixels,
                        minimum_pixels: MINIMUM,
                    },
                ));
            }
            _ => None,
        }
    } else {
        None
    };
    let Some(reference) = reference.or_else(|| diffuse_skin(input, coverage, false).ok()) else {
        return Ok(());
    };
    let area = patch.area;
    let low = tone::low_band(input, coverage, area, 3);
    patch
        .pixels
        .par_iter_mut()
        .zip(patch.ink.par_iter_mut())
        .zip(low)
        .enumerate()
        .for_each(|(i, ((p, ink), base))| {
            let (x, y) = area.xy(i);
            let weight = coverage.at(x, y) * strength;
            let base_y = luminance(base);
            let excess = (base_y - reference.knee).max(0.0);
            if weight == 0.0 || p[3] <= 1e-8 || excess == 0.0 {
                return;
            }
            let original = rgb(*p);
            let y = luminance(original);
            if y <= 0.0 {
                return;
            }

            // A smooth, monotone shoulder retains the shape of the light. Apply only
            // the low-band luminance change so pores and other detail stay in place.
            let shoulder = (reference.knee * 0.45).max(0.018);
            let removed = (0.94 * weight * excess * (excess / (excess + shoulder))).min(y * 0.75);
            let target_y = y - removed;
            let mut color = set_luminance(original, y, target_y);
            if let Some([ref_a, ref_b]) = reference.chroma {
                let [l, a, b] = oklab(color);
                let [base_l, base_a, base_b] = oklab(base);
                let length = ref_a.hypot(ref_b);
                let projection = (base_a * ref_a + base_b * ref_b) / (base_l * length);
                let off_axis = (base_a * ref_b - base_b * ref_a).abs() / (base_l * length);
                // Restore missing chroma along the reference hue. Fade the estimate
                // where existing color disagrees, and retain the original color residual.
                let agreement =
                    (1.0 - smooth(off_axis / 0.065)) * smooth((projection + 0.025) / 0.025);
                let missing = (length - projection).clamp(0.0, 0.085);
                let amount = missing * agreement * smooth(removed / (0.35 * base_y)) * l / length;
                if amount > 0.0 && amount.is_finite() {
                    let restored = from_oklab([l, a + amount * ref_a, b + amount * ref_b]);
                    if restored
                        .into_iter()
                        .all(|channel| channel >= 0.0 && channel.is_finite())
                    {
                        color = set_luminance(restored, luminance(restored), target_y);
                    }
                }
            }
            *p = with_rgb(color, p[3]);
            *ink = (removed / base_y).min(weight);
        });
    Ok(())
}
