use super::*;

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewEffectStatus {
    Changed,
    PartiallyEffective,
    Unchanged,
    ProtectionConflict,
    UnreliableSelection,
    FailedReconstruction,
    Unsupported,
    VisualReview,
    Unevaluated,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ReviewEffect {
    pub status: ReviewEffectStatus,
    pub requested_strength: f64,
    #[schemars(
        description = "Graph or renderer strength before spatial weights, protection, and tool-specific limits."
    )]
    pub effective_strength: f64,
    pub output_stage_key: String,
    pub sampled_effect: Option<ReviewSampledEffect>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ReviewSampledEffect {
    pub sample_stride: u32,
    pub changed_samples: u64,
    pub unchanged_weighted_samples: u64,
}

#[derive(Clone, Debug, JsonSchema, Serialize)]
pub struct ReviewAttribution {
    pub operation_id: Uuid,
    pub assessment: ReviewAssessment,
    pub evidence: String,
}

#[derive(Clone, Debug, Default, JsonSchema, Serialize)]
pub struct ReviewMasks {
    pub target: Option<Uuid>,
    pub exclusions: Vec<Uuid>,
    pub protections: Vec<Protection>,
    pub expected: Option<Uuid>,
    pub excluded_references: Vec<Uuid>,
}

#[derive(Clone, Debug, JsonSchema, Serialize)]
pub struct ReviewCorrection {
    #[schemars(
        description = "CLI subcommand and its supported flags, independent of project addressing."
    )]
    pub command: &'static str,
    pub parameters: Vec<&'static str>,
    pub purpose: &'static str,
}

fn correction(
    command: &'static str,
    parameters: &[&'static str],
    purpose: &'static str,
) -> ReviewCorrection {
    ReviewCorrection {
        command,
        parameters: parameters.to_vec(),
        purpose,
    }
}

pub(super) fn masks(review: &OperationReview<'_>, intent: Option<IntentMasks<'_>>) -> ReviewMasks {
    let mut result = ReviewMasks::default();
    if let Some(local) = review.masks {
        result.target = Some(local.target);
        result.exclusions.clone_from(&local.exclusions);
        result.protections.clone_from(&local.protections);
    }
    if let Some(intent) = intent {
        result.expected = intent.expected;
        result.excluded_references = intent.excluded.to_vec();
    }
    result
}

pub(super) fn effect(review: &OperationReview<'_>) -> ReviewEffect {
    let output = &review.stages[review.index + 1];
    let strength = review.revision.graph.operation_strength(review.op);
    let active = review.stage().key != output.key;
    let effective_strength = match &review.op.adjustment {
        _ if !active => 0.0,
        Adjustment::Retouch { parameters, .. } => parameters.render_strength(review.op, strength),
        Adjustment::ExternalPatch { .. } => review.op.strength,
        _ => strength,
    };
    ReviewEffect {
        status: if active {
            ReviewEffectStatus::Unevaluated
        } else {
            ReviewEffectStatus::Unchanged
        },
        requested_strength: review.op.strength,
        effective_strength,
        output_stage_key: output.key.clone(),
        sampled_effect: None,
    }
}

pub(super) fn finding_status(candidate: &Candidate) -> ReviewEffectStatus {
    match candidate.issue {
        ReviewIssue::HealingArtifact
            if candidate.measurement.magnitude_unit == detection::UNRESOLVED_REPAIR =>
        {
            ReviewEffectStatus::FailedReconstruction
        }
        ReviewIssue::IncompleteCoverage | ReviewIssue::LimitedCorrection => {
            ReviewEffectStatus::PartiallyEffective
        }
        ReviewIssue::ProtectionConflict | ReviewIssue::ProtectionViolation => {
            ReviewEffectStatus::ProtectionConflict
        }
        _ => ReviewEffectStatus::VisualReview,
    }
}

pub(super) fn attribution(candidate: &Candidate, op: &Operation) -> ReviewAttribution {
    use ReviewIssue::*;
    let (assessment, evidence) = match candidate.issue {
        HealingArtifact if candidate.repair_issue.is_some() => (
            ReviewAssessment::Confirmed,
            "The renderer recorded skipped support for this operation and stroke.",
        ),
        ProtectionConflict => (
            ReviewAssessment::Confirmed,
            "The expected mask overlaps an exclusion or zero-effective protected support.",
        ),
        LimitedCorrection => (
            ReviewAssessment::Confirmed,
            "The renderer recorded unresolved or limited correction in this region.",
        ),
        HairResidual => (
            ReviewAssessment::Suspected,
            "The ridge is visible at the output of this repair and was already present in its input.",
        ),
        GeometricDeformation => (
            ReviewAssessment::Confirmed,
            "Displacement and local strain were measured on the field composed by this operation.",
        ),
        ExternalPatchMisalignment => (
            candidate.assessment,
            "Local registration residuals or gradient comparisons implicate the patch; intended replacement structure may differ.",
        ),
        MaskBoundaryLeakage | IncompleteCoverage => (
            candidate.assessment,
            "Operation input/output and effective coverage were compared with the available mask or edge evidence.",
        ),
        Clipping | ProtectionViolation | OutsideMaskChange => (
            ReviewAssessment::Confirmed,
            "The measured transition occurs between this operation's immediate input and output.",
        ),
        _ => (
            candidate.assessment,
            "The measured discontinuity or detail change appeared between this operation's immediate input and output.",
        ),
    };
    ReviewAttribution {
        operation_id: op.id,
        assessment,
        evidence: evidence.into(),
    }
}

pub(super) fn corrections(
    candidate: &Candidate,
    op: &Operation,
    masks: &ReviewMasks,
) -> Vec<ReviewCorrection> {
    use ReviewIssue::*;
    let parameters = match &op.adjustment {
        Adjustment::Retouch { parameters, .. } => Some(parameters),
        _ => None,
    };
    let update = |fields: &[&'static str], purpose| correction("op update", fields, purpose);
    let mut options = match candidate.issue {
        ProtectionViolation | OutsideMaskChange | MaskBoundaryLeakage | IncompleteCoverage
        | ProtectionConflict
            if masks.target.is_some() =>
        {
            vec![
                correction(
                    "masks boundary",
                    &["--roi"],
                    "Inspect the saved boundary on the source grid.",
                ),
                correction(
                    "masks resolve",
                    &[
                        "definition.type=refine",
                        "definition.type=combine",
                        "definition.type=brush",
                    ],
                    "Prepare a refined or manually verified region.",
                ),
                update(
                    &[
                        "--parameters",
                        "masks.target",
                        "masks.exclusions",
                        "masks.protections",
                    ],
                    "Assign the reviewed mask or reconcile the intended and protected regions.",
                ),
            ]
        }
        ExternalPatchMisalignment => vec![
            correction(
                "external align",
                &["evidence", "mode.points"],
                "Inspect registration proposals and residuals or supply manual correspondences.",
            ),
            update(
                &["--parameters", "parameters.blend.alignment"],
                "Evaluate the chosen registered transform.",
            ),
        ],
        ExternalPatchSeam | ExternalPatchMismatch => vec![
            correction(
                "external evidence",
                &["--view diagnostics"],
                "Inspect actual compositing, protection and matching evidence.",
            ),
            update(
                &[
                    "--parameters",
                    "parameters.blend.compositing",
                    "parameters.blend.feather_pixels",
                ],
                "Review color, sharpness, seam and detail restoration behavior.",
            ),
        ],
        SkinToneDiscontinuity | LimitedCorrection
            if matches!(
                parameters,
                Some(Retouch::Skin {
                    correction: SkinCorrection::Harmonize { .. }
                })
            ) =>
        {
            vec![update(
                &[
                    "--parameters",
                    "parameters.correction.settings.chroma",
                    "parameters.correction.settings.luminance",
                    "parameters.correction.settings.transition",
                ],
                "Tune regional chroma, luminance or transition width.",
            )]
        }
        SkinToneDiscontinuity => vec![
            correction(
                "masks resolve",
                &[
                    "definition.type=refine",
                    "definition.refinement.type=feather",
                ],
                "Prepare a reviewed transition around the corrected skin region.",
            ),
            update(
                &["--strength", "--parameters", "masks.target"],
                "Adjust strength or use the revised transition.",
            ),
        ],
        TextureLoss if matches!(parameters, Some(Retouch::Frequency { .. })) => vec![update(
            &[
                "--parameters",
                "parameters.settings.smoothing",
                "parameters.settings.texture_preservation",
                "parameters.settings.texture_recovery",
                "parameters.settings.recovery_source",
            ],
            "Reduce smoothing or restore detail from a reviewed source.",
        )],
        TextureLoss if matches!(parameters, Some(Retouch::FixedFrequency { .. })) => vec![update(
            &[
                "--parameters",
                "parameters.settings.smoothing",
                "parameters.settings.texture",
            ],
            "Review low-band smoothing and high-band gain.",
        )],
        TextureLoss | SharpeningHalo
            if parameters.is_none()
                && !matches!(op.adjustment, Adjustment::ExternalPatch { .. }) =>
        {
            vec![update(
                &[
                    "--strength",
                    "--parameters",
                    "parameters.amount",
                    "parameters.threshold",
                ],
                "Adjust the detail amount or its edge threshold.",
            )]
        }
        HealingArtifact | HairResidual | HairDirectionDiscontinuity if parameters.is_some() => {
            let mut fields = vec!["--parameters", "parameters.strokes"];
            if matches!(
                parameters,
                Some(Retouch::Heal { .. } | Retouch::Clone { .. })
            ) {
                fields.push("parameters.strokes[].donor");
            }
            let view = match candidate.issue {
                _ if candidate.repair_issue.is_some() => "--view unresolved-repair",
                HairResidual => "--view hair-residual",
                HairDirectionDiscontinuity => "--view hair-direction",
                _ => "--view repair-seams",
            };
            vec![
                correction(
                    "retouch inspect",
                    &[view, "--roi"],
                    "Inspect the affected stroke at native resolution.",
                ),
                update(
                    &fields,
                    "Review the repair path, brush and any donor settings.",
                ),
            ]
        }
        GeometricDeformation => vec![
            correction(
                "retouch inspect",
                &["--view displacement", "--roi"],
                "Inspect the displacement on the native grid.",
            ),
            update(
                &[
                    "--strength",
                    "--parameters",
                    "parameters.strokes",
                    "parameters.constraints",
                ],
                "Reduce the affected strokes or pin nearby structures.",
            ),
        ],
        Clipping => vec![correction(
            "inspect quality",
            &["--roi", "--operation", "--profile srgb"],
            "Measure clipping alongside the accepted revision with this operation bypassed.",
        )],
        _ => vec![],
    };
    if !options
        .iter()
        .any(|option| option.parameters.contains(&"--strength"))
    {
        options.push(update(
            &["--strength", "--enabled"],
            "Compare a different amount or bypass this operation.",
        ));
    }
    options
}

pub(super) fn scan_status(
    candidates: &[Candidate],
    effect: Option<&ReviewSampledEffect>,
) -> ReviewEffectStatus {
    use ReviewEffectStatus::*;
    let changed = effect.is_some_and(|effect| effect.changed_samples > 0);
    for status in [
        ProtectionConflict,
        FailedReconstruction,
        PartiallyEffective,
        VisualReview,
    ] {
        if candidates
            .iter()
            .any(|candidate| finding_status(candidate) == status)
        {
            return if status == FailedReconstruction && changed {
                PartiallyEffective
            } else {
                status
            };
        }
    }
    match effect {
        Some(_) if changed => Changed,
        Some(_) => Unchanged,
        None => Unevaluated,
    }
}

#[derive(Debug, JsonSchema, Serialize)]
pub struct ReviewSelectionProblem {
    pub mask_id: Uuid,
    pub status: MaskStatus,
    pub source_region: Option<PixelRegion>,
    pub stale_dependencies: Vec<MaskStage>,
    pub has_semantic_provenance: bool,
}

pub(super) fn selection_problems(
    review: &OperationReview<'_>,
    masks: &[Uuid],
) -> Result<Vec<ReviewSelectionProblem>> {
    let mut problems = Vec::new();
    for &id in masks {
        let mask = selection::mask_in(&review.project.db, id)?;
        selection::check_photo(&mask, review.photo)?;
        let stale_dependencies: Vec<_> = mask
            .color_dependencies
            .iter()
            .chain(&mask.semantic_dependencies)
            .filter(|dep| {
                !review.stages[..=review.index].iter().any(|stage| {
                    stage.key == dep.stage_key && stage.transform_id == dep.transform_id
                })
            })
            .cloned()
            .collect();
        if mask.status != MaskStatus::Ready || !stale_dependencies.is_empty() {
            problems.push(ReviewSelectionProblem {
                mask_id: id,
                status: mask.status,
                source_region: mask.bounds,
                stale_dependencies,
                has_semantic_provenance: !mask.model_analysis.is_empty(),
            });
        }
    }
    Ok(problems)
}

#[derive(Clone, Debug, JsonSchema, Serialize)]
pub struct ReviewRecovery {
    #[schemars(
        description = "Pass this definition to external prepare to export the pinned final region."
    )]
    pub prepare: ExternalRequest,
}

pub(super) fn recovery(
    review: &OperationReview<'_>,
    source: Option<PixelRegion>,
) -> Option<ReviewRecovery> {
    let final_stage = review.stages.last()?;
    let crop = source?;
    if final_stage.deformation_key.is_some() || !crate::retouch::native(final_stage.geometry) {
        return None;
    }
    Some(ReviewRecovery {
        prepare: ExternalRequest {
            photo: review.photo.id.to_string(),
            revision: Selection::Revision(review.revision.id),
            stage: None,
            masks: review.masks.cloned(),
            crop: Some(crop),
            padding: 24,
            references: vec![],
            format: ExternalFormat::Png,
            output: ExportOptions::default(),
        },
    })
}
