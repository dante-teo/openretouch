use std::collections::VecDeque;

use crate::{
    adjustment,
    color::{Pixel, Raster},
    model::Geometry,
};

use super::{
    ReviewAssessment::{Confirmed, Suspected, Uncertain},
    ReviewCheckStatus::{Evaluated, Unevaluated, Unsupported},
    ReviewIssue::*,
    *,
};

const COLOR_DELTA: f32 = 0.025;
const SEAM_DELTA: f32 = 0.045;
const SHIFT_RADIUS: i32 = 4;
const MASK_EPSILON: f32 = 1e-6;

pub(super) fn tonal_mask(op: &Operation) -> bool {
    matches!(
        &op.adjustment,
        Adjustment::Localized { .. }
            | Adjustment::Photographic { mask: Some(_), .. }
            | Adjustment::Retouch {
                parameters: Retouch::Skin { .. }
                    | Retouch::FixedFrequency { .. }
                    | Retouch::Frequency { .. },
                ..
            }
    )
}

pub(super) const UNRESOLVED_REPAIR: &str = "unreconstructed_repair_support";

fn issues(op: &Operation) -> &'static [ReviewIssue] {
    const LOCAL: &[ReviewIssue] = &[
        ProtectionViolation,
        OutsideMaskChange,
        MaskBoundaryLeakage,
        IncompleteCoverage,
        ProtectionConflict,
        Clipping,
    ];
    match &op.adjustment {
        Adjustment::Localized { parameters, .. }
        | Adjustment::Photographic {
            parameters,
            mask: Some(_),
            ..
        } => match detail_issue(parameters) {
            Some(SharpeningHalo) => &[
                ProtectionViolation,
                OutsideMaskChange,
                MaskBoundaryLeakage,
                IncompleteCoverage,
                ProtectionConflict,
                SharpeningHalo,
                Clipping,
            ],
            Some(TextureLoss) => &[
                ProtectionViolation,
                OutsideMaskChange,
                MaskBoundaryLeakage,
                IncompleteCoverage,
                ProtectionConflict,
                TextureLoss,
                Clipping,
            ],
            _ => LOCAL,
        },
        Adjustment::Photographic { parameters, .. } => match detail_issue(parameters) {
            Some(SharpeningHalo) => &[SharpeningHalo, Clipping],
            Some(TextureLoss) => &[TextureLoss, Clipping],
            _ => &[Clipping],
        },
        Adjustment::Exposure { .. } => &[Clipping],
        Adjustment::ExternalPatch { .. } => &[
            ProtectionViolation,
            OutsideMaskChange,
            ExternalPatchSeam,
            ExternalPatchMisalignment,
            ExternalPatchMismatch,
            Clipping,
        ],
        Adjustment::Retouch { parameters, .. } if parameters.is_strand_repair() => &[
            ProtectionViolation,
            OutsideMaskChange,
            HealingArtifact,
            HairResidual,
            HairDirectionDiscontinuity,
        ],
        Adjustment::Retouch { parameters, .. } => match parameters {
            Retouch::Liquify { .. } => &[ProtectionViolation, GeometricDeformation],
            Retouch::Skin { .. } => &[
                ProtectionViolation,
                OutsideMaskChange,
                MaskBoundaryLeakage,
                IncompleteCoverage,
                ProtectionConflict,
                SkinToneDiscontinuity,
                LimitedCorrection,
                Clipping,
            ],
            Retouch::FixedFrequency { .. } | Retouch::Frequency { .. } => &[
                ProtectionViolation,
                OutsideMaskChange,
                MaskBoundaryLeakage,
                IncompleteCoverage,
                ProtectionConflict,
                TextureLoss,
            ],
            Retouch::Clone { .. } | Retouch::Heal { .. } | Retouch::Inpaint { .. } => {
                &[ProtectionViolation, OutsideMaskChange, HealingArtifact]
            }
            _ => &[ProtectionViolation],
        },
        _ => &[],
    }
}

fn detail_issue(parameters: &Photographic) -> Option<ReviewIssue> {
    use crate::DetailKind;
    let Photographic::Detail { kind, .. } = parameters else {
        return None;
    };
    match kind {
        DetailKind::Sharpening | DetailKind::Clarity | DetailKind::Texture => Some(SharpeningHalo),
        DetailKind::LuminanceNoiseReduction | DetailKind::ChromaNoiseReduction => Some(TextureLoss),
    }
}

fn checks(op: &Operation, status: ReviewCheckStatus, detail: &str) -> Vec<ReviewCheck> {
    issues(op)
        .iter()
        .map(|&issue| ReviewCheck {
            issue,
            status,
            detail: Some(detail.into()),
        })
        .collect()
}

pub(super) fn supported(op: &Operation) -> bool {
    !issues(op).is_empty()
}

pub(super) fn failed_checks(op: &Operation) -> Vec<ReviewCheck> {
    checks(
        op,
        Unevaluated,
        "The operation input or dependency could not be evaluated.",
    )
}

pub(super) fn inactive_checks(op: &Operation) -> Vec<ReviewCheck> {
    checks(
        op,
        Unevaluated,
        "The operation is disabled or has no effective change.",
    )
}

pub(super) fn unsupported_checks() -> Vec<ReviewCheck> {
    [
        MaskBoundaryLeakage,
        IncompleteCoverage,
        ExternalPatchSeam,
        ExternalPatchMisalignment,
        TextureLoss,
        SharpeningHalo,
        HealingArtifact,
        HairResidual,
        HairDirectionDiscontinuity,
        GeometricDeformation,
        SkinToneDiscontinuity,
        Clipping,
        ExternalPatchMismatch,
        ProtectionConflict,
        LimitedCorrection,
    ]
    .into_iter()
    .map(|issue| ReviewCheck {
        issue,
        status: Unsupported,
        detail: Some("This operation type has no batch review diagnostic.".into()),
    })
    .collect()
}

pub(super) fn evidence_floor(issue: ReviewIssue) -> f64 {
    match issue {
        ProtectionViolation | OutsideMaskChange | MaskBoundaryLeakage => f64::from(COLOR_DELTA),
        ExternalPatchSeam | HealingArtifact => f64::from(SEAM_DELTA),
        IncompleteCoverage => 0.4,
        ExternalPatchMisalignment => 0.38,
        TextureLoss => 0.28,
        SharpeningHalo => 0.006,
        GeometricDeformation => 0.5,
        HairResidual => 0.025,
        HairDirectionDiscontinuity => 0.075,
        SkinToneDiscontinuity => 0.025,
        Clipping => 1.0,
        ExternalPatchMismatch => 0.028,
        ProtectionConflict => 0.4,
        LimitedCorrection => 1.0,
    }
}

struct SourceMask {
    width: u32,
    height: u32,
    values: Vec<f32>,
    bounds: Option<PixelRegion>,
}

impl SourceMask {
    fn load(review: &OperationReview<'_>, record: &ResolvedMask) -> Result<Self> {
        selection::check_photo(record, review.photo)?;
        Ok(Self {
            width: record.width,
            height: record.height,
            values: selection::load(review.project, record)?,
            bounds: record.bounds,
        })
    }

    fn read(review: &OperationReview<'_>, id: Uuid) -> Result<Self> {
        Self::load(review, &selection::mask_in(&review.project.db, id)?)
    }

    fn at(&self, point: Point) -> f32 {
        selection::sample(&self.values, self.width, self.height, point)
    }
}

#[derive(Default)]
pub(super) struct Protections {
    exclusions: Vec<SourceMask>,
    rules: Vec<(SourceMask, Protection)>,
}

impl Protections {
    fn read(review: &OperationReview<'_>, for_coverage: bool) -> Result<Self> {
        let Some(mask) = review.masks else {
            return Ok(Self::default());
        };
        Ok(Self {
            exclusions: if for_coverage {
                mask.exclusions
                    .iter()
                    .map(|&id| SourceMask::read(review, id))
                    .collect::<Result<_>>()?
            } else {
                vec![]
            },
            rules: mask
                .protections
                .iter()
                .filter(|rule| for_coverage || rule.mode == ProtectionMode::Hard)
                .map(|&rule| Ok((SourceMask::read(review, rule.mask)?, rule)))
                .collect::<Result<_>>()?,
        })
    }

    pub(super) fn hard(&self, point: Point) -> bool {
        self.rules
            .iter()
            .any(|(mask, rule)| rule.mode == ProtectionMode::Hard && mask.at(point) >= 0.5)
    }

    fn excluded(&self, point: Point) -> bool {
        self.exclusions.iter().any(|mask| mask.at(point) > 0.05)
            || self.rules.iter().any(|(mask, rule)| {
                rule.mode == ProtectionMode::Soft && mask.at(point) * rule.strength > 0.05
            })
            || self.hard(point)
    }
}

struct Intent {
    expected: Option<SourceMask>,
    excluded: Vec<SourceMask>,
    explicit: bool,
    unavailable: bool,
}

fn load_intent(review: &OperationReview<'_>, masks: IntentMasks<'_>) -> Result<Intent> {
    let mut unavailable = false;
    let mut load = |id| -> Result<Option<SourceMask>> {
        let mask = selection::mask_in(&review.project.db, id)?;
        let fresh = mask
            .color_dependencies
            .iter()
            .chain(&mask.semantic_dependencies)
            .all(|dep| {
                review.stages[..=review.index].iter().any(|stage| {
                    stage.key == dep.stage_key && stage.transform_id == dep.transform_id
                })
            });
        if !fresh || mask.status != MaskStatus::Ready || review.stage().deformation_key.is_some() {
            unavailable = true;
            return Ok(None);
        }
        SourceMask::load(review, &mask).map(Some)
    };
    let expected = masks.expected.map(&mut load).transpose()?.flatten();
    let mut excluded = Vec::new();
    for &id in masks.excluded {
        excluded.extend(load(id)?);
    }
    Ok(Intent {
        expected,
        excluded,
        explicit: masks.explicit,
        unavailable,
    })
}

pub(super) struct Frame {
    pub input: Raster,
    pub patch: Option<ReviewPatch>,
    pub protections: Protections,
    warp: Option<WarpDiagnostics>,
}

impl Frame {
    pub(super) fn input_at(&self, x: u32, y: u32) -> Pixel {
        self.input.pixels[(y * self.input.width + x) as usize]
    }

    pub(super) fn output_at(&self, x: u32, y: u32) -> Pixel {
        self.patch_at(x, y)
            .map_or_else(|| self.input_at(x, y), |(patch, i)| patch.output.pixels[i])
    }

    pub(super) fn weight_at(&self, x: u32, y: u32) -> f32 {
        self.patch_at(x, y)
            .map_or(0.0, |(patch, i)| patch.weights[i])
    }

    pub(super) fn patch_at(&self, x: u32, y: u32) -> Option<(&ReviewPatch, usize)> {
        let patch = self.patch.as_ref()?;
        let area = patch.area;
        if x < area.x || y < area.y || x >= area.x + area.width || y >= area.y + area.height {
            return None;
        }
        Some((patch, ((y - area.y) * area.width + x - area.x) as usize))
    }
}

pub(super) fn frame(
    review: &OperationReview<'_>,
    intent: Option<IntentMasks<'_>>,
) -> Result<Frame> {
    let stage = review.stage();
    review.project.check_operation_dependencies(
        review.photo,
        review.op,
        &review.stages[..=review.index],
    )?;
    let (input, _) = review.project.render_prefix_scaled(
        review.photo,
        review.revision.clone(),
        review.index,
        None,
    )?;
    let mut warp = None;
    let strength = review.revision.graph.operation_strength(review.op);
    let patch = match &review.op.adjustment {
        Adjustment::Localized { masks, .. } => {
            let weights = selection::sample_local(review.project, &input, stage.geometry, masks)?;
            Some(adjusted_frame(&input, review.op, strength, weights)?)
        }
        Adjustment::Photographic {
            mask: Some(mask), ..
        } => {
            let weights = crate::pipeline::photographic_mask_weights(mask, &input, stage.geometry)?;
            Some(adjusted_frame(&input, review.op, strength, weights)?)
        }
        Adjustment::Exposure { .. } | Adjustment::Photographic { mask: None, .. } => {
            crate::resource::check_pixels(
                input.width,
                input.height,
                frame_bytes_per_pixel(review.op),
            )?;
            let weights = vec![1.0; input.pixels.len()];
            Some(adjusted_frame(&input, review.op, strength, weights)?)
        }
        Adjustment::ExternalPatch { parameters, .. } => Some(crate::external::patch::review_patch(
            review.project,
            &input,
            stage,
            review.op,
            parameters,
        )?),
        Adjustment::Retouch { .. } => {
            let (patch, measured_warp) = crate::retouch::review_patch(
                review.project,
                review.photo,
                &input,
                review.op,
                strength,
            )?;
            warp = measured_warp;
            patch
        }
        _ => unreachable!("only supported operations have a review frame"),
    };
    let source_pixels =
        u64::from(review.photo.source.width) * u64::from(review.photo.source.height);
    let operation_pixels = input.pixels.len() as u64;
    let patch_pixels = patch.as_ref().map_or(0, |p| p.weights.len()) as u64;
    let coverage = intent.is_some();
    let protected = review.masks.map_or(0, |m| {
        if coverage {
            m.exclusions.len() + m.protections.len()
        } else {
            m.protections
                .iter()
                .filter(|p| p.mode == ProtectionMode::Hard)
                .count()
        }
    });
    let references =
        protected + intent.map_or(0, |m| usize::from(m.expected.is_some()) + m.excluded.len());
    crate::resource::check_bytes(
        16 * operation_pixels + 20 * patch_pixels + 4 * source_pixels * references as u64,
    )?;
    let protections = Protections::read(review, coverage)?;
    Ok(Frame {
        input,
        patch,
        protections,
        warp,
    })
}

pub(super) fn frame_bytes_per_pixel(op: &Operation) -> u64 {
    match &op.adjustment {
        Adjustment::Localized {
            parameters: Photographic::Detail { .. },
            ..
        }
        | Adjustment::Photographic {
            parameters: Photographic::Detail { .. },
            ..
        } => 52,
        _ => 36,
    }
}

fn adjusted_frame(
    input: &Raster,
    op: &Operation,
    strength: f64,
    mut weights: Vec<f32>,
) -> Result<ReviewPatch> {
    crate::resource::check_pixels(input.width, input.height, frame_bytes_per_pixel(op))?;
    let mut output = Raster {
        pixels: input.pixels.clone(),
        width: input.width,
        height: input.height,
    };
    match &op.adjustment {
        Adjustment::Exposure { ev } => adjustment::apply_exposure(&mut output, *ev, strength, None),
        Adjustment::Photographic { parameters, .. } | Adjustment::Localized { parameters, .. } => {
            adjustment::apply(&mut output, parameters, strength as f32, Some(&weights));
        }
        _ => unreachable!("reviewed photographic operation"),
    }
    weights
        .iter_mut()
        .for_each(|weight| *weight *= strength as f32);
    Ok(ReviewPatch {
        area: bounds(input),
        output,
        weights,
        repair_issues: vec![],
        alignment: vec![],
        limited_regions: vec![],
        unresolved_repair: None,
        displacement: None,
    })
}

fn bounds(raster: &Raster) -> PixelRegion {
    PixelRegion {
        x: 0,
        y: 0,
        width: raster.width,
        height: raster.height,
    }
}

pub(super) fn expand(area: PixelRegion, context: u32, bounds: PixelRegion) -> PixelRegion {
    let x = area.x.saturating_sub(context);
    let y = area.y.saturating_sub(context);
    PixelRegion {
        x,
        y,
        width: (area.x + area.width + context).min(bounds.width) - x,
        height: (area.y + area.height + context).min(bounds.height) - y,
    }
}

pub(super) fn map_point(geometry: Geometry, transform: Homography, point: Point) -> Result<Point> {
    let point = transform.map(point)?;
    geometry.lens.map_or(Ok(point), |lens| lens.distort(point))
}

fn rgb(pixel: Pixel) -> [f32; 3] {
    [pixel[0], pixel[1], pixel[2]]
}

fn delta(a: Pixel, b: Pixel) -> [f32; 3] {
    std::array::from_fn(|i| (b[i] - a[i]).abs())
}

fn magnitude(a: Pixel, b: Pixel) -> f32 {
    delta(a, b).into_iter().fold(0.0, f32::max)
}

fn discontinuity(a: Pixel, b: Pixel, c: Pixel, d: Pixel) -> f32 {
    (0..3)
        .map(|i| ((d[i] - c[i]) - (b[i] - a[i])).abs())
        .fold(0.0, f32::max)
}

fn point(x: u32, y: u32) -> Point {
    Point {
        x: f64::from(x) + 0.5,
        y: f64::from(y) + 0.5,
    }
}

#[derive(Default)]
struct Cell {
    region: Option<PixelRegion>,
    samples: u64,
    sum: f64,
    peak: f32,
    details: BTreeMap<&'static str, f64>,
}

fn union(a: PixelRegion, b: PixelRegion) -> PixelRegion {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    PixelRegion {
        x,
        y,
        width: (a.x + a.width).max(b.x + b.width) - x,
        height: (a.y + a.height).max(b.y + b.height) - y,
    }
}

impl Cell {
    fn add(&mut self, region: PixelRegion, value: f32, details: &[(&'static str, f64)]) {
        self.region = Some(self.region.map_or(region, |bounds| union(bounds, region)));
        self.samples += 1;
        self.sum += f64::from(value);
        self.peak = self.peak.max(value);
        for &(name, value) in details {
            *self.details.entry(name).or_default() += value;
        }
    }

    fn merge(&mut self, other: Self) {
        if let Some(region) = other.region {
            self.region = Some(self.region.map_or(region, |bounds| union(bounds, region)));
        }
        self.samples += other.samples;
        self.sum += other.sum;
        self.peak = self.peak.max(other.peak);
        for (name, value) in other.details {
            *self.details.entry(name).or_default() += value;
        }
    }

    fn candidate(
        self,
        issue: ReviewIssue,
        assessment: ReviewAssessment,
        stride: u32,
        unit: &str,
    ) -> Option<Candidate> {
        Some(Candidate {
            issue,
            assessment,
            region: self.region?,
            repair_issue: None,
            measurement: ReviewMeasurement {
                samples: self.samples,
                sample_stride: stride,
                mean_magnitude: self.sum / self.samples as f64,
                peak_magnitude: self.peak,
                magnitude_unit: unit.into(),
                details: self
                    .details
                    .into_iter()
                    .map(|(k, v)| (k.to_owned(), v / self.samples as f64))
                    .collect(),
            },
        })
    }
}

// Connect nearby marked tiles but keep each finding small enough for practical native inspection.
struct Observations {
    cells: BTreeMap<(ReviewIssue, ReviewAssessment, u32, u32), Cell>,
    stride: u32,
    tile: u32,
}

impl Observations {
    fn record(
        &mut self,
        issue: ReviewIssue,
        assessment: ReviewAssessment,
        x: u32,
        y: u32,
        value: f32,
        details: &[(&'static str, f64)],
    ) {
        self.cells
            .entry((issue, assessment, x / self.tile, y / self.tile))
            .or_default()
            .add(
                PixelRegion {
                    x,
                    y,
                    width: 1,
                    height: 1,
                },
                value,
                details,
            );
    }

    fn regions(mut self) -> Vec<Candidate> {
        let mut output = Vec::new();
        while let Some(((issue, assessment, x, y), mut cell)) = self.cells.pop_first() {
            let max_edge = (self.tile * 4).max(192);
            let mut queue = VecDeque::from([(x, y)]);
            while let Some((x, y)) = queue.pop_front() {
                for v in y.saturating_sub(1)..=y + 1 {
                    for u in x.saturating_sub(1)..=x + 1 {
                        let key = (issue, assessment, u, v);
                        if let Some(next) = self.cells.get(&key)
                            && let (Some(current), Some(neighbor)) = (cell.region, next.region)
                        {
                            let combined = union(current, neighbor);
                            if combined.width <= max_edge && combined.height <= max_edge {
                                cell.merge(self.cells.remove(&key).expect("observed tile exists"));
                                queue.push_back((u, v));
                            }
                        }
                    }
                }
            }
            let minimum = match (issue, assessment) {
                (Clipping, _) => 8,
                (_, Confirmed) => 1,
                (IncompleteCoverage, _) => 12,
                (TextureLoss, _) => 16,
                (_, Uncertain) => 8,
                _ => 5,
            };
            if cell.samples >= minimum {
                let unit = match issue {
                    IncompleteCoverage => "coverage_weight_gap",
                    TextureLoss => "relative_high_frequency_energy_loss",
                    SharpeningHalo => "linear_rec2020_luminance_overshoot_increase",
                    Clipping => "new_clipping_sample",
                    ProtectionConflict => "expected_coverage_at_blocked_sample",
                    SkinToneDiscontinuity | ExternalPatchMismatch => {
                        "oklab_boundary_or_laplacian_delta"
                    }
                    HairResidual => "oklab_lightness_ridge_contrast",
                    HairDirectionDiscontinuity => "oklab_directional_gradient_delta",
                    _ => "linear_rec2020_channel_delta",
                };
                output.extend(cell.candidate(issue, assessment, self.stride, unit));
            }
        }
        output
    }
}

fn hard_protection_violations(
    frame: &Frame,
    patch: &ReviewPatch,
    map: impl Fn(u32, u32) -> Option<Point>,
) -> Vec<Candidate> {
    if !frame
        .protections
        .rules
        .iter()
        .any(|(_, rule)| rule.mode == ProtectionMode::Hard)
    {
        return Vec::new();
    }
    let mut observations = Observations {
        cells: BTreeMap::new(),
        stride: 1,
        tile: 24,
    };
    let area = patch.area;
    for y in area.y..area.y + area.height {
        for x in area.x..area.x + area.width {
            let before = frame.input_at(x, y);
            let after = patch.output.pixels[((y - area.y) * area.width + x - area.x) as usize];
            if before != after && map(x, y).is_some_and(|point| frame.protections.hard(point)) {
                observations.record(
                    ProtectionViolation,
                    Confirmed,
                    x,
                    y,
                    magnitude(before, after),
                    &[],
                );
            }
        }
    }
    observations.regions()
}

fn scan_stride(area: PixelRegion) -> u32 {
    let pixels = f64::from(area.width) * f64::from(area.height);
    (pixels / 900_000.0).sqrt().ceil().max(1.0) as u32
}

pub(super) fn scan(review: &OperationReview<'_>, intent: Option<IntentMasks<'_>>) -> Result<Scan> {
    let mut result = Scan::default();
    let frame = frame(review, intent)?;
    let intent = intent.map(|masks| load_intent(review, masks)).transpose()?;
    for &issue in issues(review.op) {
        let (status, detail) = match issue {
            ProtectionConflict
                if intent
                    .as_ref()
                    .is_none_or(|i| !i.explicit || i.expected.is_none()) =>
            {
                (
                    Unevaluated,
                    Some("A protection conflict requires independently declared treatment intent."),
                )
            }
            IncompleteCoverage if intent.as_ref().is_none_or(|i| i.expected.is_none()) => (
                Unevaluated,
                Some("Coverage requires a usable expected mask or a resolved semantic parent."),
            ),
            MaskBoundaryLeakage if intent.as_ref().is_some_and(|i| i.unavailable) => (
                Evaluated,
                Some(
                    "The saved reference was stale, empty or needed review. Only usable references and photographic edge evidence were evaluated.",
                ),
            ),
            MaskBoundaryLeakage
                if intent
                    .as_ref()
                    .is_none_or(|i| i.expected.is_none() && i.excluded.is_empty()) =>
            {
                (
                    Evaluated,
                    Some(
                        "Only photographic edge evidence was evaluated. There is no independent selection intent.",
                    ),
                )
            }
            ProtectionViolation => (
                Evaluated,
                Some(
                    "Compares changed pixels in the rendered operation footprint against hard protection.",
                ),
            ),
            ExternalPatchMisalignment => (
                Evaluated,
                Some(
                    "Tests local translations of up to four native pixels on stable, textured boundary details.",
                ),
            ),
            _ => (Evaluated, None),
        };
        result.check(issue, status, detail);
    }
    let Some(patch) = &frame.patch else {
        let effect = ReviewSampledEffect {
            sample_stride: 1,
            changed_samples: 0,
            unchanged_weighted_samples: 0,
        };
        result.sampled_effect = Some(effect);
        if let Some(check) = result
            .checks
            .iter_mut()
            .find(|c| c.issue == IncompleteCoverage)
        {
            check.status = Unevaluated;
            check.detail = Some("The operation produced no supported region.".into());
        }
        return Ok(result);
    };
    let expected_bounds = intent
        .as_ref()
        .and_then(|i| i.expected.as_ref())
        .and_then(|mask| mask.bounds);
    // R4 skin and frequency operations render only the target support on the source grid.
    // Compare the expected mask too, including parts lying entirely outside that support.
    let area = if matches!(&review.op.adjustment, Adjustment::Retouch { .. }) {
        expected_bounds.map_or(patch.area, |expected| union(patch.area, expected))
    } else {
        patch.area
    };
    let stride = scan_stride(area);
    let tile = (stride * 16).clamp(24, 128);
    let mut samples = Observations {
        cells: BTreeMap::new(),
        stride,
        tile,
    };
    let mut covered = 0_u64;
    let mut effect = ReviewSampledEffect {
        sample_stride: stride,
        changed_samples: 0,
        unchanged_weighted_samples: 0,
    };
    let geom = review.stage().geometry;
    let transform = geom.pixels_to_source()?;
    let checks = issues(review.op);
    let check_locality = checks.contains(&OutsideMaskChange);
    let check_texture = checks.contains(&TextureLoss);
    let check_halo = checks.contains(&SharpeningHalo);
    let check_hair = checks.contains(&HairResidual);
    let check_clipping = checks.contains(&Clipping);
    let check_skin = checks.contains(&SkinToneDiscontinuity);
    let boundary_issue = checks
        .iter()
        .copied()
        .find(|issue| matches!(issue, ExternalPatchSeam | HealingArtifact));
    let strength = diagnosis::effect(review).effective_strength as f32;
    let broad_boundary = match &review.op.adjustment {
        Adjustment::ExternalPatch { parameters, .. } if parameters.blend.feather_pixels >= 12.0 => {
            Some(
                (parameters.blend.feather_pixels / 3.0)
                    .round()
                    .clamp(5.0, 24.0) as i32,
            )
        }
        _ => None,
    };
    let mut alignment = BTreeMap::<(u32, u32), Alignment>::new();
    let start = (area.x + stride / 2, area.y + stride / 2);

    for y in (start.1.min(area.y + area.height - 1)..area.y + area.height).step_by(stride as usize)
    {
        for x in
            (start.0.min(area.x + area.width - 1)..area.x + area.width).step_by(stride as usize)
        {
            let before = frame.input_at(x, y);
            let after = frame.output_at(x, y);
            let change = magnitude(before, after);
            let weight = frame.weight_at(x, y);
            let source = (check_locality || review.masks.is_some() || intent.is_some())
                .then(|| map_point(geom, transform, point(x, y)).ok())
                .flatten();
            if before != after {
                effect.changed_samples += 1;
                if check_clipping {
                    clipping_check(&mut samples, (x, y), before, after);
                }
                if check_locality
                    && weight <= 0.0
                    && !source.is_some_and(|p| frame.protections.hard(p))
                {
                    samples.record(OutsideMaskChange, Confirmed, x, y, change, &[]);
                }
            } else if weight > MASK_EPSILON {
                effect.unchanged_weighted_samples += 1;
            }
            if check_skin && weight > MASK_EPSILON {
                skin_boundary(&mut samples, &frame, x, y, strength);
            }
            if let Some(intent) = &intent {
                covered += u64::from(local_checks(
                    &mut samples,
                    &frame,
                    intent,
                    (x, y),
                    source,
                    (weight / strength, change),
                    strength,
                ));
            }
            if check_hair
                && weight >= 0.18
                && x >= 2
                && y >= 2
                && x + 2 < frame.input.width
                && y + 2 < frame.input.height
            {
                let (before, residual, gradient) = crate::retouch::ridge_diagnostic(
                    x,
                    y,
                    |x, y| adjustment::oklab(rgb(frame.input_at(x, y)))[0],
                    |x, y| adjustment::oklab(rgb(frame.output_at(x, y)))[0],
                );
                if crate::retouch::is_residual(before, residual) {
                    samples.record(
                        HairResidual,
                        Suspected,
                        x,
                        y,
                        residual,
                        &[("before_ridge_contrast", f64::from(before))],
                    );
                }
                if gradient > 0.075 {
                    samples.record(HairDirectionDiscontinuity, Suspected, x, y, gradient, &[]);
                }
            }
            if check_halo && weight >= 0.15 {
                halo_check(&mut samples, &frame, x, y);
            }
            if let Some(issue) = boundary_issue {
                let edge =
                    boundary_checks(&mut samples, &frame, (x, y), issue, stride, broad_boundary);
                if issue == ExternalPatchSeam && edge && weight >= 0.28 && x % (stride * 2) < stride
                {
                    alignment
                        .entry((x / (tile * 2), y / (tile * 2)))
                        .or_default()
                        .observe(&frame, x, y);
                }
            } else if check_texture && weight >= 0.15 {
                texture_check(&mut samples, &frame, x, y);
            }
        }
    }

    result.sampled_effect = Some(effect);
    result.candidates = samples.regions();
    result
        .candidates
        .extend(hard_protection_violations(&frame, patch, |x, y| {
            map_point(geom, transform, point(x, y)).ok()
        }));
    if covered < 10 {
        result.candidates.retain(|f| f.issue != IncompleteCoverage);
        if intent.as_ref().is_some_and(|i| i.expected.is_some()) {
            for check in &mut result.checks {
                if check.issue == IncompleteCoverage {
                    check.status = Unevaluated;
                    check.detail = Some("Too few visibly adjusted samples inside the expected region to compare coverage.".into());
                }
            }
        }
    } else {
        for item in result
            .candidates
            .iter_mut()
            .filter(|f| f.issue == IncompleteCoverage)
        {
            item.measurement
                .details
                .insert("comparable_treated_samples".into(), covered as f64);
        }
    }

    let tested_alignment = alignment.values().map(|tile| tile.samples).sum::<u64>();
    result.candidates.extend(merge_alignment(alignment, stride));
    let measured_context = patch
        .alignment
        .iter()
        .map(|tile| tile.matched)
        .sum::<usize>();
    for tile in &patch.alignment {
        if tile.status != crate::AlignmentRegionStatus::Displaced {
            continue;
        }
        let [x, y] = tile.median_offset_pixels.unwrap_or_default();
        let r = tile.median_residual_pixels.unwrap_or_default();
        result.candidates.push(Candidate {
            repair_issue: None,
            issue: ExternalPatchMisalignment,
            assessment: Suspected,
            region: PixelRegion {
                x: tile.region.x + patch.area.x,
                y: tile.region.y + patch.area.y,
                ..tile.region
            },
            measurement: ReviewMeasurement {
                samples: tile.matched as u64,
                sample_stride: 1,
                mean_magnitude: r,
                peak_magnitude: r as f32,
                magnitude_unit: "local_correspondence_residual_pixels".into(),
                details: BTreeMap::from([
                    ("candidate_offset_x_pixels".into(), x),
                    ("candidate_offset_y_pixels".into(), y),
                    ("attempted_stable_features".into(), tile.attempted as f64),
                ]),
            },
        });
    }
    if tested_alignment < 12
        && measured_context < 8
        && let Some(check) = result
            .checks
            .iter_mut()
            .find(|c| c.issue == ExternalPatchMisalignment)
    {
        check.status = Unevaluated;
        check.detail = Some(
            "Insufficient intact texture at the patch boundary to compare local translations."
                .into(),
        );
    }

    for &region in &patch.limited_regions {
        result.candidates.push(Candidate {
            issue: LimitedCorrection,
            assessment: Confirmed,
            region,
            repair_issue: None,
            measurement: event_measurement("renderer_unresolved_region", 1),
        });
    }
    for issue in &patch.repair_issues {
        result.candidates.push(Candidate {
            issue: HealingArtifact,
            assessment: Confirmed,
            region: issue.bounds,
            repair_issue: Some(issue.clone()),
            measurement: event_measurement(UNRESOLVED_REPAIR, issue.skipped_pixels as u64),
        });
    }
    if let Some(warp) = frame.warp {
        if let Some(refinement) = &warp.refinement {
            let maximum_attenuation = refinement
                .strokes
                .iter()
                .filter(|stroke| stroke.requested_step_pixels > 0.05)
                .map(|stroke| 1.0 - stroke.protected_step_pixels / stroke.requested_step_pixels)
                .fold(0.0_f32, f32::max);
            let control_error = refinement
                .strokes
                .iter()
                .filter_map(|stroke| {
                    let control = stroke.control.as_ref()?;
                    let request = (control.source.x - control.requested_destination.x)
                        .hypot(control.source.y - control.requested_destination.y);
                    (request > 0.05).then_some(
                        (control.destination_error_pixels.unwrap_or(request) / request).min(1.0)
                            as f32,
                    )
                })
                .fold(0.0_f32, f32::max);
            let loss = (1.0 - refinement.field_scale)
                .max(maximum_attenuation)
                .max(control_error);
            let maximum_line = refinement
                .line_displacement_pixels
                .iter()
                .copied()
                .fold(0.0_f64, f64::max);
            if loss > 0.05
                || refinement.strain_review_cells > 0
                || !refinement.unresolved_contour_points.is_empty()
                || maximum_line > 0.15
            {
                let peak = loss.max(
                    (1.0 - refinement.minimum_principal_stretch)
                        .max(refinement.maximum_principal_stretch - 1.0),
                );
                result.candidates.push(Candidate {
                    repair_issue: None,
                    issue: GeometricDeformation,
                    assessment: Uncertain,
                    region: refinement
                        .attenuated_regions
                        .iter()
                        .min_by(|a, b| a.field_scale.total_cmp(&b.field_scale))
                        .map_or(area, |r| r.bounds),
                    measurement: ReviewMeasurement {
                        samples: refinement.assessed_cells,
                        sample_stride: 1,
                        mean_magnitude: f64::from(loss),
                        peak_magnitude: peak,
                        magnitude_unit: "constrained_field_diagnostics".into(),
                        details: BTreeMap::from([
                            ("minimum_jacobian".into(), f64::from(warp.min_jacobian)),
                            ("maximum_jacobian".into(), f64::from(warp.max_jacobian)),
                            (
                                "applied_field_scale".into(),
                                f64::from(refinement.field_scale),
                            ),
                            (
                                "maximum_explicit_control_error_fraction".into(),
                                f64::from(control_error),
                            ),
                            (
                                "minimum_principal_stretch".into(),
                                f64::from(refinement.minimum_principal_stretch),
                            ),
                            (
                                "maximum_principal_stretch".into(),
                                f64::from(refinement.maximum_principal_stretch),
                            ),
                            (
                                "strain_review_cells".into(),
                                refinement.strain_review_cells as f64,
                            ),
                            (
                                "unscaled_foldover_cells".into(),
                                refinement.unscaled_foldover_cells as f64,
                            ),
                            (
                                "unscaled_out_of_bounds_samples".into(),
                                refinement.unscaled_out_of_bounds_samples as f64,
                            ),
                            (
                                "protected_footprints_before_scaling".into(),
                                refinement.unscaled_protected_footprints as f64,
                            ),
                            (
                                "protection_attenuated_pixels".into(),
                                refinement.protection_attenuated_pixels as f64,
                            ),
                            (
                                "unresolved_contour_point_count".into(),
                                refinement.unresolved_contour_points.len() as f64,
                            ),
                            ("maximum_line_displacement_pixels".into(), maximum_line),
                        ]),
                    },
                });
            }
            return Ok(result);
        }

        let compression = 1.0 - warp.min_jacobian;
        let expansion = warp.max_jacobian - 1.0;
        let severity = compression.max(expansion);
        if warp.displaced_pixels > 0 && (warp.min_jacobian < 0.45 || warp.max_jacobian > 1.65) {
            result.candidates.push(Candidate {
                repair_issue: None,
                issue: GeometricDeformation,
                assessment: Uncertain,
                region: area,
                measurement: ReviewMeasurement {
                    samples: warp.displaced_pixels,
                    sample_stride: 1,
                    mean_magnitude: f64::from(severity),
                    peak_magnitude: severity,
                    magnitude_unit: "maximum_jacobian_deviation_from_one".into(),
                    details: BTreeMap::from([
                        ("minimum_jacobian".into(), f64::from(warp.min_jacobian)),
                        ("maximum_jacobian".into(), f64::from(warp.max_jacobian)),
                        (
                            "maximum_displacement_pixels".into(),
                            f64::from(warp.maximum_displacement),
                        ),
                    ]),
                },
            });
        }
    }
    Ok(result)
}

fn local_checks(
    observations: &mut Observations,
    frame: &Frame,
    intent: &Intent,
    (x, y): (u32, u32),
    source: Option<Point>,
    (weight, change): (f32, f32),
    strength: f32,
) -> bool {
    let reference = source.and_then(|p| intent.expected.as_ref().map(|mask| mask.at(p)));
    let protected = source.is_some_and(|p| frame.protections.excluded(p));
    let forbidden = source.is_some_and(|p| intent.excluded.iter().any(|mask| mask.at(p) >= 0.85));
    if !protected && weight >= 0.12 && change >= COLOR_DELTA {
        if forbidden || reference.is_some_and(|v| v < 0.12) {
            observations.record(
                MaskBoundaryLeakage,
                if intent.explicit {
                    Suspected
                } else {
                    Uncertain
                },
                x,
                y,
                change,
                &[
                    ("mean_effective_coverage_before_strength", f64::from(weight)),
                    (
                        "mean_expected_coverage",
                        f64::from(reference.unwrap_or(0.0)),
                    ),
                    ("excluded_reference_hit_fraction", f64::from(forbidden)),
                ],
            );
        } else if reference.is_none() && weight <= 0.85 {
            let base = frame.input_at(x, y);
            let edited = frame.output_at(x, y);
            let width = frame.input.width as i32;
            let height = frame.input.height as i32;
            let span = (observations.stride + 2) as i32;
            let edges = [(-span, 0), (span, 0), (0, -span), (0, span)];
            let strongest = edges
                .into_iter()
                .filter_map(|(dx, dy)| {
                    let (u, v) = (x as i32 + dx, y as i32 + dy);
                    if !(0..width).contains(&u) || !(0..height).contains(&v) {
                        return None;
                    }
                    let (u, v) = (u as u32, v as u32);
                    let other = frame.input_at(u, v);
                    let neighbor_weight = frame.weight_at(u, v) / strength;
                    let weight_step = neighbor_weight - weight;
                    let input_edge = magnitude(base, other);
                    let changed_edge = discontinuity(base, other, edited, frame.output_at(u, v));
                    (weight_step >= 0.05 && input_edge >= 0.14 && changed_edge >= 0.018)
                        .then_some((changed_edge, input_edge, weight_step))
                })
                .max_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((changed_edge, input_edge, weight_step)) = strongest {
                observations.record(
                    MaskBoundaryLeakage,
                    Uncertain,
                    x,
                    y,
                    change,
                    &[
                        ("strong_input_edge_delta", f64::from(input_edge)),
                        ("mean_edge_change", f64::from(changed_edge)),
                        ("mean_weight_step_across_edge", f64::from(weight_step)),
                    ],
                );
            }
        }
    }
    if protected
        && !forbidden
        && weight < 0.18
        && reference.is_some_and(|v| v >= 0.80)
        && intent.explicit
    {
        observations.record(
            ProtectionConflict,
            Confirmed,
            x,
            y,
            reference.unwrap_or_default(),
            &[("mean_relative_effective_weight", f64::from(weight))],
        );
    }
    if !protected && !forbidden && reference.is_some_and(|v| v >= 0.80) {
        if weight < 0.18 && change < COLOR_DELTA / 2.0 {
            observations.record(
                IncompleteCoverage,
                if intent.explicit {
                    Suspected
                } else {
                    Uncertain
                },
                x,
                y,
                reference.unwrap_or_default() - weight,
                &[
                    ("mean_relative_effective_weight", f64::from(weight)),
                    ("mean_pixel_change", f64::from(change)),
                ],
            );
        }
        return weight >= 0.55 && change >= COLOR_DELTA;
    }
    false
}

fn boundary_checks(
    observations: &mut Observations,
    frame: &Frame,
    (x, y): (u32, u32),
    issue: ReviewIssue,
    stride: u32,
    broad_boundary: Option<i32>,
) -> bool {
    let weight = frame.weight_at(x, y);
    if weight <= MASK_EPSILON {
        return false;
    }
    let base = frame.input_at(x, y);
    let edited = frame.output_at(x, y);
    if magnitude(base, edited) < COLOR_DELTA / 2.0 {
        return false;
    }
    let mut strongest = 0.0_f32;
    let mut input_edge = 0.0_f32;
    let mut measured_span = 0;
    let mut luma_jump = 0.0;
    let mut matched_edge = None;
    let mut edge = false;
    let native_span = stride.max(3) as i32;
    for span in std::iter::once(native_span)
        .chain(broad_boundary.filter(|&s| s > native_span && weight < 0.9))
    {
        let floor = if span == native_span {
            SEAM_DELTA
        } else {
            SEAM_DELTA * 1.7
        };
        for (dx, dy) in [(-span, 0), (span, 0), (0, -span), (0, span)] {
            let (u, v) = (x as i32 + dx, y as i32 + dy);
            if !(0..frame.input.width as i32).contains(&u)
                || !(0..frame.input.height as i32).contains(&v)
            {
                continue;
            }
            let (u, v) = (u as u32, v as u32);
            let other_weight = frame.weight_at(u, v);
            if weight - other_weight < 0.18 {
                continue;
            }
            edge = true;
            let original = frame.input_at(u, v);
            let outcome = frame.output_at(u, v);
            let jump = discontinuity(base, original, edited, outcome);
            if jump >= floor && jump > strongest {
                strongest = jump;
                input_edge = magnitude(base, original);
                measured_span = span;
                matched_edge = Some((u, v));
                let luma = |p| adjustment::luminance(rgb(p));
                luma_jump = ((luma(outcome) - luma(edited)) - (luma(original) - luma(base))).abs();
            }
        }
    }
    if measured_span > 0 {
        observations.record(
            issue,
            Suspected,
            x,
            y,
            strongest,
            &[
                ("mean_preexisting_edge_delta", f64::from(input_edge)),
                ("mean_effective_weight", f64::from(weight)),
                ("mean_luminance_step_delta", f64::from(luma_jump)),
                ("comparison_span_pixels", f64::from(measured_span)),
            ],
        );
    }
    if issue == ExternalPatchSeam && edge {
        let (chroma, lightness) =
            matched_edge.map_or((0.0, 0.0), |other| lab_boundary(frame, (x, y), other));
        let texture = patch_texture_mismatch(frame, x, y);
        if chroma >= 0.028 || lightness >= 0.065 || texture >= 0.010 {
            observations.record(
                ExternalPatchMismatch,
                Suspected,
                x,
                y,
                chroma.max(lightness).max(texture),
                &[
                    ("oklab_chroma_step_delta", f64::from(chroma)),
                    ("oklab_lightness_step_delta", f64::from(lightness)),
                    ("absolute_texture_amplitude_change", f64::from(texture)),
                ],
            );
        }
    }
    edge
}

fn patch_texture_mismatch(frame: &Frame, x: u32, y: u32) -> f32 {
    if x < 3 || y < 3 || x + 3 >= frame.input.width || y + 3 >= frame.input.height {
        return 0.0;
    }
    let luma = |p| adjustment::luminance(rgb(p));
    let before = texture_amplitude(x, y, |u, v| luma(frame.input_at(u, v)));
    let after = texture_amplitude(x, y, |u, v| luma(frame.output_at(u, v)));
    let difference = (before - after).abs();
    if difference >= 0.55 * before.max(after) {
        difference
    } else {
        0.0
    }
}

pub(super) fn new_clipping(before: Pixel, after: Pixel) -> (bool, bool) {
    if before[3] < 0.99 || after[3] < 0.99 || before == after {
        return (false, false);
    }
    let clipping = |p: Pixel| crate::sampling::clipping(rgb(p).map(|v| v / p[3]));
    let (old_black, old_white) = clipping(before);
    let (new_black, new_white) = clipping(after);
    (new_black && !old_black, new_white && !old_white)
}

fn clipping_check(samples: &mut Observations, (x, y): (u32, u32), before: Pixel, after: Pixel) {
    let (black, white) = new_clipping(before, after);
    if black || white {
        samples.record(
            Clipping,
            Confirmed,
            x,
            y,
            1.0,
            &[
                ("fraction_new_black_clipping", f64::from(black)),
                ("fraction_new_highlight_clipping", f64::from(white)),
            ],
        );
    }
}

fn lab_boundary(frame: &Frame, (x, y): (u32, u32), (u, v): (u32, u32)) -> (f32, f32) {
    let lab = |p| adjustment::oklab(rgb(p));
    let a = lab(frame.input_at(x, y));
    let b = lab(frame.input_at(u, v));
    let c = lab(frame.output_at(x, y));
    let d = lab(frame.output_at(u, v));
    let old = (a[1] - b[1]).hypot(a[2] - b[2]);
    let new = (c[1] - d[1]).hypot(c[2] - d[2]);
    (new - old, (c[0] - d[0]).abs() - (a[0] - b[0]).abs())
}

fn skin_boundary(samples: &mut Observations, frame: &Frame, x: u32, y: u32, strength: f32) {
    let weight = frame.weight_at(x, y);
    if weight < 0.20 * strength {
        return;
    }
    let native_span = samples.stride.max(3) as i32;
    let skin = |x, y| {
        let p = frame.input_at(x, y);
        let rgb = rgb(p);
        p[3] >= 0.99
            && crate::retouch::harmonize::skin_color(rgb, adjustment::luminance(rgb), || {
                adjustment::oklab(rgb)
            })
            .is_some()
    };
    let crosses_mask = |u, v| weight - frame.weight_at(u, v) >= 0.18 * strength;
    let mut checked_center = false;
    let mut strongest = (0.0_f32, 0.0_f32, 0.0_f32);
    for (dx, dy) in [
        (-native_span, 0),
        (native_span, 0),
        (0, -native_span),
        (0, native_span),
    ] {
        let (u, v) = (x as i32 + dx, y as i32 + dy);
        if !(0..frame.input.width as i32).contains(&u)
            || !(0..frame.input.height as i32).contains(&v)
        {
            continue;
        }
        let (u, v) = (u as u32, v as u32);
        if !crosses_mask(u, v) {
            continue;
        }
        if !checked_center {
            if !skin(x, y) {
                return;
            }
            checked_center = true;
        }
        if !skin(u, v) {
            continue;
        }
        let (chroma, lightness) = lab_boundary(frame, (x, y), (u, v));
        let magnitude = chroma.max(lightness);
        if (chroma >= 0.025 || lightness >= 0.040) && magnitude > strongest.0 {
            strongest = (magnitude, chroma, lightness);
        }
    }
    let (magnitude, chroma, lightness) = strongest;
    if magnitude > 0.0 {
        samples.record(
            SkinToneDiscontinuity,
            Suspected,
            x,
            y,
            magnitude,
            &[
                ("oklab_chroma_step_delta", f64::from(chroma)),
                ("oklab_lightness_step_delta", f64::from(lightness)),
            ],
        );
    }
}

pub(super) fn event_measurement(unit: &str, samples: u64) -> ReviewMeasurement {
    ReviewMeasurement {
        samples,
        sample_stride: 1,
        mean_magnitude: 1.0,
        peak_magnitude: 1.0,
        magnitude_unit: unit.into(),
        details: BTreeMap::new(),
    }
}

pub(crate) fn texture_amplitude(x: u32, y: u32, get: impl Fn(u32, u32) -> f32) -> f32 {
    let mut sum = 0.0;
    for v in y - 2..=y + 2 {
        for u in x - 2..=x + 2 {
            let center = get(u, v);
            sum += (center
                - (get(u - 1, v) + get(u + 1, v) + get(u, v - 1) + get(u, v + 1)) * 0.25)
                .abs();
        }
    }
    sum / 25.0
}

fn halo_check(samples: &mut Observations, frame: &Frame, x: u32, y: u32) {
    use crate::quality::{edge_overshoot_increase, opaque};
    if x == 0 || y == 0 || x + 1 >= frame.input.width || y + 1 >= frame.input.height {
        return;
    }
    let ramp = |get: &dyn Fn(u32, u32) -> Pixel| {
        let lightness = |x, y| opaque(get(x, y)).map(adjustment::luminance);
        Some((
            lightness(x, y)?,
            [
                lightness(x - 1, y)?,
                lightness(x + 1, y)?,
                lightness(x, y - 1)?,
                lightness(x, y + 1)?,
            ],
        ))
    };
    let (Some((before, prior)), Some((after, current))) = (
        ramp(&|x, y| frame.input_at(x, y)),
        ramp(&|x, y| frame.output_at(x, y)),
    ) else {
        return;
    };
    let delta = edge_overshoot_increase(before, after, prior, current);
    if f64::from(delta) >= evidence_floor(SharpeningHalo) {
        samples.record(SharpeningHalo, Suspected, x, y, delta, &[]);
    }
}

fn texture_check(samples: &mut Observations, frame: &Frame, x: u32, y: u32) {
    if x < 3 || y < 3 || x + 3 >= frame.input.width || y + 3 >= frame.input.height {
        return;
    }
    let luma = |p| adjustment::luminance(rgb(p));
    let old = texture_amplitude(x, y, |x, y| luma(frame.input_at(x, y)));
    let new = texture_amplitude(x, y, |x, y| luma(frame.output_at(x, y)));
    // R7's mean absolute four-neighbor Laplacian, divided by four.
    if old > 0.008 && new < old * 0.72 {
        samples.record(
            TextureLoss,
            Uncertain,
            x,
            y,
            1.0 - new / old,
            &[
                ("input_mean_abs_laplacian_over_four", f64::from(old)),
                ("output_mean_abs_laplacian_over_four", f64::from(new)),
            ],
        );
    }
}

fn merge_alignment(alignment: BTreeMap<(u32, u32), Alignment>, stride: u32) -> Vec<Candidate> {
    let mut tiles: BTreeMap<_, _> = alignment
        .into_iter()
        .filter_map(|(coordinate, tile)| {
            tile.finish(stride).map(|candidate| (coordinate, candidate))
        })
        .collect();
    let same_offset = |a: &Candidate, b: &Candidate| {
        ["reference_offset_x_pixels", "reference_offset_y_pixels"]
            .iter()
            .all(|key| a.measurement.details[*key] == b.measurement.details[*key])
    };
    let mut regions = Vec::new();
    while let Some((coordinate, mut item)) = tiles.pop_first() {
        let mut queue = VecDeque::from([coordinate]);
        let mut agreeing_tiles = 1;
        while let Some((x, y)) = queue.pop_front() {
            for row in y.saturating_sub(1)..=y + 1 {
                for column in x.saturating_sub(1)..=x + 1 {
                    let key = (column, row);
                    if let Some(tile) = tiles.get(&key) {
                        let bounds = union(item.region, tile.region);
                        if bounds.width > 512 || bounds.height > 512 || !same_offset(&item, tile) {
                            continue;
                        }
                        let tile = tiles.remove(&key).expect("alignment tile exists");
                        let a = &mut item.measurement;
                        let b = tile.measurement;
                        let total = a.samples + b.samples;
                        for metric in [
                            "mean_zero_offset_gradient_error",
                            "mean_translated_gradient_error",
                        ] {
                            let mean = (a.details[metric] * a.samples as f64
                                + b.details[metric] * b.samples as f64)
                                / total as f64;
                            a.details.insert(metric.into(), mean);
                        }
                        a.samples = total;
                        a.mean_magnitude = 1.0
                            - a.details["mean_translated_gradient_error"]
                                / a.details["mean_zero_offset_gradient_error"];
                        a.peak_magnitude = a.peak_magnitude.max(b.peak_magnitude);
                        item.region = bounds;
                        agreeing_tiles += 1;
                        queue.push_back(key);
                    }
                }
            }
        }
        item.measurement.details.insert(
            "consistent_boundary_tiles".into(),
            f64::from(agreeing_tiles),
        );
        regions.push(item);
    }
    regions
}

const SHIFT_COUNT: usize = ((SHIFT_RADIUS * 2 + 1) * (SHIFT_RADIUS * 2 + 1)) as usize;

struct Alignment {
    error: [f64; SHIFT_COUNT],
    region: Option<PixelRegion>,
    samples: u64,
}

impl Default for Alignment {
    fn default() -> Self {
        Self {
            error: [0.0; SHIFT_COUNT],
            region: None,
            samples: 0,
        }
    }
}

fn gradient(frame: &Frame, x: u32, y: u32, edited: bool) -> [f32; 2] {
    let at = |x, y| {
        adjustment::luminance(rgb(if edited {
            frame.output_at(x, y)
        } else {
            frame.input_at(x, y)
        }))
    };
    [at(x + 1, y) - at(x - 1, y), at(x, y + 1) - at(x, y - 1)]
}

impl Alignment {
    fn observe(&mut self, frame: &Frame, x: u32, y: u32) {
        let radius = SHIFT_RADIUS as u32 + 1;
        if x < radius
            || y < radius
            || x + radius >= frame.input.width
            || y + radius >= frame.input.height
        {
            return;
        }
        let baseline = gradient(frame, x, y, false);
        let edited = gradient(frame, x, y, true);
        if baseline[0].hypot(baseline[1]) < 0.035 || edited[0].hypot(edited[1]) < 0.022 {
            return;
        }
        // Gradients remove first-order color offsets. Compare the same native texture to translations.
        let mut n = 0;
        for dy in -SHIFT_RADIUS..=SHIFT_RADIUS {
            for dx in -SHIFT_RADIUS..=SHIFT_RADIUS {
                let g = gradient(frame, (x as i32 + dx) as u32, (y as i32 + dy) as u32, false);
                self.error[n] += f64::from((g[0] - edited[0]).hypot(g[1] - edited[1]).min(0.35));
                n += 1;
            }
        }
        let pixel = PixelRegion {
            x,
            y,
            width: 1,
            height: 1,
        };
        self.region = Some(self.region.map_or(pixel, |r| union(r, pixel)));
        self.samples += 1;
    }

    fn finish(self, stride: u32) -> Option<Candidate> {
        let zero = self.error[SHIFT_COUNT / 2];
        if self.samples < 12 || zero / (self.samples as f64) < 0.035 {
            return None;
        }
        let (best, error) = self
            .error
            .into_iter()
            .enumerate()
            .min_by(|a, b| a.1.total_cmp(&b.1))?;
        let improvement = 1.0 - error / zero;
        if improvement < 0.38 {
            return None;
        }
        let diameter = (2 * SHIFT_RADIUS + 1) as usize;
        Some(Candidate {
            repair_issue: None,
            issue: ExternalPatchMisalignment,
            assessment: Suspected,
            region: self.region?,
            measurement: ReviewMeasurement {
                samples: self.samples,
                sample_stride: stride,
                mean_magnitude: improvement,
                peak_magnitude: improvement as f32,
                magnitude_unit: "relative_gradient_error_reduction".into(),
                details: BTreeMap::from([
                    (
                        "reference_offset_x_pixels".into(),
                        (best % diameter) as f64 - f64::from(SHIFT_RADIUS),
                    ),
                    (
                        "reference_offset_y_pixels".into(),
                        (best / diameter) as f64 - f64::from(SHIFT_RADIUS),
                    ),
                    (
                        "mean_zero_offset_gradient_error".into(),
                        zero / self.samples as f64,
                    ),
                    (
                        "mean_translated_gradient_error".into(),
                        error / self.samples as f64,
                    ),
                ]),
            },
        })
    }
}

pub(super) fn alignment_evidence(frame: &Frame, finding: &ReviewFinding, x: u32, y: u32) -> f32 {
    if finding.evidence.magnitude_unit == "local_correspondence_residual_pixels" {
        let Some((patch, _)) = frame.patch_at(x, y) else {
            return 0.0;
        };
        let point = PixelRegion {
            x: x - patch.area.x,
            y: y - patch.area.y,
            width: 1,
            height: 1,
        };
        return patch
            .alignment
            .iter()
            .find(|tile| intersects(point, tile.region))
            .and_then(|tile| tile.median_residual_pixels)
            .map_or(0.0, |r| (r / 4.0) as f32);
    }
    if x == 0
        || y == 0
        || x + 1 >= frame.input.width
        || y + 1 >= frame.input.height
        || frame.weight_at(x, y) <= MASK_EPSILON
    {
        return 0.0;
    }
    let a = gradient(frame, x, y, false);
    let b = gradient(frame, x, y, true);
    (a[0] - b[0]).hypot(a[1] - b[1]) * 4.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_single_protected_pixel_between_review_sample_positions() {
        let area = PixelRegion {
            x: 1,
            y: 1,
            width: 3,
            height: 3,
        };
        let input = Raster {
            width: 5,
            height: 5,
            pixels: vec![[0.0, 0.0, 0.0, 1.0]; 25],
        };
        let mut output = Raster {
            width: 3,
            height: 3,
            pixels: vec![[0.0, 0.0, 0.0, 1.0]; 9],
        };
        let mut values = vec![0.0; 25];
        values[11] = 1.0; // (1, 2), skipped by the centered stride-two grid.
        output.pixels[3] = [0.4, 0.0, 0.0, 1.0];
        let frame = Frame {
            input,
            patch: Some(ReviewPatch {
                area,
                output,
                weights: vec![0.0; 9],
                alignment: vec![],
                repair_issues: vec![],
                limited_regions: vec![],
                unresolved_repair: None,
                displacement: None,
            }),
            protections: Protections {
                exclusions: vec![],
                rules: vec![(
                    SourceMask {
                        width: 5,
                        height: 5,
                        values,
                        bounds: None,
                    },
                    Protection {
                        mask: Uuid::nil(),
                        mode: ProtectionMode::Hard,
                        strength: 1.0,
                    },
                )],
            },
            warp: None,
        };
        let findings = hard_protection_violations(&frame, frame.patch.as_ref().unwrap(), |x, y| {
            Some(point(x, y))
        });
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].issue, ProtectionViolation);
        assert_eq!(
            findings[0].region,
            PixelRegion {
                x: 1,
                y: 2,
                width: 1,
                height: 1
            }
        );
        assert_eq!(findings[0].measurement.sample_stride, 1);
    }
}
