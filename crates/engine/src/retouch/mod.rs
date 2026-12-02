//! Source-grid portrait edits. Each pass reads its immutable input before publishing a patch.
mod blemish;
mod brush;
mod contour;
mod evidence;
mod exposure_repair;
mod hair;
pub(crate) mod harmonize;
mod inpaint;
mod repair;
mod repair_v2;
mod reshape;
mod texture;
mod tone;
mod warp;
mod warp_refine;

use std::collections::HashSet;

use rayon::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Error, ErrorCode, LocalMask, PixelRegion, Point, Project, Rect, Result,
    color::{Pixel, Raster},
    model::{Geometry, Stage},
};

pub use blemish::*;
pub use brush::{Brush, BrushPoint, Stroke};
pub use contour::{
    ContourConflict, ContourEdge, ContourGeometry, ContourMeasurement, ContourProposalRequest,
    ContourProposals, ContourReshape, LegSegment, ReshapeRegion, WidthMeasurement, WidthTarget,
};
pub use evidence::RetouchView;
pub use exposure_repair::ExposureRepair;
pub use hair::*;
pub use harmonize::{
    Harmonization, HarmonizationReference, HarmonizationReport, HarmonizationSource, ReferenceTone,
    SkinDistribution, SkinReferenceReport, SkinToneDistribution,
};
pub use repair::{Donor, DonorSource, RepairStroke};
pub use repair_v2::{DonorMatch, DonorRejection, RepairIssue, RepairIssueKind, RepairQuality};
pub use reshape::{
    AnatomyGeometry, AnatomyMeasurement, ArmGeometry, ArmMeasurement, BodySide, UpperArmReshape,
};
pub use texture::{TextureRefinement, TextureReport, TextureSource};
pub use tone::{Frequency, SkinCorrection, SkinReference};
pub use warp::{LiquifyMode, LiquifyStroke};
pub use warp_refine::{
    WarpConstraints, WarpControlMeasurement, WarpRefinement, WarpRegion, WarpStrokeMeasurement,
};

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "tool", rename_all = "snake_case", deny_unknown_fields)]
pub enum Retouch {
    Clone {
        source: DonorSource,
        strokes: Vec<RepairStroke>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        donor_masks: Option<LocalMask>,
    },
    Heal {
        source: DonorSource,
        strokes: Vec<RepairStroke>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        donor_masks: Option<LocalMask>,
    },
    Inpaint {
        strokes: Vec<Stroke>,
    },
    Dodge {
        ev: f32,
        strokes: Vec<Stroke>,
        luminance: Option<[f32; 2]>,
    },
    Burn {
        ev: f32,
        strokes: Vec<Stroke>,
        luminance: Option<[f32; 2]>,
    },
    Frequency {
        settings: Frequency,
    },
    FrequencyV2 {
        settings: TextureRefinement,
    },
    Skin {
        correction: SkinCorrection,
    },
    Liquify {
        strokes: Vec<LiquifyStroke>,
        max_displacement: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        anatomy: Option<AnatomyGeometry>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        constraints: Option<WarpConstraints>,
    },
}

impl Retouch {
    pub(crate) fn harmonization(&self) -> Option<&Harmonization> {
        match self {
            Self::Skin { correction } => correction.harmonization(),
            _ => None,
        }
    }

    pub(crate) fn texture(&self) -> Option<&TextureRefinement> {
        match self {
            Self::FrequencyV2 { settings }
            | Self::Skin {
                correction: SkinCorrection::RefineTextureV2 { settings },
            } => Some(settings),
            _ => None,
        }
    }

    pub(crate) fn uses_style_strength(&self) -> bool {
        self.harmonization().is_some() || self.texture().is_some()
    }

    fn render_strength(&self, op: &crate::Operation, effective_strength: f64) -> f64 {
        if !op.enabled {
            0.0
        } else if self.uses_style_strength() {
            effective_strength
        } else {
            op.strength
        }
    }

    pub(crate) fn is_liquify(&self) -> bool {
        matches!(self, Self::Liquify { .. })
    }

    pub(crate) fn validate(&self, masks: Option<&LocalMask>) -> Result<()> {
        if let Some(donor_masks) = self.donor_masks() {
            donor_masks.validate()?;
            if matches!(self.donor_source(), Some(DonorSource::Reference { .. })) {
                return Err(invalid(
                    "saved reference images do not have a selection grid",
                ));
            }
        }
        match self {
            Self::Clone { strokes, .. } | Self::Heal { strokes, .. } => {
                validate_strokes(strokes.iter().map(|stroke| &stroke.stroke))?;
                for stroke in strokes {
                    stroke.donor.validate()?;
                    if matches!(stroke.donor, Donor::Auto { .. })
                        && (!matches!(
                            self,
                            Self::Heal {
                                source: DonorSource::Input,
                                ..
                            }
                        ) || masks.is_none())
                    {
                        return Err(invalid(
                            "automatic healing requires an input-stage donor and a verified target mask",
                        ));
                    }
                }
            }
            Self::Inpaint { strokes } => {
                validate_strokes(strokes.iter())?;
                if strokes.iter().any(|stroke| stroke.brush.radius > 8.0) {
                    return Err(invalid(
                        "classical reconstruction supports brushes with a radius of 0.5–8 px",
                    ));
                }
            }
            Self::Dodge {
                ev,
                strokes,
                luminance,
            }
            | Self::Burn {
                ev,
                strokes,
                luminance,
            } => {
                if !(0.0..=4.0).contains(ev)
                    || luminance.is_some_and(|[low, high]| {
                        !low.is_finite()
                            || !high.is_finite()
                            || low < 0.0
                            || low >= high
                            || high > 8.0
                    })
                    || (strokes.is_empty() && masks.is_none())
                {
                    return Err(invalid(
                        "dodge and burn require a mask or strokes, 0–4 EV and an increasing linear luminance range within 0–8",
                    ));
                }
                validate_strokes(strokes.iter())?;
            }
            Self::Frequency { settings } => settings.validate(masks)?,
            Self::FrequencyV2 { settings } => settings.validate(masks)?,
            Self::Skin { correction } => correction.validate(masks)?,
            Self::Liquify {
                strokes,
                max_displacement,
                anatomy,
                constraints,
            } => {
                if !(0.25..=256.0).contains(max_displacement) {
                    return Err(invalid(
                        "maximum liquify displacement must be 0.25–256 source pixels",
                    ));
                }
                validate_strokes(strokes.iter().map(|stroke| &stroke.stroke))?;
                for stroke in strokes {
                    stroke.validate()?;
                }
                if let Some(anatomy) = anatomy {
                    anatomy.validate()?;
                }
                if let Some(constraints) = constraints {
                    constraints.validate()?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn strokes(&self) -> Box<dyn Iterator<Item = &Stroke> + '_> {
        match self {
            Self::Clone { strokes, .. } | Self::Heal { strokes, .. } => {
                Box::new(strokes.iter().map(|stroke| &stroke.stroke))
            }
            Self::Inpaint { strokes }
            | Self::Dodge { strokes, .. }
            | Self::Burn { strokes, .. } => Box::new(strokes.iter()),
            Self::Liquify { strokes, .. } => Box::new(strokes.iter().map(|stroke| &stroke.stroke)),
            Self::Frequency { .. } | Self::FrequencyV2 { .. } | Self::Skin { .. } => {
                Box::new(std::iter::empty())
            }
        }
    }

    pub(crate) fn sensitive(&self) -> bool {
        matches!(
            self,
            Self::Clone { .. } | Self::Heal { .. } | Self::Inpaint { .. } | Self::Liquify { .. }
        )
    }

    pub(crate) fn is_repair(&self) -> bool {
        matches!(
            self,
            Self::Clone { .. } | Self::Heal { .. } | Self::Inpaint { .. }
        )
    }

    pub(crate) fn donor_masks(&self) -> Option<&LocalMask> {
        match self {
            Self::Clone { donor_masks, .. } | Self::Heal { donor_masks, .. } => {
                donor_masks.as_ref()
            }
            _ => None,
        }
    }

    pub(crate) fn donor_source(&self) -> Option<&DonorSource> {
        match self {
            Self::Clone { source, .. } | Self::Heal { source, .. } => Some(source),
            _ => None,
        }
    }
}

fn validate_strokes<'a>(strokes: impl Iterator<Item = &'a Stroke>) -> Result<()> {
    let mut ids = HashSet::new();
    let mut work = 0.0;
    for stroke in strokes {
        if !ids.insert(stroke.id) || ids.len() > 128 {
            return Err(invalid(
                "each operation supports up to 128 uniquely identified strokes",
            ));
        }
        stroke.validate()?;
        if stroke.active() {
            work += stroke.work_estimate();
        }
        if work > 160_000_000.0 {
            return Err(invalid(
                "brush operation exceeds the bounded raster work budget; split it into smaller operations",
            ));
        }
    }
    Ok(())
}

pub(crate) fn native(geometry: Geometry) -> bool {
    geometry.lens.is_none()
        && geometry.source_transform.is_none()
        && (geometry.width, geometry.height) == geometry.source_size
        && geometry.window == Rect::image(geometry.width, geometry.height)
}

pub(crate) fn check_grid(settings: &Retouch, input: &Stage) -> Result<()> {
    if !native(input.geometry) {
        return Err(invalid(
            "retouching requires the native source grid before lens correction, crop or projective geometry",
        ));
    }
    let (width, height) = input.geometry.source_size;
    for stroke in settings.strokes() {
        if stroke
            .path
            .iter()
            .any(|p| !in_frame(p.point, width, height))
        {
            return Err(invalid("brush points must lie inside the oriented source"));
        }
    }
    Ok(())
}

fn in_frame(p: Point, width: u32, height: u32) -> bool {
    (0.0..f64::from(width)).contains(&p.x) && (0.0..f64::from(height)).contains(&p.y)
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::InvalidGraph, message)
}

fn review(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::RetouchNeedsReview, message)
}

fn one() -> f32 {
    1.0
}
fn yes() -> bool {
    true
}

#[derive(Clone, Copy, Debug)]
struct Area {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl From<PixelRegion> for Area {
    fn from(r: PixelRegion) -> Self {
        Self {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        }
    }
}

impl From<Area> for PixelRegion {
    fn from(r: Area) -> Self {
        Self {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        }
    }
}

impl Area {
    fn bounds(points: impl Iterator<Item = Point>, radius: f64, size: (u32, u32)) -> Option<Self> {
        let [mut left, mut top, mut right, mut bottom] = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        for point in points {
            left = left.min(point.x - radius);
            top = top.min(point.y - radius);
            right = right.max(point.x + radius);
            bottom = bottom.max(point.y + radius);
        }
        let x = left.floor().clamp(0.0, f64::from(size.0)) as u32;
        let y = top.floor().clamp(0.0, f64::from(size.1)) as u32;
        let right = right.ceil().clamp(0.0, f64::from(size.0)) as u32;
        let bottom = bottom.ceil().clamp(0.0, f64::from(size.1)) as u32;
        (right > x && bottom > y).then(|| Self {
            x,
            y,
            width: right - x,
            height: bottom - y,
        })
    }

    fn intersection(self, other: Self) -> Option<Self> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        (right > x && bottom > y).then(|| Self {
            x,
            y,
            width: right - x,
            height: bottom - y,
        })
    }

    fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Self {
            x,
            y,
            width: (self.x + self.width).max(other.x + other.width) - x,
            height: (self.y + self.height).max(other.y + other.height) - y,
        }
    }

    fn grow(self, margin: u32, size: (u32, u32)) -> Self {
        let x = self.x.saturating_sub(margin);
        let y = self.y.saturating_sub(margin);
        Self {
            x,
            y,
            width: (self.x + self.width + margin).min(size.0) - x,
            height: (self.y + self.height + margin).min(size.1) - y,
        }
    }

    fn len(self) -> usize {
        self.width as usize * self.height as usize
    }

    fn xy(self, i: usize) -> (u32, u32) {
        (
            self.x + (i % self.width as usize) as u32,
            self.y + (i / self.width as usize) as u32,
        )
    }

    fn point(self, i: usize) -> Point {
        let (x, y) = self.xy(i);
        Point {
            x: f64::from(x) + 0.5,
            y: f64::from(y) + 0.5,
        }
    }

    fn index(self, x: u32, y: u32) -> Option<usize> {
        (x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height)
            .then(|| (y - self.y) as usize * self.width as usize + (x - self.x) as usize)
    }
}

struct Coverage {
    area: Area,
    weights: Vec<f32>,
}

impl Coverage {
    fn at(&self, x: u32, y: u32) -> f32 {
        self.area.index(x, y).map_or(0.0, |i| self.weights[i])
    }
}

fn weights(
    project: &Project,
    masks: Option<&LocalMask>,
    area: Area,
    size: (u32, u32),
) -> Result<Coverage> {
    use crate::selection::{ProtectionMode, load, mask_in};
    crate::resource::check_bytes(
        20 * u64::from(size.0) * u64::from(size.1) + 12 * area.len() as u64,
    )?;
    let mut out = vec![1.0_f32; area.len()];
    if let Some(masks) = masks {
        let image = |id| load(project, &mask_in(&project.db, id)?);
        let copy = |values: &[f32], i| {
            let (x, y) = area.xy(i);
            values[y as usize * size.0 as usize + x as usize]
        };
        {
            let target = image(masks.target)?;
            out.par_iter_mut()
                .enumerate()
                .for_each(|(i, v)| *v = copy(&target, i));
        }
        let mut blocked = vec![0.0_f32; area.len()];
        for &id in &masks.exclusions {
            let exclusion = image(id)?;
            blocked
                .par_iter_mut()
                .enumerate()
                .for_each(|(i, v)| *v = v.max(copy(&exclusion, i)));
        }
        out.par_iter_mut()
            .zip(blocked.par_iter_mut())
            .for_each(|(v, b)| {
                *v = (*v - *b).max(0.0);
                *b = 0.0;
            });
        for protection in &masks.protections {
            let data = image(protection.mask)?;
            blocked.par_iter_mut().enumerate().for_each(|(i, v)| {
                let weight = copy(&data, i);
                let weight = match protection.mode {
                    ProtectionMode::Hard => f32::from(weight >= 0.5),
                    ProtectionMode::Soft => weight * protection.strength,
                };
                *v = v.max(weight);
            });
        }
        out.par_iter_mut()
            .zip(blocked)
            .for_each(|(v, b)| *v *= 1.0 - b);
    }
    Ok(Coverage { area, weights: out })
}

fn pixel(raster: &Raster, x: u32, y: u32) -> Pixel {
    raster.pixels[y as usize * raster.width as usize + x as usize]
}

fn rgb(p: Pixel) -> [f32; 3] {
    if p[3] > 1e-8 {
        [p[0] / p[3], p[1] / p[3], p[2] / p[3]]
    } else {
        [0.0; 3]
    }
}

fn with_rgb(rgb: [f32; 3], alpha: f32) -> Pixel {
    [rgb[0] * alpha, rgb[1] * alpha, rgb[2] * alpha, alpha]
}

fn mix(a: Pixel, b: Pixel, t: f32) -> Pixel {
    if t == 0.0 || a == b {
        return a;
    }
    if t == 1.0 {
        return b;
    }
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

fn smooth(value: f32) -> f32 {
    let t = value.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn usable(p: Point, raster: &Raster) -> bool {
    (0.5..=f64::from(raster.width) - 0.5).contains(&p.x)
        && (0.5..=f64::from(raster.height) - 0.5).contains(&p.y)
}

fn sample(raster: &Raster, p: Point) -> Pixel {
    let x = (p.x - 0.5).clamp(0.0, f64::from(raster.width - 1));
    let y = (p.y - 0.5).clamp(0.0, f64::from(raster.height - 1));
    let x0 = x as u32;
    let y0 = y as u32;
    let x1 = (x0 + 1).min(raster.width - 1);
    let y1 = (y0 + 1).min(raster.height - 1);
    mix(
        mix(
            pixel(raster, x0, y0),
            pixel(raster, x1, y0),
            x.fract() as f32,
        ),
        mix(
            pixel(raster, x0, y1),
            pixel(raster, x1, y1),
            x.fract() as f32,
        ),
        y.fract() as f32,
    )
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct DonorCandidate {
    pub stroke_id: Uuid,
    pub point: Point,
    /// Lower is a better match. This score is a heuristic rather than a probability.
    pub score: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurements: Option<DonorMatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection: Option<DonorRejection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
pub struct WarpDiagnostics {
    pub displaced_pixels: u64,
    pub invalid_samples: u64,
    pub invalid_cells: u64,
    pub min_jacobian: f32,
    pub max_jacobian: f32,
    pub maximum_displacement: f32,
    pub mean_displacement: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anatomy: Option<AnatomyMeasurement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refinement: Option<WarpRefinement>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct RetouchReport {
    pub photo_id: Uuid,
    pub revision_id: Uuid,
    pub operation_id: Uuid,
    pub version: u32,
    pub input_stage: usize,
    pub input_stage_key: String,
    pub enabled: bool,
    pub requested_strength: f64,
    pub support: Option<PixelRegion>,
    pub affected: Option<PixelRegion>,
    pub changed_pixels: u64,
    pub mean_absolute_luminance_delta: f64,
    pub mean_oklab_chroma_delta: f64,
    pub donors: Vec<DonorCandidate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair_quality: Option<RepairQuality>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repair_issues: Vec<RepairIssue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hair_quality: Option<HairQuality>,
    pub warp: Option<WarpDiagnostics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harmonization: Option<HarmonizationReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<TextureReport>,
}

struct Patch {
    area: Area,
    pixels: Vec<Pixel>,
    ink: Vec<f32>,
    field: Option<Vec<[f32; 2]>>,
    repair_issues: Vec<RepairIssue>,
    unresolved_repair: Option<Vec<bool>>,
    reused_donor_strokes: usize,
    harmonization: Option<HarmonizationReport>,
    recovery_input_stage_key: Option<String>,
}

impl Patch {
    fn new(input: &Raster, area: Area) -> Self {
        let pixels = (0..area.len())
            .into_par_iter()
            .map(|i| {
                let (x, y) = area.xy(i);
                pixel(input, x, y)
            })
            .collect();
        Self {
            area,
            pixels,
            ink: vec![0.0; area.len()],
            field: None,
            repair_issues: vec![],
            unresolved_repair: None,
            reused_donor_strokes: 0,
            harmonization: None,
            recovery_input_stage_key: None,
        }
    }

    fn mark(&mut self, index: usize, amount: f32) {
        self.ink[index] += (1.0 - self.ink[index]) * amount;
    }

    fn publish(self, raster: &mut Raster) {
        for (row, pixels) in self
            .pixels
            .chunks_exact(self.area.width as usize)
            .enumerate()
        {
            let start = (row + self.area.y as usize) * raster.width as usize + self.area.x as usize;
            raster.pixels[start..start + pixels.len()].copy_from_slice(pixels);
        }
    }
}

fn checked_input(op: &crate::Operation, input: &Stage) -> Result<()> {
    let crate::Adjustment::Retouch {
        version,
        parameters,
        ..
    } = &op.adjustment
    else {
        return Ok(());
    };
    let anchor = op
        .anchor
        .as_ref()
        .ok_or_else(|| invalid("retouch operation is missing its creation anchor"))?;
    if anchor.transform_id != input.transform_id
        || (*version != 3
            && parameters.sensitive()
            && anchor.input_stage_key.as_ref() != Some(&input.key))
    {
        return Err(Error::new(
            ErrorCode::StaleRetouch,
            format!(
                "retouch operation {} has a different input; inspect the current prefix and resubmit its parameters to re-anchor",
                op.id
            ),
        ));
    }
    check_grid(parameters, input)
}

fn support(
    project: &Project,
    settings: &Retouch,
    masks: Option<&LocalMask>,
    size: (u32, u32),
) -> Result<Option<Area>> {
    let mask_area = masks
        .map(|m| crate::selection::mask_in(&project.db, m.target))
        .transpose()?
        .and_then(|record| record.bounds)
        .map(Area::from);
    if masks.is_some() && mask_area.is_none() {
        return Ok(None);
    }
    let brush_area = settings
        .strokes()
        .filter(|s| s.active())
        .filter_map(|s| s.area(size))
        .reduce(Area::union);
    let area = if settings.strokes().next().is_some() {
        if let (Some(brush), Some(mask)) = (brush_area, mask_area) {
            brush.intersection(mask)
        } else {
            brush_area
        }
    } else {
        match settings {
            Retouch::Clone { .. }
            | Retouch::Heal { .. }
            | Retouch::Inpaint { .. }
            | Retouch::Liquify { .. } => None,
            _ => mask_area,
        }
    };
    Ok(area)
}

pub(crate) fn check_masks(
    db: &rusqlite::Connection,
    photo: &crate::Photo,
    masks: &LocalMask,
    stages: &[Stage],
) -> Result<()> {
    crate::selection::check_local(db, photo, masks, stages)?;
    if masks.use_frozen {
        return Ok(());
    }
    let input = stages.last().expect("a photo has a base stage");
    for id in masks.ids() {
        let record = crate::selection::mask_in(db, id)?;
        if record.anchor.transform_id != input.transform_id
            && (stages[0].transform_id != input.transform_id
                || stages[0].transform_id != record.anchor.transform_id)
        {
            return Err(Error::new(
                ErrorCode::StaleMask,
                format!(
                    "mask {id} belongs to a different nonlinear stage; review it on the edit canvas or explicitly use frozen coverage"
                ),
            ));
        }
        if record.semantic_dependencies.iter().any(|dependency| {
            !stages.iter().any(|stage| {
                stage.key == dependency.stage_key && stage.transform_id == dependency.transform_id
            })
        }) {
            return Err(Error::new(
                ErrorCode::StaleMask,
                format!(
                    "semantic mask {id} requires a refreshed analysis or explicitly frozen coverage"
                ),
            ));
        }
    }
    Ok(())
}

pub(crate) fn check_dependencies(
    project: &Project,
    photo: &crate::Photo,
    op: &crate::Operation,
    stages: &[Stage],
) -> Result<()> {
    let crate::Adjustment::Retouch {
        parameters, masks, ..
    } = &op.adjustment
    else {
        return Ok(());
    };
    let input = stages.last().expect("a photo has a base stage");
    checked_input(op, input)?;
    if let Some(source) = parameters.texture().and_then(|s| s.recovery_source) {
        texture::check_source(project, photo, input, source)?;
    }
    if let Some(masks) = masks {
        check_masks(&project.db, photo, masks, stages)?;
    }
    if let Some(masks) = parameters.donor_masks() {
        match parameters.donor_source() {
            Some(DonorSource::Input) => check_masks(&project.db, photo, masks, stages)?,
            Some(DonorSource::Original) => {
                let revision =
                    crate::project::revision_in(&project.db, photo.id, photo.initial_revision)?;
                let original_stages = crate::model::stages(photo, &revision.graph)?;
                check_masks(&project.db, photo, masks, &original_stages[..1])?;
            }
            Some(DonorSource::Revision {
                photo_id,
                revision_id,
            }) => {
                let donor_photo = project.photo(&photo_id.to_string())?;
                let revision = crate::project::revision_in(&project.db, *photo_id, *revision_id)?;
                let donor_stages = crate::model::stages(&donor_photo, &revision.graph)?;
                check_masks(&project.db, &donor_photo, masks, &donor_stages)?;
            }
            _ => return Err(invalid("donor masks require a photo source")),
        }
    }
    if let Retouch::Skin { correction } = parameters {
        match correction.reference() {
            Some(tone::SkinReference::Region { mask }) => {
                let reference = LocalMask {
                    target: *mask,
                    exclusions: vec![],
                    protections: vec![],
                    use_frozen: false,
                    accept_review: false,
                };
                check_masks(&project.db, photo, &reference, stages)?;
            }
            Some(tone::SkinReference::NamedSample { id }) => {
                project.named_sample(*id)?;
            }
            _ => {}
        }
    }
    if let Some(settings) = parameters.harmonization() {
        for reference in settings.active_references() {
            match &reference.source {
                HarmonizationSource::Region { masks } => {
                    check_masks(&project.db, photo, masks, stages)?;
                }
                HarmonizationSource::NamedSample { id } => {
                    project.named_sample(*id)?;
                }
                _ => {}
            }
        }
    }
    if let Some(DonorSource::Revision { photo_id, .. }) = parameters.donor_source() {
        let source = project.photo(&photo_id.to_string())?;
        project.open_verified_source(&source)?;
    }
    if let Some(DonorSource::Reference { id }) = parameters.donor_source() {
        let reference = project.reference(*id)?;
        project.open_verified_source(&reference.photo)?;
    }
    Ok(())
}

pub(crate) fn validate_refs(
    db: &rusqlite::Connection,
    photo: &crate::Photo,
    parameters: &Retouch,
) -> Result<()> {
    if let Some(source) = parameters.texture().and_then(|s| s.recovery_source) {
        texture::validate_source(db, photo, source)?;
    }
    if let Some(masks) = parameters.donor_masks() {
        let donor_photo = match parameters.donor_source() {
            Some(DonorSource::Revision { photo_id, .. }) => {
                crate::project::photo_in(db, &photo_id.to_string())?
            }
            _ => photo.clone(),
        };
        for id in masks.ids() {
            crate::selection::check_photo(&crate::selection::mask_in(db, id)?, &donor_photo)?;
        }
    }
    if let Retouch::Liquify {
        anatomy: Some(anatomy),
        ..
    } = parameters
    {
        let (subject, expected_analysis) = anatomy.identity();
        let (analysis, _) = crate::vision::subject_in(db, photo.id, subject)?;
        if analysis.id != expected_analysis {
            return Err(invalid(
                "reshape operation refers to a different subject analysis",
            ));
        }
    }
    if let Some(DonorSource::Revision {
        photo_id,
        revision_id,
    }) = parameters.donor_source()
    {
        let donor = crate::project::photo_in(db, &photo_id.to_string())?;
        let revision = crate::project::revision_in(db, *photo_id, *revision_id)?;
        let stage = crate::model::stages(&donor, &revision.graph)?;
        if !native(stage[stage.len() - 1].geometry) {
            return Err(invalid(
                "a donor revision must use its native oriented source grid",
            ));
        }
    }
    if let Some(DonorSource::Reference { id }) = parameters.donor_source() {
        db.query_row(
            "SELECT id FROM reference_images WHERE id=?1",
            [id.to_string()],
            |_| Ok(()),
        )
        .map_err(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => {
                Error::new(ErrorCode::NotFound, format!("reference {id} was not found"))
            }
            other => other.into(),
        })?;
    }
    if let Some(settings) = parameters.harmonization() {
        for reference in settings.active_references() {
            match &reference.source {
                HarmonizationSource::Region { masks } => {
                    for id in masks.ids() {
                        crate::selection::check_photo(&crate::selection::mask_in(db, id)?, photo)?;
                    }
                }
                HarmonizationSource::Semantic { .. } => {
                    return Err(invalid(
                        "semantic skin references belong in a semantic preset",
                    ));
                }
                HarmonizationSource::NamedSample { id } => {
                    crate::sampling::named_sample_in(db, *id)?;
                }
                _ => {}
            }
        }
    }
    if let Retouch::Skin { correction } = parameters {
        match correction.reference() {
            Some(tone::SkinReference::Region { mask }) => {
                crate::selection::check_photo(&crate::selection::mask_in(db, *mask)?, photo)?;
            }
            Some(tone::SkinReference::NamedSample { id }) => {
                db.query_row(
                    "SELECT id FROM color_samples WHERE id=?1",
                    [id.to_string()],
                    |_| Ok(()),
                )
                .map_err(|error| match error {
                    rusqlite::Error::QueryReturnedNoRows => Error::new(
                        ErrorCode::NotFound,
                        format!("named sample {id} was not found"),
                    ),
                    other => other.into(),
                })?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn has_historical_retouch(graph: &crate::Graph, prefix: usize) -> bool {
    graph.operations[..prefix].iter().any(|op| {
        op.enabled
            && graph.operation_strength(op) > 0.0
            && matches!(&op.adjustment, crate::Adjustment::Retouch { parameters, .. }
                if matches!(parameters.donor_source(), Some(DonorSource::Revision { .. }))
                    || parameters.texture().is_some_and(|settings| settings.recovery_source.is_some()))
    })
}

fn donor(
    project: &Project,
    photo: &crate::Photo,
    source: &DonorSource,
    input: &Raster,
) -> Result<Option<Raster>> {
    let base = |photo: &crate::Photo| -> Result<Raster> {
        crate::resource::check_bytes(
            16 * input.pixels.len() as u64
                + 54 * u64::from(photo.source.width) * u64::from(photo.source.height),
        )?;
        let mut original = project.open_verified_source(photo)?;
        project.read_photo_source(photo, &mut original, photo.development(None), |file| {
            Ok(crate::color::decode(file)?.1)
        })
    };
    match source {
        DonorSource::Input => Ok(None),
        DonorSource::Original => Ok(Some(base(photo)?)),
        DonorSource::Reference { id } => Ok(Some(base(&project.reference(*id)?.photo)?)),
        DonorSource::Revision {
            photo_id,
            revision_id,
        } => {
            let photo = project.photo(&photo_id.to_string())?;
            let revision = crate::project::revision_in(&project.db, *photo_id, *revision_id)?;
            let count = revision.graph.operations.len();
            // Avoid unbounded recursive full-sized donor rasters. A flat donor version
            // may contain edits using its own operation input.
            if has_historical_retouch(&revision.graph, count) {
                return Err(review(
                    "a historical donor cannot depend on another historical donor or pinned texture recovery",
                ));
            }
            if revision.graph.operations.iter().any(|op| op.enabled && matches!(
                &op.adjustment, crate::Adjustment::Retouch { parameters, .. }
                if parameters.donor_source().is_some_and(|donor| !matches!(donor, DonorSource::Input))
            )) {
                return Err(review("historical donors cannot themselves depend on an external or original donor; pin a reference asset if needed"));
            }
            crate::resource::check_bytes(
                16 * input.pixels.len() as u64
                    + 64 * u64::from(photo.source.width) * u64::from(photo.source.height),
            )?;
            Ok(Some(
                project
                    .render_prefix_scaled(&photo, revision, count, None)?
                    .0,
            ))
        }
    }
}

fn earlier_repairs(
    project: &Project,
    photo: &crate::Photo,
    op: &crate::Operation,
    size: (u32, u32),
) -> Result<Vec<Area>> {
    let Some(anchor) = &op.anchor else {
        return Ok(vec![]);
    };
    let Some(revision) = anchor.source_revision else {
        return Ok(vec![]);
    };
    let authored = crate::project::revision_in(&project.db, photo.id, revision)?;
    let areas = authored
        .graph
        .operations
        .iter()
        .take(anchor.stage)
        .filter(|op| op.enabled && op.strength > 0.0)
        .filter_map(|op| match &op.adjustment {
            crate::Adjustment::Retouch { parameters, .. } if parameters.is_repair() => {
                Some(parameters.strokes())
            }
            _ => None,
        })
        .flatten()
        .filter(|stroke| stroke.active())
        .filter_map(|stroke| stroke.area(size))
        .collect();
    Ok(areas)
}

fn make_patch(
    project: &Project,
    photo: &crate::Photo,
    input: &Raster,
    op: &crate::Operation,
    effective_strength: f64,
) -> Result<(Option<Patch>, Vec<DonorCandidate>, Option<WarpDiagnostics>)> {
    let crate::Adjustment::Retouch {
        version,
        parameters,
        masks,
        ..
    } = &op.adjustment
    else {
        return Err(invalid(
            "the requested operation is not a retouch operation",
        ));
    };
    let strength = parameters.render_strength(op, effective_strength) as f32;
    if strength == 0.0 {
        return Ok((None, vec![], None));
    }
    let size = (input.width, input.height);
    let Some(area) = support(project, parameters, masks.as_ref(), size)? else {
        return Ok((None, vec![], None));
    };
    let halo = match parameters {
        Retouch::Frequency { settings } => settings.radius * 3,
        Retouch::Skin {
            correction:
                SkinCorrection::Smooth { radius, .. }
                | SkinCorrection::ToneEven { radius, .. }
                | SkinCorrection::TextureRecover { radius, .. },
        } => radius * 3,
        Retouch::Heal { strokes, .. } => strokes
            .iter()
            .filter_map(|stroke| {
                if let Donor::Auto { search_radius } = stroke.donor {
                    Some(search_radius + (stroke.stroke.brush.radius * 2.0) as u32 + 5)
                } else {
                    None
                }
            })
            .max()
            .unwrap_or(0),
        Retouch::Liquify {
            strokes,
            max_displacement,
            ..
        } if *version == 2 => warp_refine::halo(warp::transition_motion(
            strokes,
            strength,
            *max_displacement,
        )),
        Retouch::Liquify {
            max_displacement, ..
        } => max_displacement.ceil() as u32 + warp::transition_width(*max_displacement) + 2,
        _ => 0,
    };
    let extended = area.grow(halo, size);
    let additional = parameters
        .donor_source()
        .map(|src| donor(project, photo, src, input))
        .transpose()?
        .flatten();
    let source = additional.as_ref().unwrap_or(input);
    let readonly = 16 * input.pixels.len() as u64
        + additional
            .as_ref()
            .map_or(0, |r| 16 * r.pixels.len() as u64);
    let mask_memory = if masks.is_some() {
        4 * input.pixels.len() as u64
    } else {
        0
    };
    let scratch_per_pixel = if *version >= 2 { 100 } else { 48 };
    let extended_scratch = if *version == 2 && parameters.is_liquify() {
        12
    } else {
        8
    };
    crate::resource::check_bytes(
        readonly
            + mask_memory
            + scratch_per_pixel * area.len() as u64
            + extended_scratch * extended.len() as u64,
    )?;
    let coverage = weights(project, masks.as_ref(), extended, size)?;
    let mut patch = Patch::new(input, area);
    let mut donors = vec![];
    let mut warp = None;
    match parameters {
        Retouch::FrequencyV2 { settings }
        | Retouch::Skin {
            correction: SkinCorrection::RefineTextureV2 { settings },
        } => {
            let donor =
                texture::recovery_input(project, photo, input, &coverage, &mut patch, settings)?;
            texture::apply(
                input,
                &mut patch,
                &coverage,
                settings,
                strength,
                donor.as_ref(),
            )?;
        }
        Retouch::Clone { strokes, .. } | Retouch::Heal { strokes, .. } => {
            let earlier = if strokes
                .iter()
                .any(|s| s.stroke.active() && matches!(s.donor, Donor::Auto { .. }))
            {
                earlier_repairs(project, photo, op, size)?
            } else {
                vec![]
            };
            let heal = matches!(parameters, Retouch::Heal { .. });
            if *version >= 2 {
                let donor_masks = parameters.donor_masks();
                let donor_size = (source.width, source.height);
                let donor_area =
                    donor_masks.and_then(|_| repair_v2::donor_area(strokes, donor_size, extended));
                let donor_weights = donor_area
                    .zip(donor_masks)
                    .map(|(area, masks)| {
                        crate::resource::check_bytes(
                            readonly
                                + 4 * u64::from(donor_size.0) * u64::from(donor_size.1)
                                + 4 * extended.len() as u64
                                + 12 * area.len() as u64,
                        )?;
                        weights(project, Some(masks), area, donor_size)
                    })
                    .transpose()?;
                donors = repair_v2::apply(
                    input,
                    source,
                    &mut patch,
                    &coverage,
                    donor_weights.as_ref(),
                    strokes,
                    earlier,
                    strength,
                    heal,
                    *version == 3,
                );
            } else {
                donors = repair::apply(
                    input, source, &mut patch, &coverage, strokes, earlier, strength, heal,
                )?;
            }
        }
        Retouch::Inpaint { strokes } => {
            if *version == 3 {
                hair::reconstruct(input, &mut patch, &coverage, strokes, strength);
            } else if *version == 2 {
                repair_v2::reconstruct(input, &mut patch, &coverage, strokes, strength);
            } else {
                inpaint::apply(input, &mut patch, &coverage, strokes, strength)?;
            }
        }
        Retouch::Dodge {
            ev,
            strokes,
            luminance,
        }
        | Retouch::Burn {
            ev,
            strokes,
            luminance,
        } => {
            let sign = if matches!(parameters, Retouch::Burn { .. }) {
                -1.0
            } else {
                1.0
            };
            tone::dodge_burn(
                input,
                &mut patch,
                &coverage,
                strokes,
                *luminance,
                sign * ev,
                strength,
            );
        }
        Retouch::Frequency { settings } => {
            tone::frequency_edit(input, &mut patch, &coverage, settings, strength, false)?
        }
        Retouch::Skin { correction } => {
            tone::skin(input, &mut patch, &coverage, project, correction, strength)?
        }
        Retouch::Liquify {
            strokes,
            max_displacement,
            anatomy,
            constraints,
        } => {
            if constraints.as_ref().is_some_and(|c| {
                c.anchors
                    .iter()
                    .chain(c.lines.iter().flatten())
                    .any(|&p| !in_frame(p, size.0, size.1))
            }) {
                return Err(invalid(
                    "liquify constraints must lie on the native image grid",
                ));
            }
            warp = Some(warp::apply(
                input,
                &mut patch,
                &coverage,
                strokes,
                strength,
                warp::WarpOptions {
                    maximum: *max_displacement,
                    anatomy: anatomy.as_ref(),
                    refined: *version == 2,
                    constraints: constraints.as_ref(),
                },
            )?)
        }
    }
    Ok((Some(patch), donors, warp))
}

pub(crate) fn apply(
    project: &Project,
    photo: &crate::Photo,
    raster: &mut Raster,
    op: &crate::Operation,
    effective_strength: f64,
) -> Result<()> {
    let (patch, _, _) = make_patch(project, photo, raster, op, effective_strength)?;
    if let Some(patch) = patch {
        patch.publish(raster);
    }
    Ok(())
}

pub(crate) fn review_patch(
    project: &Project,
    photo: &crate::Photo,
    input: &Raster,
    op: &crate::Operation,
    effective_strength: f64,
) -> Result<(
    Option<crate::review::ReviewPatch>,
    Vec<DonorCandidate>,
    Option<WarpDiagnostics>,
)> {
    let (patch, donors, warp) = make_patch(project, photo, input, op, effective_strength)?;
    let patch = patch.map(|p| {
        let area = p.area.into();
        crate::review::ReviewPatch {
            area,
            output: Raster {
                width: area.width,
                height: area.height,
                pixels: p.pixels,
            },
            weights: p.ink,
            repair_issues: p.repair_issues,
            alignment: vec![],
        }
    });
    Ok((patch, donors, warp))
}

impl Project {
    pub fn retouch_report(
        &self,
        photo: &str,
        selection: &crate::Selection,
        operation: Uuid,
    ) -> Result<RetouchReport> {
        let photo = self.photo(photo)?;
        let revision = self.revision(&photo.id.to_string(), selection)?;
        let index = revision
            .graph
            .operations
            .iter()
            .position(|op| op.id == operation)
            .ok_or_else(|| {
                Error::new(
                    ErrorCode::NotFound,
                    format!("operation {operation} was not found"),
                )
            })?;
        let op = &revision.graph.operations[index];
        let crate::Adjustment::Retouch {
            version,
            parameters,
            masks,
            ..
        } = &op.adjustment
        else {
            return Err(invalid(
                "the requested operation is not a retouch operation",
            ));
        };
        let stages = crate::model::stages(&photo, &revision.graph)?;
        let harmonization = parameters.harmonization();
        let effective_strength = revision.graph.operation_strength(op);
        let strength = parameters.render_strength(op, effective_strength);
        let size = stages[index].geometry.source_size;
        let texture = parameters
            .texture()
            .map(|settings| {
                let area = support(self, parameters, masks.as_ref(), size)?;
                Ok::<_, Error>(TextureReport::new(settings, strength as f32, area, size))
            })
            .transpose()?;
        let mut report = RetouchReport {
            photo_id: photo.id,
            revision_id: revision.id,
            operation_id: operation,
            version: *version,
            input_stage: index,
            input_stage_key: stages[index].key.clone(),
            enabled: op.enabled,
            requested_strength: op.strength,
            support: None,
            affected: None,
            changed_pixels: 0,
            mean_absolute_luminance_delta: 0.0,
            mean_oklab_chroma_delta: 0.0,
            donors: vec![],
            repair_quality: None,
            hair_quality: None,
            repair_issues: vec![],
            warp: None,
            harmonization: harmonization
                .map(|settings| HarmonizationReport::empty(settings, strength as f32)),
            texture,
        };
        if strength == 0.0 {
            return Ok(report);
        }
        check_dependencies(self, &photo, op, &stages[..=index])?;
        let (input, _) = self.render_prefix_scaled(&photo, revision.clone(), index, None)?;
        let (patch, donors, warp) = make_patch(self, &photo, &input, op, effective_strength)?;
        report.donors = donors;
        report.warp = warp;
        if let Some(patch) = patch {
            if *version >= 2 && parameters.is_repair() {
                report.repair_quality = Some(repair_v2::quality(&input, &patch));
                report.repair_issues = patch.repair_issues.clone();
            }
            if *version == 3 {
                report.hair_quality = Some(hair::quality(&input, &patch));
            }
            report.harmonization = patch.harmonization;
            if let Some(texture) = &mut report.texture {
                texture.recovery_input_stage_key = patch.recovery_input_stage_key;
            }
            report.support = Some(patch.area.into());
            let mut affected = None;
            let mut chroma = 0.0;
            let mut luminance = 0.0;
            for (i, &after) in patch.pixels.iter().enumerate() {
                let (x, y) = patch.area.xy(i);
                let before = pixel(&input, x, y);
                if before == after {
                    continue;
                }
                report.changed_pixels += 1;
                let unit = Area {
                    x,
                    y,
                    width: 1,
                    height: 1,
                };
                affected = Some(affected.map_or(unit, |area: Area| area.union(unit)));
                let [_, a, b] = crate::adjustment::oklab(rgb(before));
                let [_, c, d] = crate::adjustment::oklab(rgb(after));
                chroma += f64::from((a - c).hypot(b - d));
                luminance += f64::from(
                    (crate::adjustment::luminance(rgb(before))
                        - crate::adjustment::luminance(rgb(after)))
                    .abs(),
                );
            }
            report.affected = affected.map(Into::into);
            let count = report.changed_pixels.max(1) as f64;
            report.mean_oklab_chroma_delta = chroma / count;
            report.mean_absolute_luminance_delta = luminance / count;
        }
        Ok(report)
    }
}
