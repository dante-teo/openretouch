mod detection;
mod diagnosis;
pub(crate) use detection::texture_amplitude;
pub use diagnosis::*;
mod correction;
mod evidence;
mod final_image;
mod revision_trial;
pub use correction::*;
pub use final_image::*;
pub use revision_trial::*;

use std::{
    collections::{BTreeMap, HashSet},
    fs::File,
    io::Read,
    ops::Range,
    path::{Path, PathBuf},
    time::Instant,
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    color::Raster,
    model::{Stage, stages},
    project::visible_revision_in,
    selection, *,
};

const VERSION: &str = "review-v6";
use crate::storage::REVIEW_CACHE as CACHE_DIRECTORY;
const MAX_ARTIFACTS: usize = 24;

#[derive(
    Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, PartialOrd, Ord, Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ReviewIssue {
    ProtectionViolation,
    OutsideMaskChange,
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
}

impl ReviewIssue {
    fn reason(self) -> &'static str {
        match self {
            Self::ProtectionViolation => {
                "The operation changed sampled pixels under hard protection."
            }
            Self::OutsideMaskChange => {
                "The operation changed sampled pixels with zero effective weight."
            }
            Self::MaskBoundaryLeakage => {
                "A visible change crosses a declared or strong photographic boundary."
            }
            Self::IncompleteCoverage => {
                "A low-coverage region inside declared intent was left untreated while comparable coverage was applied elsewhere in that intent."
            }
            Self::ExternalPatchSeam => {
                "The patch introduced a color, luminance or edge discontinuity near the blend boundary."
            }
            Self::ExternalPatchMisalignment => {
                "Nearby image gradients match better at a nonzero translation across the patch boundary."
            }
            Self::TextureLoss => {
                "Native high-frequency luminance energy fell substantially in the affected region."
            }
            Self::SharpeningHalo => {
                "The detail operation increased luminance overshoot near a photographic edge."
            }
            Self::HealingArtifact => {
                "The repair introduced a strong edge across its blend boundary."
            }
            Self::HairResidual => "A thin ridge is still visible within the strand repair.",
            Self::HairDirectionDiscontinuity => {
                "Gradients across the strand repair changed substantially. Inspect nearby natural texture and visible lines."
            }
            Self::SkinToneDiscontinuity => {
                "The skin adjustment increased an OKLab discontinuity across its treatment boundary."
            }
            Self::Clipping => {
                "This operation introduced sampled black or highlight/channel clipping on the linear sRGB display grid."
            }
            Self::ExternalPatchMismatch => {
                "Color or high-frequency detail changes persist across nearby intact patch-boundary samples."
            }
            Self::ProtectionConflict => {
                "Declared treatment overlaps excluded or effectively blocked support."
            }
            Self::LimitedCorrection => {
                "The renderer recorded unresolved or limited treatment in this region."
            }
            Self::GeometricDeformation => {
                "The retouch warp substantially stretches or compresses the local pixel grid."
            }
        }
    }
}

#[derive(
    Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, PartialOrd, Ord, Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ReviewPriority {
    Low,
    Medium,
    High,
}

#[derive(
    Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, PartialOrd, Ord, Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ReviewAssessment {
    Uncertain,
    Suspected,
    Confirmed,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewCheckStatus {
    Evaluated,
    Unevaluated,
    Unsupported,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ReviewCheck {
    pub issue: ReviewIssue,
    pub status: ReviewCheckStatus,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewIntent {
    pub operation: Uuid,
    /// A reference mask for the area intended to receive comparable treatment.
    pub expected: Option<Uuid>,
    /// Independent evidence of surfaces that should be kept out of the adjustment.
    #[serde(default)]
    pub excluded: Vec<Uuid>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ReviewTarget {
    pub photo: String,
    pub revision: Selection,
}

#[derive(Clone, Debug, Default)]
pub struct ReviewScope {
    pub targets: Vec<ReviewTarget>,
    pub operations: Vec<Uuid>,
    pub groups: Vec<Uuid>,
    pub intent: Vec<ReviewIntent>,
    pub roi: Option<PixelRegion>,
}

#[derive(Clone, Debug)]
pub struct ReviewOutput {
    pub directory: PathBuf,
    pub limit: usize,
    pub context: u32,
    pub native: bool,
    pub contact_sheet: bool,
    pub diagnostics: bool,
}

#[derive(Clone, Debug)]
pub struct ReviewOptions {
    pub scope: ReviewScope,
    /// Revision to use for the project-wide selection when targets is empty.
    pub revision: Selection,
    pub issues: Vec<ReviewIssue>,
    pub min_priority: ReviewPriority,
    pub limit: usize,
    pub output: Option<ReviewOutput>,
    pub final_profile: ExportProfile,
    pub final_gamut_mapping: GamutMapping,
}

#[derive(Clone, Debug, JsonSchema, Serialize)]
pub struct ReviewFinding {
    pub id: String,
    pub photo_id: Uuid,
    pub photo_short_id: String,
    pub revision_id: Uuid,
    pub issue: ReviewIssue,
    pub priority: ReviewPriority,
    pub assessment: ReviewAssessment,
    /// Integer pixel bounds in the orientation-corrected original.
    pub source_region: Option<PixelRegion>,
    pub source_mapping_limitation: Option<String>,
    pub operation_region: PixelRegion,
    pub operation_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_patch: Option<ReviewExternalPatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<Operation>,
    pub input_stage: usize,
    pub input_stage_key: String,
    pub input_transform_id: String,
    pub mask_ids: Vec<Uuid>,
    pub masks: ReviewMasks,
    pub attribution: Vec<ReviewAttribution>,
    pub effect: ReviewEffect,
    pub repair_issue: Option<RepairIssue>,
    pub limitations: Vec<String>,
    pub corrections: Vec<ReviewCorrection>,
    pub recovery: Option<ReviewRecovery>,
    pub evidence: ReviewMeasurement,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub final_assessment: Option<FinalFindingAssessment>,
    pub reason: String,
    pub artifact: Option<ReviewArtifact>,
    pub evidence_error: Option<Error>,
}

#[derive(Clone, Debug, JsonSchema, Serialize)]
pub struct ReviewExternalPatch {
    pub preparation_id: Uuid,
    pub candidate_id: Uuid,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ReviewMeasurement {
    /// Number of observations at the reported sampling stride.
    pub samples: u64,
    pub sample_stride: u32,
    pub mean_magnitude: f64,
    pub peak_magnitude: f32,
    pub magnitude_unit: String,
    pub details: BTreeMap<String, f64>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ReviewPanel {
    pub name: String,
    pub artifact_region: Option<PixelRegion>,
    pub mapping: Option<Mapping>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ReviewArtifact {
    pub path: PathBuf,
    pub blake3: String,
    pub width: u32,
    pub height: u32,
    pub native: bool,
    pub panels: Vec<ReviewPanel>,
    pub limitations: Vec<String>,
    pub region_mask: Option<ReviewRegionMask>,
    pub reused: bool,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ReviewRegionMask {
    pub path: PathBuf,
    pub blake3: String,
    pub mapping: Option<Mapping>,
    pub operation_region: PixelRegion,
    pub description: String,
}

#[derive(Debug, JsonSchema, Serialize)]
pub struct ReviewOperation {
    pub operation_id: Uuid,
    pub input_stage: usize,
    pub input_transform_id: String,
    pub reused: bool,
    pub effect: ReviewEffect,
    pub selection_problems: Vec<ReviewSelectionProblem>,
    pub checks: Vec<ReviewCheck>,
    pub error: Option<Error>,
}

#[derive(Debug, JsonSchema, Serialize)]
pub struct ReviewedPhoto {
    pub photo_id: Uuid,
    pub photo_short_id: String,
    pub revision_id: Uuid,
    pub operations: Vec<ReviewOperation>,
    pub error: Option<Error>,
}

#[derive(Debug, JsonSchema, Serialize)]
pub struct ReviewReport {
    pub algorithm_version: String,
    pub coordinate_system: CoordinateSystem,
    pub photos: Vec<ReviewedPhoto>,
    pub findings: Vec<ReviewFinding>,
    pub matching_findings: usize,
    pub final_profile: ProfileInfo,
    pub final_gamut_mapping: GamutMapping,
    pub contact_sheet: Option<ReviewArtifact>,
    pub contact_sheet_error: Option<Error>,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Candidate {
    issue: ReviewIssue,
    assessment: ReviewAssessment,
    region: PixelRegion,
    measurement: ReviewMeasurement,
    repair_issue: Option<RepairIssue>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
struct Scan {
    checks: Vec<ReviewCheck>,
    candidates: Vec<Candidate>,
    sampled_effect: Option<ReviewSampledEffect>,
}

impl Scan {
    fn check(&mut self, issue: ReviewIssue, status: ReviewCheckStatus, detail: Option<&str>) {
        self.checks.push(ReviewCheck {
            issue,
            status,
            detail: detail.map(str::to_owned),
        });
    }
}

pub(crate) struct ReviewPatch {
    pub area: PixelRegion,
    pub output: Raster,
    pub weights: Vec<f32>,
    pub repair_issues: Vec<crate::RepairIssue>,
    pub alignment: Vec<crate::AlignmentRegion>,
    pub limited_regions: Vec<PixelRegion>,
    pub unresolved_repair: Option<Vec<bool>>,
    pub displacement: Option<Vec<[f32; 2]>>,
}

#[derive(Clone, Copy, Default)]
struct IntentMasks<'a> {
    expected: Option<Uuid>,
    excluded: &'a [Uuid],
    explicit: bool,
}

struct OperationReview<'a> {
    project: &'a Project,
    photo: &'a Photo,
    revision: &'a Revision,
    stages: &'a [Stage],
    index: usize,
    op: &'a Operation,
    masks: Option<&'a LocalMask>,
    intent: Option<&'a ReviewIntent>,
}

impl<'a> OperationReview<'a> {
    fn new(
        project: &'a Project,
        photo: &'a Photo,
        revision: &'a Revision,
        stages: &'a [Stage],
        index: usize,
        scope: &'a ReviewScope,
    ) -> Self {
        let op = &revision.graph.operations[index];
        let masks = operation_local_mask(op);
        let intent = scope.intent.iter().find(|intent| intent.operation == op.id);
        Self {
            project,
            photo,
            revision,
            stages,
            index,
            op,
            masks,
            intent,
        }
    }

    fn stage(&self) -> &Stage {
        &self.stages[self.index]
    }

    fn mask_ids(&self, intent: Option<IntentMasks<'_>>) -> Vec<Uuid> {
        let mut ids = operation_mask_ids(self.op);
        if let Some(intent) = intent {
            ids.extend(intent.expected);
            ids.extend(intent.excluded);
        }
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    fn intent_masks(&self) -> Result<Option<IntentMasks<'_>>> {
        if !detection::tonal_mask(self.op) {
            return Ok(None);
        }
        if let Some(intent) = self.intent {
            return Ok(Some(IntentMasks {
                expected: intent.expected,
                excluded: &intent.excluded,
                explicit: true,
            }));
        }

        // Automatic intent follows semantic masks through refinements. Manual edits
        // and mask algebra may have changed which area the operation should treat.
        let mut result = IntentMasks::default();
        if let Some(mut id) = self.masks.map(|m| m.target) {
            let mut seen = HashSet::new();
            while seen.insert(id) {
                let mask = selection::mask_in(&self.project.db, id)?;
                match selection::recipe_in(&self.project.db, mask.recipe)?.definition {
                    SelectionDefinition::Refine { input, .. } => {
                        id = input;
                        continue;
                    }
                    SelectionDefinition::SubjectRegion { .. }
                    | SelectionDefinition::SceneRegion { .. } => {
                        result.expected = Some(id);
                    }
                    _ => {}
                }
                break;
            }
        }
        Ok(Some(result))
    }

    fn pinned_mask_ids(&self, op: &Operation) -> Result<Vec<Uuid>> {
        let Adjustment::Retouch { parameters, .. } = &op.adjustment else {
            return Ok(vec![]);
        };
        let Some(source) = parameters.texture().and_then(|s| s.recovery_source) else {
            return Ok(vec![]);
        };
        let pinned = crate::project::revision_in(&self.project.db, self.photo.id, source.revision)?;
        Ok(pinned
            .graph
            .operations
            .iter()
            .take_while(|op| op.id != source.operation)
            .filter(|op| op.enabled && pinned.graph.operation_strength(op) > 0.0)
            .flat_map(operation_mask_ids)
            .collect())
    }

    fn verify_dependencies(
        &self,
        operations: Range<usize>,
        extra_masks: &[Uuid],
        verified: &mut HashSet<String>,
    ) -> Result<()> {
        let mut masks = extra_masks.to_vec();
        for index in operations {
            if self.stages[index].key == self.stages[index + 1].key {
                continue;
            }
            let op = &self.revision.graph.operations[index];
            self.project
                .check_operation_dependencies(self.photo, op, &self.stages[..=index])?;
            masks.extend(operation_mask_ids(op));
            masks.extend(self.pinned_mask_ids(op)?);
            if let Adjustment::Retouch { parameters, .. } = &op.adjustment
                && let Some(donor_masks) = parameters.donor_masks()
            {
                // Donor masks may belong to a different photo. The dependency
                // check above has already verified their photo and stage bindings.
                for id in donor_masks.ids() {
                    let mask = selection::mask_in(&self.project.db, id)?;
                    if !verified.contains(&mask.asset_blake3) {
                        selection::verify_asset(self.project, &mask)?;
                        verified.insert(mask.asset_blake3);
                    }
                }
            }
        }
        masks.sort_unstable();
        masks.dedup();
        for id in masks {
            let mask = selection::mask_in(&self.project.db, id)?;
            selection::check_photo(&mask, self.photo)?;
            if !verified.contains(&mask.asset_blake3) {
                selection::verify_asset(self.project, &mask)?;
                verified.insert(mask.asset_blake3);
            }
        }
        Ok(())
    }

    fn dependency_key(&self, masks: &[Uuid]) -> Result<String> {
        let mut digests = Vec::with_capacity(masks.len());
        for &id in masks {
            let mask = selection::mask_in(&self.project.db, id)?;
            selection::check_photo(&mask, self.photo)?;
            digests.push((id, mask.asset_blake3));
        }
        let serialized = serde_json::to_vec(&(
            VERSION,
            self.photo.id,
            self.op.id,
            &self.stage().key,
            &self.stages[self.index + 1].key,
            self.intent,
            digests,
        ))?;
        Ok(blake3::hash(&serialized).to_string())
    }
}

fn operation_local_mask(op: &Operation) -> Option<&LocalMask> {
    match &op.adjustment {
        Adjustment::Localized { masks, .. } => Some(masks),
        Adjustment::ExternalPatch { parameters, .. } => parameters.masks.as_ref(),
        Adjustment::Retouch { masks, .. } => masks.as_ref(),
        _ => None,
    }
}

fn operation_mask_ids(op: &Operation) -> Vec<Uuid> {
    let mut ids: Vec<_> = operation_local_mask(op)
        .into_iter()
        .flat_map(LocalMask::ids)
        .collect();
    if let Adjustment::ExternalPatch { parameters, .. } = &op.adjustment {
        ids.extend(
            parameters
                .blend
                .restoration
                .iter()
                .flat_map(|r| r.masks.ids()),
        );
    }
    if let Adjustment::Retouch {
        parameters: Retouch::Skin { correction },
        ..
    } = &op.adjustment
    {
        if let Some(mask) = correction.region_reference() {
            ids.push(mask);
        }
        if let Some(settings) = correction.harmonization() {
            ids.extend(settings.reference_masks().flat_map(LocalMask::ids));
        }
    }
    ids
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}

fn read_cache<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let mut bytes = Vec::new();
    let file = crate::cache::read(path)?;
    (&file)
        .take(32 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .ok()?;
    let (checksum, data) = bytes.split_at_checked(blake3::OUT_LEN)?;
    if blake3::hash(data).as_bytes() != checksum {
        return None;
    }
    let value = serde_json::from_slice(data).ok()?;
    crate::cache::used(&file);
    Some(value)
}

fn write_cache(project: &Project, path: &Path, data: &impl Serialize) -> Result<()> {
    let data = serde_json::to_vec(data)?;
    if data.len() + blake3::OUT_LEN <= 32 * 1024 * 1024 {
        crate::cache::write(project, path, blake3::hash(&data).as_bytes(), &data)?;
    }
    Ok(())
}

fn revision_id(photo: &Photo, selection: &Selection) -> Uuid {
    match selection {
        Selection::Current => photo.current_revision,
        Selection::Original => photo.initial_revision,
        Selection::Revision(id) => *id,
    }
}

fn matches_operation(op: &Operation, scope: &ReviewScope) -> bool {
    (scope.operations.is_empty() || scope.operations.contains(&op.id))
        && (scope.groups.is_empty()
            || op
                .preset
                .as_ref()
                .is_some_and(|preset| scope.groups.contains(&preset.preset_id))
            || matches!(&op.adjustment, Adjustment::Retouch { group: Some(group), .. } if scope.groups.contains(group)))
}

fn intersects(a: PixelRegion, b: PixelRegion) -> bool {
    a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
}

fn validate_scope(scope: &ReviewScope) -> Result<()> {
    let mut intents = HashSet::new();
    for intent in &scope.intent {
        if !intents.insert(intent.operation)
            || intent.excluded.len() > 8
            || (intent.expected.is_none() && intent.excluded.is_empty())
        {
            return Err(invalid(
                "provide one nonempty intent per operation with up to eight excluded reference masks",
            ));
        }
    }
    if let Some(roi) = scope.roi
        && !Rect::from(roi).fits(Rect::image(MAX_DIMENSION, MAX_DIMENSION))
    {
        return Err(invalid(
            "provide a nonempty source ROI within the supported pixel dimensions",
        ));
    }
    Ok(())
}

fn priority(candidate: &Candidate) -> (ReviewPriority, f64) {
    let m = &candidate.measurement;
    let area = m.samples as f64 * f64::from(m.sample_stride).powi(2);
    // Normalize to check-specific evidence floors before combining area and magnitude.
    let floor = detection::evidence_floor(candidate.issue);
    let context = match candidate.issue {
        ReviewIssue::ExternalPatchMisalignment => {
            1.0 + (m
                .details
                .get("mean_zero_offset_gradient_error")
                .copied()
                .unwrap_or(0.0)
                / 0.07)
                .min(3.0)
        }
        ReviewIssue::MaskBoundaryLeakage => {
            1.0 + m
                .details
                .get("excluded_reference_hit_fraction")
                .copied()
                .unwrap_or(0.0)
                * 0.6
        }
        _ => 1.0,
    };
    let rank = (m.mean_magnitude / floor).min(12.0) * area.ln_1p() * context;
    let priority = if candidate.assessment == ReviewAssessment::Confirmed
        || (candidate.assessment == ReviewAssessment::Suspected && rank >= 20.0)
    {
        ReviewPriority::High
    } else if candidate.assessment == ReviewAssessment::Suspected {
        ReviewPriority::Medium
    } else {
        ReviewPriority::Low
    };
    (priority, rank)
}

fn finding(
    review: &OperationReview<'_>,
    candidate: Candidate,
    mask_ids: &[Uuid],
    intent: Option<IntentMasks<'_>>,
) -> Result<(ReviewFinding, f64)> {
    let (priority, rank) = priority(&candidate);
    let id_data = serde_json::to_vec(&(
        VERSION,
        review.photo.id,
        review.op.id,
        candidate.issue,
        candidate.region,
        &candidate.measurement.magnitude_unit,
        candidate.repair_issue.as_ref().map(|issue| issue.stroke_id),
    ))?;
    let id = blake3::hash(&id_data).to_hex()[..24].to_owned();
    let source_region = evidence::source_region(review.stage(), candidate.region)?;
    let reason = if candidate.measurement.magnitude_unit == detection::UNRESOLVED_REPAIR {
        "The renderer skipped some repair pixels because the donor or visible boundary was insufficient."
    } else if candidate.measurement.magnitude_unit == "local_correspondence_residual_pixels" {
        "Stable features near the effective support align better with a local offset after the saved transform."
    } else {
        candidate.issue.reason()
    };
    let masks = diagnosis::masks(review, intent);
    let corrections = diagnosis::corrections(&candidate, review.op, &masks);
    let attribution = vec![diagnosis::attribution(&candidate, review.op)];
    let mut effect = diagnosis::effect(review);
    effect.status = diagnosis::finding_status(&candidate);
    let mut limitations = Vec::new();
    if candidate.assessment != ReviewAssessment::Confirmed {
        limitations.push(
            "This check measures a local proxy. Inspect the photograph against the requested edit."
                .into(),
        );
    }
    if candidate.measurement.sample_stride > 1 {
        limitations.push("Bounds enclose sampled observations on the operation grid.".into());
    }
    if source_region.is_none() {
        limitations.push("Source ROI and export require verified spatial correspondence.".into());
    }
    let finding = ReviewFinding {
        id,
        photo_id: review.photo.id,
        photo_short_id: review.photo.short_id.clone(),
        revision_id: review.revision.id,
        issue: candidate.issue,
        priority,
        assessment: candidate.assessment,
        source_region,
        source_mapping_limitation: source_region.is_none().then(|| {
            if review.stage().deformation_key.is_some() {
                "A previous nonlinear retouch warp has no verified inverse mapping.".into()
            } else {
                "The operation region could not be mapped inside the original photo.".into()
            }
        }),
        operation_region: candidate.region,
        operation_id: review.op.id,
        operation: None,
        external_patch: match &review.op.adjustment {
            Adjustment::ExternalPatch { parameters, .. } => Some(ReviewExternalPatch {
                preparation_id: parameters.preparation,
                candidate_id: parameters.candidate,
            }),
            _ => None,
        },
        input_stage: review.index,
        input_stage_key: review.stage().key.clone(),
        input_transform_id: review.stage().transform_id.clone(),
        mask_ids: mask_ids.to_vec(),
        masks,
        attribution,
        effect,
        repair_issue: candidate.repair_issue,
        limitations,
        corrections,
        recovery: diagnosis::recovery(review, source_region),
        evidence: candidate.measurement,
        final_assessment: None,
        reason: reason.into(),
        artifact: None,
        evidence_error: None,
    };
    Ok((finding, rank))
}

fn rank_findings(findings: &mut [(ReviewFinding, f64)]) {
    let final_rank =
        |finding: &ReviewFinding| match finding.final_assessment.as_ref().map(|f| f.status) {
            Some(FinalFindingStatus::StillPresent) => 2,
            Some(FinalFindingStatus::Resolved) => 0,
            _ => 1,
        };
    findings.sort_by(|(a, left), (b, right)| {
        final_rank(b)
            .cmp(&final_rank(a))
            .then(b.priority.cmp(&a.priority))
            .then(b.assessment.cmp(&a.assessment))
            .then_with(|| right.total_cmp(left))
            .then(a.id.cmp(&b.id))
    });
}

struct ReviewScan {
    photos: Vec<ReviewedPhoto>,
    ranked: Vec<(ReviewFinding, f64)>,
}

impl Project {
    fn review_targets(
        &self,
        scope: &ReviewScope,
        revision: &Selection,
    ) -> Result<Vec<(Photo, Uuid)>> {
        let tx = self.db.unchecked_transaction()?;
        let mut pinned = Vec::new();
        if scope.targets.is_empty() {
            if matches!(revision, Selection::Revision(_)) {
                return Err(invalid("a revision UUID requires an explicit photo target"));
            }
            for photo in
                crate::collection::collection_in(&tx, &CollectionSelection::default(), 0, u32::MAX)?
                    .items
            {
                let id = revision_id(&photo, revision);
                pinned.push((photo, id));
            }
        } else {
            let mut seen = HashSet::new();
            for target in &scope.targets {
                let photo = crate::project::photo_in(&tx, &target.photo)?;
                let id = revision_id(&photo, &target.revision);
                if seen.insert((photo.id, id)) {
                    pinned.push((photo, id));
                }
            }
        }
        Ok(pinned)
    }

    fn scan_photo(
        &self,
        photo: &Photo,
        revision: &Revision,
        scope: &ReviewScope,
        report: &mut ReviewedPhoto,
        found: &mut Vec<(ReviewFinding, f64)>,
    ) -> Result<()> {
        let prefix = stages(photo, &revision.graph)?;
        if scope.roi.is_some_and(|roi| {
            !Rect::from(roi).fits(Rect::image(photo.source.width, photo.source.height))
        }) {
            return Err(invalid("review ROI must fit each targeted source photo"));
        }
        self.open_verified_source(photo)?;
        if let Some(development) = photo.development(revision.graph.raw_develop.as_ref()) {
            self.open_development(photo, development)?;
        }
        let mut verified_masks = HashSet::new();
        for (index, op) in revision.graph.operations.iter().enumerate() {
            if !matches_operation(op, scope) {
                continue;
            }
            let review = OperationReview::new(self, photo, revision, &prefix, index, scope);
            let mut item = ReviewOperation {
                operation_id: op.id,
                input_stage: index,
                input_transform_id: review.stage().transform_id.clone(),
                reused: false,
                effect: diagnosis::effect(&review),
                selection_problems: vec![],
                checks: vec![],
                error: None,
            };
            let result = (|| -> Result<()> {
                if prefix[index].key == prefix[index + 1].key {
                    item.checks = detection::inactive_checks(op);
                    return Ok(());
                }
                if !detection::supported(op) {
                    item.effect.status = ReviewEffectStatus::Unsupported;
                    item.checks = detection::unsupported_checks();
                    return Ok(());
                }
                let intent = review.intent_masks()?;
                let masks = review.mask_ids(intent);
                item.selection_problems = diagnosis::selection_problems(&review, &masks)?;
                let cache = self
                    .root
                    .join(CACHE_DIRECTORY)
                    .join(review.dependency_key(&masks)?);
                let scan = if let Some(scan) = read_cache::<Scan>(&cache) {
                    review.verify_dependencies(0..index + 1, &masks, &mut verified_masks)?;
                    item.reused = true;
                    scan
                } else {
                    // A cached raster can bypass mask reads for both input prefixes.
                    let pinned_masks = review.pinned_mask_ids(op)?;
                    review.verify_dependencies(0..index, &pinned_masks, &mut verified_masks)?;
                    let scan = detection::scan(&review, intent)?;
                    let _ = write_cache(self, &cache, &scan);
                    scan
                };
                item.effect.sampled_effect = scan.sampled_effect;
                item.effect.status =
                    diagnosis::scan_status(&scan.candidates, item.effect.sampled_effect.as_ref());
                item.checks = scan.checks;
                for candidate in scan.candidates {
                    let entry = finding(&review, candidate, &masks, intent)?;
                    if scope.roi.is_none_or(|roi| {
                        entry
                            .0
                            .source_region
                            .is_some_and(|region| intersects(roi, region))
                    }) {
                        found.push(entry);
                    }
                }
                Ok(())
            })();
            if let Err(error) = result {
                item.checks = detection::failed_checks(op);
                item.error = Some(error);
            }
            if !item.selection_problems.is_empty() {
                item.effect.status = ReviewEffectStatus::UnreliableSelection;
            }
            report.operations.push(item);
        }
        Ok(())
    }

    fn scan_review(&self, scope: &ReviewScope, selection: &Selection) -> Result<ReviewScan> {
        validate_scope(scope)?;
        let mut photos = Vec::new();
        let mut findings = Vec::new();
        for (photo, id) in self.review_targets(scope, selection)? {
            let mut report = ReviewedPhoto {
                photo_id: photo.id,
                photo_short_id: photo.short_id.clone(),
                revision_id: id,
                operations: vec![],
                error: None,
            };
            if let Err(error) = visible_revision_in(&self.db, photo.id, id).and_then(|revision| {
                self.scan_photo(&photo, &revision, scope, &mut report, &mut findings)
            }) {
                report.error = Some(error);
            }
            photos.push(report);
        }
        rank_findings(&mut findings);
        Ok(ReviewScan {
            photos,
            ranked: findings,
        })
    }

    pub fn review_batch(&self, options: &ReviewOptions) -> Result<ReviewReport> {
        let start = Instant::now();
        if let Some(output) = &options.output {
            validate_output(output)?;
        }
        let final_profile = options.final_profile.info()?;
        if matches!(options.final_profile, ExportProfile::Custom { .. })
            && options.final_gamut_mapping == GamutMapping::Compress
        {
            return Err(invalid(
                "gamut compression requires a built-in output profile",
            ));
        }
        let ReviewScan { photos, ranked } = self.scan_review(&options.scope, &options.revision)?;
        let mut selected: Vec<_> = ranked
            .into_iter()
            .filter(|(finding, _)| {
                finding.priority >= options.min_priority
                    && (options.issues.is_empty() || options.issues.contains(&finding.issue))
            })
            .collect();
        let mut revisions = BTreeMap::new();
        for (finding, _) in &mut selected {
            let target = revisions
                .entry((finding.photo_id, finding.revision_id))
                .or_insert_with(|| {
                    let photo = self.photo(&finding.photo_id.to_string())?;
                    let revision =
                        visible_revision_in(&self.db, finding.photo_id, finding.revision_id)?;
                    Ok::<_, Error>((photo, revision))
                });
            finding.final_assessment = Some(match target {
                Ok((photo, revision)) => final_image::assess(
                    self,
                    photo,
                    revision,
                    finding,
                    &options.final_profile,
                    options.final_gamut_mapping,
                ),
                Err(error) => FinalFindingAssessment::unverified(error.message.clone()),
            });
        }
        rank_findings(&mut selected);
        let matching_findings = selected.len();
        let mut findings: Vec<_> = selected
            .into_iter()
            .take(options.limit)
            .map(|(finding, _)| finding)
            .collect();
        let (mut contact_sheet, mut contact_sheet_error) = (None, None);
        if let Some(output) = &options.output {
            let mut groups = BTreeMap::<_, Vec<usize>>::new();
            for (index, item) in findings.iter().take(output.limit).enumerate() {
                groups
                    .entry((item.photo_id, item.revision_id, item.input_stage))
                    .or_default()
                    .push(index);
            }
            for indices in groups.into_values() {
                let mut frame = None;
                for index in indices {
                    let item = &mut findings[index];
                    match evidence::comparison(self, &options.scope, item, output, &mut frame) {
                        Ok(artifact) => item.artifact = Some(artifact),
                        Err(error) => item.evidence_error = Some(error),
                    }
                }
            }
            if output.contact_sheet {
                match evidence::contact_sheet(self, &findings, &output.directory) {
                    Ok(artifact) => contact_sheet = artifact,
                    Err(error) => contact_sheet_error = Some(error),
                }
            }
        }
        Ok(ReviewReport {
            algorithm_version: VERSION.into(),
            coordinate_system: CoordinateSystem::SourceOriented,
            photos,
            findings,
            matching_findings,
            final_profile,
            final_gamut_mapping: options.final_gamut_mapping,
            contact_sheet,
            contact_sheet_error,
            elapsed_ms: start.elapsed().as_millis() as u64,
        })
    }

    pub fn review_finding(
        &self,
        scope: &ReviewScope,
        id: &str,
        output: &ReviewOutput,
        include_operation: bool,
    ) -> Result<ReviewFinding> {
        validate_output(output)?;
        if scope.targets.len() != 1 {
            return Err(invalid("inspection requires exactly one photo target"));
        }
        let ReviewScan { photos, ranked } = self.scan_review(scope, &Selection::Current)?;
        if let Some(error) = photos.into_iter().next().and_then(|p| p.error) {
            return Err(error);
        }
        let mut item = ranked
            .into_iter()
            .find(|(f, _)| f.id == id)
            .map(|(f, _)| f)
            .ok_or_else(|| {
                Error::new(
                    ErrorCode::NotFound,
                    format!("finding {id} is absent from the selected revision and review scope"),
                )
            })?;
        if include_operation {
            let revision = visible_revision_in(&self.db, item.photo_id, item.revision_id)?;
            item.operation = Some(revision.graph.operations[item.input_stage].clone());
        }
        match evidence::comparison(self, scope, &item, output, &mut None) {
            Ok(artifact) => item.artifact = Some(artifact),
            Err(error) => item.evidence_error = Some(error),
        }
        Ok(item)
    }

    pub fn review_artifact_directory(&self) -> PathBuf {
        self.root.join(crate::storage::INSPECTION)
    }

    pub fn retained_review_directory(&self, path: &Path) -> Result<PathBuf> {
        let path = std::path::absolute(path)?;
        for ancestor in path.ancestors() {
            if let Ok(canonical) = ancestor.canonicalize()
                && canonical
                    .join(path.strip_prefix(ancestor).expect("ancestor"))
                    .starts_with(self.review_artifact_directory())
            {
                return Err(invalid(
                    "choose a retained evidence directory outside automatic inspection storage",
                ));
            }
        }
        if path.starts_with(self.review_artifact_directory()) {
            return Err(invalid(
                "choose a retained evidence directory outside automatic inspection storage",
            ));
        }
        Ok(path)
    }
}

fn validate_output(output: &ReviewOutput) -> Result<()> {
    if output.limit > MAX_ARTIFACTS || output.context > 1024 {
        return Err(invalid(
            "review supports up to 24 artifacts and 1024 native context pixels",
        ));
    }
    Ok(())
}
