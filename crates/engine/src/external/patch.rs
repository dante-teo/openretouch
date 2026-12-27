mod sheets;
mod sources;
pub use sheets::{PatchReview, PatchSheet};
pub use sources::*;

use rayon::prelude::*;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Adjustment, Error, ErrorCode, LocalMask, Operation, Photo, PixelRegion, Project, Rect, Result,
    color::{Pixel, Raster},
    model::{Stage, stages},
    pipeline,
    project::revision_in,
    resource, selection,
};

use super::{
    AlignmentRegion, ExternalComparison, ExternalPreparation, PatchMeasurements, PatchSeam,
    alignment, composite, invalid, store, transform,
};

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalPatch {
    pub preparation: Uuid,
    pub candidate: Uuid,
    pub placement: Option<PixelRegion>,
    pub masks: Option<LocalMask>,
    pub blend: PatchBlend,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PatchBlend {
    #[schemars(range(min = 0.0, max = 1.0))]
    pub opacity: f32,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub luminance_match: f32,
    #[schemars(range(min = 0.0, max = 512.0))]
    pub feather_pixels: f32,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub color_match: f32,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub contrast_match: f32,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub preserve_detail: f32,
    #[schemars(range(max = 120))]
    pub gradient_iterations: u8,
    pub offset: (i32, i32),
    pub acknowledge_changed_geometry: bool,
    pub restoration: Option<PatchRestoration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alignment: Option<super::PatchTransform>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compositing: Option<super::PatchComposite>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sources: Option<PatchSources>,
}

impl Default for PatchBlend {
    fn default() -> Self {
        Self {
            opacity: 1.0,
            luminance_match: 0.0,
            feather_pixels: 0.0,
            color_match: 0.0,
            contrast_match: 0.0,
            preserve_detail: 0.0,
            gradient_iterations: 0,
            offset: (0, 0),
            acknowledge_changed_geometry: false,
            restoration: None,
            alignment: None,
            compositing: None,
            sources: None,
        }
    }
}

impl PatchBlend {
    pub(crate) fn validate_luminance_match(&self) -> Result<()> {
        if !(0.0..=1.0).contains(&self.luminance_match) {
            return Err(invalid(
                "patch luminance_match must be between zero and one",
            ));
        }
        Ok(())
    }

    pub(super) fn validate(&self) -> Result<()> {
        if !(0.0..=1.0).contains(&self.opacity) {
            return Err(invalid("patch opacity must be between zero and one"));
        }
        if !self.luminance_match.is_finite() {
            return Err(invalid("patch luminance_match must be finite"));
        }
        if let Some(alignment) = self.alignment {
            alignment.validate()?;
        }
        if let Some(compositing) = &self.compositing {
            compositing.validate()?;
        }
        if let Some(sources) = &self.sources {
            sources.validate()?;
        }
        let fraction = |v| (0.0..=1.0).contains(&v);
        let feather = |v| (0.0..=512.0).contains(&v);
        if !feather(self.feather_pixels)
            || self.gradient_iterations > 120
            || ![self.color_match, self.contrast_match, self.preserve_detail]
                .into_iter()
                .all(fraction)
        {
            return Err(invalid(
                "invalid patch feather, color, contrast or detail strength",
            ));
        }
        if let Some(restoration) = &self.restoration {
            restoration.masks.validate()?;
            if !fraction(restoration.strength) || !feather(restoration.feather_pixels) {
                return Err(invalid("invalid restoration strength or feather"));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PatchRestoration {
    pub masks: LocalMask,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub strength: f32,
    #[serde(default)]
    #[schemars(range(min = 0.0, max = 512.0))]
    pub feather_pixels: f32,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PatchApplication {
    pub preparation: Uuid,
    pub candidate: Uuid,
    pub placement: Option<PixelRegion>,
    pub expected_revision: Uuid,
    pub index: Option<usize>,
    pub replace: Option<Uuid>,
    #[serde(default)]
    pub allow_stale: bool,
    pub masks: Option<LocalMask>,
    #[serde(default)]
    pub blend: PatchBlend,
    #[serde(default = "full")]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub strength: f64,
}

fn full() -> f64 {
    1.0
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PatchDependency {
    Valid,
    Stale,
    NeedsReview,
    SafelyRemappable,
    Realigned,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalView {
    #[default]
    Native,
    Context,
    Masks,
    Difference,
    Diagnostics,
}

impl ExternalPatch {
    pub(crate) fn validate(&self) -> Result<()> {
        if let Some(masks) = &self.masks {
            masks.validate()?;
        }
        self.blend.validate()
    }

    pub(crate) fn restorations(&self) -> impl Iterator<Item = &PatchRestoration> {
        self.blend.restoration.iter().chain(
            self.blend
                .compositing
                .iter()
                .filter_map(|p| p.detail_restore.as_ref()),
        )
    }

    fn source_masks(&self) -> impl Iterator<Item = &LocalMask> {
        self.blend
            .sources
            .iter()
            .flat_map(|s| &s.regions)
            .filter_map(|r| match &r.area {
                SourceArea::Mask { masks } => Some(masks),
                _ => None,
            })
    }

    pub(crate) fn local_masks(&self) -> impl Iterator<Item = &LocalMask> {
        self.masks
            .iter()
            .chain(self.restorations().map(|r| &r.masks))
            .chain(self.source_masks())
    }

    pub(super) fn check_masks(
        &self,
        db: &Connection,
        photo: &Photo,
        prefix: &[Stage],
    ) -> Result<()> {
        self.local_masks()
            .try_for_each(|m| selection::check_local(db, photo, m, prefix))
    }

    pub(crate) fn validate_refs(
        &self,
        db: &Connection,
        photo: &Photo,
    ) -> Result<ExternalPreparation> {
        let job = store::preparation_in(db, self.preparation)?;
        if job.manifest.photo_id != photo.id {
            return Err(invalid(
                "external patch belongs to a different source photo",
            ));
        }
        store::candidate(&job, self.candidate)?;
        self.check_sources(&job)?;
        for masks in self.local_masks() {
            for id in masks.ids() {
                selection::check_photo(&selection::mask_in(db, id)?, photo)?;
            }
        }
        Ok(job)
    }
}

pub(super) fn integer_grid_origin(stage: &Stage) -> Option<(i64, i64)> {
    let grid = stage.geometry;
    let window = grid.window;
    (grid.source_transform.is_none()
        && grid.lens.is_none()
        && window.width == f64::from(grid.width)
        && window.height == f64::from(grid.height)
        && window.x.fract() == 0.0
        && window.y.fract() == 0.0)
        .then_some((window.x as i64, window.y as i64))
}

fn crop_shift(job: &ExternalPreparation, stage: &Stage) -> Option<(i64, i64)> {
    if job.deformation_key() != stage.deformation_key.as_deref() {
        return None;
    }
    let (from_x, from_y) = job.manifest.integer_grid_origin?;
    let (to_x, to_y) = integer_grid_origin(stage)?;
    Some((from_x - to_x, from_y - to_y))
}

fn positioned(
    crop: PixelRegion,
    patch: &ExternalPatch,
    stage: &Stage,
    shift: (i64, i64),
) -> Option<PixelRegion> {
    let x = i64::from(crop.x) + shift.0 + i64::from(patch.blend.offset.0);
    let y = i64::from(crop.y) + shift.1 + i64::from(patch.blend.offset.1);
    (x >= 0
        && y >= 0
        && x + i64::from(crop.width) <= i64::from(stage.geometry.width)
        && y + i64::from(crop.height) <= i64::from(stage.geometry.height))
    .then_some(PixelRegion {
        x: x as u32,
        y: y as u32,
        ..crop
    })
}

fn dependency(
    job: &ExternalPreparation,
    placement: PixelRegion,
    patch: &ExternalPatch,
    stage: &Stage,
) -> PatchDependency {
    let placement = patch.placement.unwrap_or(placement);
    if job.transform_id() != stage.transform_id
        || job.deformation_key() != stage.deformation_key.as_deref()
    {
        if crop_shift(job, stage)
            .and_then(|shift| positioned(placement, patch, stage, shift))
            .is_some()
        {
            PatchDependency::SafelyRemappable
        } else if patch.blend.acknowledge_changed_geometry {
            PatchDependency::Realigned
        } else {
            PatchDependency::NeedsReview
        }
    } else if job.stage_key() != stage.key {
        PatchDependency::Stale
    } else {
        PatchDependency::Valid
    }
}

pub(super) fn check_placement(
    prepared: &ExternalPreparation,
    placement: PixelRegion,
    patch: &ExternalPatch,
    stage: &Stage,
) -> Result<PixelRegion> {
    let placement = patch.placement.unwrap_or(placement);
    if !Rect::from(placement).fits(Rect::from(prepared.manifest.crop)) {
        return Err(invalid("patch placement must fit the prepared crop"));
    }
    let shift = match dependency(prepared, placement, patch, stage) {
        PatchDependency::SafelyRemappable => crop_shift(prepared, stage).unwrap(),
        PatchDependency::NeedsReview => {
            return Err(Error::new(
                ErrorCode::RetouchNeedsReview,
                "patch geometry changed; review placement or restore the original stage",
            ));
        }
        _ => (0, 0),
    };
    positioned(placement, patch, stage, shift)
        .ok_or_else(|| invalid("patch placement exceeds the operation input grid"))
}

pub(crate) fn validate_placement(
    db: &Connection,
    photo: &Photo,
    revision: &crate::Revision,
    id: Uuid,
) -> Result<()> {
    let Some((index, op)) = revision
        .graph
        .operations
        .iter()
        .enumerate()
        .find(|(_, op)| op.id == id)
    else {
        return Ok(());
    };
    if op.enabled
        && op.strength > 0.0
        && let Adjustment::ExternalPatch { parameters, .. } = &op.adjustment
    {
        let prepared = store::preparation_in(db, parameters.preparation)?;
        let candidate = store::candidate(&prepared, parameters.candidate)?;
        let prefix = stages(photo, &revision.graph)?;
        check_placement(&prepared, candidate.placement, parameters, &prefix[index])?;
    }
    Ok(())
}

pub(crate) fn check_dependencies(
    project: &Project,
    photo: &Photo,
    op: &Operation,
    prefix: &[Stage],
) -> Result<()> {
    let Adjustment::ExternalPatch {
        parameters: patch, ..
    } = &op.adjustment
    else {
        return Ok(());
    };
    let prepared = patch.validate_refs(&project.db, photo)?;
    let candidate = store::candidate(&prepared, patch.candidate)?;
    check_placement(
        &prepared,
        candidate.placement,
        patch,
        prefix.last().unwrap(),
    )?;
    patch.check_masks(&project.db, photo, prefix)?;
    patch.verify_inputs(project, &prepared, false)
}

pub(super) fn mask_weights(
    project: &Project,
    full: &Raster,
    stage: &Stage,
    mask: Option<&LocalMask>,
) -> Result<Vec<f32>> {
    if let Some(mask) = mask {
        selection::sample_local(project, full, stage.geometry, mask)
    } else {
        resource::check_pixels(full.width, full.height, 20)?;
        Ok(vec![1.0; full.pixels.len()])
    }
}

fn mask_weights_region(
    project: &Project,
    full: &Raster,
    stage: &Stage,
    mask: Option<&LocalMask>,
    area: PixelRegion,
) -> Result<Vec<f32>> {
    project.with_retained_raster(full, || {
        if let Some(mask) = mask {
            selection::sample_local_region(project, stage.geometry, mask, area)
        } else {
            project.check_render_pixels(area.width, area.height, 4)?;
            Ok(vec![1.0; area.width as usize * area.height as usize])
        }
    })
}

pub(super) fn single_mask(
    project: &Project,
    full: &Raster,
    stage: &Stage,
    target: Uuid,
) -> Result<Vec<f32>> {
    mask_weights(
        project,
        full,
        stage,
        Some(&LocalMask {
            target,
            exclusions: vec![],
            protections: vec![],
            use_frozen: true,
            accept_review: true,
        }),
    )
}

pub(super) fn portion(values: &[f32], width: u32, crop: PixelRegion) -> Vec<f32> {
    (crop.y..crop.y + crop.height)
        .flat_map(|y| {
            let start = (y * width + crop.x) as usize;
            values[start..start + crop.width as usize].iter().copied()
        })
        .collect()
}

fn feather(weights: &mut [f32], width: usize, radius: f32) {
    if radius == 0.0 {
        return;
    }
    let height = weights.len() / width;
    let mut distance: Vec<_> = weights
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            if v == 0.0 {
                0.0
            } else {
                let (x, y) = (i % width, i / width);
                (x + 1).min(y + 1).min(width - x).min(height - y) as f32
            }
        })
        .collect();
    for y in 0..height {
        for x in 0..width {
            let i = y * width + x;
            if x > 0 {
                distance[i] = distance[i].min(distance[i - 1] + 1.0);
            }
            if y > 0 {
                distance[i] = distance[i].min(distance[i - width] + 1.0);
            }
        }
    }
    for y in (0..height).rev() {
        for x in (0..width).rev() {
            let i = y * width + x;
            if x + 1 < width {
                distance[i] = distance[i].min(distance[i + 1] + 1.0);
            }
            if y + 1 < height {
                distance[i] = distance[i].min(distance[i + width] + 1.0);
            }
        }
    }
    weights
        .iter_mut()
        .zip(distance)
        .for_each(|(weight, distance)| {
            let t = (distance / (radius + 1.0)).min(1.0);
            *weight *= t * t * (3.0 - 2.0 * t);
        });
}

pub(super) fn candidate_content(
    project: &Project,
    prepared: &ExternalPreparation,
    candidate: &super::ExternalCandidate,
) -> Result<Raster> {
    let raster = store::pixels(project, prepared.id, &candidate.asset)?;
    let whole = PixelRegion {
        x: 0,
        y: 0,
        width: raster.width,
        height: raster.height,
    };
    Ok(if candidate.content == whole {
        raster
    } else {
        if !Rect::from(candidate.content).fits(Rect::from(whole)) {
            return Err(Error::new(
                ErrorCode::InvalidProject,
                "candidate content does not fit the imported raster",
            ));
        }
        pipeline::region(&raster, candidate.content)
    })
}

pub(super) fn luminance(pixel: Pixel) -> f32 {
    0.2627 * pixel[0] + 0.6780 * pixel[1] + 0.0593 * pixel[2]
}

fn matching(
    source: &Raster,
    generated: &Raster,
    weights: &[f32],
    blend: &PatchBlend,
) -> ([f32; 3], f32) {
    let mut n = 0.0;
    let (mut source_mean, mut patch_mean) = ([0.0_f64; 3], [0.0_f64; 3]);
    let (mut sums, mut squares) = ([0.0; 2], [0.0; 2]);
    for ((&before, &after), &weight) in source.pixels.iter().zip(&generated.pixels).zip(weights) {
        if weight == 0.0 || before[3] < 0.99 || after[3] < 0.99 {
            continue;
        }
        let w = f64::from(weight);
        n += w;
        for c in 0..3 {
            source_mean[c] += w * f64::from(before[c]);
            patch_mean[c] += w * f64::from(after[c]);
        }
        for (i, luma) in [luminance(before), luminance(after)]
            .into_iter()
            .enumerate()
        {
            let luma = f64::from(luma);
            sums[i] += w * luma;
            squares[i] += w * luma * luma;
        }
    }
    if n < 1.0 {
        return ([0.0; 3], 1.0);
    }
    let sd = |i: usize| (squares[i] / n - (sums[i] / n).powi(2)).max(1e-8).sqrt();
    let scale = 1.0 + ((sd(0) / sd(1)).clamp(0.5, 2.0) as f32 - 1.0) * blend.contrast_match;
    let luma_bias =
        ((sums[0] - sums[1]) / n) * f64::from(blend.luminance_match * (1.0 - blend.color_match));
    let bias = std::array::from_fn(|c| {
        (source_mean[c] / n * f64::from(blend.color_match)
            + patch_mean[c] / n * f64::from(1.0 - blend.color_match - scale)
            + luma_bias) as f32
    });
    (bias, scale)
}

pub(super) fn low_pass(raster: &Raster, i: usize, c: usize) -> f32 {
    let stride = raster.width as usize;
    let x = i % stride;
    let y = i / stride;
    let left = if x > 0 { i - 1 } else { i };
    let right = if x + 1 < stride { i + 1 } else { i };
    let above = if y > 0 { i - stride } else { i };
    let below = if y + 1 < raster.height as usize {
        i + stride
    } else {
        i
    };
    (4.0 * raster.pixels[i][c]
        + raster.pixels[left][c]
        + raster.pixels[right][c]
        + raster.pixels[above][c]
        + raster.pixels[below][c])
        * 0.125
}

fn gradient_match(
    source: &Raster,
    generated: &mut Raster,
    weights: &[f32],
    iterations: u8,
) -> Result<()> {
    if iterations == 0 {
        return Ok(());
    }
    let count = weights.len() as u64;
    if count * u64::from(iterations) > 120_000_000 {
        return Err(invalid(
            "gradient blending exceeds its iteration-pixel budget",
        ));
    }
    let w = source.width as usize;
    let h = source.height as usize;
    let eligible: Vec<_> = weights
        .iter()
        .enumerate()
        .map(|(i, &weight)| {
            weight > 0.0
                && source.pixels[i][3] == 1.0
                && generated.pixels[i][3] == 1.0
                && i % w > 0
                && i % w + 1 < w
                && i / w > 0
                && i / w + 1 < h
        })
        .collect();
    let mut solution = source.pixels.clone();
    let mut next = solution.clone();
    let screen = 0.35;
    for _ in 0..iterations {
        next.par_iter_mut().enumerate().for_each(|(i, out)| {
            if !eligible[i] {
                return;
            }
            let neighbors = [i - 1, i + 1, i - w, i + w];
            for (c, channel) in out[..3].iter_mut().enumerate() {
                let model = generated.pixels[i][c];
                let guidance: f32 = neighbors
                    .iter()
                    .map(|&j| {
                        let gradient = if generated.pixels[j][3] == 1.0 {
                            model - generated.pixels[j][c]
                        } else {
                            source.pixels[i][c] - source.pixels[j][c]
                        };
                        solution[j][c] + gradient
                    })
                    .sum();
                *channel = (screen * model + guidance) / (4.0 + screen);
            }
        });
        std::mem::swap(&mut solution, &mut next);
    }
    for (i, &editable) in eligible.iter().enumerate() {
        if editable {
            generated.pixels[i] = solution[i];
        }
    }
    Ok(())
}

type Restoration<'a> = (&'a Raster, &'a [f32], f32);

fn composite_weights(
    coverage: f32,
    alpha: f32,
    restore: Option<Restoration<'_>>,
    index: usize,
) -> (f32, f32) {
    let restored = restore.map_or(0.0, |(_, mask, strength)| coverage * mask[index] * strength);
    ((coverage - restored) * alpha, restored)
}

fn compose(
    source: &Raster,
    generated: &Raster,
    weights: &[f32],
    blend: &PatchBlend,
    restore: Option<Restoration<'_>>,
    strength: f32,
) -> Raster {
    let (bias, scale) = matching(source, generated, weights, blend);
    let pixels = source
        .pixels
        .par_iter()
        .enumerate()
        .map(|(i, &base)| {
            let generated_pixel = generated.pixels[i];
            let coverage = weights[i] * strength;
            if coverage == 0.0 {
                return base;
            }
            let alpha = generated_pixel[3].clamp(0.0, 1.0);
            let (external_weight, restore_weight) = composite_weights(coverage, alpha, restore, i);
            let pinned = restore.map_or([0.0; 4], |(raster, _, _)| raster.pixels[i]);
            if restore_weight == 1.0 {
                return pinned;
            }
            if external_weight == 0.0 && restore_weight == 0.0 {
                return base;
            }
            let remaining = 1.0 - external_weight - restore_weight;
            let mut out = [0.0; 4];
            for c in 0..3 {
                let external = if external_weight > 0.0 {
                    let mut channel = generated_pixel[c] / alpha * scale + bias[c];
                    if blend.preserve_detail > 0.0 && base[3] > 0.0 {
                        let candidate_detail =
                            (generated_pixel[c] - low_pass(generated, i, c)) / alpha;
                        let source_detail = (base[c] - low_pass(source, i, c)) / base[3];
                        channel +=
                            (source_detail - candidate_detail * scale) * blend.preserve_detail;
                    }
                    channel * external_weight
                } else {
                    0.0
                };
                out[c] = base[c] * remaining + external + pinned[c] * restore_weight;
            }
            out[3] = if base[3] == 1.0 && (restore_weight == 0.0 || pinned[3] == 1.0) {
                1.0
            } else {
                (base[3] * remaining + external_weight + pinned[3] * restore_weight).clamp(0.0, 1.0)
            };
            out
        })
        .collect();
    Raster {
        width: source.width,
        height: source.height,
        pixels,
    }
}

fn restoration_pixels(
    project: &Project,
    prepared: &ExternalPreparation,
    stage: &Stage,
    patch: &ExternalPatch,
    candidate_placement: PixelRegion,
    area: PixelRegion,
    mask: &mut [f32],
) -> Result<Raster> {
    let saved = store::pixels(project, prepared.id, &prepared.pinned_input)?;
    let crop = prepared.manifest.crop;
    let shift = if dependency(prepared, candidate_placement, patch, stage)
        == PatchDependency::SafelyRemappable
    {
        crop_shift(prepared, stage).unwrap()
    } else {
        (0, 0)
    };
    let x = i64::from(area.x) - shift.0 - i64::from(crop.x);
    let y = i64::from(area.y) - shift.1 - i64::from(crop.y);
    let mut out = pipeline::canvas(area.width, area.height)?;
    for row in 0..area.height {
        for col in 0..area.width {
            let (u, v) = (x + i64::from(col), y + i64::from(row));
            let index = (row * area.width + col) as usize;
            out.pixels[index] = if (0..i64::from(saved.width)).contains(&u)
                && (0..i64::from(saved.height)).contains(&v)
            {
                saved.pixels[v as usize * saved.width as usize + u as usize]
            } else {
                mask[index] = 0.0;
                [0.0; 4]
            };
        }
    }
    Ok(out)
}

fn prepare_restoration(
    project: &Project,
    source: (&Raster, &Stage),
    prepared: &ExternalPreparation,
    patch: &ExternalPatch,
    (placement, area): (PixelRegion, PixelRegion),
    rule: &PatchRestoration,
) -> Result<(Raster, Vec<f32>, f32)> {
    let (raster, stage) = source;
    let mut mask = mask_weights_region(project, raster, stage, Some(&rule.masks), area)?;
    feather(&mut mask, area.width as usize, rule.feather_pixels);
    let pinned = restoration_pixels(project, prepared, stage, patch, placement, area, &mut mask)?;
    Ok((pinned, mask, rule.strength))
}

#[derive(Clone, Copy)]
enum RenderPatchMode {
    Apply,
    Evidence,
    Masks,
    Sheet,
    Review,
}

struct PatchRender {
    sources: Option<SourceReport>,
    selected: Vec<f32>,
    detail: Vec<f32>,
    restored: Vec<f32>,
    image: Raster,
    area: PixelRegion,
    weights: Vec<f32>,
    alignment: Vec<AlignmentRegion>,
}

impl PatchRender {
    fn primary_weight(&self, i: usize) -> f32 {
        let selected = self.selected.get(i).copied().unwrap_or_default();
        let restored = self.restored.get(i).copied().unwrap_or_default();
        (self.weights[i] - restored - selected).max(0.)
    }

    fn restoration_weight(&self, i: usize) -> f32 {
        self.restored[i] + self.detail.get(i).copied().unwrap_or_default() * self.primary_weight(i)
    }
}

fn render_patch(
    project: &Project,
    raster: &Raster,
    stage: &Stage,
    prepared: &ExternalPreparation,
    patch: &ExternalPatch,
    strength: f32,
    mode: RenderPatchMode,
) -> Result<PatchRender> {
    let candidate = store::candidate(prepared, patch.candidate)?;
    let area = check_placement(prepared, candidate.placement, patch, stage)?;
    let patch_pixels = u64::from(area.width) * u64::from(area.height);
    let imported_pixels = u64::from(candidate.asset.width) * u64::from(candidate.asset.height);
    let scaled = (area.width, area.height) != (candidate.content.width, candidate.content.height);
    let review_alignment =
        matches!(mode, RenderPatchMode::Review) && strength * patch.blend.opacity > 0.0;
    let capture_masks = matches!(mode, RenderPatchMode::Sheet | RenderPatchMode::Masks);
    let capture_restoration = capture_masks
        || (review_alignment
            && (patch.blend.sources.is_some() || patch.blend.restoration.is_some()));
    let mut patch_bytes = 64 * patch_pixels + 16 * imported_pixels;
    if capture_restoration {
        patch_bytes += 4 * patch_pixels;
    }
    if scaled {
        patch_bytes += 32 * patch_pixels.max(imported_pixels);
    }
    for _ in patch.restorations() {
        patch_bytes += 24 * patch_pixels + prepared.pinned_input.bytes;
    }
    let settings = patch.blend.compositing.as_ref();
    if settings.is_some() {
        patch_bytes += 52 * patch_pixels + 2_000_000;
    }
    if patch.blend.gradient_iterations > 0 {
        patch_bytes += 36 * patch_pixels;
    }
    if let Some(sources) = &patch.blend.sources {
        patch_bytes = patch_bytes.max(sources.workspace(
            project,
            prepared,
            patch_pixels,
            capture_restoration,
        )?);
    }
    resource::check_bytes(20 * raster.pixels.len() as u64 + patch_bytes)?;
    let mut weights = mask_weights_region(project, raster, stage, patch.masks.as_ref(), area)?;
    let mut stable = (settings.is_some() || review_alignment).then(|| {
        weights
            .iter()
            .enumerate()
            .map(|(i, &w)| {
                if patch.masks.is_some() {
                    1.0 - w
                } else {
                    let x = i % area.width as usize;
                    let y = i / area.width as usize;
                    let border = x.min(area.width as usize - x - 1) < area.width as usize / 6
                        || y.min(area.height as usize - y - 1) < area.height as usize / 6;
                    f32::from(border)
                }
            })
            .collect::<Vec<_>>()
    });
    if let Some(stable) = &mut stable
        && prepared.masks.is_some()
        && prepared.masks != patch.masks
    {
        let prepared_target =
            mask_weights_region(project, raster, stage, prepared.masks.as_ref(), area)?;
        for (value, coverage) in stable.iter_mut().zip(prepared_target) {
            *value = value.min(1.0 - coverage);
        }
    }
    feather(
        &mut weights,
        area.width as usize,
        patch.blend.feather_pixels,
    );
    let restoration = patch
        .blend
        .restoration
        .as_ref()
        .map(|rule| {
            prepare_restoration(
                project,
                (raster, stage),
                prepared,
                patch,
                (candidate.placement, area),
                rule,
            )
        })
        .transpose()?;
    let source = pipeline::region(raster, area);
    let input = candidate_content(project, prepared, candidate)?;
    let matrix = patch.primary_transform(prepared)?.unwrap_or_else(|| {
        transform::nominal((input.width, input.height), area.width, area.height)
    });
    let mut external = transform::resample(input, matrix, area.width, area.height)?;
    let alignment = if review_alignment {
        alignment::review_regions(&source, &external, stable.as_ref().unwrap())
    } else {
        vec![]
    };
    let mut detail_weights = Vec::new();
    let mut band_transition = None;
    if let Some(settings) = settings {
        let detail = settings
            .detail_restore
            .as_ref()
            .map(|rule| {
                prepare_restoration(
                    project,
                    (raster, stage),
                    prepared,
                    patch,
                    (candidate.placement, area),
                    rule,
                )
            })
            .transpose()?;
        composite::change_candidate(
            &source,
            &mut external,
            stable.as_ref().unwrap(),
            settings,
            detail
                .as_ref()
                .map(|(raster, mask, strength)| (raster, mask.as_slice(), *strength)),
        );
        if capture_masks && let Some((pinned, mut mask, amount)) = detail {
            for (i, weight) in mask.iter_mut().enumerate() {
                if *weight > 0.0 {
                    *weight = if composite::detail_eligible(&pinned, &external, i) {
                        *weight * amount
                    } else {
                        0.0
                    };
                }
            }
            detail_weights = mask;
        }
        if settings.seam != PatchSeam::Alpha
            && settings.seam_strength > 0.0
            && settings.seam_radius > 0.0
        {
            let mut transition: Vec<_> = weights
                .iter()
                .zip(&external.pixels)
                .map(|(&w, p)| f32::from(w > 0.0 && p[3] > 0.0))
                .collect();
            feather(&mut transition, area.width as usize, settings.seam_radius);
            for (i, (weight, transition)) in weights.iter_mut().zip(&transition).enumerate() {
                let edge =
                    ((source.pixels[i][1] - low_pass(&source, i, 1)).abs() * 10.0).clamp(0.0, 0.75);
                *weight *= 1.0 - (1.0 - *transition) * settings.seam_strength * (1.0 - edge);
            }
            if settings.seam == PatchSeam::Multiband {
                band_transition = Some(transition);
            }
        }
    }
    gradient_match(
        &source,
        &mut external,
        &weights,
        patch.blend.gradient_iterations,
    )?;
    let restore = restoration
        .as_ref()
        .map(|(raster, mask, strength)| (raster, mask.as_slice(), *strength));
    let strength = strength * patch.blend.opacity;
    let mut composited = compose(
        &source,
        &external,
        &weights,
        &patch.blend,
        restore,
        strength,
    );
    if let Some(transition) = band_transition {
        let mut support = weights.clone();
        for (i, (w, p)) in support.iter_mut().zip(&external.pixels).enumerate() {
            *w *= p[3];
            if restore.is_some_and(|(_, mask, amount)| mask[i] * amount > 0.0) {
                *w = 0.0;
            }
        }
        composite::multiband(
            &mut composited,
            &source,
            &support,
            &transition,
            settings.unwrap().seam_strength * 0.55,
        );
    }
    let mut restoration_weights = if capture_restoration {
        Vec::with_capacity(weights.len())
    } else {
        Vec::new()
    };
    let regional = patch
        .blend
        .sources
        .as_ref()
        .map(|_| sources::RegionalBlend {
            project,
            stage,
            prepared,
            patch,
            source: &source,
            coverage: weights.iter().map(|&w| w * strength).collect(),
        });
    if !matches!(mode, RenderPatchMode::Apply) || regional.is_some() {
        for (i, (weight, pixel)) in weights.iter_mut().zip(&external.pixels).enumerate() {
            let (external_weight, restored) =
                composite_weights(*weight * strength, pixel[3].clamp(0.0, 1.0), restore, i);
            if capture_restoration {
                restoration_weights.push(restored);
            }
            *weight = restored + external_weight;
        }
    }
    let mut result = PatchRender {
        sources: None,
        selected: vec![],
        detail: detail_weights,
        restored: restoration_weights,
        image: composited,
        area,
        weights,
        alignment: vec![],
    };
    if let Some(regional) = regional {
        drop(external);
        drop(restoration);
        drop(stable);
        regional.apply(&mut result, matches!(mode, RenderPatchMode::Sheet))?;
    }
    result.alignment = alignment
        .into_iter()
        .filter(|tile| {
            let r = tile.region;
            (r.y..r.y + r.height).any(|y| {
                let start = (y * area.width + r.x) as usize;
                (start..start + r.width as usize).any(|i| result.primary_weight(i) >= 0.25)
            })
        })
        .collect();
    Ok(result)
}

pub(crate) fn review_patch(
    project: &Project,
    input: &Raster,
    stage: &Stage,
    op: &Operation,
    parameters: &ExternalPatch,
) -> Result<crate::review::ReviewPatch> {
    let job = store::preparation_in(&project.db, parameters.preparation)?;
    let rendered = render_patch(
        project,
        input,
        stage,
        &job,
        parameters,
        op.strength as f32,
        RenderPatchMode::Review,
    )?;
    Ok(crate::review::ReviewPatch {
        repair_issues: vec![],
        limited_regions: vec![],
        unresolved_repair: None,
        displacement: None,
        area: rendered.area,
        output: rendered.image,
        weights: rendered.weights,
        alignment: rendered.alignment,
    })
}

pub(crate) fn apply(
    project: &Project,
    raster: &mut Raster,
    stage: &Stage,
    op: &Operation,
) -> Result<()> {
    let Adjustment::ExternalPatch { parameters } = &op.adjustment else {
        unreachable!()
    };
    let job = store::preparation_in(&project.db, parameters.preparation)?;
    let rendered = render_patch(
        project,
        raster,
        stage,
        &job,
        parameters,
        op.strength as f32,
        RenderPatchMode::Apply,
    )?;
    pipeline::blit(raster, &rendered.image, rendered.area.x, rendered.area.y);
    Ok(())
}

fn measurements(
    before: &Raster,
    after: &Raster,
    weights: &[f32],
    hard: &[f32],
) -> PatchMeasurements {
    let changes: Vec<_> = before
        .pixels
        .iter()
        .zip(&after.pixels)
        .map(|(a, b)| if a == b { 0.0 } else { 1.0 })
        .collect();
    let mut result = PatchMeasurements {
        changed_bounds: selection::statistics(&changes, before.width).0,
        ..Default::default()
    };
    let mut boundary = 0_u64;
    let mut detail = 0.0;
    for (i, &change) in changes.iter().enumerate() {
        if change == 0.0 {
            continue;
        }
        result.changed_pixels += 1;
        result.outside_mask_changes += u64::from(weights[i] == 0.0);
        result.hard_protection_violations += u64::from(hard[i] > 0.0);
        let x = i % before.width as usize;
        let row = before.width as usize;
        if weights[i] < 0.99
            || x == 0
            || x + 1 == row
            || i < row
            || i + row >= weights.len()
            || [i - 1, i + 1, i - row, i + row]
                .into_iter()
                .any(|j| weights[j] == 0.0)
        {
            result.mean_boundary_delta +=
                f64::from((luminance(before.pixels[i]) - luminance(after.pixels[i])).abs());
            boundary += 1;
        }
        let old = before.pixels[i][1] - low_pass(before, i, 1);
        let new = after.pixels[i][1] - low_pass(after, i, 1);
        detail += f64::from((new - old).abs());
    }
    result.mean_boundary_delta /= boundary.max(1) as f64;
    result.mean_detail_delta = detail / result.changed_pixels.max(1) as f64;
    result
}

fn hard_weights(
    project: &Project,
    full: &Raster,
    stage: &Stage,
    mask: Option<&LocalMask>,
    area: PixelRegion,
) -> Result<Vec<f32>> {
    let mut hard = vec![0.0_f32; area.width as usize * area.height as usize];
    for rule in mask
        .into_iter()
        .flat_map(|mask| &mask.protections)
        .filter(|rule| rule.mode == crate::ProtectionMode::Hard)
    {
        let coverage = mask_weights_region(
            project,
            full,
            stage,
            Some(&LocalMask {
                target: rule.mask,
                exclusions: vec![],
                protections: vec![],
                use_frozen: true,
                accept_review: true,
            }),
            area,
        )?;
        hard.iter_mut()
            .zip(coverage)
            .for_each(|(out, v)| *out = out.max(f32::from(v >= 0.5)));
    }
    Ok(hard)
}

impl Project {
    pub fn apply_external(
        &mut self,
        application: PatchApplication,
        request_id: Option<&str>,
    ) -> Result<crate::Revision> {
        self.add_external_patch(application, request_id)
    }

    pub fn inspect_external_patch(
        &self,
        photo: &str,
        selection: &crate::Selection,
        operation: Uuid,
    ) -> Result<PatchDependency> {
        let photo_info = self.photo(photo)?;
        let revision = self.revision(photo, selection)?;
        let (stage, _, patch) = patch_operation(&revision, operation)?;
        let prepared = store::preparation_in(&self.db, patch.preparation)?;
        let candidate = store::candidate(&prepared, patch.candidate)?;
        let prefix = stages(&photo_info, &revision.graph)?;
        Ok(dependency(
            &prepared,
            candidate.placement,
            patch,
            &prefix[stage],
        ))
    }

    pub fn compare_external(
        &self,
        id: Uuid,
        candidates: &[Uuid],
        view: ExternalView,
    ) -> Result<ExternalComparison> {
        let prepared = self.external_preparation(id)?;
        let photo = self.photo(&prepared.manifest.photo_id.to_string())?;
        let revision = revision_in(&self.db, photo.id, prepared.manifest.source_revision)?;
        let ids = if candidates.is_empty() {
            prepared.candidates.iter().map(|c| c.id).collect::<Vec<_>>()
        } else {
            candidates.to_vec()
        };
        if ids.is_empty() && !matches!(view, ExternalView::Masks) {
            return Err(invalid(
                "candidate comparison requires at least one imported result",
            ));
        }
        if ids.len() > 10 {
            return Err(invalid(
                "comparison supports up to ten candidates at a time",
            ));
        }
        let patch = ExternalPatch {
            preparation: prepared.id,
            candidate: ids.first().copied().unwrap_or(Uuid::nil()),
            placement: None,
            masks: prepared.masks.clone(),
            blend: PatchBlend::default(),
        };
        self.compare_patch_views(
            &prepared,
            &photo,
            revision,
            (&patch, &ids, 1.0, prepared.manifest.stage, None),
            view,
            prepared.manifest.crop,
        )
    }

    pub fn external_patch_evidence(
        &self,
        photo: &str,
        selection: &crate::Selection,
        operation: Uuid,
        view: ExternalView,
    ) -> Result<ExternalComparison> {
        let photo_info = self.photo(photo)?;
        let revision = self.revision(photo, selection)?;
        let (index, operation, patch) = patch_operation(&revision, operation)?;
        let strength = if operation.enabled {
            operation.strength as f32
        } else {
            0.0
        };
        let patch = patch.clone();
        let prepared = store::preparation_in(&self.db, patch.preparation)?;
        let candidate = store::candidate(&prepared, patch.candidate)?;
        let prefix = stages(&photo_info, &revision.graph)?;
        check_dependencies(self, &photo_info, operation, &prefix[..=index])?;
        let area = check_placement(&prepared, candidate.placement, &patch, &prefix[index])?;
        let ids = [patch.candidate];
        let operation_id = operation.id;
        self.compare_patch_views(
            &prepared,
            &photo_info,
            revision,
            (&patch, &ids, strength, index, Some(operation_id)),
            view,
            area,
        )
    }

    fn compare_patch_views(
        &self,
        prepared: &ExternalPreparation,
        photo: &Photo,
        revision: crate::Revision,
        (patch, ids, strength, stage_index, operation): (
            &ExternalPatch,
            &[Uuid],
            f32,
            usize,
            Option<Uuid>,
        ),
        view: ExternalView,
        view_area: PixelRegion,
    ) -> Result<ExternalComparison> {
        let revision_id = revision.id;
        let prefix = stages(photo, &revision.graph)?;
        let stage = &prefix[stage_index];
        let (full, mut mapping) = self.render_prefix_scaled(photo, revision, stage_index, None)?;
        let native = pipeline::region(&full, view_area);
        let context = matches!(view, ExternalView::Context);
        let is_masks = matches!(view, ExternalView::Masks);
        let size = if context {
            (full.width, full.height)
        } else {
            (native.width, native.height)
        };
        let count = if is_masks { 2 } else { 1 + ids.len() as u32 };
        let columns = count.min(2);
        let rows = count.div_ceil(columns);
        let mut sheet = pipeline::canvas(size.0 * columns, size.1 * rows)?;
        pipeline::blit(&mut sheet, if context { &full } else { &native }, 0, 0);
        let mut panels = vec!["input".into()];
        let mut statistics = Vec::new();
        if is_masks {
            let (weights, restoration) = if operation.is_some() {
                let mut rendered = render_patch(
                    self,
                    &full,
                    stage,
                    prepared,
                    patch,
                    strength,
                    RenderPatchMode::Masks,
                )?;
                for i in 0..rendered.detail.len() {
                    rendered.restored[i] = rendered.restoration_weight(i);
                }
                (rendered.weights, rendered.restored)
            } else {
                let weights =
                    mask_weights_region(self, &full, stage, patch.masks.as_ref(), view_area)?;
                let restored = vec![0.; weights.len()];
                (weights, restored)
            };
            let hard = hard_weights(self, &full, stage, patch.masks.as_ref(), view_area)?;
            let overlay = Raster {
                width: native.width,
                height: native.height,
                pixels: native
                    .pixels
                    .iter()
                    .zip(&weights)
                    .zip(&hard)
                    .zip(&restoration)
                    .map(|(((&p, &w), &h), &r)| {
                        [
                            p[0] * 0.5 + h * 0.5,
                            p[1] * 0.5 + w * 0.5,
                            p[2] * 0.5 + r * 0.5,
                            1.0,
                        ]
                    })
                    .collect(),
            };
            pipeline::blit(&mut sheet, &overlay, size.0, 0);
            panels.push("green: effective target; red: hard protection; blue: restoration".into());
        } else {
            for (index, id) in ids.iter().enumerate() {
                let candidate = store::candidate(prepared, *id)?;
                let patch = ExternalPatch {
                    candidate: *id,
                    ..patch.clone()
                };
                let PatchRender {
                    image,
                    area,
                    weights: effective,
                    ..
                } = render_patch(
                    self,
                    &full,
                    stage,
                    prepared,
                    &patch,
                    strength,
                    RenderPatchMode::Evidence,
                )?;
                let hard = hard_weights(self, &full, stage, patch.masks.as_ref(), area)?;
                let before = pipeline::region(&full, area);
                let mut report = measurements(&before, &image, &effective, &hard);
                if let Some(bounds) = &mut report.changed_bounds {
                    bounds.x += area.x;
                    bounds.y += area.y;
                }
                report.placement = Some(area);
                report.candidate_grid = (candidate.content.width, candidate.content.height);
                report.native_grid = (area.width, area.height);
                statistics.push(report);
                let base = if context { &full } else { &native };
                let mut panel = Raster {
                    width: base.width,
                    height: base.height,
                    pixels: base.pixels.clone(),
                };
                let at = if context {
                    (area.x, area.y)
                } else {
                    (area.x - view_area.x, area.y - view_area.y)
                };
                if matches!(view, ExternalView::Difference) {
                    panel.pixels.fill([0.0, 0.0, 0.0, 1.0]);
                    let diff = Raster {
                        width: area.width,
                        height: area.height,
                        pixels: before
                            .pixels
                            .iter()
                            .zip(&image.pixels)
                            .map(|(&a, &b)| {
                                let delta = (luminance(a) - luminance(b)).abs();
                                [
                                    (8.0 * delta).min(1.0),
                                    (2.0 * delta).min(1.0),
                                    f32::from(a != b) * 0.12,
                                    1.0,
                                ]
                            })
                            .collect(),
                    };
                    pipeline::blit(&mut panel, &diff, at.0, at.1);
                } else if matches!(view, ExternalView::Diagnostics) {
                    panel.pixels.fill([0.0, 0.0, 0.0, 1.0]);
                    let diff = diagnostic_raster(&before, &image, &effective);
                    pipeline::blit(&mut panel, &diff, at.0, at.1);
                } else {
                    pipeline::blit(&mut panel, &image, at.0, at.1);
                }
                let i = index as u32 + 1;
                pipeline::blit(
                    &mut sheet,
                    &panel,
                    size.0 * (i % columns),
                    size.1 * (i / columns),
                );
                panels.push(
                    candidate
                        .label
                        .clone()
                        .unwrap_or_else(|| candidate.id.to_string()),
                );
            }
        }
        let artifact = crate::inspection::external_evidence(self, "comparison", &sheet)?;
        if !context {
            pipeline::crop_mapping(&mut mapping, stage.geometry, view_area)?;
        }
        let panel_mappings = (0..count)
            .map(|i| {
                let mut panel = mapping.clone();
                panel.artifact.x = f64::from(size.0 * (i % columns));
                panel.artifact.y = f64::from(size.1 * (i / columns));
                panel
            })
            .collect();
        if matches!(view, ExternalView::Diagnostics) {
            for panel in panels.iter_mut().skip(1) {
                panel.push_str(" — red: luminance difference, green: chromatic difference, blue: texture difference");
            }
        }
        Ok(ExternalComparison {
            photo_id: photo.id,
            revision_id,
            preparation_id: prepared.id,
            candidate_ids: ids.to_vec(),
            operation_id: operation,
            artifact,
            panels,
            measurements: statistics,
            panel_mappings,
        })
    }
}

fn diagnostic_raster(before: &Raster, after: &Raster, support: &[f32]) -> Raster {
    Raster {
        width: before.width,
        height: before.height,
        pixels: before
            .pixels
            .iter()
            .zip(&after.pixels)
            .enumerate()
            .map(|(i, (&a, &b))| {
                if support[i] == 0.0 {
                    return [0.0, 0.0, 0.0, 1.0];
                }
                let lab = |p: Pixel| crate::adjustment::oklab([p[0], p[1], p[2]]);
                let [_, au, av] = lab(a);
                let [_, bu, bv] = lab(b);
                let luma = (luminance(a) - luminance(b)).abs();
                let chroma = (au - bu).hypot(av - bv);
                let texture =
                    ((a[1] - low_pass(before, i, 1)) - (b[1] - low_pass(after, i, 1))).abs();
                [
                    (luma * 5.0).min(1.0),
                    (chroma * 12.0).min(1.0),
                    (texture * 18.0).min(1.0),
                    1.0,
                ]
            })
            .collect(),
    }
}

fn patch_operation(
    revision: &crate::Revision,
    operation: Uuid,
) -> Result<(usize, &Operation, &ExternalPatch)> {
    let (stage, op) = revision
        .graph
        .operations
        .iter()
        .enumerate()
        .find(|(_, op)| op.id == operation)
        .ok_or_else(|| Error::new(ErrorCode::NotFound, "patch operation was not found"))?;
    let Adjustment::ExternalPatch { parameters, .. } = &op.adjustment else {
        return Err(invalid("operation is not an external patch"));
    };
    Ok((stage, op, parameters))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn luminance_match_requires_a_finite_unit_fraction() {
        let blend = |luminance_match| PatchBlend {
            luminance_match,
            ..PatchBlend::default()
        };
        for value in [0.0, 0.5, 1.0] {
            blend(value).validate_luminance_match().unwrap();
        }
        for value in [-0.01, 1.01, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let error = blend(value).validate_luminance_match().unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidArgument);
            assert!(error.message.contains("luminance_match"));
        }
        let schema = serde_json::to_value(schemars::schema_for!(PatchBlend)).unwrap();
        let property = &schema["properties"]["luminance_match"];
        assert_eq!(property["minimum"], 0.0);
        assert_eq!(property["maximum"], 1.0);
        assert_eq!(property["default"], 0.0);
    }

    #[test]
    fn external_application_rejects_invalid_blend_before_loading_dependencies() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("test.json");
        Project::create(&path, None).unwrap();
        let mut project = Project::open(&path).unwrap();
        let error = project
            .apply_external(
                PatchApplication {
                    preparation: Uuid::nil(),
                    candidate: Uuid::nil(),
                    placement: None,
                    expected_revision: Uuid::nil(),
                    index: None,
                    replace: None,
                    allow_stale: false,
                    masks: None,
                    blend: PatchBlend {
                        luminance_match: f32::NAN,
                        ..PatchBlend::default()
                    },
                    strength: 1.0,
                },
                Some("invalid-external-patch"),
            )
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidArgument);
        assert!(error.message.contains("luminance_match"));
    }

    #[test]
    fn saved_out_of_range_blend_keeps_its_value_but_new_edits_reject_it() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("test.json");
        let input = temporary.path().join("source.png");
        image::RgbImage::from_pixel(4, 3, image::Rgb([128, 96, 54]))
            .save(&input)
            .unwrap();
        Project::create(&path, None).unwrap();
        let mut project = Project::open(&path).unwrap();
        let photo = project
            .import(&[input], crate::ImportMode::Copy, None)
            .unwrap()
            .remove(0);
        let parameters = ExternalPatch {
            preparation: Uuid::new_v4(),
            candidate: Uuid::new_v4(),
            placement: None,
            masks: None,
            blend: PatchBlend {
                luminance_match: 1.5,
                ..PatchBlend::default()
            },
        };
        let adjustment = Adjustment::ExternalPatch {
            parameters: parameters.clone(),
        };
        let mut graph = crate::Graph::default();
        let error = graph
            .edit(
                &photo,
                photo.initial_revision,
                crate::Edit::Add {
                    adjustment: adjustment.clone(),
                    strength: 1.0,
                    index: None,
                },
            )
            .unwrap_err();
        assert!(error.message.contains("luminance_match"));
        assert!(graph.operations.is_empty());

        graph.operations.push(Operation {
            id: Uuid::new_v4(),
            enabled: true,
            strength: 1.0,
            adjustment,
            preset: None,
            anchor: None,
        });
        let saved: crate::Graph =
            serde_json::from_slice(&serde_json::to_vec(&graph).unwrap()).unwrap();
        assert_eq!(
            stages(&photo, &saved).unwrap().last().unwrap().key,
            stages(&photo, &graph).unwrap().last().unwrap().key
        );
        let application = PatchApplication {
            preparation: parameters.preparation,
            candidate: parameters.candidate,
            placement: None,
            expected_revision: photo.initial_revision,
            index: None,
            replace: None,
            allow_stale: false,
            masks: None,
            blend: parameters.blend,
            strength: 1.0,
        };
        let recorded = crate::Revision {
            id: Uuid::new_v4(),
            photo_id: photo.id,
            parent_id: Some(photo.initial_revision),
            created_at: 0,
            graph: saved,
        };
        let key = crate::project::signature("external-apply", &application).unwrap();
        crate::project::save_receipt(&project.db, Some("historical-apply"), &key, &recorded)
            .unwrap();
        assert_eq!(
            project
                .apply_external(application, Some("historical-apply"))
                .unwrap()
                .id,
            recorded.id
        );
    }

    #[test]
    fn fractional_patch_and_pinned_restoration_respect_zero_coverage() {
        let raster = |v| Raster {
            width: 3,
            height: 1,
            pixels: vec![[v, v, v, 1.0]; 3],
        };
        let base = raster(0.25);
        let generated = raster(0.75);
        let pinned = raster(0.125);
        let weights = [0.0, 0.5, 1.0];
        let out = compose(
            &base,
            &generated,
            &weights,
            &PatchBlend::default(),
            Some((&pinned, &[1.0, 0.0, 1.0], 1.0)),
            0.5,
        );
        assert_eq!(out.pixels[0], base.pixels[0]);
        assert_eq!(out.pixels[1][0], 0.375);
        assert_eq!(out.pixels[2][0], 0.1875);
        let report = measurements(&base, &out, &weights, &[1.0, 0.0, 0.0]);
        assert_eq!(
            (
                report.changed_pixels,
                report.outside_mask_changes,
                report.hard_protection_violations
            ),
            (2, 0, 0)
        );
    }

    #[test]
    fn external_alpha_composites_over_a_transparent_input() {
        let source = Raster {
            width: 2,
            height: 1,
            pixels: vec![[0.0; 4]; 2],
        };
        let external = Raster {
            width: 2,
            height: 1,
            pixels: vec![[0.25, 0.125, 0.0, 0.5]; 2],
        };
        let composed = compose(
            &source,
            &external,
            &[0.0, 1.0],
            &PatchBlend::default(),
            None,
            0.5,
        );
        assert_eq!(composed.pixels, [[0.0; 4], [0.125, 0.0625, 0.0, 0.25]]);

        let restoration = Some((&source, [0.0, 1.0].as_slice(), 0.5));
        let composed = compose(
            &source,
            &external,
            &[0.0, 1.0],
            &PatchBlend::default(),
            restoration,
            0.5,
        );
        assert_eq!(composite_weights(0.5, 0.5, restoration, 1), (0.125, 0.25));
        assert_eq!(composed.pixels, [[0.0; 4], [0.0625, 0.03125, 0.0, 0.125]]);
    }

    #[test]
    fn screened_gradient_anchors_protected_samples_and_retains_texture() {
        let source = Raster {
            width: 5,
            height: 5,
            pixels: vec![[0.25, 0.25, 0.25, 1.0]; 25],
        };
        let mut model = Raster {
            width: 5,
            height: 5,
            pixels: vec![[0.5, 0.5, 0.5, 1.0]; 25],
        };
        model.pixels[12] = [0.8, 0.8, 0.8, 1.0];
        let mut weights = vec![0.0; 25];
        weights[12] = 1.0;
        gradient_match(&source, &mut model, &weights, 32).unwrap();
        let result = compose(&source, &model, &weights, &PatchBlend::default(), None, 1.0);
        assert!(result.pixels[12][0] > 0.5 && result.pixels[12][0] < 0.7);
        assert_eq!(result.pixels[11], source.pixels[11]);
    }

    #[test]
    fn feather_stays_inside_the_effective_mask() {
        let mut mask = vec![1.0; 25];
        mask[12] = 0.0;
        feather(&mut mask, 5, 2.0);
        assert_eq!(mask[12], 0.0);
        assert!(mask[7] < mask[6]);
        assert!(mask[7] < 1.0);
    }
}
