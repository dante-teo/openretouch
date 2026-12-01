use rayon::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    LocalMask, Project, Result,
    adjustment::{from_oklab, luminance, oklab, set_luminance},
    color::{Pixel, Raster},
    model::Stage,
};

use super::{Area, Coverage, Patch, RetouchView, invalid, one, pixel, rgb, smooth, with_rgb};

/// Restore detail from the input of an operation in an immutable revision of this photo.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TextureSource {
    pub revision: Uuid,
    pub operation: Uuid,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TextureRefinement {
    /// Native pixels. Omit to size the separation from the target and image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 64))]
    pub separation_radius: Option<u32>,
    /// Native pixels. Must be greater than an explicitly specified separation radius.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 2, max = 192))]
    pub smoothing_radius: Option<u32>,
    #[serde(default)]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub smoothing: f32,
    #[serde(default = "one")]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub texture_preservation: f32,
    #[serde(default = "one")]
    #[schemars(range(min = 0.5, max = 1.5))]
    pub texture_contrast: f32,
    #[serde(default)]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub texture_recovery: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_source: Option<TextureSource>,
    #[serde(default)]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub micro_tone: f32,
    #[serde(default = "max_ev")]
    #[schemars(range(min = 0.0, max = 0.5))]
    pub max_correction_ev: f32,
    #[serde(default = "edge_protection")]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub edge_protection: f32,
    /// Additional inward transition width in native pixels.
    #[serde(default = "transition")]
    #[schemars(range(min = 0, max = 32))]
    pub transition: u32,
    /// Optional explicit low-band color correction. Units are Oklab.
    #[serde(default)]
    pub low_oklab: [f32; 3],
}

fn max_ev() -> f32 {
    0.12
}
fn edge_protection() -> f32 {
    0.8
}
fn transition() -> u32 {
    4
}

impl TextureRefinement {
    pub(super) fn validate(&self, masks: Option<&LocalMask>) -> Result<()> {
        if masks.is_none()
            || self
                .separation_radius
                .is_some_and(|r| !(1..=64).contains(&r))
            || self
                .smoothing_radius
                .is_some_and(|r| !(2..=192).contains(&r))
            || matches!((self.separation_radius, self.smoothing_radius), (Some(a), Some(b)) if a >= b)
            || [
                self.smoothing,
                self.texture_preservation,
                self.texture_recovery,
                self.micro_tone,
                self.edge_protection,
            ]
            .into_iter()
            .any(|v| !(0.0..=1.0).contains(&v))
            || !(0.5..=1.5).contains(&self.texture_contrast)
            || !(0.0..=0.5).contains(&self.max_correction_ev)
            || self.transition > 32
            || self.low_oklab.iter().any(|v| !(-0.25..=0.25).contains(v))
        {
            return Err(invalid(
                "adaptive texture needs a local mask and valid texture settings; smoothing radius must exceed separation radius",
            ));
        }
        Ok(())
    }

    pub(crate) fn scale_preset(&mut self, scale: f32) {
        self.separation_radius = self
            .separation_radius
            .map(|r| (r as f32 * scale).round().clamp(1.0, 64.0) as u32);
        self.smoothing_radius = self.smoothing_radius.map(|r| {
            (r as f32 * scale)
                .round()
                .clamp(self.separation_radius.unwrap_or(1) as f32 + 1.0, 192.0) as u32
        });
        self.transition = (self.transition as f32 * scale).round().clamp(0.0, 32.0) as u32;
    }

    fn neutral(&self) -> bool {
        self.low_oklab == [0.0; 3]
            && (self.max_correction_ev == 0.0
                || (self.smoothing == 0.0
                    && self.micro_tone == 0.0
                    && self.texture_contrast == 1.0
                    && (self.texture_recovery == 0.0 || self.recovery_source.is_none())))
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct TextureReport {
    pub algorithm_version: u32,
    pub requested: TextureRefinement,
    pub effective_operation_strength: f32,
    pub effective_separation_radius: Option<u32>,
    pub effective_micro_radius: Option<u32>,
    pub effective_smoothing_radius: Option<u32>,
    pub effective_transition: Option<u32>,
    pub recovery_input_stage_key: Option<String>,
}

impl TextureReport {
    pub(super) fn new(
        settings: &TextureRefinement,
        strength: f32,
        area: Option<Area>,
        size: (u32, u32),
    ) -> Self {
        let scales = area.map(|area| Scales::new(settings, area, size));
        Self {
            algorithm_version: 2,
            requested: settings.clone(),
            effective_operation_strength: strength,
            effective_separation_radius: scales.map(|s| s.separation),
            effective_micro_radius: scales.map(|s| s.micro),
            effective_smoothing_radius: scales.map(|s| s.smoothing),
            effective_transition: scales.map(|s| s.transition),
            recovery_input_stage_key: None,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Scales {
    separation: u32,
    micro: u32,
    smoothing: u32,
    transition: u32,
}

impl Scales {
    pub(super) fn new(
        settings: &TextureRefinement,
        area: Area,
        (width, height): (u32, u32),
    ) -> Self {
        let region = area.width.min(area.height);
        let image = width.min(height);
        let auto = ((region.min(image / 2) as f32 / 105.0) + image as f32 / 1800.0)
            .round()
            .clamp(2.0, 24.0) as u32;
        let separation = settings
            .separation_radius
            .unwrap_or_else(|| auto.min(settings.smoothing_radius.unwrap_or(193) - 1));
        let smoothing = settings.smoothing_radius.unwrap_or(separation * 3);
        Self {
            separation,
            micro: separation + (smoothing - separation).div_ceil(2),
            smoothing,
            transition: settings.transition.min(region / 4),
        }
    }

    pub(super) fn halo(self) -> u32 {
        self.smoothing.max(self.transition) + 1
    }
}

fn source_stage(
    db: &rusqlite::Connection,
    photo: &crate::Photo,
    source: TextureSource,
) -> Result<(crate::Revision, usize, Stage)> {
    let revision = crate::project::revision_in(db, photo.id, source.revision)?;
    let index = revision
        .graph
        .operations
        .iter()
        .position(|op| {
            op.id == source.operation && matches!(op.adjustment, crate::Adjustment::Retouch { .. })
        })
        .ok_or_else(|| {
            invalid("texture source must identify a retouch operation in the pinned photo revision")
        })?;
    let stages = crate::model::stages(photo, &revision.graph)?;
    let stage = stages[index].clone();
    if !super::native(stage.geometry) || super::has_historical_retouch(&revision.graph, index) {
        return Err(invalid(
            "texture source must have a native input without an earlier historical donor or pinned texture recovery",
        ));
    }
    Ok((revision, index, stage))
}

pub(super) fn validate_source(
    db: &rusqlite::Connection,
    photo: &crate::Photo,
    source: TextureSource,
) -> Result<()> {
    source_stage(db, photo, source).map(|_| ())
}

pub(super) fn check_source(
    project: &Project,
    photo: &crate::Photo,
    input: &Stage,
    source: TextureSource,
) -> Result<()> {
    let (mut revision, index, stage) = source_stage(&project.db, photo, source)?;
    if stage.transform_id != input.transform_id {
        return Err(invalid(
            "texture recovery source and operation input must share the same native grid and deformation",
        ));
    }
    revision.graph.operations.truncate(index);
    project.checked_stages(photo, &revision)?;
    Ok(())
}

#[derive(Clone, Copy)]
struct Guide {
    lab: [f32; 3],
    coverage: f32,
    // Length of the unbroken path to the left, up, right and down.
    reach: [u32; 4],
    edge: f32,
    luminance: f32,
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0])
        .abs()
        .max(1.6 * (a[1] - b[1]).abs().max((a[2] - b[2]).abs()))
}

struct Bands {
    guide: Vec<Guide>,
    fine: Vec<[f32; 3]>,
    low: Vec<[f32; 3]>,
    middle: Vec<[f32; 3]>,
    broad: Vec<[f32; 3]>,
}

fn decompose(
    input: &Raster,
    coverage: &Coverage,
    area: Area,
    scales: Scales,
    protection: f32,
) -> Bands {
    let mut base = Vec::with_capacity(area.len());
    let mut guide = Vec::with_capacity(area.len());
    for i in 0..area.len() {
        let (x, y) = area.xy(i);
        let p = pixel(input, x, y);
        let color = rgb(p);
        base.push(color);
        guide.push(Guide {
            lab: oklab(color),
            coverage: coverage.at(x, y) * p[3].clamp(0.0, 1.0),
            reach: [0; 4],
            edge: 0.0,
            luminance: luminance(color),
        });
    }
    let threshold = 0.16 - 0.112 * protection;
    let width = area.width as usize;
    for i in 0..area.len() {
        let x = i % width;
        for (axis, offset) in [1, width].into_iter().enumerate() {
            if (axis == 0 && x == 0) || i < offset {
                continue;
            }
            let j = i - offset;
            if guide[i].coverage == 0.0 || guide[j].coverage == 0.0 {
                continue;
            }
            let edge = distance(guide[i].lab, guide[j].lab);
            guide[i].edge = guide[i].edge.max(edge);
            guide[j].edge = guide[j].edge.max(edge);
            if edge < threshold {
                guide[i].reach[axis] = guide[j].reach[axis] + 1;
            }
        }
    }
    for i in (0..area.len()).rev() {
        for (axis, offset) in [1, width].into_iter().enumerate() {
            if i + offset < area.len() && guide[i + offset].reach[axis] > 0 {
                guide[i].reach[axis + 2] = guide[i + offset].reach[axis + 2] + 1;
            }
        }
    }

    let mut next = vec![[0.0; 3]; area.len()];
    let mut radius = 0;
    let mut step = 1;
    let mut levels = [vec![], vec![], vec![], vec![]];
    for (level, goal) in
        levels
            .iter_mut()
            .zip([1, scales.separation, scales.micro, scales.smoothing])
    {
        while radius < goal {
            let hop = step.min(goal - radius);
            for (axis, stride) in [1, width].into_iter().enumerate() {
                let offset = hop as usize * stride;
                for (i, result) in next.iter_mut().enumerate() {
                    let center = guide[i];
                    let mut sum = base[i];
                    let mut total = 1.0;
                    for (direction, neighbor) in
                        [(axis, i.wrapping_sub(offset)), (axis + 2, i + offset)]
                    {
                        if center.reach[direction] < hop {
                            continue;
                        }
                        let neighbor_guide = guide[neighbor];
                        let distance = distance(center.lab, neighbor_guide.lab) / (threshold * 0.6);
                        let weight = 0.5 * neighbor_guide.coverage / (1.0 + distance * distance);
                        for (sum, value) in sum.iter_mut().zip(base[neighbor]) {
                            *sum += weight * value;
                        }
                        total += weight;
                    }
                    *result = sum.map(|v| v / total);
                }
                std::mem::swap(&mut base, &mut next);
            }
            radius += hop;
            if hop == step {
                step *= 2;
            }
        }
        *level = base.clone();
    }
    let [fine, low, middle, broad] = levels;
    Bands {
        guide,
        fine,
        low,
        middle,
        broad,
    }
}

fn detail_gate(detail: f32, fine: f32, tone: f32) -> f32 {
    // A one-pixel spike is weak evidence for recoverable texture. Prefer energy that
    // survives the first pass and roll off larger marks rather than boosting them.
    let detail = detail.abs();
    let noise_floor = 0.003 + 0.012 * (1.0 - smooth(tone / 0.24));
    let coherent = (detail - fine.abs()).max(0.0);
    smooth(coherent / (2.0 * noise_floor)) * (1.0 - smooth((detail - 0.11) / 0.12))
}

#[derive(Clone, Copy)]
struct Tuning<'a> {
    settings: &'a TextureRefinement,
    scales: Scales,
    strength: f32,
    bounds: [f32; 2],
}

impl Tuning<'_> {
    fn edit(
        self,
        bands: &Bands,
        donor: Option<&Bands>,
        i: usize,
        before: Pixel,
        weight: f32,
    ) -> Texel {
        let s = self.settings;
        let guide = bands.guide[i];
        let original = rgb(before);
        let y = guide.luminance;
        if y <= 1e-8 {
            return Texel {
                result: before,
                mask: 0.0,
                proposal: 0.0,
                support: 0.0,
            };
        }
        let base = bands.low[i];
        let base_y = luminance(base);
        let fine_y = luminance(bands.fine[i]);
        let middle_y = luminance(bands.middle[i]);
        let broad_y = luminance(bands.broad[i]);
        let unit = base_y.max(0.012);
        let high = (y - base_y) / unit;
        let fine = (y - fine_y) / unit;
        let l = guide.lab[0];
        let edge = 1.0 - s.edge_protection * smooth((guide.edge - 0.012) / 0.041);
        let reach = guide.reach.into_iter().min().unwrap_or_default();
        let feather = smooth((reach + 1) as f32 / (self.scales.transition + 1) as f32);
        let w = weight * feather;
        let light = smooth((l - 0.10) / 0.19) * (1.0 - 0.8 * smooth((l - 0.79) / 0.27));
        let structure = 1.0 - smooth(((broad_y - base_y).abs() / unit - 0.07) / 0.19);
        let reject_mark = 1.0 - 0.85 * smooth((high.abs() - 0.075) / 0.17);
        let reliable = detail_gate(high, fine, l);
        let tone_weight = w * edge * light * structure * reject_mark;
        // In narrow passages and on stronger texture use the nearer low band.
        let extent = smooth((reach + 1) as f32 / self.scales.smoothing as f32);
        let broad_mix = extent * (1.0 - 0.6 * reliable);
        let broad_target = middle_y + (broad_y - middle_y) * broad_mix;
        let micro = (middle_y - base_y) * tone_weight;
        let smooth_delta = (broad_target - base_y) * tone_weight * s.smoothing;
        let micro_delta = micro * s.micro_tone * (1.0 - 0.5 * s.smoothing);
        let detail_weight = w * edge * light * reject_mark;
        let loss =
            -fine * unit * s.smoothing * (1.0 - s.texture_preservation) * (1.0 - 0.8 * reliable);
        let (recovery, recovery_gate) = donor.map_or((-loss, 1.0), |donor| {
            let donor_y = luminance(donor.low[i]).max(0.012);
            let donor_high = (donor.guide[i].luminance - donor_y) / donor_y;
            let donor_fine = (donor.guide[i].luminance - luminance(donor.fine[i])) / donor_y;
            let gate = detail_gate(donor_high, donor_fine, donor.guide[i].lab[0]);
            // Add missing detail of the same sign, without reversing an existing edge.
            let missing = if high * donor_high >= 0.0 {
                donor_high.signum() * (donor_high.abs() - high.abs()).max(0.0)
            } else {
                0.0
            };
            (missing * unit, gate)
        });
        let contrast = (s.texture_contrast - 1.0) * high * unit * reliable;
        let detail =
            detail_weight * (loss + contrast + s.texture_recovery * recovery_gate * recovery);
        let correction = (smooth_delta + micro_delta + detail) * self.strength;
        let color = if s.low_oklab != [0.0; 3] && w > 0.0 {
            let lab = oklab(base);
            let changed = from_oklab(std::array::from_fn(|c| lab[c] + s.low_oklab[c]));
            std::array::from_fn(|c| original[c] + (changed[c] - base[c]) * w * self.strength)
        } else {
            original
        };
        let color_y = luminance(color);
        let target = (color_y + correction).clamp(y * self.bounds[0], y * self.bounds[1]);
        let result = if correction == 0.0 && color == original {
            before
        } else {
            let candidate = set_luminance(color, color_y, target);
            let fraction = super::harmonize::gamut_fraction(original, candidate);
            super::mix(before, with_rgb(candidate, before[3]), fraction)
        };
        let mask = self.strength * s.smoothing * tone_weight * f32::from(s.max_correction_ev > 0.0);
        let proposal =
            (micro * self.strength).clamp(y * (self.bounds[0] - 1.0), y * (self.bounds[1] - 1.0));
        Texel {
            result,
            mask,
            proposal,
            support: w * self.strength,
        }
    }
}

struct Texel {
    result: Pixel,
    mask: f32,
    proposal: f32,
    support: f32,
}

pub(super) fn recovery_input(
    project: &Project,
    photo: &crate::Photo,
    input: &Raster,
    coverage: &Coverage,
    patch: &mut Patch,
    settings: &TextureRefinement,
) -> Result<Option<Raster>> {
    let Some(source) = settings
        .recovery_source
        .filter(|_| settings.texture_recovery > 0.0 && settings.max_correction_ev > 0.0)
    else {
        return Ok(None);
    };
    let (revision, index, stage) = source_stage(&project.db, photo, source)?;
    crate::resource::check_bytes(
        64 * input.pixels.len() as u64
            + 4 * coverage.area.len() as u64
            + 20 * patch.area.len() as u64,
    )?;
    let donor = project
        .render_prefix_scaled(photo, revision, index, None)?
        .0;
    patch.recovery_input_stage_key = Some(stage.key);
    Ok(Some(donor))
}

#[derive(Clone, Copy)]
pub(super) enum EvidenceView {
    LowFrequency,
    HighFrequency,
    SmoothingMask,
    DodgeProposal,
    BurnProposal,
}

impl EvidenceView {
    pub(super) fn from_retouch(view: RetouchView) -> Option<Self> {
        Some(match view {
            RetouchView::LowFrequency => Self::LowFrequency,
            RetouchView::HighFrequency => Self::HighFrequency,
            RetouchView::SmoothingMask => Self::SmoothingMask,
            RetouchView::DodgeProposal => Self::DodgeProposal,
            RetouchView::BurnProposal => Self::BurnProposal,
            _ => return None,
        })
    }

    pub(super) fn is_frequency(self) -> bool {
        matches!(self, Self::LowFrequency | Self::HighFrequency)
    }

    fn background(self) -> Pixel {
        let alpha = f32::from(!matches!(self, Self::DodgeProposal | Self::BurnProposal));
        [0.0, 0.0, 0.0, alpha]
    }
}

const TILE_ROWS: u32 = 96;
const TILE_COLUMNS: u32 = 384;

struct TexturePass<'a> {
    input: &'a Raster,
    coverage: &'a Coverage,
    tuning: Tuning<'a>,
}

impl<'a> TexturePass<'a> {
    fn new(
        input: &'a Raster,
        coverage: &'a Coverage,
        settings: &'a TextureRefinement,
        strength: f32,
        scales: Scales,
    ) -> Self {
        Self {
            input,
            coverage,
            tuning: Tuning {
                settings,
                scales,
                strength,
                bounds: [
                    (-settings.max_correction_ev).exp2(),
                    settings.max_correction_ev.exp2(),
                ],
            },
        }
    }

    fn check_memory(&self, area: Area, with_donor: bool, output_bytes: u64) -> Result<()> {
        let halo = self.tuning.scales.halo();
        let workers = (area.height.div_ceil(TILE_ROWS) * area.width.div_ceil(TILE_COLUMNS))
            .min(rayon::current_num_threads() as u32);
        let scratch = u64::from((TILE_COLUMNS + 2 * halo).min(self.input.width))
            * u64::from((TILE_ROWS + 2 * halo).min(self.input.height))
            * u64::from(workers);
        let source_bytes = self.input.pixels.len() as u64 * 16;
        crate::resource::check_bytes(
            source_bytes * if with_donor { 2 } else { 1 }
                + self.coverage.area.len() as u64 * 4
                + output_bytes
                + scratch * if with_donor { 200 } else { 116 },
        )
    }

    fn visit_strip(
        &self,
        area: Area,
        row: usize,
        pixels: usize,
        donor: Option<&Raster>,
        mut visit: impl FnMut(usize, usize, Pixel, f32, &Bands, Option<&Bands>),
    ) {
        let size = (self.input.width, self.input.height);
        let scales = self.tuning.scales;
        let protection = self.tuning.settings.edge_protection;
        let y = area.y + row as u32 * TILE_ROWS;
        let height = (pixels / area.width as usize) as u32;
        for x in (area.x..area.x + area.width).step_by(TILE_COLUMNS as usize) {
            let tile = Area {
                x,
                y,
                height,
                width: TILE_COLUMNS.min(area.x + area.width - x),
            };
            let expanded = tile.grow(scales.halo(), size);
            let bands = decompose(self.input, self.coverage, expanded, scales, protection);
            let donor =
                donor.map(|input| decompose(input, self.coverage, expanded, scales, protection));
            for i in 0..tile.len() {
                let (x, y) = tile.xy(i);
                let band_index = expanded.index(x, y).unwrap();
                let out = (y - tile.y) as usize * area.width as usize + (x - area.x) as usize;
                visit(
                    out,
                    band_index,
                    pixel(self.input, x, y),
                    self.coverage.at(x, y),
                    &bands,
                    donor.as_ref(),
                );
            }
        }
    }
}

pub(super) fn apply(
    input: &Raster,
    patch: &mut Patch,
    coverage: &Coverage,
    settings: &TextureRefinement,
    strength: f32,
    donor: Option<&Raster>,
) -> Result<()> {
    if settings.neutral() {
        return Ok(());
    }
    let area = patch.area;
    let scales = Scales::new(settings, area, (input.width, input.height));
    let pass = TexturePass::new(input, coverage, settings, strength, scales);
    pass.check_memory(area, donor.is_some(), patch.pixels.len() as u64 * 20)?;
    let chunk = TILE_ROWS as usize * area.width as usize;
    patch
        .pixels
        .par_chunks_mut(chunk)
        .zip(patch.ink.par_chunks_mut(chunk))
        .enumerate()
        .for_each(|(row, (pixels, ink))| {
            pass.visit_strip(
                area,
                row,
                pixels.len(),
                donor,
                |out, i, before, weight, bands, donor| {
                    if weight == 0.0 || before[3] <= 1e-8 {
                        return;
                    }
                    let texel = pass.tuning.edit(bands, donor, i, before, weight);
                    pixels[out] = texel.result;
                    if texel.result != before {
                        ink[out] = texel.support;
                    }
                },
            );
        });
    Ok(())
}

pub(super) fn render_evidence(
    input: &Raster,
    coverage: &Coverage,
    settings: &TextureRefinement,
    strength: f32,
    scales: Scales,
    area: Area,
    view: EvidenceView,
) -> Result<Vec<Pixel>> {
    let pass = TexturePass::new(input, coverage, settings, strength, scales);
    pass.check_memory(area, false, area.len() as u64 * 16)?;
    let mut pixels = vec![view.background(); area.len()];
    let chunk = TILE_ROWS as usize * area.width as usize;
    pixels
        .par_chunks_mut(chunk)
        .enumerate()
        .for_each(|(row, pixels)| {
            pass.visit_strip(
                area,
                row,
                pixels.len(),
                None,
                |out, i, before, weight, bands, _| {
                    let value = match view {
                        EvidenceView::LowFrequency => with_rgb(bands.low[i], 1.0),
                        EvidenceView::HighFrequency => {
                            let original = rgb(before);
                            with_rgb(
                                std::array::from_fn(|c| {
                                    0.18 + 2.0 * (original[c] - bands.low[i][c])
                                }),
                                1.0,
                            )
                        }
                        _ if weight == 0.0 || before[3] <= 1e-8 => return,
                        EvidenceView::SmoothingMask => {
                            let texel = pass.tuning.edit(bands, None, i, before, weight);
                            with_rgb([texel.mask.clamp(0.0, 1.0); 3], 1.0)
                        }
                        EvidenceView::DodgeProposal | EvidenceView::BurnProposal => {
                            let texel = pass.tuning.edit(bands, None, i, before, weight);
                            let y = luminance(rgb(before)).max(0.012);
                            let (value, direction) = match view {
                                EvidenceView::DodgeProposal => (texel.proposal, 1.0),
                                _ => (-texel.proposal, -1.0),
                            };
                            let ev = ((1.0 + direction * value / y).log2() * direction).max(0.0);
                            let intensity = (ev / settings.max_correction_ev.max(1e-8)).min(1.0);
                            with_rgb([1.0; 3], intensity)
                        }
                    };
                    pixels[out] = value;
                },
            );
        });
    Ok(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(values: serde_json::Value) -> TextureRefinement {
        serde_json::from_value(values).unwrap()
    }

    fn portrait(width: u32, height: u32, make: impl Fn(u32, u32) -> [f32; 3]) -> Raster {
        Raster {
            width,
            height,
            pixels: (0..height)
                .flat_map(|y| (0..width).map(move |x| (x, y)))
                .map(|(x, y)| with_rgb(make(x, y), 1.0))
                .collect(),
        }
    }

    fn full_coverage(input: &Raster) -> Coverage {
        Coverage {
            area: Area {
                x: 0,
                y: 0,
                width: input.width,
                height: input.height,
            },
            weights: vec![1.0; input.pixels.len()],
        }
    }

    #[test]
    fn adaptive_bands_reconstruct_and_a_neutral_edit_is_bit_exact() {
        let input = portrait(80, 54, |x, y| {
            let v = 0.02 + x as f32 * 0.013 + ((x * 11 + y * 23) % 17) as f32 * 0.01;
            [v, v * 0.63, v * 0.41]
        });
        let coverage = full_coverage(&input);
        let settings =
            settings(serde_json::json!({"separation_radius": 8, "smoothing_radius": 25}));
        let scales = Scales::new(&settings, coverage.area, (input.width, input.height));
        let bands = decompose(
            &input,
            &coverage,
            coverage.area,
            scales,
            settings.edge_protection,
        );
        for (original, low) in input.pixels.iter().zip(&bands.low) {
            for c in 0..3 {
                let reconstructed = low[c] + (original[c] - low[c]);
                let scale = original[c].abs().max(low[c].abs()).max(1.0);
                assert!((reconstructed - original[c]).abs() <= 2.0 * f32::EPSILON * scale);
            }
        }
        let mut patch = Patch::new(&input, coverage.area);
        apply(&input, &mut patch, &coverage, &settings, 1.0, None).unwrap();
        assert_eq!(patch.pixels, input.pixels);
    }

    #[test]
    fn tiled_filter_cannot_cross_a_zero_coverage_barrier() {
        let width = 421;
        let make = |right| {
            portrait(width, 201, |x, y| {
                let uneven = 0.035 * ((y + x) as f32 / 17.0).sin();
                if x >= 385 {
                    [right, 0.17, 0.18]
                } else {
                    [0.39 + uneven, 0.22 + uneven, 0.14]
                }
            })
        };
        let a = make(0.22);
        let b = make(0.80);
        let mut coverage = full_coverage(&a);
        for row in coverage.weights.chunks_exact_mut(width as usize) {
            row[384] = 0.0;
        }
        let params = settings(
            serde_json::json!({"separation_radius": 10, "smoothing_radius": 36,
            "smoothing": 0.75, "micro_tone": 0.6, "transition": 3}),
        );
        let mut pa = Patch::new(&a, coverage.area);
        let mut pb = Patch::new(&b, coverage.area);
        apply(&a, &mut pa, &coverage, &params, 1.0, None).unwrap();
        apply(&b, &mut pb, &coverage, &params, 1.0, None).unwrap();
        for y in 0..a.height as usize {
            let start = y * width as usize;
            assert_eq!(pa.pixels[start..start + 384], pb.pixels[start..start + 384]);
            assert_eq!(pa.pixels[start + 384], a.pixels[start + 384]);
        }
        let region = Area {
            x: 361,
            y: 79,
            width: 41,
            height: 45,
        };
        let scales = Scales::new(&params, coverage.area, (a.width, a.height));
        let evidence = |area| {
            render_evidence(
                &a,
                &coverage,
                &params,
                1.0,
                scales,
                area,
                EvidenceView::LowFrequency,
            )
            .unwrap()
        };
        let full = evidence(coverage.area);
        let crop = evidence(region);
        for (i, p) in crop.into_iter().enumerate() {
            let (x, y) = region.xy(i);
            assert_eq!(p, full[coverage.area.index(x, y).unwrap()]);
        }
    }

    #[test]
    fn micro_correction_is_capped_and_texture_boost_leaves_isolated_noise_alone() {
        let input = portrait(94, 83, |x, y| {
            let d = (x as f32 - 47.0).hypot(y as f32 - 41.0);
            let y = 0.39 + x as f32 * 0.0016 - 0.065 * (-(d / 8.0).powi(2)).exp();
            [y, y * 0.6, y * 0.4]
        });
        let coverage = full_coverage(&input);
        let mut patch = Patch::new(&input, coverage.area);
        let params = settings(
            serde_json::json!({"separation_radius": 4, "smoothing_radius": 27,
            "micro_tone": 1.0, "max_correction_ev": 0.015}),
        );
        apply(&input, &mut patch, &coverage, &params, 1.0, None).unwrap();
        let center = coverage.area.index(47, 41).unwrap();
        assert!(patch.pixels[center][0] > input.pixels[center][0] + 0.001);
        for (before, after) in input.pixels.iter().zip(&patch.pixels) {
            let ev = (luminance(rgb(*after)) / luminance(rgb(*before))).log2();
            assert!(ev.abs() <= 0.01501);
        }
        assert_eq!(detail_gate(0.08, 0.08, 0.5), 0.0);
        assert!(detail_gate(0.045, 0.013, 0.55) > 0.9);
    }

    #[test]
    fn pinned_recovery_raises_detail_without_replacing_the_current_rgb_ratios() {
        let target = |x: u32, y: u32| {
            0.45 + x as f32 * 0.0005 + 0.024 * (x as f32 * 0.9).sin() * (y as f32 * 0.51).cos()
        };
        let donor = portrait(74, 64, |x, y| {
            let l = target(x, y);
            [l, l * 0.61, l * 0.37]
        });
        let input = portrait(74, 64, |x, y| {
            let l = (target(x, y) - 0.45 - x as f32 * 0.0005) * 0.25 + 0.62 + x as f32 * 0.0007;
            [l, l * 0.72, l * 0.49]
        });
        let coverage = full_coverage(&input);
        let mut patch = Patch::new(&input, coverage.area);
        let params = settings(
            serde_json::json!({"separation_radius": 4, "texture_recovery": 1,
            "recovery_source":{"revision": Uuid::nil(), "operation": Uuid::nil()}}),
        );
        apply(&input, &mut patch, &coverage, &params, 1.0, Some(&donor)).unwrap();
        let changed = patch
            .pixels
            .iter()
            .zip(&input.pixels)
            .filter(|(a, b)| a != b)
            .count();
        assert!(changed > 500, "{changed}");
        for (after, before) in patch.pixels.iter().zip(&input.pixels) {
            assert!((after[1] / after[0] - before[1] / before[0]).abs() < 2e-7);
            assert!((after[2] / after[0] - before[2] / before[0]).abs() < 2e-7);
        }
    }
}
