use rayon::prelude::*;

use super::{DetailKind, from_oklab, luminance, oklab, set_luminance, smooth};
use crate::color::{Pixel, Raster};

pub(crate) fn halo(radius: f32) -> u32 {
    (3.0 * radius).ceil() as u32
}

fn kernel(radius: f32) -> Vec<(isize, f32)> {
    let half = halo(radius) as isize;
    (-half..=half)
        .map(|offset| (offset, (-0.5 * (offset as f32 / radius).powi(2)).exp()))
        .collect()
}

fn index(position: usize, offset: isize, length: usize) -> usize {
    position.saturating_add_signed(offset).min(length - 1)
}

const BAND_ROWS: usize = 128;

pub(crate) fn scratch_bytes(width: u32, height: u32, radius: f32) -> u64 {
    let rows = (BAND_ROWS + 2 * halo(radius) as usize).min(height as usize)
        + rayon::current_num_threads().min(height as usize);
    16 * u64::from(width) * rows as u64
}

// Each input row only contributes to its own horizontal pass. Keep the
// horizontally filtered halo until both adjacent output bands have used it.
fn filter_bands(
    raster: &mut Raster,
    kernel: &[(isize, f32)],
    horizontal_row: impl Fn(&mut Vec<Pixel>, &mut [Pixel], &[Pixel]) + Sync,
    vertical_row: impl Fn(usize, &mut [Pixel], &[Pixel], usize) + Sync,
) {
    let (width, height) = (raster.width as usize, raster.height as usize);
    let halo = kernel.len() / 2;
    let mut horizontal = vec![[0.0; 4]; width * height.min(BAND_ROWS + 2 * halo)];
    let (mut previous_start, mut prepared_end) = (0, 0);
    for y in (0..height).step_by(BAND_ROWS) {
        let output_end = (y + BAND_ROWS).min(height);
        let start = y.saturating_sub(halo);
        let end = (output_end + halo).min(height);
        horizontal.copy_within(
            (start - previous_start) * width..(prepared_end - previous_start) * width,
            0,
        );
        horizontal[(prepared_end - start) * width..(end - start) * width]
            .par_chunks_mut(width)
            .zip(raster.pixels[prepared_end * width..end * width].par_chunks(width))
            .for_each_init(Vec::new, |guide, (out, row)| {
                horizontal_row(guide, out, row)
            });
        raster.pixels[y * width..output_end * width]
            .par_chunks_mut(width)
            .enumerate()
            .for_each(|(i, row)| vertical_row(y + i, row, &horizontal, start));
        previous_start = start;
        prepared_end = end;
    }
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
    filter_bands(
        raster,
        kernel,
        |guide, out, row| {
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
                    *result = [0.0; 4];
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
        },
        |row_index, row, horizontal, start| {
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
                        horizontal[(index(row_index, offset, height) - start) * width + x];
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
        },
    );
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
    filter_bands(
        raster,
        kernel,
        |guide, out, row| {
            guide.clear();
            guide.extend(row.iter().map(|&[r, g, b, alpha]| {
                let y = luminance([r, g, b]);
                [y, alpha, if alpha > 0.0 { y / alpha } else { 0.0 }, 0.0]
            }));
            for (x, result) in out.iter_mut().enumerate() {
                let mut lower = f32::INFINITY;
                let mut upper = f32::NEG_INFINITY;
                for offset in -1..=1 {
                    let [_, alpha, y, _] = guide[index(x, offset, width)];
                    if alpha > 0.0 {
                        lower = lower.min(y);
                        upper = upper.max(y);
                    }
                }
                let mut sum = 0.0;
                let mut total = 0.0;
                for &(offset, weight) in kernel {
                    let [y, alpha, _, _] = guide[index(x, offset, width)];
                    sum += weight * y;
                    total += weight * alpha;
                }
                *result = [sum, total, lower, upper];
            }
        },
        |row_index, row, horizontal, start| {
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
                        horizontal[(index(row_index, offset, height) - start) * width + x];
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
                        horizontal[(index(row_index, offset, height) - start) * width + x];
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
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_flat_edge(kind: DetailKind) {
        let original = [0.2, 0.2, 0.22, 0.2, 0.2, 0.8, 0.8, 0.8];
        let mut raster = Raster {
            width: 8,
            height: 1,
            pixels: original.map(|v| [v, v, v, 1.0]).to_vec(),
        };
        apply(&mut raster, kind, 1.0, 0.8, 0.03, None);
        assert!(
            (raster.pixels[5][0] - original[5]).abs() <= 4.0 * f32::EPSILON,
            "{kind:?} flat edge"
        );
        if matches!(kind, DetailKind::LuminanceNoiseReduction) {
            assert!(raster.pixels[2][0] < original[2]);
        }
    }

    #[test]
    fn unmasked_detail_preserves_flat_edge() {
        check_flat_edge(DetailKind::Sharpening);
        check_flat_edge(DetailKind::LuminanceNoiseReduction);
    }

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
            assert!(
                error(&raster.pixels) < error(&before) * 0.4,
                "chromatic={chromatic}"
            );
            if chromatic {
                for (a, b) in before.into_iter().zip(raster.pixels) {
                    assert!(
                        (luminance([a[0], a[1], a[2]]) / a[3]
                            - luminance([b[0], b[1], b[2]]) / b[3])
                            .abs()
                            < 1e-6
                    );
                }
            }
        }
    }
}
