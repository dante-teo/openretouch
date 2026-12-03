use std::collections::{HashMap, HashSet};

use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Adjustment, Edit, Error, ErrorCode, LocalMask, MaskStatus, Photo, Project, Protection, Region,
    ResolveSelection, Result, Revision, Selection, SelectionDefinition, SelectionVersion,
    project::{check_expected, commit_revision, photo_in, prepare_edit, revision_in, signature},
    selection::{named_mask_in, store_selection},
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
        definition: SelectionDefinition,
        stage: Option<usize>,
    },
    /// Apply a typed add, update, move or remove to the working graph.
    Edit {
        /// An optional label for the operation result, unique within this photo.
        name: Option<String>,
        edit: Box<Edit<OperationReference>>,
        /// Use saved masks or earlier selection results on a photographic or retouch adjustment.
        masks: Option<LocalMask<MaskReference>>,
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

fn resolve_masks(
    db: &Connection,
    photo: &Photo,
    masks: LocalMask<MaskReference>,
    prior: &HashMap<String, CompoundOutcomeKind>,
    roles: &mut Vec<ResolvedRoleRegion>,
) -> Result<LocalMask> {
    let mut resolve = |reference: MaskReference| {
        match reference {
        MaskReference::Id(id) => Ok(id),
        MaskReference::Step(StepReference { result }) => match prior.get(&result) {
            Some(CompoundOutcomeKind::Selection { mask, .. }) => Ok(*mask),
            _ => Err(invalid(format!(
                "mask result {result:?} must name an earlier successful selection on this photo"
            ))),
        },
        MaskReference::Named(SelectionReference { name }) => {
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
    };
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

impl Project {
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
        self.mutation(request, &key, |tx| {
            let mut seen = HashSet::new();
            let mut targets = Vec::new();
            for target in &input.targets {
                let photo = photo_in(tx, &target.photo)?;
                if !seen.insert(photo.id) {
                    return Err(invalid(format!("photo {} occurs more than once", photo.short_id)));
                }
                check_expected(&photo, Some(target.expect_revision))?;
                let steps = input.steps.iter().chain(&target.steps);
                if !(1..=200).contains(&(input.steps.len() + target.steps.len())) {
                    return Err(invalid("compound requests require 1 to 200 steps per photo"));
                }
                let mut names = HashSet::new();
                for (index, step) in steps.enumerate() {
                    if let Some(name) = step.name()
                        && (name.trim().is_empty() || name.len() > 80 || !names.insert(name))
                    {
                        return Err(guarded_context(invalid(format!(
                            "step name {name:?} must be nonempty, at most 80 bytes and unique within the photo"
                        )), &photo, index));
                    }
                }
                targets.push((photo, target));
            }

            let mut result = CompoundResult {
                mode: input.mode, completed_steps: 0, failed_steps: 0, photos: Vec::new(),
            };
            for (photo, target) in targets {
                let accepted = revision_in(tx, photo.id, target.expect_revision)?;
                let mut revision = accepted.clone();
                let mut prior = HashMap::new();
                let mut outcomes = Vec::new();
                let mut edited = false;
                let partial = matches!(input.mode, CompoundMode::Partial);
                for (index, step) in input.steps.iter().chain(&target.steps).enumerate() {
                    if partial {
                        tx.execute_batch("SAVEPOINT compound_step")?;
                    }
                    let outcome = match step.clone() {
                        CompoundStep::Selection { definition, stage, save_as, .. } => (|| {
                            let selection = self.prepare_selection(&photo, &accepted, ResolveSelection {
                                definition, name: save_as, revision: Selection::Current, stage, amend: None, expect_revision: None,
                            })?;
                            store_selection(tx, &selection, None)?;
                            Ok(CompoundOutcomeKind::Selection {
                                mask: selection.mask.id,
                                recipe: selection.mask.recipe,
                                coverage: selection.mask.status,
                                saved_name: selection.mask.name,
                            })
                        })(),
                        CompoundStep::Edit { edit, masks, .. } => (|| {
                            let mut roles = Vec::new();
                            let masks = masks.map(|value| resolve_masks(tx, &photo, value, &prior, &mut roles)).transpose()?;
                            let mut proposed = revision.clone();
                            let outcome = apply_edit(tx, &photo, &mut proposed, *edit, masks, roles, &prior)?;
                            if partial {
                                self.checked_stages(&photo, &proposed)?;
                            }
                            revision = proposed;
                            Ok(outcome)
                        })(),
                    };
                    let outcome = match outcome {
                        Ok(value) => {
                            if partial {
                                tx.execute_batch("RELEASE compound_step")?;
                            }
                            result.completed_steps += 1;
                            edited |= matches!(value, CompoundOutcomeKind::Operation { .. });
                            if let Some(name) = step.name() {
                                prior.insert(name.to_owned(), value.clone());
                            }
                            value
                        }
                        Err(error) => {
                            let error = guarded_context(error, &photo, index);
                            if !partial || matches!(error.code, ErrorCode::Database | ErrorCode::Internal) {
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
