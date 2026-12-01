use rayon::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    LocalMask, PixelRegion, Project, Result,
    adjustment::{from_oklab, luminance, oklab, set_luminance},
    color::{Raster, rec2020_to_srgb_linear},
};

use super::{Area, Coverage, Patch, invalid, one, pixel, rgb, smooth, weights, with_rgb};

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum HarmonizationSource {
    /// Derive a reference from this photo's target skin, for portable cast correction.
    Target,
    /// A verified per-photo region, resolved by semantic preset synchronization.
    Semantic {
        region: crate::SemanticRegion,
    },
    Region {
        masks: LocalMask,
    },
    NamedSample {
        id: Uuid,
    },
    Oklab {
        value: [f32; 3],
    },
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceTone {
    #[default]
    Auto,
    Shadows,
    Midtones,
    Highlights,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HarmonizationReference {
    pub source: HarmonizationSource,
    #[serde(default = "one")]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub weight: f32,
    #[serde(default)]
    pub tone: ReferenceTone,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Harmonization {
    #[schemars(length(min = 1, max = 16))]
    pub references: Vec<HarmonizationReference>,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub hue: f32,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub chroma: f32,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub luminance: f32,
    /// Native pixels before semantic preset scaling.
    #[schemars(range(min = 8, max = 1024))]
    pub scale: u32,
    /// Maximum movement in OKLab a/b at unchanged linear luminance.
    #[schemars(range(min = 0.0, max = 0.12))]
    pub limit: f32,
    /// Inset from a hard edge, in native pixels before semantic preset scaling.
    #[schemars(range(min = 0, max = 128))]
    pub transition: u32,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub shadow_protection: f32,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub highlight_protection: f32,
}

impl Default for Harmonization {
    fn default() -> Self {
        Self {
            references: vec![HarmonizationReference {
                source: HarmonizationSource::Target,
                weight: 1.0,
                tone: ReferenceTone::Auto,
            }],
            hue: 1.0,
            chroma: 0.85,
            luminance: 0.0,
            scale: 96,
            limit: 0.035,
            transition: 18,
            shadow_protection: 1.0,
            highlight_protection: 1.0,
        }
    }
}

impl Harmonization {
    pub(crate) fn active_references(&self) -> impl Iterator<Item = &HarmonizationReference> {
        self.references
            .iter()
            .filter(|reference| reference.weight > 0.0)
    }

    pub(crate) fn reference_masks(&self) -> impl Iterator<Item = &LocalMask> {
        self.active_references()
            .filter_map(|reference| match &reference.source {
                HarmonizationSource::Region { masks } => Some(masks),
                _ => None,
            })
    }

    pub(super) fn validate(&self) -> Result<()> {
        if !(1..=16).contains(&self.references.len())
            || !(8..=1024).contains(&self.scale)
            || self.transition > 128
            || !(0.0..=0.12).contains(&self.limit)
            || [
                self.hue,
                self.chroma,
                self.luminance,
                self.shadow_protection,
                self.highlight_protection,
            ]
            .into_iter()
            .any(|value| !(0.0..=1.0).contains(&value))
            || !self
                .references
                .iter()
                .any(|reference| reference.weight > 0.0)
        {
            return Err(invalid("invalid skin harmonization settings"));
        }
        for reference in &self.references {
            if !(0.0..=1.0).contains(&reference.weight) {
                return Err(invalid("skin reference weight must be between 0 and 1"));
            }
            match &reference.source {
                HarmonizationSource::Region { masks } => masks.validate()?,
                HarmonizationSource::Semantic { region } => {
                    crate::vision::validate_role(&region.role)?;
                    if matches!(
                        region.region,
                        crate::Region::Foreground | crate::Region::Background
                    ) {
                        return Err(invalid(
                            "a semantic skin reference requires a subject region",
                        ));
                    }
                }
                HarmonizationSource::Oklab { value: [l, a, b] }
                    if !(0.16..=1.0).contains(l)
                        || !(-0.4..=0.4).contains(a)
                        || !(-0.4..=0.4).contains(b) =>
                {
                    return Err(invalid(
                        "skin reference is outside the supported OKLab range",
                    ));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct SkinToneDistribution {
    pub count: usize,
    /// OKLab L and exposure-normalized a/L and b/L at three percentiles.
    pub p10: [f32; 3],
    pub median: [f32; 3],
    pub p90: [f32; 3],
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct SkinDistribution {
    pub eligible_samples: usize,
    pub rejected_outliers: usize,
    pub overall: SkinToneDistribution,
    pub shadows: Option<SkinToneDistribution>,
    pub midtones: Option<SkinToneDistribution>,
    pub highlights: Option<SkinToneDistribution>,
}

impl SkinDistribution {
    fn tones(&self) -> [Option<&SkinToneDistribution>; 3] {
        [
            self.shadows.as_ref(),
            self.midtones.as_ref(),
            self.highlights.as_ref(),
        ]
    }

    fn point(sample: [f32; 3], count: usize) -> Self {
        Self {
            eligible_samples: count,
            rejected_outliers: 0,
            overall: SkinToneDistribution {
                count,
                p10: sample,
                median: sample,
                p90: sample,
            },
            shadows: None,
            midtones: None,
            highlights: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct SkinReferenceReport {
    pub source: HarmonizationSource,
    pub tone: ReferenceTone,
    pub weight: f32,
    pub distribution: Option<SkinDistribution>,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct HarmonizationReport {
    pub settings: Harmonization,
    pub effective_operation_strength: f32,
    pub effective_scale: u32,
    pub target: Option<SkinDistribution>,
    pub references: Vec<SkinReferenceReport>,
    /// Signed as a single exposure gain to retain the original lighting gradient.
    pub requested_exposure_ev: f32,
    pub gamut_limited_pixels: u64,
    pub unresolved: Vec<PixelRegion>,
}

impl HarmonizationReport {
    pub(super) fn empty(settings: &Harmonization, strength: f32) -> Self {
        Self {
            settings: settings.clone(),
            effective_operation_strength: strength,
            effective_scale: settings.scale,
            target: None,
            references: vec![],
            requested_exposure_ev: 0.0,
            gamut_limited_pixels: 0,
            unresolved: vec![],
        }
    }
}

fn skin_sample(p: crate::color::Pixel) -> Option<[f32; 3]> {
    if p[3] < 0.95 {
        return None;
    }
    let original = rgb(p);
    skin_color(original, luminance(original), || oklab(original))
}

pub(crate) fn skin_color(
    original: [f32; 3],
    y: f32,
    lab: impl FnOnce() -> [f32; 3],
) -> Option<[f32; 3]> {
    if !(0.006..=0.93).contains(&y)
        || rec2020_to_srgb_linear(original)
            .into_iter()
            .any(|v| v >= 0.985)
    {
        return None;
    }
    let [l, a, b] = lab();
    (l > 0.0).then_some([l, a / l, b / l])
}

fn summary(values: &[[f32; 3]]) -> SkinToneDistribution {
    let axes: [[f32; 3]; 3] = std::array::from_fn(|v| {
        let mut axis: Vec<_> = values.iter().map(|sample| sample[v]).collect();
        axis.sort_unstable_by(f32::total_cmp);
        [
            axis[(axis.len() - 1) / 10],
            axis[(axis.len() - 1) / 2],
            axis[(axis.len() - 1) * 9 / 10],
        ]
    });
    SkinToneDistribution {
        count: values.len(),
        p10: axes.map(|v| v[0]),
        median: axes.map(|v| v[1]),
        p90: axes.map(|v| v[2]),
    }
}

pub(crate) fn distribution(mut values: Vec<[f32; 3]>) -> Option<SkinDistribution> {
    let count = values.len();
    if count < 8 {
        return None;
    }
    values.sort_unstable_by(|a, b| a[0].total_cmp(&b[0]));
    let third = count / 3;
    let mut groups = [
        values[..third].to_vec(),
        values[third..2 * third].to_vec(),
        values[2 * third..].to_vec(),
    ];
    // Measure chromatic outliers within each exposure band.
    for group in &mut groups {
        let stats = summary(group);
        let spread = (stats.p90[1] - stats.p10[1]).hypot(stats.p90[2] - stats.p10[2]);
        let radius = (spread * 0.85).clamp(0.022, 0.065);
        group.retain(|sample| {
            (sample[1] - stats.median[1]).hypot(sample[2] - stats.median[2]) <= radius
        });
    }
    values.clear();
    values.extend(groups.iter().flatten().copied());
    if values.len() < 8 {
        return None;
    }
    let [shadows, midtones, highlights] =
        groups.map(|band| (band.len() >= 6).then(|| summary(&band)));
    Some(SkinDistribution {
        eligible_samples: count,
        rejected_outliers: count - values.len(),
        overall: summary(&values),
        shadows,
        midtones,
        highlights,
    })
}

pub(crate) fn sample_grid(
    input: &Raster,
    region: PixelRegion,
    stride: usize,
    coverage: impl Fn(u32, u32) -> f32,
) -> Vec<[f32; 3]> {
    let mut samples = Vec::new();
    for y in (region.y..region.y + region.height).step_by(stride) {
        for x in (region.x..region.x + region.width).step_by(stride) {
            if coverage(x, y) >= 0.72
                && let Some(sample) = skin_sample(pixel(input, x, y))
            {
                samples.push(sample);
            }
        }
    }
    samples
}

pub(crate) fn swatch_stride(region: PixelRegion) -> usize {
    (region.width.max(region.height) as usize)
        .div_ceil(384)
        .max(1)
}

fn reference_distribution(
    project: &Project,
    input: &Raster,
    target: Option<&SkinDistribution>,
    source: &HarmonizationSource,
) -> Result<(Option<SkinDistribution>, Option<String>)> {
    let (distribution, note) = match source {
        HarmonizationSource::Target => (target.cloned(), None),
        HarmonizationSource::Semantic { .. } => {
            return Err(invalid(
                "resolve semantic skin references with a preset before rendering",
            ));
        }
        HarmonizationSource::Region { masks } => {
            let record = crate::selection::mask_in(&project.db, masks.target)?;
            let Some(bounds) = record.bounds else {
                return Ok((None, Some("reference mask is empty".into())));
            };
            let area = Area::from(bounds);
            let mask = weights(project, Some(masks), area, (input.width, input.height))?;
            let samples = sample_grid(input, bounds, swatch_stride(bounds), |x, y| mask.at(x, y));
            (distribution(samples), None)
        }
        HarmonizationSource::NamedSample { id } => {
            let sample = project.named_sample(*id)?;
            if let Some(profile) = sample.skin_profile {
                (profile.distribution, None)
            } else {
                let stats = sample.statistics;
                let [l, a, b] = if matches!(stats.space, crate::SampleSpace::Oklab) {
                    stats.channels.map(|axis| axis.median)
                } else {
                    stats.average_oklab.map(|v| v as f32)
                };
                let count = stats.opaque_or_translucent_pixels as usize;
                let point = (count >= 8 && (0.16..=1.0).contains(&l))
                    .then(|| SkinDistribution::point([l, a / l, b / l], count));
                (
                    point,
                    Some(
                        "legacy sample has one color anchor; save it again for tonal distributions"
                            .into(),
                    ),
                )
            }
        }
        HarmonizationSource::Oklab { value: [l, a, b] } => {
            (Some(SkinDistribution::point([*l, a / l, b / l], 1)), None)
        }
    };
    let note = note.or_else(|| {
        distribution
            .is_none()
            .then(|| "too few eligible reference pixels".into())
    });
    Ok((distribution, note))
}

fn lerp(a: f32, b: f32, weight: f32) -> f32 {
    a + (b - a) * weight
}

fn blend3(a: [f32; 3], b: [f32; 3], weight: f32) -> [f32; 3] {
    std::array::from_fn(|i| lerp(a[i], b[i], weight))
}

fn weighted_anchor(references: &[SkinReferenceReport], tone: usize) -> Option<[f32; 3]> {
    let mut sum = [0.0; 3];
    let mut total = 0.0;
    for reference in references {
        let Some(profile) = &reference.distribution else {
            continue;
        };
        let anchor = match reference.tone {
            ReferenceTone::Auto => profile.tones()[tone].unwrap_or(&profile.overall),
            ReferenceTone::Shadows if tone == 0 => &profile.overall,
            ReferenceTone::Midtones if tone == 1 => &profile.overall,
            ReferenceTone::Highlights if tone == 2 => &profile.overall,
            _ => continue,
        };
        for (value, sample) in sum.iter_mut().zip(anchor.median) {
            *value += sample * reference.weight;
        }
        total += reference.weight;
    }
    (total > 0.0).then(|| sum.map(|value| value / total))
}

fn target_anchors(profile: &SkinDistribution) -> [[f32; 3]; 3] {
    profile
        .tones()
        .map(|tone| tone.unwrap_or(&profile.overall).median)
}

fn tone_position(l: f32, anchors: [[f32; 3]; 3]) -> (usize, f32) {
    let band = usize::from(l > anchors[1][0]);
    let span = (anchors[band + 1][0] - anchors[band][0]).max(0.025);
    let position = (l - anchors[1][0]) / span + if band == 0 { 1.0 } else { 0.0 };
    (band, smooth(position))
}

struct Grid {
    area: Area,
    columns: u32,
    rows: u32,
    scale: u32,
    cells: Vec<Option<[f32; 3]>>,
}

impl Grid {
    fn measure(input: &Raster, coverage: &Coverage, scale: u32) -> Self {
        let area = coverage.area;
        let columns = area.width.div_ceil(scale);
        let rows = area.height.div_ceil(scale);
        let cells = (0..columns * rows)
            .into_par_iter()
            .map(|index| {
                let x = index % columns * scale;
                let y = index / columns * scale;
                let window = Area {
                    x: area.x + x,
                    y: area.y + y,
                    width: scale.min(area.width - x),
                    height: scale.min(area.height - y),
                };
                let samples =
                    sample_grid(input, window.into(), scale.div_ceil(14) as usize, |x, y| {
                        coverage.at(x, y)
                    });
                (samples.len() >= 8).then(|| summary(&samples).median)
            })
            .collect();
        Self {
            area,
            columns,
            rows,
            scale,
            cells,
        }
    }

    fn at(&self, x: u32, y: u32, l: f32, fallback: [f32; 3]) -> [f32; 3] {
        let u = ((x - self.area.x) as f32 + 0.5) / self.scale as f32 - 0.5;
        let v = ((y - self.area.y) as f32 + 0.5) / self.scale as f32 - 0.5;
        let (x, y) = (
            u.clamp(0.0, (self.columns - 1) as f32),
            v.clamp(0.0, (self.rows - 1) as f32),
        );
        let (x0, y0) = (x as u32, y as u32);
        let (x1, y1) = ((x0 + 1).min(self.columns - 1), (y0 + 1).min(self.rows - 1));
        let (fx, fy) = (smooth(x.fract()), smooth(y.fract()));
        let mut sum = [0.0; 3];
        let mut total = 0.0;
        for (cx, cy, weight) in [
            (x0, y0, (1.0 - fx) * (1.0 - fy)),
            (x1, y0, fx * (1.0 - fy)),
            (x0, y1, (1.0 - fx) * fy),
            (x1, y1, fx * fy),
        ] {
            if let Some(sample) = self.cells[(cy * self.columns + cx) as usize] {
                let weight = weight * (1.0 - 0.8 * smooth((l - sample[0]).abs() / 0.22));
                for (value, sample) in sum.iter_mut().zip(sample) {
                    *value += sample * weight;
                }
                total += weight;
            }
        }
        // Missing cells lean toward the broad, tone-specific estimate, without extrapolating
        // their neighbors' color across a narrow mask, abrupt lighting change or protection.
        let confidence = total.min(1.0);
        let local = if total > 0.0 {
            sum.map(|value| value / total)
        } else {
            fallback
        };
        blend3(fallback, local, confidence * 0.80)
    }

    fn unresolved(&self) -> Vec<PixelRegion> {
        self.cells
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                if entry.is_some() {
                    return None;
                }
                let x = index as u32 % self.columns * self.scale;
                let y = index as u32 / self.columns * self.scale;
                Some(PixelRegion {
                    x: self.area.x + x,
                    y: self.area.y + y,
                    width: self.scale.min(self.area.width - x),
                    height: self.scale.min(self.area.height - y),
                })
            })
            .collect()
    }
}

fn inset(coverage: &Coverage, radius: u32) -> Vec<u16> {
    if radius == 0 {
        return Vec::new();
    }
    let width = coverage.area.width as usize;
    let height = coverage.area.height as usize;
    let far = (radius * 3 + 2) as u16;
    let mut distance: Vec<_> = coverage
        .weights
        .iter()
        .map(|&w| if w == 0.0 { 0 } else { far })
        .collect();
    // Scan from both corners so each pass can use neighbors it already visited.
    for step in [-1, 1] {
        for row in 0..height {
            let y = if step < 0 { row } else { height - 1 - row };
            let ny = y.checked_add_signed(step).filter(|&v| v < height);
            for column in 0..width {
                let x = if step < 0 { column } else { width - 1 - column };
                let i = y * width + x;
                let nx = x.checked_add_signed(step).filter(|&v| v < width);
                let left = nx.map_or(0, |nx| distance[y * width + nx]);
                let above = ny.map_or(0, |ny| distance[ny * width + x]);
                let diagonal = ny.zip(nx).map_or(0, |(ny, nx)| distance[ny * width + nx]);
                let other = ny
                    .zip(x.checked_add_signed(-step).filter(|&v| v < width))
                    .map_or(0, |(ny, nx)| distance[ny * width + nx]);
                distance[i] = distance[i]
                    .min(left.min(above) + 3)
                    .min(diagonal.min(other) + 4);
            }
        }
    }
    distance
}

pub(super) fn gamut_fraction(original: [f32; 3], candidate: [f32; 3]) -> f32 {
    rec2020_to_srgb_linear(original)
        .into_iter()
        .zip(rec2020_to_srgb_linear(candidate))
        .fold(1.0_f32, |fraction, (a, b)| {
            // Reserve enough headroom to stay below the 16-bit sRGB white code
            // after forward conversion and quantization.
            let low = a.min(0.000_002);
            let high = a.max(0.999_95);
            let available = if b > high {
                (high - a) / (b - a)
            } else if b < low {
                (low - a) / (b - a)
            } else {
                1.0
            };
            fraction.min(available)
        })
}

fn correction(
    original: [f32; 3],
    [l, a, b]: [f32; 3],
    local: [f32; 3],
    reference: [f32; 3],
    exposure: f32,
    weight: f32,
    settings: &Harmonization,
) -> ([f32; 3], bool) {
    let local_c = local[1].hypot(local[2]);
    let ref_c = reference[1].hypot(reference[2]);
    let local_h = local[2].atan2(local[1]);
    let ref_h = reference[2].atan2(reference[1]);
    let angle = (ref_h - local_h + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU)
        - std::f32::consts::PI;
    let hue_gate = smooth(local_c.min(ref_c) * l / 0.025);
    let rotation = angle.clamp(-0.65, 0.65) * settings.hue * hue_gate;
    let chroma_offset = (ref_c - local_c).max(-local_c * 0.40) * l * settings.chroma;
    let original_chroma = a.hypot(b);
    let rotated = |step: f32| {
        let (sin, cos) = (rotation * step).sin_cos();
        let new_chroma = (original_chroma + chroma_offset * step).max(original_chroma * 0.60);
        if original_chroma > 1e-6 {
            let gain = new_chroma / original_chroma;
            [(a * cos - b * sin) * gain, (a * sin + b * cos) * gain]
        } else {
            // At a neutral pixel, use the local field's hue to add chroma.
            [new_chroma * local_h.cos(), new_chroma * local_h.sin()]
        }
    };
    let [wanted_a, wanted_b] = rotated(1.0);
    let shift = (wanted_a - a).hypot(wanted_b - b);
    let gate = smooth((shift - 0.0025) / 0.005);
    let factor = (settings.limit / shift.max(1e-9)).min(1.0) * gate * weight;
    let y = luminance(original);
    if factor * shift < 1e-7 && exposure.abs() * weight < 1e-6 {
        return (original, false);
    }
    let mut corrected = original;
    if factor * shift >= 1e-7 {
        let within_limit = |step| {
            let [wanted_a, wanted_b] = rotated(step);
            let candidate = from_oklab([l, wanted_a, wanted_b]);
            let candidate_y = luminance(candidate);
            // Restoring linear luminance scales OKLab by the cube root of the RGB gain.
            let scale = (y / candidate_y).cbrt();
            ((wanted_a * scale - a).hypot(wanted_b * scale - b) <= settings.limit)
                .then(|| set_luminance(candidate, candidate_y, y))
        };
        if let Some(candidate) = within_limit(factor) {
            corrected = candidate;
        } else {
            // Keep the last in-limit result so the soft mask and strength can approach the cap.
            let (mut low, mut high) = (0.0, factor);
            for _ in 0..16 {
                let step = (low + high) * 0.5;
                if let Some(candidate) = within_limit(step) {
                    corrected = candidate;
                    low = step;
                } else {
                    high = step;
                }
            }
        }
    }
    let chroma_fraction = gamut_fraction(original, corrected);
    let corrected = blend3(original, corrected, chroma_fraction);
    if exposure == 0.0 {
        return (corrected, chroma_fraction < 0.9999);
    }
    let exposed = corrected.map(|v| v * (exposure * weight).exp2());
    let exposure_fraction = gamut_fraction(corrected, exposed);
    (
        blend3(corrected, exposed, exposure_fraction),
        chroma_fraction < 0.9999 || exposure_fraction < 0.9999,
    )
}

pub(super) fn apply(
    input: &Raster,
    patch: &mut Patch,
    coverage: &Coverage,
    project: &Project,
    settings: &Harmonization,
    strength: f32,
) -> Result<()> {
    let area = coverage.area;
    let scale = settings.scale.max(area.width.max(area.height).div_ceil(96));
    let region = area.into();
    let target = distribution(sample_grid(input, region, swatch_stride(region), |x, y| {
        coverage.at(x, y)
    }));
    let mut references = Vec::with_capacity(settings.references.len());
    for reference in &settings.references {
        let (distribution, note) = if reference.weight > 0.0 {
            reference_distribution(project, input, target.as_ref(), &reference.source)?
        } else {
            (None, Some("reference weight is zero".into()))
        };
        references.push(SkinReferenceReport {
            source: reference.source.clone(),
            tone: reference.tone,
            weight: reference.weight,
            distribution,
            note,
        });
    }
    let reference_anchors: [_; 3] = std::array::from_fn(|tone| weighted_anchor(&references, tone));
    let mut report = HarmonizationReport {
        effective_scale: scale,
        target,
        references,
        ..HarmonizationReport::empty(settings, strength)
    };
    let Some(profile) = report
        .target
        .as_ref()
        .filter(|_| reference_anchors.iter().any(Option::is_some))
    else {
        report.unresolved.push(area.into());
        patch.harmonization = Some(report);
        return Ok(());
    };
    let anchors = target_anchors(profile);
    let targets: [[f32; 3]; 3] =
        std::array::from_fn(|tone| reference_anchors[tone].unwrap_or(anchors[tone]));
    let exposure = reference_anchors[1].map_or(0.0, |target| {
        (3.0 * (target[0] / anchors[1][0]).log2()).clamp(-0.45, 0.45) * settings.luminance
    });
    report.requested_exposure_ev = exposure;
    let grid = Grid::measure(input, coverage, scale);
    let distance = inset(coverage, settings.transition);
    report.unresolved = grid
        .unresolved()
        .into_iter()
        .filter(|region| {
            (region.y..region.y + region.height)
                .any(|y| (region.x..region.x + region.width).any(|x| coverage.at(x, y) >= 0.5))
        })
        .collect();
    report.gamut_limited_pixels = patch
        .pixels
        .par_iter_mut()
        .zip(&mut patch.ink)
        .enumerate()
        .map(|(i, (p, ink))| {
            if coverage.weights[i] == 0.0 || p[3] <= 0.0 {
                return 0;
            }
            let original = rgb(*p);
            let y = luminance(original);
            let shadow = lerp(1.0, smooth((y - 0.006) / 0.055), settings.shadow_protection);
            let highlight = lerp(
                1.0,
                smooth((0.97 - y) / 0.25),
                settings.highlight_protection,
            );
            let boundary = distance.get(i).map_or(1.0, |&value| {
                smooth((f32::from(value) - 1.5) / (3 * settings.transition) as f32)
            });
            let weight = coverage.weights[i].min(boundary) * shadow * highlight * strength;
            if weight <= 0.0 || y <= 0.0 {
                return 0;
            }
            *ink = weight;
            let (x, y) = area.xy(i);
            let lab = oklab(original);
            let (band, t) = tone_position(lab[0], anchors);
            let broad = blend3(anchors[band], anchors[band + 1], t);
            let local = grid.at(x, y, lab[0], broad);
            // Preserve part of the illumination-dependent spread of the original subject.
            let reference = blend3(targets[band], targets[band + 1], t);
            let reference = blend3(reference, broad, 0.18);
            let (corrected, limited) =
                correction(original, lab, local, reference, exposure, weight, settings);
            if corrected != original {
                *p = with_rgb(corrected, p[3]);
            }
            u64::from(limited)
        })
        .sum();
    patch.harmonization = Some(report);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::srgb_linear_to_rec2020;

    #[test]
    fn transition_can_reach_full_strength_outside_its_inset() {
        let coverage = Coverage {
            area: Area {
                x: 0,
                y: 0,
                width: 12,
                height: 12,
            },
            weights: vec![1.0; 144],
        };
        let distance = inset(&coverage, 1);
        assert_eq!(distance[0], 3);
        assert_eq!(distance[6 * 12 + 6], 5);
    }

    #[test]
    fn closely_spaced_tone_anchors_are_continuous_at_the_midtone() {
        let anchors = [[0.500, 0.0, 0.0], [0.501, 0.0, 0.0], [0.502, 0.0, 0.0]];
        let (left, t1) = tone_position(0.501 - 1e-5, anchors);
        let (right, t2) = tone_position(0.501 + 1e-5, anchors);
        assert_eq!((left, right), (0, 1));
        assert!(t1 > 0.999 && t2 < 0.001);
    }

    #[test]
    fn chroma_shift_approaches_its_limit_smoothly_as_weight_rises() {
        let original = srgb_linear_to_rec2020([0.71, 0.32, 0.22]);
        let [l, a, b] = oklab(original);
        let local = [l, a / l, b / l];
        let reference = [l, 0.01, 0.02];
        let settings = Harmonization::default();
        let shift_at = |weight| {
            let (out, _) = correction(
                original,
                [l, a, b],
                local,
                reference,
                0.0,
                weight,
                &settings,
            );
            assert!((luminance(original) - luminance(out)).abs() < 2e-7);
            let [_, out_a, out_b] = oklab(out);
            (out_a - a).hypot(out_b - b)
        };
        let shifts = [0.989, 0.990, 0.991, 0.992, 1.0].map(shift_at);
        assert!(shifts[0] > 0.034, "{shifts:?}");
        assert!(
            shifts.iter().all(|&shift| shift <= settings.limit + 2e-6),
            "{shifts:?}"
        );
        assert!(
            shifts.windows(2).all(|pair| pair[1] + 2e-6 >= pair[0]),
            "{shifts:?}"
        );
    }

    #[test]
    fn chromatic_harmonization_holds_y_respects_the_shift_limit_and_keeps_gamut_headroom() {
        let original = srgb_linear_to_rec2020([0.71, 0.32, 0.22]);
        let [l, a, b] = oklab(original);
        let local = [l, a / l, b / l];
        let reference = [l, 0.021, 0.19];
        let settings = Harmonization {
            limit: 0.014,
            ..Harmonization::default()
        };
        let (adjusted, _) = correction(original, [l, a, b], local, reference, 0.0, 1.0, &settings);
        assert!((luminance(original) - luminance(adjusted)).abs() < 2e-7);
        let [_, na, nb] = oklab(adjusted);
        let shift = (na - a).hypot(nb - b);
        assert!((0.005..=0.014_002).contains(&shift), "{shift}");

        let bright = srgb_linear_to_rec2020([0.99, 0.62, 0.44]);
        let brighter = bright.map(|v| v * 1.10);
        let fraction = gamut_fraction(bright, brighter);
        let mapped = rec2020_to_srgb_linear(blend3(bright, brighter, fraction));
        assert!(fraction < 1.0 && mapped[0] < 0.999_96);
    }
}
