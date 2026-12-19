use super::*;
use crate::project::{check_expected, commit_revision, photo_in, prepare_edit, receipt, signature};

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionTrialRequest {
    pub photo: String,
    pub expected_revision: Uuid,
    #[schemars(
        description = "Apply ordinary edits in order. A replacement adjustment revises that operation."
    )]
    #[serde(default)]
    pub edits: Vec<Edit>,
    #[schemars(
        description = "Keep these operations' parameters and explicitly accept their new input anchors."
    )]
    #[serde(default)]
    pub reanchor: Vec<Uuid>,
}

#[derive(Debug, JsonSchema, Serialize)]
pub struct RevisionTrial {
    pub photo_id: Uuid,
    pub accepted_revision_id: Uuid,
    pub comparison_revision_id: Uuid,
    pub proposed_revision_id: Uuid,
    pub affected_operations: Vec<OperationDependency>,
    #[schemars(
        description = "All re-anchors used to render this proposal, including provisional ones."
    )]
    pub preview_reanchors: Vec<Uuid>,
    pub comparison: ReviewArtifact,
    pub context: Option<ReviewArtifact>,
}

impl Project {
    pub fn trial_edits(
        &self,
        request: &RevisionTrialRequest,
        directory: &Path,
        roi: Option<PixelRegion>,
    ) -> Result<RevisionTrial> {
        let (photo, accepted, mut proposed) = self.prepare_trial_edits(request)?;
        let (affected_operations, preview_reanchors) =
            self.recover_trial_edits(&photo, &mut proposed, &request.reanchor, true)?;
        let mut baseline = accepted;
        while let Err(error) = self.checked_stages(&photo, &baseline) {
            let recoverable = matches!(
                error.code,
                ErrorCode::StaleRetouch
                    | ErrorCode::StaleMask
                    | ErrorCode::RetouchNeedsReview
                    | ErrorCode::MaskNeedsReview
            );
            let parent = baseline.parent_id.filter(|_| recoverable).ok_or(error)?;
            baseline = visible_revision_in(&self.db, photo.id, parent)?;
        }
        let key = serde_json::to_vec(&(VERSION, request.expected_revision, &proposed.graph))?;
        let hash = blake3::hash(&key);
        proposed.id = Uuid::from_bytes(hash.as_bytes()[..16].try_into().unwrap());
        proposed.parent_id = Some(request.expected_revision);
        let (comparison, context) =
            evidence::trial_comparison(self, &photo, &baseline, &proposed, directory, roi)?;
        Ok(RevisionTrial {
            photo_id: photo.id,
            accepted_revision_id: request.expected_revision,
            comparison_revision_id: baseline.id,
            proposed_revision_id: proposed.id,
            affected_operations,
            preview_reanchors,
            comparison,
            context,
        })
    }

    pub fn accept_trial_edits(
        &mut self,
        definition: &RevisionTrialRequest,
        request: Option<&str>,
    ) -> Result<Revision> {
        let key = signature("review.accept-edits", definition)?;
        if let Some(saved) = receipt(&self.db, request, &key)? {
            return Ok(saved);
        }
        if definition.edits.is_empty() && definition.reanchor.is_empty() {
            return Err(invalid("provide edits or explicit re-anchors to accept"));
        }
        let (photo, _, mut proposed) = self.prepare_trial_edits(definition)?;
        self.recover_trial_edits(&photo, &mut proposed, &definition.reanchor, false)?;
        self.validate_batch_revision(&photo, &proposed)?;
        self.render_revision(&photo, &proposed, None, None, None)?;
        self.mutation(request, &key, |tx| {
            let current = photo_in(tx, &definition.photo)?;
            check_expected(&current, Some(definition.expected_revision))?;
            commit_revision(tx, proposed)
        })
    }

    fn prepare_trial_edits(
        &self,
        request: &RevisionTrialRequest,
    ) -> Result<(Photo, Revision, Revision)> {
        let photo = self.photo(&request.photo)?;
        check_expected(&photo, Some(request.expected_revision))?;
        let accepted = visible_revision_in(&self.db, photo.id, request.expected_revision)?;
        let mut proposed = accepted.clone();
        for edit in &request.edits {
            edit.validate_numbers()?;
            prepare_edit(&self.db, &photo, &mut proposed, edit.clone())?;
        }
        Ok((photo, accepted, proposed))
    }

    fn recover_trial_edits(
        &self,
        photo: &Photo,
        proposed: &mut Revision,
        reanchor: &[Uuid],
        preview: bool,
    ) -> Result<(Vec<OperationDependency>, Vec<Uuid>)> {
        let mut requested: HashSet<_> = reanchor.iter().copied().collect();
        if requested.len() != reanchor.len() {
            return Err(invalid(
                "each operation may be selected for re-anchoring once",
            ));
        }
        let failure = self.checked_stages(photo, proposed).err();
        let affected = failure
            .as_ref()
            .and_then(|e| e.context.as_ref())
            .map(|context| context.affected_operations.as_slice())
            .unwrap_or_default();
        let mut reused = Vec::new();
        for item in affected {
            if !item.actions.contains(&DependencyAction::Reanchor) {
                continue;
            }
            if requested.remove(&item.operation) || preview {
                let op = &proposed.graph.operations[item.input_stage];
                let edit = Edit::Update {
                    id: op.id,
                    adjustment: Some(op.adjustment.clone()),
                    strength: None,
                    enabled: None,
                };
                prepare_edit(&self.db, photo, proposed, edit)?;
                reused.push(item.operation);
            }
        }
        if !reused.is_empty() {
            self.checked_stages(photo, proposed)?;
        } else if let Some(error) = failure.as_ref() {
            return Err(error.clone());
        }
        if !requested.is_empty() {
            return Err(invalid(
                "reanchor must name active stale retouches on the unchanged input grid; revise other operations explicitly",
            ));
        }
        Ok((affected.to_vec(), reused))
    }
}
