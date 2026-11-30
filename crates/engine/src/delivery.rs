use rayon::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Error, ErrorCode, Homography, Mapping, Rect, Result,
    color::{Pixel, Raster},
    pipeline, resource,
};

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResizeMode {
    #[default]
    Fit,
    Crop,
    Pad,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportResample {
    #[default]
    Lanczos3,
    Linear,
    Nearest,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExportResize {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub max_long_edge: Option<u32>,
    pub max_short_edge: Option<u32>,
    pub mode: ResizeMode,
    pub filter: ExportResample,
    pub allow_upscale: bool,
}

impl ExportResize {
    pub(crate) fn validate(&self) -> Result<()> {
        for edge in [
            self.width,
            self.height,
            self.max_long_edge,
            self.max_short_edge,
        ]
        .into_iter()
        .flatten()
        {
            pipeline::check_size(edge, 1)?;
        }
        if self.mode != ResizeMode::Fit
            && (self.width.is_none()
                || self.height.is_none()
                || self.max_long_edge.is_some()
                || self.max_short_edge.is_some())
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "crop and pad require width and height without edge limits",
            ));
        }
        Ok(())
    }
}

fn sinc(x: f64) -> f64 {
    if x.abs() < 1.0e-7 {
        1.0
    } else {
        let angle = x * std::f64::consts::PI;
        angle.sin() / angle
    }
}

fn taps(
    from: u32,
    to: u32,
    offset: f64,
    extent: f64,
    filter: ExportResample,
) -> Vec<Vec<(usize, f32)>> {
    let step = extent / f64::from(to);
    let stretch = step.max(1.0);
    let last = f64::from(from - 1);
    (0..to)
        .map(|output| {
            let center = ((f64::from(output) + 0.5) * step + offset - 0.5).clamp(0.0, last);
            let support = match filter {
                ExportResample::Lanczos3 => 3.0,
                ExportResample::Linear => 1.0,
                ExportResample::Nearest => return vec![(center.round() as usize, 1.0)],
            };
            let radius = support * stretch;
            let start = (center - radius).ceil().max(0.0) as usize;
            let end = (center + radius).floor().min(last) as usize;
            let mut weights: Vec<_> = (start..=end)
                .map(|input| {
                    let x = (input as f64 - center) / stretch;
                    let weight = match filter {
                        ExportResample::Lanczos3 => sinc(x) * sinc(x / 3.0),
                        _ => (1.0 - x.abs()).max(0.0),
                    };
                    (input, weight as f32)
                })
                .collect();
            let sum: f32 = weights.iter().map(|(_, weight)| weight).sum();
            for (_, weight) in &mut weights {
                *weight /= sum;
            }
            weights
        })
        .collect()
}

fn mix(taps: &[(usize, f32)], at: impl Fn(usize) -> Pixel) -> Pixel {
    let mut result = [0.0; 4];
    for &(index, weight) in taps {
        for (output, input) in result.iter_mut().zip(at(index)) {
            *output += input * weight;
        }
    }
    result
}

fn resample(
    raster: Raster,
    window: Rect,
    target: (u32, u32),
    filter: ExportResample,
) -> Result<Raster> {
    let (width, height) = target;
    let intermediate = u64::from(width) * u64::from(raster.height);
    let output = u64::from(width) * u64::from(height);
    let original = u64::from(raster.width) * u64::from(raster.height);
    let filter_bytes = u64::from(width + height + raster.width + raster.height) * 144;
    resource::check_bytes((intermediate + original.max(output)) * 16 + filter_bytes)?;
    let x = taps(raster.width, width, window.x, window.width, filter);
    let y = taps(raster.height, height, window.y, window.height, filter);
    let mut horizontal = vec![[0.0; 4]; intermediate as usize];
    horizontal
        .par_chunks_exact_mut(width as usize)
        .enumerate()
        .for_each(|(row, pixels)| {
            let index = row * raster.width as usize;
            for (out, weights) in pixels.iter_mut().zip(&x) {
                *out = mix(weights, |column| raster.pixels[index + column]);
            }
        });
    drop(raster);
    let mut pixels = vec![[0.0; 4]; output as usize];
    pixels
        .par_chunks_exact_mut(width as usize)
        .zip(y)
        .for_each(|(row, weights)| {
            for (column, out) in row.iter_mut().enumerate() {
                let sample = mix(&weights, |row| horizontal[row * width as usize + column]);
                *out = if sample[3] <= 0.0 {
                    [0.0; 4]
                } else if sample[3] > 1.0 {
                    [
                        sample[0] / sample[3],
                        sample[1] / sample[3],
                        sample[2] / sample[3],
                        1.0,
                    ]
                } else {
                    sample
                };
            }
        });
    Ok(Raster {
        width,
        height,
        pixels,
    })
}

fn update_mapping(mapping: &mut Mapping, prior: Rect, window: Rect, panel: Rect) -> Result<()> {
    let crop = Rect {
        x: window.x / prior.width,
        y: window.y / prior.height,
        width: window.width / prior.width,
        height: window.height / prior.height,
    };
    let unit = Homography::rect(crop);
    if let Some(lens) = &mut mapping.lens {
        lens.unit_to_corrected = lens.unit_to_corrected.multiply(unit);
    } else if let Some(original) = mapping.artifact_unit_to_source {
        let transform = original.multiply(unit);
        mapping.artifact_unit_to_source = Some(transform);
        mapping.source = transform.bounds(1.0, 1.0)?;
    } else {
        let source = mapping.source;
        mapping.source = Rect {
            x: source.x + crop.x * source.width,
            y: source.y + crop.y * source.height,
            width: crop.width * source.width,
            height: crop.height * source.height,
        };
    }
    mapping.artifact = panel;
    Ok(())
}

pub(crate) fn resize(
    raster: Raster,
    settings: &ExportResize,
    mapping: &mut Mapping,
) -> Result<Raster> {
    let mut window = Rect::image(raster.width, raster.height);
    let original = window;
    let mut scale = if settings.width.is_some() || settings.height.is_some() {
        let horizontal = settings
            .width
            .map_or(f64::INFINITY, |w| f64::from(w) / original.width);
        let vertical = settings
            .height
            .map_or(f64::INFINITY, |h| f64::from(h) / original.height);
        if settings.mode == ResizeMode::Crop {
            horizontal.max(vertical)
        } else {
            horizontal.min(vertical)
        }
    } else {
        1.0
    };
    if settings.mode == ResizeMode::Crop && scale > 1.0 && !settings.allow_upscale {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            "cropping to the requested dimensions requires allow_upscale",
        ));
    }
    if !settings.allow_upscale {
        scale = scale.min(1.0);
    }
    if let Some(edge) = settings.max_long_edge {
        scale = scale.min(f64::from(edge) / original.width.max(original.height));
    }
    if let Some(edge) = settings.max_short_edge {
        scale = scale.min(f64::from(edge) / original.width.min(original.height));
    }
    let target = if settings.mode == ResizeMode::Crop {
        let width = settings.width.expect("validated crop width");
        let height = settings.height.expect("validated crop height");
        window.width = f64::from(width) / scale;
        window.height = f64::from(height) / scale;
        window.x = (original.width - window.width) * 0.5;
        window.y = (original.height - window.height) * 0.5;
        (width, height)
    } else {
        (
            (original.width * scale).round().max(1.0) as u32,
            (original.height * scale).round().max(1.0) as u32,
        )
    };
    pipeline::check_size(target.0, target.1)?;
    let scaled = if target == (raster.width, raster.height) && window == original {
        raster
    } else {
        resample(raster, window, target, settings.filter)?
    };
    if settings.mode == ResizeMode::Pad {
        let width = settings.width.expect("validated pad width");
        let height = settings.height.expect("validated pad height");
        pipeline::check_size(width, height)?;
        let x = (width - scaled.width) / 2;
        let y = (height - scaled.height) / 2;
        resource::check_bytes(
            16 * (u64::from(width) * u64::from(height) + u64::from(target.0) * u64::from(target.1)),
        )?;
        let mut canvas = Raster {
            width,
            height,
            pixels: vec![[0.0; 4]; width as usize * height as usize],
        };
        pipeline::blit(&mut canvas, &scaled, x, y);
        update_mapping(
            mapping,
            original,
            window,
            Rect {
                x: x.into(),
                y: y.into(),
                ..Rect::image(target.0, target.1)
            },
        )?;
        Ok(canvas)
    } else {
        update_mapping(mapping, original, window, Rect::image(target.0, target.1))?;
        Ok(scaled)
    }
}

pub(crate) fn sharpen(raster: &mut Raster, amount: f32) -> Result<()> {
    let size = (raster.width as usize, raster.height as usize);
    resource::check_pixels(raster.width, raster.height, 32)?;
    let original = raster.pixels.clone();
    raster
        .pixels
        .par_chunks_exact_mut(size.0)
        .enumerate()
        .for_each(|(y, row)| {
            for (x, pixel) in row.iter_mut().enumerate() {
                let nearby = [
                    original[y * size.0 + x.saturating_sub(1)],
                    original[y * size.0 + (x + 1).min(size.0 - 1)],
                    original[y.saturating_sub(1) * size.0 + x],
                    original[(y + 1).min(size.1 - 1) * size.0 + x],
                ];
                let alpha: f32 = nearby.iter().map(|neighbor| neighbor[3]).sum();
                if alpha > 0.0 && pixel[3] > 0.0 {
                    for channel in 0..3 {
                        let rgb = nearby.iter().map(|neighbor| neighbor[channel]).sum::<f32>();
                        pixel[channel] += amount * (pixel[channel] - rgb / alpha * pixel[3]);
                    }
                }
            }
        });
    Ok(())
}
