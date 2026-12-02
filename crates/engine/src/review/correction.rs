use crate::project::{check_expected, prepare_edit, receipt, signature};

use super::*;

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CorrectionTrialRequest {
    /// Full photo UUID or short ID.
    pub photo: String,
    pub expected_revision: Uuid,
    pub operation: Uuid,
    pub adjustment: Option<Adjustment>,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub strength: Option<f64>,
    pub enabled: Option<bool>,
}

impl CorrectionTrialRequest {
    fn edit(&self) -> Result<Edit> {
        if self.adjustment.is_none() && self.strength.is_none() && self.enabled.is_none() {
            return Err(invalid(
                "a correction trial requires an adjustment, strength or enabled state",
            ));
        }
        let edit = Edit::Update {
            id: self.operation,
            adjustment: self.adjustment.clone(),
            strength: self.strength,
            enabled: self.enabled,
        };
        edit.validate_numbers()?;
        Ok(edit)
    }
}

#[derive(Clone, Copy, Debug, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingStatus {
    StillPresent,
    Reduced,
    NoLongerDetected,
    Superseded,
    NotReliablyEvaluable,
}

#[derive(Debug, JsonSchema, Serialize)]
pub struct FindingVerification {
    pub previous_finding_id: String,
    pub operation_id: Uuid,
    pub issue: ReviewIssue,
    pub source_region: Option<PixelRegion>,
    pub status: FindingStatus,
    pub related_findings: Vec<String>,
    pub detail: &'static str,
}

#[derive(Debug, JsonSchema, Serialize)]
pub struct ReviewVerification {
    pub algorithm_version: String,
    pub coordinate_system: CoordinateSystem,
    pub previous_revision_id: Uuid,
    pub current: ReviewedPhoto,
    pub verification: Vec<FindingVerification>,
    pub matching_previous_findings: usize,
    pub findings: Vec<ReviewFinding>,
    pub matching_findings: usize,
    pub unchanged_operations: Vec<Uuid>,
    pub elapsed_ms: u64,
}

#[derive(Debug, JsonSchema, Serialize)]
pub struct CorrectionTrial {
    pub photo_id: Uuid,
    pub accepted_revision_id: Uuid,
    /// Ephemeral identifier used in trial artifacts and findings.
    pub proposed_revision_id: Uuid,
    pub operation_id: Uuid,
    pub verification: ReviewVerification,
    pub comparison: ReviewArtifact,
    pub context: Option<ReviewArtifact>,
}

fn source_overlap(a: &ReviewFinding, b: &ReviewFinding) -> bool {
    match (a.source_region, b.source_region) {
        (Some(a), Some(b)) => intersects(a, b),
        _ => false,
    }
}

fn comparable(a: &ReviewFinding, b: &ReviewFinding) -> bool {
    a.evidence.magnitude_unit == b.evidence.magnitude_unit
        && a.evidence.sample_stride == b.evidence.sample_stride
}

fn affected_samples(evidence: &ReviewMeasurement) -> f64 {
    match evidence.magnitude_unit.as_str() {
        "constrained_field_diagnostics" => evidence.details["strain_review_cells"],
        // Matched features are support for a residual measurement, not a count of affected pixels.
        "local_correspondence_residual_pixels" => 0.0,
        _ => evidence.samples as f64,
    }
}

fn verification(
    old: &ReviewFinding,
    after: &ReviewedPhoto,
    found: &[(ReviewFinding, f64)],
) -> FindingVerification {
    use FindingStatus::*;
    let operation = after
        .operations
        .iter()
        .find(|op| op.operation_id == old.operation_id);
    let check = operation.and_then(|op| op.checks.iter().find(|c| c.issue == old.issue));
    let related: Vec<_> = found
        .iter()
        .map(|(f, _)| f)
        .filter(|next| {
            old.operation_id == next.operation_id
                && old.issue == next.issue
                && ((old.id == next.id && old.input_transform_id == next.input_transform_id)
                    || source_overlap(old, next))
        })
        .collect();

    let (status, detail) = if after.error.is_some()
        || operation.is_some_and(|op| op.error.is_some())
    {
        (
            NotReliablyEvaluable,
            "The revision or operation reported an evaluation error.",
        )
    } else if operation.is_none_or(|op| op.effect.effective_strength == 0.0) {
        (
            Superseded,
            "The operation is absent or inactive in the selected revision.",
        )
    } else if related.iter().any(|next| {
        next.id == old.id
            && next.input_stage_key == old.input_stage_key
            && next.effect.output_stage_key == old.effect.output_stage_key
    }) {
        (
            StillPresent,
            "The operation's input, output and finding are unchanged.",
        )
    } else if !related.is_empty() {
        let previous = &old.evidence;
        let weaker = related.iter().all(|f| {
            comparable(old, f)
                && f.evidence.mean_magnitude <= previous.mean_magnitude
                && f.evidence.peak_magnitude <= previous.peak_magnitude
        });
        let count = related
            .iter()
            .map(|f| affected_samples(&f.evidence))
            .sum::<f64>();
        let old_count = affected_samples(previous);
        let less = count < old_count
            || (related
                .iter()
                .all(|f| f.evidence.mean_magnitude < previous.mean_magnitude)
                && related
                    .iter()
                    .all(|f| f.evidence.peak_magnitude < previous.peak_magnitude));
        if weaker && count <= old_count && less {
            (
                Reduced,
                "Comparable overlapping evidence decreased in magnitude or sampled support.",
            )
        } else {
            (
                StillPresent,
                "A finding of the same category still intersects the prior region.",
            )
        }
    } else if old.source_region.is_none()
        || operation.is_some_and(|op| {
            op.input_transform_id != old.input_transform_id || !op.selection_problems.is_empty()
        })
        || check.is_none_or(|c| c.status != ReviewCheckStatus::Evaluated)
        || found.iter().any(|(next, _)| {
            next.operation_id == old.operation_id
                && next.issue == old.issue
                && next.source_region.is_none()
        })
    {
        (
            NotReliablyEvaluable,
            "The check or source correspondence was unavailable for the prior region.",
        )
    } else {
        (
            NoLongerDetected,
            "The check returned no overlapping finding at its current threshold. Inspect the result against the requested edit.",
        )
    };
    FindingVerification {
        previous_finding_id: old.id.clone(),
        operation_id: old.operation_id,
        issue: old.issue,
        source_region: old.source_region,
        status,
        related_findings: related.into_iter().map(|f| f.id.clone()).collect(),
        detail,
    }
}

fn report(photo: &Photo, revision: &Revision) -> ReviewedPhoto {
    ReviewedPhoto {
        photo_id: photo.id,
        photo_short_id: photo.short_id.clone(),
        revision_id: revision.id,
        operations: vec![],
        error: None,
    }
}

impl Project {
    pub fn verify_correction(
        &self,
        photo: &str,
        before: Uuid,
        after: &Selection,
        scope: &ReviewScope,
        findings: &[String],
        limit: usize,
    ) -> Result<ReviewVerification> {
        let photo = self.photo(photo)?;
        let old = visible_revision_in(&self.db, photo.id, before)?;
        let new = visible_revision_in(&self.db, photo.id, revision_id(&photo, after))?;
        self.verify_revisions(&photo, &old, &new, scope, findings, limit)
    }

    fn verify_revisions(
        &self,
        photo: &Photo,
        old: &Revision,
        new: &Revision,
        scope: &ReviewScope,
        findings: &[String],
        limit: usize,
    ) -> Result<ReviewVerification> {
        let start = Instant::now();
        validate_scope(scope)?;
        let before_stages = stages(photo, &old.graph)?;
        let after_stages = stages(photo, &new.graph)?;
        let before_pairs: BTreeMap<_, _> = old
            .graph
            .operations
            .iter()
            .enumerate()
            .map(|(i, op)| (op.id, (&before_stages[i].key, &before_stages[i + 1].key)))
            .collect();
        let mut affected = Vec::new();
        let mut unchanged = Vec::new();
        for (index, op) in new.graph.operations.iter().enumerate() {
            let pair = (&after_stages[index].key, &after_stages[index + 1].key);
            if before_pairs.get(&op.id).copied() == Some(pair) {
                unchanged.push(op.id);
            } else {
                affected.push(op.id);
            }
        }

        let mut old_report = report(photo, old);
        let mut previous = Vec::new();
        self.scan_photo(photo, old, scope, &mut old_report, &mut previous)?;
        if !findings.is_empty() {
            previous.retain(|(item, _)| findings.contains(&item.id));
            if let Some(id) = findings
                .iter()
                .find(|id| !previous.iter().any(|(f, _)| &f.id == *id))
            {
                return Err(Error::new(
                    ErrorCode::NotFound,
                    format!("finding {id} is absent from the previous revision and review scope"),
                ));
            }
        }
        if previous.is_empty()
            && let Some(error) = old_report.operations.into_iter().find_map(|op| op.error)
        {
            return Err(error);
        }
        rank_findings(&mut previous);
        affected.extend(previous.iter().map(|(f, _)| f.operation_id));
        affected.sort_unstable();
        affected.dedup();

        let mut current = report(photo, new);
        let mut refreshed = Vec::new();
        if !affected.is_empty() {
            let after_scope = ReviewScope {
                operations: affected,
                intent: scope.intent.clone(),
                // A shifted finding outside the requested ROI can still overlap its old bounds.
                ..ReviewScope::default()
            };
            if let Err(error) =
                self.scan_photo(photo, new, &after_scope, &mut current, &mut refreshed)
            {
                current.error = Some(error);
            }
        }
        rank_findings(&mut refreshed);
        let matching_previous_findings = previous.len();
        let previous_limit = if findings.is_empty() {
            limit
        } else {
            findings.len()
        };
        let verification = previous
            .iter()
            .take(previous_limit)
            .map(|(old, _)| verification(old, &current, &refreshed))
            .collect();
        let matching_findings = refreshed.len();
        Ok(ReviewVerification {
            algorithm_version: VERSION.into(),
            coordinate_system: CoordinateSystem::SourceOriented,
            previous_revision_id: old.id,
            current,
            verification,
            matching_previous_findings,
            findings: refreshed.into_iter().take(limit).map(|(f, _)| f).collect(),
            matching_findings,
            unchanged_operations: unchanged,
            elapsed_ms: start.elapsed().as_millis() as u64,
        })
    }

    pub fn trial_correction(
        &self,
        request: &CorrectionTrialRequest,
        scope: &ReviewScope,
        findings: &[String],
        directory: &Path,
        roi: Option<PixelRegion>,
    ) -> Result<CorrectionTrial> {
        let (photo, accepted, mut proposed) = self.prepare_correction(request, request.edit()?)?;
        let key = serde_json::to_vec(&(VERSION, accepted.id, &proposed.graph))?;
        let hash = blake3::hash(&key);
        let mut id = [0; 16];
        id.copy_from_slice(&hash.as_bytes()[..16]);
        proposed.id = Uuid::from_bytes(id);
        proposed.parent_id = Some(accepted.id);
        let mut verification =
            self.verify_revisions(&photo, &accepted, &proposed, scope, findings, 50)?;
        for finding in &mut verification.findings {
            finding.recovery = None;
        }
        let (comparison, context) =
            evidence::trial_comparison(self, &photo, &accepted, &proposed, directory, roi)?;
        Ok(CorrectionTrial {
            photo_id: photo.id,
            accepted_revision_id: accepted.id,
            proposed_revision_id: proposed.id,
            operation_id: request.operation,
            verification,
            comparison,
            context,
        })
    }

    fn prepare_correction(
        &self,
        request: &CorrectionTrialRequest,
        edit: Edit,
    ) -> Result<(Photo, Revision, Revision)> {
        let photo = self.photo(&request.photo)?;
        check_expected(&photo, Some(request.expected_revision))?;
        let accepted = visible_revision_in(&self.db, photo.id, request.expected_revision)?;
        let mut proposed = accepted.clone();
        prepare_edit(&self.db, &photo, &mut proposed, edit)?;
        Ok((photo, accepted, proposed))
    }

    pub fn accept_correction(
        &mut self,
        definition: &CorrectionTrialRequest,
        request: Option<&str>,
    ) -> Result<Revision> {
        let edit = definition.edit()?;
        let photo_id = definition.photo.as_str();
        let expected = Some(definition.expected_revision);
        let key = signature("op", &(photo_id, &edit, expected))?;
        if let Some(saved) = receipt(&self.db, request, &key)? {
            return Ok(saved);
        }
        let (photo, _, proposed) = self.prepare_correction(definition, edit.clone())?;
        self.validate_batch_revision(&photo, &proposed)?;
        // Reuse a warm trial render when available, while catching renderer failures before commit.
        let pixel = PixelRegion {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        };
        self.render_revision(&photo, &proposed, None, Some(pixel), None)?;
        self.edit_with_signature(photo_id, edit, expected, request, &key)
    }
}
