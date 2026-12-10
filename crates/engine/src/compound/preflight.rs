use std::path::{Path, PathBuf};

use super::*;
use crate::{PixelRegion, Retouch, SkinCorrection, selection::mask_in};

#[derive(Debug, JsonSchema, Serialize)]
pub struct CompoundPreflight {
    pub mode: CompoundMode,
    pub ready: bool,
    pub photos: Vec<PreflightPhoto>,
}

#[derive(Debug, JsonSchema, Serialize)]
pub struct PreflightPhoto {
    pub photo: String,
    pub photo_id: Option<Uuid>,
    pub filename: Option<String>,
    pub current_revision: Option<Uuid>,
    pub ready: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<PreflightFailure>,
    pub steps: Vec<PreflightStep>,
}

#[derive(Debug, JsonSchema, Serialize)]
pub struct PreflightStep {
    pub step: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub operation_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selections: Vec<MaskReference>,
    #[serde(flatten)]
    pub outcome: PreflightOutcome,
}

#[derive(Debug, JsonSchema, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PreflightOutcome {
    Ready,
    Failed { failure: Box<PreflightFailure> },
    Blocked { depends_on: PreflightDependency },
}

#[derive(Clone, Debug, JsonSchema, Serialize)]
pub struct PreflightDependency {
    pub step: Option<usize>,
    pub operation: Option<Uuid>,
}

#[derive(Debug, JsonSchema, Serialize)]
pub struct PreflightFailure {
    pub error: Error,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_selection_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<PreflightEvidence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence_error: Option<Error>,
}

impl From<Error> for PreflightFailure {
    fn from(error: Error) -> Self {
        Self {
            error,
            operation_type: None,
            sample_selection_name: None,
            evidence: None,
            evidence_error: None,
        }
    }
}

#[derive(Debug, JsonSchema, Serialize)]
pub struct PreflightEvidence {
    pub bounds: PixelRegion,
    pub input_stage: usize,
    pub crop: PathBuf,
    pub overlay: PathBuf,
}

fn adjustment_type(adjustment: &Adjustment) -> String {
    let kind = match adjustment {
        Adjustment::Exposure { .. } => "exposure",
        Adjustment::Crop { .. } => "crop",
        Adjustment::LensProfile { .. } => "lens_profile",
        Adjustment::Geometry { .. } => "geometry",
        Adjustment::Photographic { .. } => "photographic",
        Adjustment::Localized { .. } => "localized",
        Adjustment::ExternalPatch { .. } => "external_patch",
        Adjustment::Retouch { parameters, .. } => match parameters {
            Retouch::Clone { .. } => "clone",
            Retouch::Heal { .. } => "heal",
            Retouch::Inpaint { .. } => "inpaint",
            Retouch::Dodge { .. } => "dodge",
            Retouch::Burn { .. } => "burn",
            Retouch::FixedFrequency { .. } => "fixed_frequency",
            Retouch::Frequency { .. } => "frequency",
            Retouch::Liquify { .. } => "liquify",
            Retouch::Skin { correction } => match correction {
                SkinCorrection::GlareReduce { .. } => "glare_reduce",
                SkinCorrection::ChromaMatch { .. } => "chroma_match",
                SkinCorrection::Harmonize { .. } => "harmonize",
                SkinCorrection::Brighten { .. } => "brighten",
                SkinCorrection::RednessReduce { .. } => "redness_reduce",
                SkinCorrection::Saturation { .. } => "saturation",
            },
        },
    };
    kind.to_owned()
}

fn edit_parts(
    edit: &Edit<OperationReference>,
) -> (&str, Option<&Adjustment>, Option<&OperationReference>) {
    match edit {
        Edit::Add { adjustment, .. } => ("add", Some(adjustment), None),
        Edit::Update { id, adjustment, .. } => ("update", adjustment.as_ref(), Some(id)),
        Edit::Move { id, .. } => ("move", None, Some(id)),
        Edit::Remove { id } => ("remove", None, Some(id)),
    }
}

fn referenced_name(reference: &MaskReference) -> Option<&str> {
    match reference {
        MaskReference::Step(StepReference { result }) => Some(result),
        MaskReference::Named(SelectionReference { name }) => Some(name),
        _ => None,
    }
}

impl PreflightStep {
    fn new(step: &CompoundStep, index: usize) -> Self {
        let mut selections = Vec::new();
        let operation_type = match step {
            CompoundStep::Selection { definition, .. } => {
                match definition {
                    CompoundSelectionDefinition::Referenced(ReferencedSelection::Combine {
                        inputs,
                        preserve,
                        ..
                    }) => selections.extend(inputs.iter().chain(preserve).cloned()),
                    CompoundSelectionDefinition::Native(SelectionDefinition::Combine {
                        inputs,
                        preserve,
                        ..
                    }) => selections.extend(
                        inputs
                            .iter()
                            .chain(preserve)
                            .copied()
                            .map(MaskReference::Id),
                    ),
                    _ => {}
                }
                "selection".into()
            }
            CompoundStep::Edit {
                edit,
                masks,
                reference_mask,
                ..
            } => {
                if let Some(masks) = masks {
                    selections.push(masks.target.clone());
                    selections.extend(masks.exclusions.iter().cloned());
                    selections.extend(masks.protections.iter().map(|p| p.mask.clone()));
                }
                selections.extend(reference_mask.iter().cloned());
                let (action, adjustment, _) = edit_parts(edit);
                if let Some(adjustment) = adjustment {
                    add_adjustment_selections(&mut selections, adjustment);
                }
                adjustment.map_or_else(|| action.to_owned(), adjustment_type)
            }
        };
        Self {
            step: index,
            name: step.name().map(str::to_owned),
            operation_type,
            operation: None,
            selections,
            outcome: PreflightOutcome::Ready,
        }
    }

    fn fail(&mut self, mut failure: PreflightFailure) {
        failure.operation_type = Some(self.operation_type.clone());
        self.outcome = PreflightOutcome::Failed {
            failure: Box::new(failure),
        };
    }

    fn block(&mut self, step: Option<usize>, operation: Option<Uuid>) {
        self.outcome = PreflightOutcome::Blocked {
            depends_on: PreflightDependency { step, operation },
        };
    }
}

fn add_adjustment_selections(selections: &mut Vec<MaskReference>, adjustment: &Adjustment) {
    match adjustment {
        Adjustment::Localized { masks, .. }
        | Adjustment::Retouch {
            masks: Some(masks), ..
        } => selections.extend(masks.ids().map(MaskReference::Id)),
        _ => {}
    }
    if let Adjustment::Retouch {
        parameters: Retouch::Skin { correction },
        ..
    } = adjustment
    {
        selections.extend(correction.region_reference().map(MaskReference::Id));
    }
}

fn write_evidence(
    project: &Project,
    photo: &Photo,
    revision: &Revision,
    input_stage: usize,
    mask: &crate::ResolvedMask,
    bounds: PixelRegion,
    directory: &Path,
) -> Result<PreflightEvidence> {
    crate::selection::check_photo(mask, photo)?;
    let padding = 24;
    let x = bounds.x.saturating_sub(padding);
    let y = bounds.y.saturating_sub(padding);
    let roi = PixelRegion {
        x,
        y,
        width: (bounds.x + bounds.width + padding).min(mask.width) - x,
        height: (bounds.y + bounds.height + padding).min(mask.height) - y,
    };
    let mut raster = project.render_prefix_region(photo, revision.clone(), input_stage, roi)?;
    let directory = crate::inspection::directory(project, directory)?;
    let name = |kind| {
        let key = blake3::hash(format!("{}:{}:{input_stage}:{kind}", photo.id, mask.id).as_bytes())
            .to_hex();
        format!("correction-{}", &key[..24])
    };
    let (crop, _) = crate::inspection::publish(project, &directory, &name("crop"), &raster, None)?;
    project.overlay_mask_crop(&mut raster, mask, roi)?;
    let (overlay, _) =
        crate::inspection::publish(project, &directory, &name("overlay"), &raster, None)?;
    Ok(PreflightEvidence {
        bounds: roi,
        input_stage,
        crop,
        overlay,
    })
}

impl Project {
    /// Check a compound request in the open project's private work area.
    pub fn preflight_compound(
        &self,
        input: CompoundRequest,
        evidence: Option<&Path>,
    ) -> Result<CompoundPreflight> {
        if !(1..=200).contains(&input.targets.len()) {
            return Err(invalid("compound requests require 1 to 200 photos"));
        }
        self.refresh()?;
        // The catalog and assets in Project::root are private to this open project.
        // Trial rows are rolled back without acquiring a project write lock.
        let trial = self.db.unchecked_transaction()?;
        let mut seen = HashSet::new();
        let mut photos = Vec::new();
        for target in &input.targets {
            let mut report = PreflightPhoto {
                photo: target.photo.clone(),
                photo_id: None,
                filename: None,
                current_revision: None,
                ready: false,
                failure: None,
                steps: input
                    .steps
                    .iter()
                    .chain(&target.steps)
                    .enumerate()
                    .map(|(i, step)| PreflightStep::new(step, i))
                    .collect(),
            };
            trial.execute_batch("SAVEPOINT preflight_photo")?;
            let result = (|| {
                let photo = photo_in(&trial, &target.photo)?;
                report.photo_id = Some(photo.id);
                report.filename = Some(photo.name.clone());
                report.current_revision = Some(photo.current_revision);
                check_target(&input, target, &photo, &mut seen)?;
                let accepted = revision_in(&trial, photo.id, target.expect_revision)?;
                self.preflight_photo(&input, target, &photo, &accepted, &mut report, evidence);
                Ok::<_, Error>(())
            })();
            if let Err(error) = result {
                let step = error.context.as_ref().and_then(|context| context.step);
                for current in &mut report.steps {
                    current.block(step, None);
                }
                if let Some(step) = step {
                    report.steps[step].fail(error.into());
                } else {
                    report.failure = Some(error.into());
                }
            }
            trial.execute_batch("ROLLBACK TO preflight_photo; RELEASE preflight_photo")?;
            report.ready = report.failure.is_none()
                && report
                    .steps
                    .iter()
                    .all(|step| matches!(step.outcome, PreflightOutcome::Ready));
            photos.push(report);
        }
        trial.rollback()?;
        Ok(CompoundPreflight {
            mode: input.mode,
            ready: photos.iter().all(|photo| photo.ready),
            photos,
        })
    }

    fn preflight_photo(
        &self,
        input: &CompoundRequest,
        target: &CompoundTarget,
        photo: &Photo,
        accepted: &Revision,
        report: &mut PreflightPhoto,
        evidence: Option<&Path>,
    ) {
        let partial = matches!(input.mode, CompoundMode::Partial);
        let mut edits = CompoundPhotoEdits::new(photo, accepted);
        let mut unavailable = HashMap::new();
        let mut failed_edit = None;
        let mut edited = false;
        for (step, current) in input
            .steps
            .iter()
            .chain(&target.steps)
            .zip(&mut report.steps)
        {
            let related = current
                .selections
                .iter()
                .filter_map(referenced_name)
                .find_map(|name| unavailable.get(name).copied());
            let dependency = if let CompoundStep::Edit { edit, .. } = step {
                let (_, adjustment, reference) = edit_parts(edit);
                if let Some(reference) = reference {
                    current.operation = resolve_operation(reference.clone(), &edits.prior).ok();
                    if adjustment.is_none()
                        && let Some(op) = edits
                            .revision
                            .graph
                            .operations
                            .iter()
                            .find(|op| Some(op.id) == current.operation)
                    {
                        current.operation_type = adjustment_type(&op.adjustment);
                        add_adjustment_selections(&mut current.selections, &op.adjustment);
                    }
                }
                related
                    .or_else(|| match reference {
                        Some(OperationReference::Step(StepReference { result })) => {
                            unavailable.get(result.as_str()).copied()
                        }
                        _ => None,
                    })
                    .or(failed_edit)
            } else {
                related
            };
            let blocker = if let Some(blocker) = dependency {
                current.block(Some(blocker), None);
                Some(blocker)
            } else {
                match edits.step(self, step, None, partial) {
                    Ok(CompoundOutcomeKind::Operation { operation, .. }) => {
                        current.operation = Some(operation);
                        edited = true;
                        None
                    }
                    Ok(_) => None,
                    Err(error) => {
                        current.fail(guarded_context(error, photo, current.step).into());
                        Some(current.step)
                    }
                }
            };
            if let Some(blocker) = blocker {
                if let Some(name) = step.name() {
                    unavailable.insert(name, blocker);
                }
                if let CompoundStep::Selection {
                    save_as: Some(name),
                    ..
                } = step
                {
                    unavailable.insert(name, blocker);
                }
                if !partial && matches!(step, CompoundStep::Edit { .. }) {
                    failed_edit = failed_edit.or(Some(blocker));
                }
            }
        }
        if edited && let Err(error) = self.render_preflight(photo, &edits.revision) {
            self.record_render_failure(photo, &edits, report, error, evidence);
        }
    }

    fn record_render_failure(
        &self,
        photo: &Photo,
        edits: &CompoundPhotoEdits<'_>,
        report: &mut PreflightPhoto,
        error: Error,
        directory: Option<&Path>,
    ) {
        let context = error.context.as_deref();
        let operation = context.and_then(|context| context.operation);
        let stage = context.and_then(|context| context.input_stage);
        let sample = context
            .and_then(|context| context.skin_sample.as_ref())
            .cloned();
        let step = operation.and_then(|id| {
            report.steps.iter().rposition(|s| {
                s.operation == Some(id) && matches!(s.outcome, PreflightOutcome::Ready)
            })
        });
        let mut failure = PreflightFailure::from(match step {
            Some(index) => guarded_context(error, photo, index),
            None => error,
        });
        let operations = &edits.revision.graph.operations;
        failure.operation_type = stage
            .and_then(|stage| operations.get(stage))
            .map(|op| adjustment_type(&op.adjustment));
        if let Some(sample) = sample {
            if let Some(mask) = sample.mask.and_then(|id| mask_in(&self.db, id).ok()) {
                failure.sample_selection_name = mask.name.clone().or_else(|| edits.prior.iter().find_map(|(name, outcome)| {
                    matches!(outcome, CompoundOutcomeKind::Selection { mask: id, .. } if *id == mask.id).then(|| name.clone())
                }));
                if let (Some(directory), Some(stage), Some(bounds)) =
                    (directory, stage, sample.bounds)
                {
                    match write_evidence(
                        self,
                        photo,
                        &edits.revision,
                        stage,
                        &mask,
                        bounds,
                        directory,
                    ) {
                        Ok(evidence) => failure.evidence = Some(evidence),
                        Err(error) => failure.evidence_error = Some(error),
                    }
                }
            } else if let Some(sample) = sample
                .named_sample
                .and_then(|id| self.named_sample(id).ok())
            {
                failure.sample_selection_name = Some(sample.name);
            }
        }
        for current in &mut report.steps {
            if Some(current.step) == step || !matches!(current.outcome, PreflightOutcome::Ready) {
                continue;
            }
            if current.operation.is_some_and(|id| {
                operations
                    .iter()
                    .position(|op| op.id == id)
                    .is_some_and(|index| stage.is_none_or(|stage| index >= stage))
            }) {
                current.block(step, operation);
            }
        }
        if let Some(step) = step {
            report.steps[step].fail(failure);
        } else {
            report.failure = Some(failure);
        }
    }
}
