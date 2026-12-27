use std::borrow::Cow;

use rayon::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Error, ErrorCode, Homography, Mapping, Project, Rect, Result,
    color::{Pixel, Raster},
    pipeline,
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

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportUpscale {
    #[schemars(description = "NMKD Superscale 8× with a maximum output edge of 7,680 pixels.")]
    #[serde(rename = "nmkd_superscale_8x", alias = "fast")]
    NmkdSuperscale8x,
    #[schemars(description = "Kandinsky ImageSR 2.0 Full 4B, up to 7,680 pixels.")]
    Quality,
}

impl ExportUpscale {
    pub(crate) fn factor(self, level: Option<u8>) -> u8 {
        match self {
            Self::Quality => level.unwrap_or(4),
            Self::NmkdSuperscale8x => 8,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[schemars(description = "Fractional coordinates in the final image, measured from the top left.")]
#[serde(deny_unknown_fields)]
pub struct UpscaleRegion {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    #[schemars(range(min = 0., max = 1.))]
    pub strength: f32,
    #[schemars(description = "Use an ellipse inscribed in the region bounds.")]
    #[serde(default)]
    pub ellipse: bool,
    #[schemars(description = "Inward fade as a fraction of the shorter region side.")]
    #[serde(default)]
    #[schemars(range(min = 0., max = 0.5))]
    pub feather: f64,
}
impl UpscaleRegion {
    pub(crate) fn valid(&self) -> bool {
        self.x >= 0.
            && self.y >= 0.
            && self.width > 0.
            && self.height > 0.
            && self.x + self.width <= 1.
            && self.y + self.height <= 1.
            && (0.0..=1.0).contains(&self.strength)
            && (0.0..=0.5).contains(&self.feather)
    }
}

const UPSCALE_MAX_EDGE: u32 = 7_680;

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
    project: &Project,
    raster: Cow<'_, Raster>,
    window: Rect,
    target: (u32, u32),
    filter: ExportResample,
) -> Result<Raster> {
    let (width, height) = target;
    let intermediate = u64::from(width) * u64::from(raster.height);
    let output = u64::from(width) * u64::from(height);
    let original = u64::from(raster.width) * u64::from(raster.height);
    let filter_bytes = u64::from(width + height + raster.width + raster.height) * 144;
    let extra = match &raster {
        Cow::Owned(_) => original.max(output),
        Cow::Borrowed(_) => output,
    };
    project.check_render_bytes((intermediate + extra) * 16 + filter_bytes)?;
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
    project.check_render_cancellation()?;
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

pub(crate) struct ResizePlan {
    original: Rect,
    window: Rect,
    pub target: (u32, u32),
    pub inference: Option<crate::upscale::Inference>,
    filter: ExportResample,
    padding: Option<(u32, u32)>,
}

impl ResizePlan {
    pub(crate) fn new(width: u32, height: u32, options: &crate::ExportOptions) -> Result<Self> {
        let defaults = ExportResize::default();
        let upscale = options.upscale;
        let factor = upscale.map(|mode| mode.factor(options.upscale_level));
        let native_scale = f64::from(factor.unwrap_or(1));
        let settings = options.resize.as_ref().unwrap_or(&defaults);
        let mut window = Rect::image(width, height);
        let original = window;
        let allow_upscale = settings.allow_upscale || upscale.is_some();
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
            native_scale
        };
        if settings.mode == ResizeMode::Crop && scale > 1.0 && !allow_upscale {
            return Err(Error::argument(
                "cropping to the requested dimensions requires allow_upscale",
            ));
        }
        if !allow_upscale {
            scale = scale.min(1.0);
        }
        if let Some(edge) = settings.max_long_edge {
            scale = scale.min(f64::from(edge) / original.width.max(original.height));
        }
        if let Some(edge) = settings.max_short_edge {
            scale = scale.min(f64::from(edge) / original.width.min(original.height));
        }
        if upscale.is_some() {
            scale = scale
                .min(native_scale)
                .min(f64::from(UPSCALE_MAX_EDGE) / original.width.max(original.height));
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
        let inference = upscale
            .zip(factor)
            .filter(|&(_, level)| target.0 > width || target.1 > height || level == 1)
            .map(|(mode, factor)| crate::upscale::Inference {
                mode,
                factor,
                creativity: options.upscale_creativity.unwrap_or(4),
            });
        let padding = (settings.mode == ResizeMode::Pad).then(|| {
            (
                settings.width.expect("validated pad width"),
                settings.height.expect("validated pad height"),
            )
        });
        Ok(Self {
            original,
            window,
            target,
            inference,
            filter: settings.filter,
            padding,
        })
    }

    pub(crate) fn ordinary<'a>(
        &self,
        project: &Project,
        raster: Cow<'a, Raster>,
    ) -> Result<Cow<'a, Raster>> {
        if self.target == (raster.width, raster.height) && self.window == self.original {
            return Ok(raster);
        }
        Ok(Cow::Owned(resample(
            project,
            raster,
            self.window,
            self.target,
            self.filter,
        )?))
    }

    fn panel(&self) -> Rect {
        let (width, height) = self.padding.unwrap_or(self.target);
        Rect {
            x: ((width - self.target.0) / 2).into(),
            y: ((height - self.target.1) / 2).into(),
            ..Rect::image(self.target.0, self.target.1)
        }
    }

    pub(crate) fn map(&self, mapping: &mut Mapping) -> Result<()> {
        update_mapping(mapping, self.original, self.window, self.panel())
    }

    pub(crate) fn render<'a>(
        &self,
        project: &Project,
        raster: Cow<'a, Raster>,
        mapping: &mut Mapping,
        blend: Option<crate::upscale::Blend<'_>>,
    ) -> Result<Cow<'a, Raster>> {
        let scaled = match (self.inference, blend) {
            (Some(worker), Some(blend)) if blend.enabled() => {
                Cow::Owned(crate::upscale::run(project, raster, self, worker, blend)?.0)
            }
            _ => self.ordinary(project, raster)?,
        };
        self.map(mapping)?;
        let Some((width, height)) = self.padding else {
            return Ok(scaled);
        };
        pipeline::check_size(width, height)?;
        let scaled_pixels = match &scaled {
            Cow::Owned(scaled) => scaled.pixels.len() as u64,
            Cow::Borrowed(_) => 0,
        };
        project.check_render_bytes(16 * (u64::from(width) * u64::from(height) + scaled_pixels))?;
        let mut canvas = Raster {
            width,
            height,
            pixels: vec![[0.; 4]; width as usize * height as usize],
        };
        let panel = self.panel();
        pipeline::blit(&mut canvas, &scaled, panel.x as u32, panel.y as u32);
        Ok(Cow::Owned(canvas))
    }
}

pub(crate) fn resize<'a>(
    project: &Project,
    raster: Cow<'a, Raster>,
    options: &crate::ExportOptions,
    mapping: &mut Mapping,
) -> Result<Cow<'a, Raster>> {
    ResizePlan::new(raster.width, raster.height, options)?.render(
        project,
        raster,
        mapping,
        Some(crate::upscale::Blend {
            global: options.upscale_strength.unwrap_or(1.),
            regions: &options.upscale_regions,
        }),
    )
}
