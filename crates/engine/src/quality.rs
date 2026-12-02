use schemars::JsonSchema;
use serde::Serialize;
use uuid::Uuid;

use crate::{
    Error, ErrorCode, ExportProfile, Mapping, PixelRegion, Project, Result, Selection,
    adjustment::{luminance, oklab},
    color::{Pixel, Raster},
    export::Gamut,
};

#[derive(Debug, Serialize, JsonSchema)]
pub struct QualityMeasurements {
    pub mapping: Mapping,
    pub pixels: u64,
    pub luminance_histogram: Vec<u64>,
    pub below_black: u64,
    pub above_white: u64,
    pub below_profile_gamut: u64,
    pub above_profile_gamut: u64,
    pub profile_black_clipping: u64,
    pub profile_highlight_clipping: u64,
    pub mean_oklab_chroma: f64,
    pub mean_local_contrast: Option<f64>,
    pub texture_residual_rms: Option<f64>,
    pub flat_luminance_residual_rms: Option<f64>,
    pub flat_chroma_residual_rms: Option<f64>,
    pub flat_pixels: u64,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct QualityChange {
    pub comparable_pixels: u64,
    pub chromatic_pixels: u64,
    pub mean_absolute_hue_change_degrees: Option<f64>,
    pub mean_chroma_change: Option<f64>,
    pub new_local_overshoot_pixels: u64,
    pub max_local_overshoot_increase: f64,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct QualityInspection {
    pub profile: ExportProfile,
    pub after: QualityMeasurements,
    pub before: Option<QualityMeasurements>,
    pub change: Option<QualityChange>,
}

pub(crate) fn opaque([r, g, b, a]: Pixel) -> Option<[f32; 3]> {
    (a >= 0.999).then(|| [r / a, g / a, b / a])
}

fn visible([r, g, b, a]: Pixel) -> Option<[f32; 3]> {
    (a > 0.0).then(|| [r / a, g / a, b / a])
}

fn neighbors(raster: &Raster, i: usize) -> Option<[[f32; 3]; 4]> {
    let width = raster.width as usize;
    let x = i % width;
    if x == 0 || x + 1 == width || i < width || i + width >= raster.pixels.len() {
        return None;
    }
    Some([
        opaque(raster.pixels[i - 1])?,
        opaque(raster.pixels[i + 1])?,
        opaque(raster.pixels[i - width])?,
        opaque(raster.pixels[i + width])?,
    ])
}

fn extrema(values: &[f32]) -> (f32, f32) {
    values
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(min, max), &v| {
            (min.min(v), max.max(v))
        })
}

fn mean(sum: f64, n: u64) -> Option<f64> {
    (n > 0).then(|| sum / n as f64)
}

fn measure(raster: &Raster, mapping: Mapping, gamut: &Gamut) -> QualityMeasurements {
    let mut counts = [0; 7];
    let mut histogram = vec![0; 256];
    let (mut chroma, mut edge, mut detail, mut noise, mut chroma_noise) = (0., 0., 0., 0., 0.);
    let (mut spatial, mut flat) = (0, 0);

    for (i, &pixel) in raster.pixels.iter().enumerate() {
        let Some(rgb) = visible(pixel) else { continue };
        let y = luminance(rgb);
        let linear = gamut.linear_rgb(rgb);
        let [_, a, b] = oklab(rgb);
        chroma += f64::from(a.hypot(b));
        histogram[((y.clamp(0.0, 1.0) * 256.0) as usize).min(255)] += 1;
        counts[0] += 1;
        counts[1] += u64::from(y < 0.0);
        counts[2] += u64::from(y > 1.0);
        counts[3] += u64::from(linear.iter().any(|&v| v < -0.00002));
        counts[4] += u64::from(linear.iter().any(|&v| v > 1.00002));
        counts[5] += u64::from(linear.iter().all(|&v| v <= 0.0));
        counts[6] += u64::from(linear.iter().any(|&v| v >= 1.0));
        if pixel[3] < 0.999 {
            continue;
        }
        let Some(near) = neighbors(raster, i) else {
            continue;
        };
        let light = near.map(luminance);
        let (lo, hi) = extrema(&light);
        let contrast = hi.max(y) - lo.min(y);
        let residual = f64::from(y - light.iter().sum::<f32>() * 0.25);
        spatial += 1;
        edge += f64::from(contrast);
        detail += residual.powi(2);
        if contrast <= 0.035 {
            flat += 1;
            noise += residual.powi(2);
            let mut lab_delta = [a, b];
            for rgb in near {
                let [_, a, b] = oklab(rgb);
                lab_delta[0] -= 0.25 * a;
                lab_delta[1] -= 0.25 * b;
            }
            chroma_noise += f64::from(lab_delta[0]).powi(2) + f64::from(lab_delta[1]).powi(2);
        }
    }

    QualityMeasurements {
        mapping,
        pixels: counts[0],
        luminance_histogram: histogram,
        below_black: counts[1],
        above_white: counts[2],
        below_profile_gamut: counts[3],
        above_profile_gamut: counts[4],
        profile_black_clipping: counts[5],
        profile_highlight_clipping: counts[6],
        mean_oklab_chroma: mean(chroma, counts[0]).unwrap_or(0.0),
        mean_local_contrast: mean(edge, spatial),
        texture_residual_rms: mean(detail, spatial).map(f64::sqrt),
        flat_luminance_residual_rms: mean(noise, flat).map(f64::sqrt),
        flat_chroma_residual_rms: mean(chroma_noise, flat).map(f64::sqrt),
        flat_pixels: flat,
    }
}

pub(crate) fn edge_overshoot_increase(
    before: f32,
    after: f32,
    before_neighbors: [f32; 4],
    after_neighbors: [f32; 4],
) -> f32 {
    let increase = |axis: usize| {
        let start = axis * 2;
        let (al, ah) = extrema(&before_neighbors[start..start + 2]);
        if ah - al < 0.04 {
            return 0.0;
        }
        let (bl, bh) = extrema(&after_neighbors[start..start + 2]);
        (after - bh).max(bl - after).max(0.0) - (before - ah).max(al - before).max(0.0)
    };
    increase(0).max(increase(1)).max(0.0)
}

fn compare(before: &Raster, after: &Raster) -> QualityChange {
    let (mut pixels, mut chromatic, mut overshoots) = (0, 0, 0);
    let (mut hue, mut chroma, mut maximum) = (0., 0., 0.0f64);
    for (i, (&a, &b)) in before.pixels.iter().zip(&after.pixels).enumerate() {
        let (Some(a), Some(b)) = (visible(a), visible(b)) else {
            continue;
        };
        let [_, aa, ab] = oklab(a);
        let [_, ba, bb] = oklab(b);
        let (ac, bc) = (aa.hypot(ab), ba.hypot(bb));
        pixels += 1;
        chroma += f64::from(bc - ac);
        if ac.min(bc) >= 0.008 {
            chromatic += 1;
            let delta = (ab.atan2(aa) - bb.atan2(ba)).to_degrees();
            hue += f64::from(((delta + 180.0).rem_euclid(360.0) - 180.0).abs());
        }
        if before.pixels[i][3].min(after.pixels[i][3]) < 0.999 {
            continue;
        }
        let (Some(a_near), Some(b_near)) = (neighbors(before, i), neighbors(after, i)) else {
            continue;
        };
        let delta = edge_overshoot_increase(
            luminance(a),
            luminance(b),
            a_near.map(luminance),
            b_near.map(luminance),
        );
        if delta > 0.002 {
            overshoots += 1;
            maximum = maximum.max(f64::from(delta));
        }
    }
    QualityChange {
        comparable_pixels: pixels,
        chromatic_pixels: chromatic,
        mean_absolute_hue_change_degrees: mean(hue, chromatic),
        mean_chroma_change: mean(chroma, pixels),
        new_local_overshoot_pixels: overshoots,
        max_local_overshoot_increase: maximum,
    }
}

impl Project {
    pub fn inspect_quality(
        &self,
        photo: &str,
        revision: &Selection,
        before: Option<&Selection>,
        operation: Option<Uuid>,
        roi: PixelRegion,
        profile: ExportProfile,
    ) -> Result<QualityInspection> {
        if before.is_some() && operation.is_some() {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "choose a comparison revision or operation",
            ));
        }
        crate::resource::check_pixels(roi.width, roi.height, 32)?;
        let gamut = Gamut::new(&profile)?;
        let target = self.target(photo, revision)?;
        let (after, mapping) = self.render_target(&target, Some(roi), None)?;
        let measurements = measure(&after, mapping, &gamut);
        let mut result = QualityInspection {
            profile,
            after: measurements,
            before: None,
            change: None,
        };
        if before.is_none() && operation.is_none() {
            return Ok(result);
        }

        let old = if let Some(before) = before {
            self.target(photo, before)?
        } else {
            crate::RenderTarget {
                bypass_operation: operation,
                ..target
            }
        };
        let (before, mapping) = self.render_target(&old, Some(roi), None)?;
        if result.after.mapping.transform_id != mapping.transform_id {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "comparison requires aligned revision grids",
            ));
        }
        result.change = Some(compare(&before, &after));
        result.before = Some(measure(&before, mapping, &gamut));
        Ok(result)
    }
}
