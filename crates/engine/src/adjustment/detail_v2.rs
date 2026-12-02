use rayon::prelude::*;

use super::{DetailKind, from_oklab, luminance, oklab, set_luminance, smooth};
use crate::color::Raster;

fn kernel(radius: f32) -> Vec<(isize, f32)> {
    let half = (3.0 * radius).ceil() as isize;
    (-half..=half)
        .map(|offset| (offset, (-0.5 * (offset as f32 / radius).powi(2)).exp()))
        .collect()
}

fn index(position: usize, offset: isize, length: usize) -> usize {
    position.saturating_add_signed(offset).min(length - 1)
}

fn unassociated_luminance([r, g, b, alpha]: [f32; 4]) -> Option<f32> {
    (alpha > 0.0).then(|| luminance([r, g, b]) / alpha)
}

fn range_weight(delta: f32, threshold: f32) -> f32 {
    // Compact range kernel. Opposite sides of strong edges have zero influence.
    (1.0 - (delta / threshold).powi(2)).max(0.0).powi(2)
}

fn noise_scale(y: f32, threshold: f32) -> f32 {
    threshold * (0.6 + y.max(0.0).sqrt())
}

pub(crate) fn apply(
    raster: &mut Raster,
    kind: DetailKind,
    amount: f32,
    radius: f32,
    threshold: f32,
    weights: Option<&[f32]>,
) {
    let kernel = kernel(radius);
    match kind {
        DetailKind::LuminanceNoiseReduction | DetailKind::ChromaNoiseReduction => {
            denoise(raster, kind, amount, threshold, weights, &kernel);
        }
        _ => enhance(raster, kind, amount, threshold, weights, &kernel),
    }
}

fn denoise(
    raster: &mut Raster,
    kind: DetailKind,
    amount: f32,
    threshold: f32,
    weights: Option<&[f32]>,
    kernel: &[(isize, f32)],
) {
    let (width, height) = (raster.width as usize, raster.height as usize);
    let chroma = kind == DetailKind::ChromaNoiseReduction;
    // The horizontal pass retains original working luminance as an edge guide for
    // the vertical pass. Filter the perceptual color components independently.
    let mut horizontal = vec![[0.0; 4]; raster.pixels.len()];
    horizontal
        .par_chunks_mut(width)
        .zip(raster.pixels.par_chunks(width))
        .for_each_init(Vec::new, |guide, (out, row)| {
            guide.clear();
            guide.extend(row.iter().map(|&[r, g, b, alpha]| {
                if alpha == 0.0 {
                    return [0.0; 4];
                }
                let rgb = [r / alpha, g / alpha, b / alpha];
                let y = luminance(rgb);
                let [_, a, b] = if chroma { oklab(rgb) } else { [0.0; 3] };
                [y, a, b, alpha]
            }));
            for (x, result) in out.iter_mut().enumerate() {
                let [y, center_a, center_b, alpha] = guide[x];
                if alpha == 0.0 {
                    continue;
                }
                let scale = noise_scale(y, threshold);
                let mut sum = [0.0; 2];
                let mut total = 0.0;
                for &(offset, spatial) in kernel {
                    let [other, a, b, coverage] = guide[index(x, offset, width)];
                    let mut weight = spatial * coverage * range_weight(other - y, scale * 3.0);
                    if chroma {
                        weight *= range_weight(
                            (a - center_a).abs().max((b - center_b).abs()),
                            5.0 * scale,
                        );
                        sum[0] += weight * a;
                        sum[1] += weight * b;
                    } else {
                        sum[0] += weight * other;
                    }
                    total += weight;
                }
                *result = [sum[0] / total, sum[1] / total, y, alpha];
            }
        });
    raster
        .pixels
        .par_chunks_mut(width)
        .enumerate()
        .for_each(|(row_index, row)| {
            for (x, pixel) in row.iter_mut().enumerate() {
                let strength = amount * weights.map_or(1.0, |w| w[row_index * width + x]);
                let [r, g, b, alpha] = *pixel;
                if alpha == 0.0 || strength == 0.0 {
                    continue;
                }
                let rgb = [r / alpha, g / alpha, b / alpha];
                let y = luminance(rgb);
                let [l, center_a, center_b] = if chroma { oklab(rgb) } else { [0.0; 3] };
                let scale = noise_scale(y, threshold);
                let mut sum = [0.0; 2];
                let mut total = 0.0;
                for &(offset, spatial) in kernel {
                    let [c0, c1, guide, coverage] =
                        horizontal[index(row_index, offset, height) * width + x];
                    let mut weight = spatial * coverage * range_weight(guide - y, 3.0 * scale);
                    if chroma && offset != 0 {
                        weight *= range_weight(
                            (c0 - center_a).abs().max((c1 - center_b).abs()),
                            5.0 * scale,
                        );
                    }
                    sum[0] += weight * c0;
                    sum[1] += weight * c1;
                    total += weight;
                }
                let adjusted = if chroma {
                    let a = center_a + strength * (sum[0] / total - center_a);
                    let b = center_b + strength * (sum[1] / total - center_b);
                    let color = from_oklab([l, a, b]);
                    set_luminance(color, luminance(color), y)
                } else {
                    let target = y + (sum[0] / total - y) * strength * 0.92;
                    set_luminance(rgb, y, target)
                };
                for (channel, value) in pixel.iter_mut().zip(adjusted) {
                    *channel = value * alpha;
                }
            }
        });
}

fn enhance(
    raster: &mut Raster,
    kind: DetailKind,
    amount: f32,
    threshold: f32,
    weights: Option<&[f32]>,
    kernel: &[(isize, f32)],
) {
    let (width, height) = (raster.width as usize, raster.height as usize);
    let mut horizontal = vec![[0.0; 4]; raster.pixels.len()];
    horizontal
        .par_chunks_mut(width)
        .zip(raster.pixels.par_chunks(width))
        .for_each(|(out, row)| {
            for (x, result) in out.iter_mut().enumerate() {
                let mut lower = f32::INFINITY;
                let mut upper = f32::NEG_INFINITY;
                for offset in -1..=1 {
                    if let Some(y) = unassociated_luminance(row[index(x, offset, width)]) {
                        lower = lower.min(y);
                        upper = upper.max(y);
                    }
                }
                let mut sum = 0.0;
                let mut total = 0.0;
                for &(offset, weight) in kernel {
                    let [r, g, b, alpha] = row[index(x, offset, width)];
                    sum += weight * luminance([r, g, b]);
                    total += weight * alpha;
                }
                *result = [sum, total, lower, upper];
            }
        });
    raster
        .pixels
        .par_chunks_mut(width)
        .enumerate()
        .for_each(|(row_index, row)| {
            for (x, pixel) in row.iter_mut().enumerate() {
                let strength = amount * weights.map_or(1.0, |w| w[row_index * width + x]);
                let [r, g, b, alpha] = *pixel;
                if alpha == 0.0 || strength == 0.0 {
                    continue;
                }
                let rgb = [r / alpha, g / alpha, b / alpha];
                let y = luminance(rgb);
                let mut sum = 0.0;
                let mut total = 0.0;
                for &(offset, weight) in kernel {
                    let [value, coverage, _, _] =
                        horizontal[index(row_index, offset, height) * width + x];
                    sum += value * weight;
                    total += coverage * weight;
                }
                let residual = y - sum / total;
                let scale = noise_scale(y, threshold);
                // Taper detail gain in the deepest shadows where small
                // undershoots can quantize previously resolved tones to black.
                let signal = smooth(0.15 * scale, scale, residual.abs()) * smooth(0.0, 0.008, y);
                let protection = 1.0 - smooth(scale, 4.0 * scale, residual.abs());
                let gain = signal
                    * match kind {
                        DetailKind::Sharpening => 1.0,
                        DetailKind::Clarity => {
                            super::grade_weight(super::ToneZone::Midtones, y.max(0.0).cbrt())
                        }
                        DetailKind::Texture => protection,
                        _ => unreachable!("noise reduction uses a separate pass"),
                    };
                let mut lower = y;
                let mut upper = y;
                for offset in -1..=1 {
                    let [_, _, local_min, local_max] =
                        horizontal[index(row_index, offset, height) * width + x];
                    lower = lower.min(local_min);
                    upper = upper.max(local_max);
                }
                // Avoid new extrema at hard edges. Limit any permitted growth
                // to a fraction of the original 3x3 luminance range.
                let limit = (upper - lower) * 0.33;
                let proposed = (residual * gain).clamp(-limit, limit);
                let target = (y + proposed * strength).clamp(lower, upper);
                if target != y {
                    let adjusted = set_luminance(rgb, y, target);
                    for (channel, value) in pixel.iter_mut().zip(adjusted) {
                        *channel = value * alpha;
                    }
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sharpens_sampled_edges_without_new_extrema_and_keeps_masked_pixels_exact() {
        let values = [0.10, 0.10, 0.10, 0.22, 0.60, 0.70, 0.70, 0.70];
        let mut raster = Raster {
            width: values.len() as u32,
            height: 1,
            pixels: values.map(|v| [v, v, v, 1.0]).to_vec(),
        };
        let protected = raster.pixels[4];
        apply(
            &mut raster,
            DetailKind::Sharpening,
            1.0,
            1.0,
            0.01,
            Some(&[1.0, 1.0, 1.0, 1.0, 0.0, 1.0, 1.0, 1.0]),
        );
        assert_eq!(raster.pixels[4], protected);
        assert!(raster.pixels[3][0] < values[3]);
        assert!(
            raster
                .pixels
                .iter()
                .all(|p| (0.09999..=0.70001).contains(&p[0]))
        );
    }

    #[test]
    fn reduces_noise_with_independent_chroma_and_luminance_controls() {
        let make = |chromatic| Raster {
            width: 32,
            height: 16,
            pixels: (0..512)
                .map(|i| {
                    let noise = (((i * 73 + i / 7) % 37) as f32 / 37.0 - 0.5) * 0.032;
                    let y = if i % 32 < 16 { 0.28 } else { 0.57 };
                    if chromatic {
                        [y + noise, y - noise * 0.2627002 / 0.6779981, y, 1.0]
                    } else {
                        [y + noise, y + noise, y + noise, 1.0]
                    }
                })
                .collect(),
        };
        for chromatic in [false, true] {
            let mut raster = make(chromatic);
            let before = raster.pixels.clone();
            apply(
                &mut raster,
                if chromatic {
                    DetailKind::ChromaNoiseReduction
                } else {
                    DetailKind::LuminanceNoiseReduction
                },
                1.0,
                1.2,
                0.03,
                None,
            );
            let error = |pixels: &[[f32; 4]]| {
                pixels
                    .iter()
                    .enumerate()
                    .map(|(i, p)| {
                        let mid = if i % 32 < 16 { 0.28 } else { 0.57 };
                        (p[0] - mid).powi(2)
                    })
                    .sum::<f32>()
            };
            assert!(error(&raster.pixels) < error(&before) * 0.4);
            if chromatic {
                for (a, b) in before.into_iter().zip(raster.pixels) {
                    assert!(
                        (unassociated_luminance(a).unwrap() - unassociated_luminance(b).unwrap())
                            .abs()
                            < 1e-6
                    );
                }
            }
        }
    }
}
