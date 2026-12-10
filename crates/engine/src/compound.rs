use std::collections::{HashMap, HashSet};

mod preflight;
pub use preflight::*;

use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Adjustment, Edit, Error, ErrorCode, LocalMask, MaskInspection, MaskStatus, Photo, Project,
    Protection, Region, ResolveSelection, Result, Revision, Selection, SelectionDefinition,
    SelectionVersion,
    project::{
        check_expected, commit_revision, hash_file, photo_in, prepare_edit, receipt, revision_in,
        signature,
    },
    selection::{named_mask_in, store_selection, verify_asset},
    vision::{region_binding, subject_role},
};

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CompoundRequest {
    /// Atomic by default. Partial mode skips failed steps and retains successful ones.
    #[serde(default)]
    pub mode: CompoundMode,
    #[schemars(length(min = 1, max = 200))]
    pub targets: Vec<CompoundTarget>,
    /// Applied independently to every target before its photo-specific steps.
    #[serde(default)]
    #[schemars(length(max = 200))]
    pub steps: Vec<CompoundStep>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CompoundMode {
    #[default]
    Atomic,
    Partial,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CompoundTarget {
    /// Photo UUID or short ID. Each photo may occur only once.
    pub photo: String,
    /// Current revision UUID required for this photo.
    pub expect_revision: Uuid,
    #[serde(default)]
    #[schemars(length(max = 200))]
    pub steps: Vec<CompoundStep>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum CompoundStep {
    /// Resolve in the accepted revision's source grid. The optional stage defaults to 0.
    Selection {
        name: String,
        /// Optionally save this selection under a unique name for later requests on this photo.
        save_as: Option<String>,
        definition: CompoundSelectionDefinition,
        stage: Option<usize>,
    },
    /// Apply a typed add, update, move or remove to the working graph.
    Edit {
        /// An optional label for the operation result, unique within this photo.
        name: Option<String>,
        edit: Box<Edit<OperationReference>>,
        /// Use saved masks or earlier selection results on a photographic or retouch adjustment.
        masks: Option<LocalMask<MaskReference>>,
        /// Region reference for a new glare_reduce or chroma_match adjustment.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reference_mask: Option<MaskReference>,
    },
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(untagged)]
pub enum CompoundSelectionDefinition {
    Native(SelectionDefinition),
    Referenced(ReferencedSelection),
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReferencedSelection {
    Combine {
        operator: crate::MaskOperator,
        inputs: Vec<MaskReference>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        preserve: Vec<MaskReference>,
    },
}

impl CompoundStep {
    fn name(&self) -> Option<&str> {
        match self {
            Self::Selection { name, .. } => Some(name),
            Self::Edit { name, .. } => name.as_deref(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StepReference {
    /// Name of an earlier successful step on the same photo.
    pub result: String,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(untagged)]
pub enum OperationReference {
    Id(Uuid),
    Step(StepReference),
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(untagged)]
pub enum MaskReference {
    Id(Uuid),
    Step(StepReference),
    Named(SelectionReference),
    Region(RoleRegion),
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SelectionReference {
    /// Exact saved selection name on the target photo.
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RoleRegion {
    /// Explicitly bound subject role on this photo.
    pub role: String,
    /// Region with a verified mask binding.
    pub region: Region,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct CompoundResult {
    pub mode: CompoundMode,
    pub completed_steps: usize,
    pub failed_steps: usize,
    pub photos: Vec<CompoundPhoto>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct CompoundPhoto {
    pub photo_id: Uuid,
    pub short_id: String,
    pub previous_revision: Uuid,
    pub revision: Uuid,
    pub steps: Vec<CompoundOutcome>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct CompoundOutcome {
    pub step: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(flatten)]
    pub outcome: CompoundOutcomeKind,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CompoundOutcomeKind {
    Selection {
        mask: Uuid,
        recipe: SelectionVersion,
        coverage: MaskStatus,
        #[serde(skip_serializing_if = "Option::is_none")]
        saved_name: Option<String>,
    },
    Operation {
        operation: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        strength: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        enabled: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        masks: Option<LocalMask>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        roles: Vec<ResolvedRoleRegion>,
    },
    Failed {
        error: Error,
    },
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ResolvedRoleRegion {
    pub role: String,
    pub subject: Uuid,
    pub region: Region,
    pub mask: Uuid,
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}

fn guarded_context(error: Error, photo: &Photo, step: usize) -> Error {
    error.with_context(|context| {
        context.photo = Some(photo.short_id.clone());
        context.current_revision = Some(photo.current_revision);
        context.step = Some(step);
    })
}

fn resolve_operation(
    reference: OperationReference,
    prior: &HashMap<String, CompoundOutcomeKind>,
) -> Result<Uuid> {
    match reference {
        OperationReference::Id(id) => Ok(id),
        OperationReference::Step(StepReference { result }) => match prior.get(&result) {
            Some(CompoundOutcomeKind::Operation { operation, .. }) => Ok(*operation),
            _ => Err(invalid(format!(
                "operation result {result:?} must name an earlier successful edit on this photo"
            ))),
        },
    }
}

fn resolve_mask(
    db: &Connection,
    photo: &Photo,
    reference: MaskReference,
    prior: &HashMap<String, CompoundOutcomeKind>,
    roles: &mut Vec<ResolvedRoleRegion>,
) -> Result<Uuid> {
    match reference {
        MaskReference::Id(id) => Ok(id),
        MaskReference::Step(StepReference { result }) => match prior.get(&result) {
            Some(CompoundOutcomeKind::Selection { mask, .. }) => Ok(*mask),
            _ => Err(invalid(format!(
                "mask result {result:?} must name an earlier successful selection on this photo"
            ))),
        },
        MaskReference::Named(SelectionReference { name }) => {
            if let Some(CompoundOutcomeKind::Selection { mask, .. }) = prior.get(&name) {
                return Ok(*mask);
            }
            named_mask_in(db, photo.id, &name)?.map(|mask| mask.id).ok_or_else(|| {
                Error::new(ErrorCode::NotFound, format!(
                    "selection {name:?} was not found on this photo; use masks list to inspect saved names"
                ))
            })
        }
        MaskReference::Region(RoleRegion { role, region }) => {
            let subject = subject_role(db, photo.id, &role)?.ok_or_else(|| {
                Error::new(
                    ErrorCode::NotFound,
                    format!("subject role {role:?} is unbound"),
                )
                .with_context(|context| {
                    context.recovery = Some(
                        "Confirm the subject with subjects bind-role, or use a verified mask UUID."
                            .into(),
                    );
                })
            })?;
            let mask = region_binding(db, subject, region)?.ok_or_else(|| {
                Error::new(
                    ErrorCode::MaskNeedsReview,
                    format!("subject {subject} in role {role:?} has no verified {region:?} mask"),
                )
                .with_context(|context| {
                    context.recovery = Some(
                        "Review the region and bind a verified mask with subjects bind-region."
                            .into(),
                    );
                })
            })?;
            roles.push(ResolvedRoleRegion {
                role,
                subject,
                region,
                mask,
            });
            Ok(mask)
        }
    }
}

fn resolve_masks(
    db: &Connection,
    photo: &Photo,
    masks: LocalMask<MaskReference>,
    prior: &HashMap<String, CompoundOutcomeKind>,
    roles: &mut Vec<ResolvedRoleRegion>,
) -> Result<LocalMask> {
    let mut resolve = |reference| resolve_mask(db, photo, reference, prior, roles);
    Ok(LocalMask {
        target: resolve(masks.target)?,
        exclusions: masks
            .exclusions
            .into_iter()
            .map(&mut resolve)
            .collect::<Result<_>>()?,
        protections: masks
            .protections
            .into_iter()
            .map(|p| {
                Ok(Protection {
                    mask: resolve(p.mask)?,
                    mode: p.mode,
                    strength: p.strength,
                })
            })
            .collect::<Result<_>>()?,
        use_frozen: masks.use_frozen,
        accept_review: masks.accept_review,
    })
}

fn resolve_definition(
    db: &Connection,
    photo: &Photo,
    definition: CompoundSelectionDefinition,
    prior: &HashMap<String, CompoundOutcomeKind>,
) -> Result<SelectionDefinition> {
    match definition {
        CompoundSelectionDefinition::Native(definition) => Ok(definition),
        CompoundSelectionDefinition::Referenced(ReferencedSelection::Combine {
            operator,
            inputs,
            preserve,
        }) => {
            let mut roles = Vec::new();
            let mut resolve = |reference| resolve_mask(db, photo, reference, prior, &mut roles);
            Ok(SelectionDefinition::Combine {
                operator,
                inputs: inputs
                    .into_iter()
                    .map(&mut resolve)
                    .collect::<Result<_>>()?,
                preserve: preserve.into_iter().map(resolve).collect::<Result<_>>()?,
            })
        }
    }
}

fn with_reference(
    mut edit: Edit<OperationReference>,
    reference_mask: Uuid,
) -> Result<Edit<OperationReference>> {
    let adjustment = match &mut edit {
        Edit::Add { adjustment, .. }
        | Edit::Update {
            adjustment: Some(adjustment),
            ..
        } => adjustment,
        _ => {
            return Err(invalid(
                "reference_mask requires a new or replacement skin adjustment",
            ));
        }
    };
    use crate::{Retouch, SkinCorrection, SkinReference};
    match adjustment {
        Adjustment::Retouch {
            parameters:
                Retouch::Skin {
                    correction:
                        SkinCorrection::GlareReduce {
                            reference_mask: inline @ None,
                        },
                },
            ..
        } => *inline = Some(reference_mask),
        Adjustment::Retouch {
            parameters:
                Retouch::Skin {
                    correction:
                        SkinCorrection::ChromaMatch {
                            reference: inline @ None,
                            ..
                        },
                },
            ..
        } => {
            *inline = Some(SkinReference::Region {
                mask: reference_mask,
            })
        }
        _ => {
            return Err(invalid(
                "reference_mask requires glare_reduce without an inline reference or chroma_match with an omitted reference",
            ));
        }
    }
    Ok(edit)
}

fn with_masks(adjustment: Adjustment, masks: Option<LocalMask>) -> Result<Adjustment> {
    let Some(masks) = masks else {
        return Ok(adjustment);
    };
    match adjustment {
        Adjustment::Photographic {
            parameters,
            mask: None,
        } => Ok(Adjustment::Localized { parameters, masks }),
        Adjustment::Retouch {
            parameters,
            masks: None,
            group,
        } => Ok(Adjustment::Retouch {
            parameters,
            masks: Some(masks),
            group,
        }),
        _ => Err(invalid(
            "step masks require a photographic or retouch adjustment without inline masks",
        )),
    }
}

fn apply_edit(
    db: &Connection,
    photo: &Photo,
    revision: &mut Revision,
    edit: Edit<OperationReference>,
    masks: Option<LocalMask>,
    roles: Vec<ResolvedRoleRegion>,
    prior: &HashMap<String, CompoundOutcomeKind>,
) -> Result<CompoundOutcomeKind> {
    let mut masks = masks;
    let (edit, id, inserted) = match edit {
        Edit::Add {
            adjustment,
            strength,
            index,
        } => (
            Edit::Add {
                adjustment: with_masks(adjustment, masks.take())?,
                strength,
                index,
            },
            None,
            Some(index.unwrap_or(revision.graph.operations.len())),
        ),
        Edit::Update {
            id,
            adjustment,
            strength,
            enabled,
        } => {
            let id = resolve_operation(id, prior)?;
            let adjustment = adjustment
                .map(|value| with_masks(value, masks.take()))
                .transpose()?;
            (
                Edit::Update {
                    id,
                    adjustment,
                    strength,
                    enabled,
                },
                Some(id),
                None,
            )
        }
        Edit::Move { id, index } => {
            let id = resolve_operation(id, prior)?;
            (Edit::Move { id, index }, Some(id), None)
        }
        Edit::Remove { id } => {
            let id = resolve_operation(id, prior)?;
            (Edit::Remove { id }, Some(id), None)
        }
    };
    if masks.is_some() {
        return Err(invalid(
            "step masks require a new or replacement adjustment",
        ));
    }
    edit.validate_numbers()?;
    prepare_edit(db, photo, revision, edit)
        .map_err(|error| error.with_context(|context| context.operation = id))?;
    let operation = inserted
        .map(|index| revision.graph.operations[index].id)
        .or(id)
        .expect("all edit actions identify an operation");
    let saved = revision
        .graph
        .operations
        .iter()
        .find(|op| op.id == operation);
    let outcome = CompoundOutcomeKind::Operation {
        operation,
        strength: saved.map(|op| revision.graph.operation_strength(op)),
        enabled: saved.map(|op| op.enabled),
        masks: saved.and_then(|op| match &op.adjustment {
            Adjustment::Localized { masks, .. } => Some(masks.clone()),
            Adjustment::Retouch { masks, .. } => masks.clone(),
            _ => None,
        }),
        roles,
    };
    Ok(outcome)
}

fn check_target(
    input: &CompoundRequest,
    target: &CompoundTarget,
    photo: &Photo,
    seen: &mut HashSet<Uuid>,
) -> Result<()> {
    if !seen.insert(photo.id) {
        return Err(invalid(format!(
            "photo {} occurs more than once",
            photo.short_id
        )));
    }
    check_expected(photo, Some(target.expect_revision))?;
    if !(1..=200).contains(&(input.steps.len() + target.steps.len())) {
        return Err(invalid(
            "compound requests require 1 to 200 steps per photo",
        ));
    }
    let mut names = HashSet::new();
    for (index, step) in input.steps.iter().chain(&target.steps).enumerate() {
        if let Some(name) = step.name()
            && (name.trim().is_empty() || name.len() > 80 || !names.insert(name))
        {
            return Err(guarded_context(
                invalid(format!(
                    "step name {name:?} must be nonempty, at most 80 bytes and unique within the photo"
                )),
                photo,
                index,
            ));
        }
    }
    Ok(())
}

fn checked_targets<'a>(
    db: &Connection,
    input: &'a CompoundRequest,
) -> Result<Vec<(Photo, &'a CompoundTarget)>> {
    let mut seen = HashSet::new();
    let mut targets = Vec::new();
    for target in &input.targets {
        let photo = photo_in(db, &target.photo)?;
        check_target(input, target, &photo, &mut seen)?;
        targets.push((photo, target));
    }
    Ok(targets)
}

fn selection_request(
    definition: SelectionDefinition,
    name: Option<String>,
    stage: Option<usize>,
) -> ResolveSelection {
    ResolveSelection {
        definition,
        name,
        revision: Selection::Current,
        stage,
        amend: None,
        expect_revision: None,
    }
}

fn independent_shape(step: &CompoundStep) -> bool {
    matches!(
        step,
        CompoundStep::Selection {
            definition: CompoundSelectionDefinition::Native(
                SelectionDefinition::Rectangle { .. }
                    | SelectionDefinition::Ellipse { .. }
                    | SelectionDefinition::Polygon { .. }
                    | SelectionDefinition::Bezier { .. }
            ),
            ..
        }
    )
}

struct PreparedShape {
    selection: MaskInspection,
    compressed: Option<blake3::Hash>,
}

struct CompoundPhotoEdits<'a> {
    photo: &'a Photo,
    accepted: &'a Revision,
    revision: Revision,
    prior: HashMap<String, CompoundOutcomeKind>,
}

impl<'a> CompoundPhotoEdits<'a> {
    fn new(photo: &'a Photo, accepted: &'a Revision) -> Self {
        Self {
            photo,
            accepted,
            revision: accepted.clone(),
            prior: HashMap::new(),
        }
    }

    fn step(
        &mut self,
        project: &Project,
        step: &CompoundStep,
        prepared: Option<PreparedShape>,
        partial: bool,
    ) -> Result<CompoundOutcomeKind> {
        let db = &project.db;
        let photo = self.photo;
        let accepted = self.accepted;
        let prior = &self.prior;
        let outcome = match step.clone() {
            CompoundStep::Selection {
                definition,
                stage,
                save_as,
                ..
            } => {
                let staged = prepared
                    .map(|mask| project.use_compound_shape(photo, accepted, mask))
                    .transpose()?
                    .flatten();
                let selection = match staged {
                    Some(mask) => mask,
                    None => project.prepare_selection(
                        photo,
                        accepted,
                        selection_request(
                            resolve_definition(db, photo, definition, prior)?,
                            save_as,
                            stage,
                        ),
                    )?,
                };
                store_selection(db, &selection, None)?;
                CompoundOutcomeKind::Selection {
                    mask: selection.mask.id,
                    recipe: selection.mask.recipe,
                    coverage: selection.mask.status,
                    saved_name: selection.mask.name,
                }
            }
            CompoundStep::Edit {
                edit,
                masks,
                reference_mask,
                ..
            } => {
                let mut roles = Vec::new();
                let masks = masks
                    .map(|value| resolve_masks(db, photo, value, prior, &mut roles))
                    .transpose()?;
                let mut edit = *edit;
                if let Some(reference) = reference_mask {
                    let mask = resolve_mask(db, photo, reference, prior, &mut roles)?;
                    edit = with_reference(edit, mask)?;
                }
                let mut proposed = self.revision.clone();
                let outcome = apply_edit(db, photo, &mut proposed, edit, masks, roles, prior)?;
                if partial {
                    project.checked_stages(photo, &proposed)?;
                }
                self.revision = proposed;
                outcome
            }
        };
        if let Some(name) = step.name() {
            self.prior.insert(name.to_owned(), outcome.clone());
        }
        Ok(outcome)
    }
}

impl Project {
    fn prepare_compound_shapes(
        &self,
        input: &CompoundRequest,
    ) -> HashMap<(Uuid, usize), PreparedShape> {
        // Most requests just edit operations. Avoid an extra database lookup for those.
        let has_shapes = match input.steps.first() {
            Some(step) => independent_shape(step),
            None => input
                .targets
                .iter()
                .filter_map(|target| target.steps.first())
                .any(independent_shape),
        };
        if !has_shapes {
            return HashMap::new();
        }
        let Ok(targets) = checked_targets(&self.db, input) else {
            // Recheck revisions and any concurrent receipt in the main transaction.
            return HashMap::new();
        };
        // Limit speculative writes in large compound requests. Further steps
        // take the ordinary path inside the transaction.
        let mut remaining = 512 * 1024 * 1024_u64;
        let mut prepared = HashMap::new();
        for (photo, target) in targets {
            let Ok(accepted) = revision_in(&self.db, photo.id, target.expect_revision) else {
                continue;
            };
            let sample_bytes = 4 * u64::from(photo.source.width) * u64::from(photo.source.height);
            for (index, step) in input
                .steps
                .iter()
                .chain(&target.steps)
                .take_while(|step| independent_shape(step))
                .enumerate()
            {
                let Some(next) = remaining.checked_sub(sample_bytes) else {
                    break;
                };
                let CompoundStep::Selection {
                    definition: CompoundSelectionDefinition::Native(definition),
                    save_as,
                    stage,
                    ..
                } = step
                else {
                    break;
                };
                let command = selection_request(definition.clone(), save_as.clone(), *stage);
                let Ok((selection, compressed)) =
                    self.prepare_selection_asset(&photo, &accepted, command, true)
                else {
                    break;
                };
                remaining = next;
                prepared.insert(
                    (photo.id, index),
                    PreparedShape {
                        selection,
                        compressed,
                    },
                );
            }
        }
        prepared
    }

    fn use_compound_shape(
        &self,
        photo: &Photo,
        accepted: &Revision,
        prepared: PreparedShape,
    ) -> Result<Option<MaskInspection>> {
        let PreparedShape {
            selection,
            compressed,
        } = prepared;
        let anchor = &selection.mask.anchor;
        let stages = crate::model::stages(photo, &accepted.graph)?;
        let matches = selection.mask.source_blake3 == photo.asset_hash
            && anchor.revision_id == accepted.id
            && stages.get(anchor.stage).is_some_and(|stage| {
                stage.key == anchor.stage_key && stage.transform_id == anchor.transform_id
            });
        if !matches {
            return Ok(None);
        }
        self.open_verified_source(photo)?;
        let mask = &selection.mask;
        let exact_compressed_match = compressed.is_some_and(|expected| {
            let path = std::path::Path::new("masks-v1").join(&mask.asset_blake3);
            crate::assets::open_regular(&self.root, &path)
                .ok()
                .and_then(|mut file| hash_file(&mut file).ok())
                .is_some_and(|digest| expected.to_hex().as_str() == digest)
        });
        // A newly written asset can be verified against the exact compressed
        // stream emitted by the trusted encoder. Other assets need the logical check.
        if !exact_compressed_match {
            verify_asset(self, mask)?;
        }
        Ok(Some(selection))
    }

    /// Apply ordered photo edits with required revision guards and one receipt.
    pub fn apply_compound(
        &self,
        input: CompoundRequest,
        request: Option<&str>,
    ) -> Result<CompoundResult> {
        if !(1..=200).contains(&input.targets.len()) {
            return Err(invalid("compound requests require 1 to 200 photos"));
        }
        let key = signature("op apply", &input)?;
        if let Some(replayed) = receipt(&self.db, request, &key)? {
            return Ok(replayed);
        }
        let mut prepared = self.prepare_compound_shapes(&input);
        self.mutation(request, &key, |tx| {
            let targets = checked_targets(tx, &input)?;

            let mut result = CompoundResult {
                mode: input.mode,
                completed_steps: 0,
                failed_steps: 0,
                photos: Vec::new(),
            };
            for (photo, target) in targets {
                let accepted = revision_in(tx, photo.id, target.expect_revision)?;
                let mut edits = CompoundPhotoEdits::new(&photo, &accepted);
                let mut outcomes = Vec::new();
                let mut edited = false;
                let partial = matches!(input.mode, CompoundMode::Partial);
                for (index, step) in input.steps.iter().chain(&target.steps).enumerate() {
                    if partial {
                        tx.execute_batch("SAVEPOINT compound_step")?;
                    }
                    let outcome =
                        edits.step(self, step, prepared.remove(&(photo.id, index)), partial);
                    let outcome = match outcome {
                        Ok(value) => {
                            if partial {
                                tx.execute_batch("RELEASE compound_step")?;
                            }
                            result.completed_steps += 1;
                            edited |= matches!(value, CompoundOutcomeKind::Operation { .. });
                            value
                        }
                        Err(error) => {
                            let error = guarded_context(error, &photo, index);
                            if !partial
                                || matches!(error.code, ErrorCode::Database | ErrorCode::Internal)
                            {
                                return Err(error);
                            }
                            tx.execute_batch("ROLLBACK TO compound_step; RELEASE compound_step")?;
                            result.failed_steps += 1;
                            CompoundOutcomeKind::Failed { error }
                        }
                    };
                    outcomes.push(CompoundOutcome {
                        step: index,
                        name: step.name().map(str::to_owned),
                        outcome,
                    });
                }
                let mut revision = edits.revision;
                if edited {
                    if !partial {
                        self.checked_stages(&photo, &revision).map_err(|error| {
                            error.with_context(|context| {
                                context.photo = Some(photo.short_id.clone());
                                context.current_revision = Some(photo.current_revision);
                            })
                        })?;
                    }
                    revision = commit_revision(tx, revision)?;
                }
                result.photos.push(CompoundPhoto {
                    photo_id: photo.id,
                    short_id: photo.short_id,
                    previous_revision: accepted.id,
                    revision: revision.id,
                    steps: outcomes,
                });
            }
            Ok(result)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepared_shape_rechecks_the_published_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project.json");
        Project::create(&root, None).unwrap();
        let mut project = Project::open(&root).unwrap();
        let path = dir.path().join("source.png");
        image::RgbImage::new(32, 24).save(&path).unwrap();
        let photo = project
            .import(&[path], crate::ImportMode::Copy, None)
            .unwrap()
            .remove(0);
        let input: CompoundRequest = serde_json::from_value(serde_json::json!({
            "targets": [{"photo": photo.short_id, "expect_revision": photo.current_revision}],
            "steps": [{"type": "selection", "name": "shape", "definition": {
                "type": "ellipse", "rect": {"x":4, "y":5, "width":13, "height":10}
            }}]
        }))
        .unwrap();
        let shape = project
            .prepare_compound_shapes(&input)
            .remove(&(photo.id, 0))
            .unwrap();
        assert!(shape.compressed.is_some());
        let asset = project
            .root
            .join("masks-v1")
            .join(&shape.selection.mask.asset_blake3);
        std::fs::write(asset, b"corrupt compressed mask data").unwrap();

        let revision = revision_in(&project.db, photo.id, photo.current_revision).unwrap();
        let error = project
            .use_compound_shape(&photo, &revision, shape)
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidProject);
    }
}
