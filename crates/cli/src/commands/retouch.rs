use clap::{Subcommand, ValueEnum};
use openretouch_engine::*;
use std::path::PathBuf;
use uuid::Uuid;

use super::Context;
use super::{
    Guard, NativeRoi,
    delivery::{Output, Target},
};
use crate::protocol::{Response, read_json};

#[derive(Subcommand)]
pub(super) enum MasksCommand {
    #[command(about = "Save a new immutable mask and a version of its selection recipe")]
    Resolve {
        photo: String,
        definition: PathBuf,
    },
    List {
        photo: String,
    },
    #[command(about = "Show parameters and dependency status against a photo revision")]
    Show {
        id: Uuid,
        #[arg(long, default_value = "current")]
        revision: Selection,
    },
    #[command(about = "Locate coverage transitions and threshold edges on the native mask grid")]
    Boundary {
        id: Uuid,
        #[command(flatten)]
        area: NativeRoi,
    },
    #[command(about = "Export a native 16-bit grayscale PNG with linear coverage samples")]
    Export {
        id: Uuid,
        #[arg(short, long)]
        output: PathBuf,
        #[command(flatten)]
        area: NativeRoi,
    },
    #[command(about = "Render a tint overlay or a transparent view through the normal job system")]
    Overlay {
        id: Uuid,
        #[command(flatten)]
        area: NativeRoi,
        #[arg(long)]
        transparent: bool,
        #[arg(help = "Highlight the fractional-coverage band and the 50% contour")]
        #[arg(long)]
        boundary: bool,
        #[command(flatten)]
        output: Output,
    },
    #[command(
        about = "Inspect the effective weight of a localized operation after protection and strength"
    )]
    Effective {
        #[command(flatten)]
        target: Target,
        operation: Uuid,
        #[command(flatten)]
        area: NativeRoi,
        #[arg(long)]
        transparent: bool,
        #[command(flatten)]
        output: Output,
    },
    #[command(about = "Arrange mask overlays from multiple photographs on a mapped contact sheet")]
    Contact {
        #[arg(value_delimiter = ',', required = true)]
        masks: Vec<Uuid>,
        #[arg(long, default_value_t = 3)]
        columns: u32,
        #[arg(long, default_value_t = 320)]
        cell: u32,
        #[command(flatten)]
        output: Output,
    },
}

#[derive(Subcommand)]
pub(super) enum VisionCommand {
    #[command(
        about = "List the qualified platform, models, providers and supported region proposals"
    )]
    Models,
    #[command(about = "Register exact user-supplied model files, runtimes and the native worker")]
    Install {
        config: PathBuf,
    },
    Installations,
    Check {
        installation: Uuid,
    },
    Analyze {
        photo: String,
        input: PathBuf,
    },
    List {
        photo: String,
    },
    Show {
        analysis: Uuid,
    },
    Cancel {
        id: Uuid,
    },
    #[command(about = "Produce a color-coded subject, bounding box and landmark overlay")]
    Overlay {
        analysis: Uuid,
        #[command(flatten)]
        area: NativeRoi,
        #[arg(long)]
        max_edge: Option<u32>,
        #[arg(help = "Show semantic class colors instead of subject boxes and landmarks")]
        #[arg(long)]
        semantic: bool,
        #[command(flatten)]
        output: Output,
    },
}

#[derive(Subcommand)]
pub(super) enum SubjectsCommand {
    Show { photo: String, subject: Uuid },
    BindRole { photo: String, input: PathBuf },
    BindRegion { photo: String, input: PathBuf },
    CorrectLaterality { photo: String, input: PathBuf },
}

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum RetouchViewArg {
    Compare,
    Effect,
    Difference,
    Displacement,
    Grid,
    Protection,
    Constraints,
    Silhouette,
    ExposedBackground,
    UnresolvedRepair,
    Donors,
    RepairBoundary,
    RepairSeams,
    HairResidual,
    HairDirection,
    Landmarks,
    LowFrequency,
    HighFrequency,
    ChromaDifference,
    LuminanceDifference,
    SmoothingMask,
    TextureLoss,
    OverRetouch,
    DodgeProposal,
    BurnProposal,
}

impl From<RetouchViewArg> for RetouchView {
    fn from(value: RetouchViewArg) -> Self {
        match value {
            RetouchViewArg::Compare => Self::Compare,
            RetouchViewArg::Effect => Self::Effect,
            RetouchViewArg::Difference => Self::Difference,
            RetouchViewArg::Displacement => Self::Displacement,
            RetouchViewArg::Grid => Self::Grid,
            RetouchViewArg::Protection => Self::Protection,
            RetouchViewArg::Constraints => Self::Constraints,
            RetouchViewArg::Silhouette => Self::Silhouette,
            RetouchViewArg::ExposedBackground => Self::ExposedBackground,
            RetouchViewArg::UnresolvedRepair => Self::UnresolvedRepair,
            RetouchViewArg::Donors => Self::Donors,
            RetouchViewArg::RepairBoundary => Self::RepairBoundary,
            RetouchViewArg::RepairSeams => Self::RepairSeams,
            RetouchViewArg::HairResidual => Self::HairResidual,
            RetouchViewArg::HairDirection => Self::HairDirection,
            RetouchViewArg::Landmarks => Self::Landmarks,
            RetouchViewArg::LowFrequency => Self::LowFrequency,
            RetouchViewArg::HighFrequency => Self::HighFrequency,
            RetouchViewArg::ChromaDifference => Self::ChromaDifference,
            RetouchViewArg::LuminanceDifference => Self::LuminanceDifference,
            RetouchViewArg::SmoothingMask => Self::SmoothingMask,
            RetouchViewArg::TextureLoss => Self::TextureLoss,
            RetouchViewArg::OverRetouch => Self::OverRetouch,
            RetouchViewArg::DodgeProposal => Self::DodgeProposal,
            RetouchViewArg::BurnProposal => Self::BurnProposal,
        }
    }
}

#[derive(Subcommand)]
pub(super) enum RetouchCommand {
    #[command(about = "Detect, review and repair individual flyaway paths")]
    Hair {
        #[command(subcommand)]
        command: HairCommand,
    },
    #[command(about = "Measure a retouch operation against its exact input stage")]
    Report {
        #[command(flatten)]
        target: Target,
        operation: Uuid,
    },
    #[command(
        about = "Render before/after, mask, difference, donor, band or geometry evidence at native resolution"
    )]
    Inspect {
        #[command(flatten)]
        target: Target,
        operation: Uuid,
        #[arg(long, value_enum, default_value = "compare")]
        view: RetouchViewArg,
        #[command(flatten)]
        roi: NativeRoi,
        #[command(flatten)]
        output: Output,
    },
    #[command(
        about = "Suggest native contour segments and constraints from existing subject evidence"
    )]
    ProposeContour {
        #[command(flatten)]
        target: Target,
        #[arg(value_name = "FILE")]
        parameters: PathBuf,
    },
    #[command(about = "Compile a verified facial or body contour into editable liquify strokes")]
    Reshape {
        photo: String,
        #[arg(value_name = "FILE")]
        parameters: PathBuf,
        #[command(flatten)]
        guard: Guard,
    },
    #[command(about = "Compile a verified upper-arm contour into editable liquify strokes")]
    UpperArm {
        photo: String,
        #[arg(value_name = "FILE")]
        parameters: PathBuf,
        #[command(flatten)]
        guard: Guard,
    },
    #[command(
        about = "Apply R13 reconstruction to an authored region exposed by the previous reshape"
    )]
    RepairExposure {
        photo: String,
        #[arg(value_name = "FILE")]
        parameters: PathBuf,
        #[command(flatten)]
        guard: Guard,
    },
    #[command(about = "Save possible spots for review without editing the photograph")]
    Detect {
        #[command(flatten)]
        target: Target,
        #[arg(value_name = "FILE")]
        parameters: PathBuf,
    },
    #[command(about = "Overlay reviewed and unreviewed spots on the detector's input revision")]
    CandidateOverlay {
        set: Uuid,
        #[command(flatten)]
        roi: NativeRoi,
        #[command(flatten)]
        output: Output,
    },
    #[command(about = "Read a saved set of blemish candidates")]
    Candidates { set: Uuid },
    #[command(about = "Assign acceptance, rejection or group to listed candidate IDs")]
    Review {
        set: Uuid,
        #[arg(value_name = "FILE")]
        decisions: PathBuf,
    },
    #[command(about = "Heal listed accepted blemishes with explicit donor choices")]
    Repair {
        set: Uuid,
        #[arg(value_name = "FILE")]
        candidates: PathBuf,
        #[arg(long)]
        expect_revision: Uuid,
    },
}

#[derive(Subcommand)]
pub(super) enum HairCommand {
    #[command(about = "Detect candidate strands on a pinned native revision")]
    Detect {
        #[command(flatten)]
        target: Target,
        #[arg(value_name = "FILE")]
        parameters: PathBuf,
    },
    #[command(about = "Read saved strand paths, context, measurements and review status")]
    Candidates { set: Uuid },
    #[command(about = "Export candidate paths and bounds over the detector input")]
    Overlay {
        set: Uuid,
        #[command(flatten)]
        roi: NativeRoi,
        #[command(flatten)]
        output: Output,
    },
    #[command(about = "Accept, reject or revise individual paths and widths")]
    Review {
        set: Uuid,
        #[arg(value_name = "FILE")]
        decisions: PathBuf,
    },
    #[command(about = "Apply explicitly accepted strands as individually editable operations")]
    Repair {
        set: Uuid,
        #[arg(value_name = "FILE")]
        candidates: PathBuf,
        #[arg(long)]
        expect_revision: Uuid,
    },
}

#[derive(Subcommand)]
pub(super) enum ExternalCommand {
    #[command(
        about = "Export a pinned image or crop, masks, references, and a coordinate manifest"
    )]
    Prepare { definition: PathBuf },
    #[command(
        about = "Import an external image as an alternative without changing the active revision"
    )]
    Import { definition: PathBuf },
    #[command(about = "Show an input manifest and its imported alternatives")]
    Show { preparation: Uuid },
    #[command(about = "List saved preparations and alternatives")]
    List,
    #[command(about = "Render native, contextual, protection or difference evidence")]
    Compare {
        preparation: Uuid,
        #[arg(long = "candidate")]
        candidates: Vec<Uuid>,
        #[arg(long, value_enum, default_value_t = ExternalViewArg::Native)]
        view: ExternalViewArg,
    },
    #[command(about = "Save a review decision without changing the active revision")]
    Decide {
        preparation: Uuid,
        candidate: Uuid,
        #[arg(value_enum)]
        decision: ExternalDecisionArg,
    },
    #[command(about = "Propose or inspect registration against the pinned input")]
    Align { definition: PathBuf },
    #[command(
        about = "Preview automatic facial alignment and expression refinement at candidate resolution"
    )]
    Portrait { definition: PathBuf },
    #[command(
        about = "Create a separate native photo with the reviewed, undoable portrait correction"
    )]
    AcceptPortrait { preparation: Uuid, review: Uuid },
    #[command(
        about = "Review a proposed patch and its regional pixel sources without saving an edit"
    )]
    Preview { definition: PathBuf },
    #[command(
        about = "Apply or replace an external patch using a JSON definition and expected revision"
    )]
    Apply {
        definition: PathBuf,
        #[arg(help = "Generate a native before, after and mask sheet after committing")]
        #[arg(long)]
        review: bool,
    },
    #[command(about = "Render an accepted patch's actual blend and restoration evidence")]
    Evidence {
        #[command(flatten)]
        target: Target,
        operation: Uuid,
        #[arg(long, value_enum, default_value_t = EvidenceView::Native)]
        view: EvidenceView,
        #[arg(
            help = "Compare original or a revision UUID to the full selected revision in review mode"
        )]
        #[arg(long)]
        baseline: Option<Selection>,
    },
    #[command(about = "Inspect an external patch's dependency state")]
    Inspect {
        #[command(flatten)]
        target: Target,
        operation: Uuid,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum EvidenceView {
    Native,
    Context,
    Masks,
    Difference,
    Diagnostics,
    #[value(help = "Native operation input, result and mask, with surrounding pixels")]
    Review,
}

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum ExternalViewArg {
    Native,
    Context,
    Masks,
    Difference,
    Diagnostics,
}

impl From<ExternalViewArg> for ExternalView {
    fn from(value: ExternalViewArg) -> Self {
        match value {
            ExternalViewArg::Native => Self::Native,
            ExternalViewArg::Context => Self::Context,
            ExternalViewArg::Masks => Self::Masks,
            ExternalViewArg::Difference => Self::Difference,
            ExternalViewArg::Diagnostics => Self::Diagnostics,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum ExternalDecisionArg {
    Pending,
    Accepted,
    Rejected,
}

impl From<ExternalDecisionArg> for CandidateDecision {
    fn from(value: ExternalDecisionArg) -> Self {
        match value {
            ExternalDecisionArg::Pending => Self::Pending,
            ExternalDecisionArg::Accepted => Self::Accepted,
            ExternalDecisionArg::Rejected => Self::Rejected,
        }
    }
}

pub(super) fn retouch(context: &Context<'_>, command: RetouchCommand) -> Result<Response> {
    let request = context.request;
    match command {
        RetouchCommand::Hair { command } => match command {
            HairCommand::Detect { target, parameters } => {
                Ok(Response::Flyaways(context.open()?.detect_flyaways(
                    &target.photo,
                    &target.revision,
                    read_json(&parameters)?,
                    request,
                )?))
            }
            HairCommand::Candidates { set } => {
                Ok(Response::Flyaways(context.open()?.flyaways(set)?))
            }
            HairCommand::Overlay { set, roi, output } => {
                context.render(RenderInput::FlyawayEvidence { set, roi: roi.roi }, output)
            }
            HairCommand::Review { set, decisions } => Ok(Response::Flyaways(
                context
                    .open()?
                    .review_flyaways(set, read_json(&decisions)?, request)?,
            )),
            HairCommand::Repair {
                set,
                candidates,
                expect_revision,
            } => Ok(Response::Revision(context.open()?.repair_flyaways(
                set,
                read_json(&candidates)?,
                expect_revision,
                request,
            )?)),
        },
        RetouchCommand::Report { target, operation } => Ok(Response::RetouchReport(
            context
                .open()?
                .retouch_report(&target.photo, &target.revision, operation)?,
        )),
        RetouchCommand::Inspect {
            target,
            operation,
            view,
            roi,
            output,
        } => context.render(
            RenderInput::RetouchEvidence {
                photo: target.photo,
                selection: target.revision,
                operation,
                view: view.into(),
                roi: roi.roi,
            },
            output,
        ),
        RetouchCommand::ProposeContour { target, parameters } => Ok(Response::ContourProposals(
            context.open()?.propose_contour(
                &target.photo,
                &target.revision,
                read_json(&parameters)?,
            )?,
        )),
        RetouchCommand::Reshape {
            photo,
            parameters,
            guard,
        } => Ok(Response::Revision(context.open()?.reshape_contour(
            &photo,
            read_json(&parameters)?,
            guard.expect_revision,
            request,
        )?)),
        RetouchCommand::UpperArm {
            photo,
            parameters,
            guard,
        } => Ok(Response::Revision(context.open()?.reshape_upper_arm(
            &photo,
            read_json(&parameters)?,
            guard.expect_revision,
            request,
        )?)),
        RetouchCommand::RepairExposure {
            photo,
            parameters,
            guard,
        } => Ok(Response::Revision(
            context.open()?.repair_reshape_exposure(
                &photo,
                read_json(&parameters)?,
                guard.expect_revision,
                request,
            )?,
        )),
        RetouchCommand::Detect { target, parameters } => {
            Ok(Response::Blemishes(context.open()?.detect_blemishes(
                &target.photo,
                &target.revision,
                read_json(&parameters)?,
                request,
            )?))
        }
        RetouchCommand::CandidateOverlay { set, roi, output } => {
            context.render(RenderInput::BlemishEvidence { set, roi: roi.roi }, output)
        }
        RetouchCommand::Candidates { set } => {
            Ok(Response::Blemishes(context.open()?.blemishes(set)?))
        }
        RetouchCommand::Review { set, decisions } => Ok(Response::Blemishes(
            context
                .open()?
                .review_blemishes(set, read_json(&decisions)?, request)?,
        )),
        RetouchCommand::Repair {
            set,
            candidates,
            expect_revision,
        } => Ok(Response::Revision(context.open()?.repair_blemishes(
            set,
            read_json(&candidates)?,
            expect_revision,
            request,
        )?)),
    }
}

pub(super) fn masks(context: &Context<'_>, command: MasksCommand) -> Result<Response> {
    let request = context.request;
    match command {
        MasksCommand::Resolve { photo, definition } => Ok(Response::Mask(
            context
                .open()?
                .resolve_mask(&photo, read_json(&definition)?, request)?,
        )),
        MasksCommand::List { photo } => Ok(Response::Masks(context.open()?.masks(&photo)?)),
        MasksCommand::Show { id, revision } => {
            Ok(Response::Mask(context.open()?.inspect_mask(id, &revision)?))
        }
        MasksCommand::Boundary { id, area } => Ok(Response::MaskBoundary(
            context.open()?.mask_boundary(id, area.roi)?,
        )),
        MasksCommand::Export { id, output, area } => Ok(Response::MaskExport(
            context.open()?.export_mask(id, &output, area.roi)?,
        )),
        MasksCommand::Overlay {
            id,
            area,
            transparent,
            boundary,
            output,
        } => context.render(
            RenderInput::MaskEvidence {
                mask: id,
                roi: area.roi,
                transparent,
                boundary,
            },
            output,
        ),
        MasksCommand::Effective {
            target,
            operation,
            area,
            transparent,
            output,
        } => context.render(
            RenderInput::EffectiveMask {
                photo: target.photo,
                selection: target.revision,
                operation,
                roi: area.roi,
                transparent,
            },
            output,
        ),
        MasksCommand::Contact {
            masks,
            columns,
            cell,
            output,
        } => context.render(
            RenderInput::MaskContact {
                masks,
                columns,
                cell,
            },
            output,
        ),
    }
}

pub(super) fn vision(context: &Context<'_>, command: VisionCommand) -> Result<Response> {
    let request = context.request;
    match command {
        VisionCommand::Models => Ok(Response::VisionModels(VisionCapabilities::discover())),
        VisionCommand::Install { config } => Ok(Response::VisionInstallation(
            context
                .open()?
                .vision_install(read_json(&config)?, request)?,
        )),
        VisionCommand::Installations => Ok(Response::VisionInstallations(
            context.open()?.vision_installations()?,
        )),
        VisionCommand::Check { installation } => Ok(Response::VisionInstallation(
            context.open()?.vision_check(installation)?,
        )),
        VisionCommand::Analyze { photo, input } => Ok(Response::VisionAnalysis(
            context
                .open()?
                .vision_analyze(&photo, read_json(&input)?, request)?,
        )),
        VisionCommand::List { photo } => Ok(Response::VisionAnalyses(
            context.open()?.vision_analyses(&photo)?,
        )),
        VisionCommand::Show { analysis } => Ok(Response::VisionAnalysis(
            context.open()?.vision_analysis(analysis)?,
        )),
        VisionCommand::Cancel { id } => {
            context.open()?.vision_cancel(id)?;
            Ok(Response::VisionCanceled(id))
        }
        VisionCommand::Overlay {
            analysis,
            area,
            max_edge,
            semantic,
            output,
        } => context.render(
            RenderInput::SubjectEvidence {
                analysis,
                roi: area.roi,
                max_edge,
                semantic,
            },
            output,
        ),
    }
}

pub(super) fn subjects(context: &Context<'_>, command: SubjectsCommand) -> Result<Response> {
    let request = context.request;
    match command {
        SubjectsCommand::Show { photo, subject } => Ok(Response::Subject(
            context.open()?.inspect_subject(&photo, subject)?,
        )),
        SubjectsCommand::BindRole { photo, input } => Ok(Response::Subject(
            context
                .open()?
                .bind_subject_role(&photo, read_json(&input)?, request)?,
        )),
        SubjectsCommand::BindRegion { photo, input } => Ok(Response::Subject(
            context
                .open()?
                .bind_subject_region(&photo, read_json(&input)?, request)?,
        )),
        SubjectsCommand::CorrectLaterality { photo, input } => Ok(Response::Subject(
            context
                .open()?
                .correct_subject(&photo, read_json(&input)?, request)?,
        )),
    }
}

pub(super) fn external(context: &Context<'_>, command: ExternalCommand) -> Result<Response> {
    let request = context.request;
    match command {
        ExternalCommand::Prepare { definition } => Ok(Response::ExternalPreparation(
            context
                .open()?
                .prepare_external(read_json(&definition)?, request)?,
        )),
        ExternalCommand::Import { definition } => Ok(Response::ExternalCandidate(
            context
                .open()?
                .import_external(read_json(&definition)?, request)?,
        )),
        ExternalCommand::Show { preparation } => Ok(Response::ExternalPreparation(
            context.open()?.external_preparation(preparation)?,
        )),
        ExternalCommand::List => Ok(Response::ExternalPreparations(
            context.open()?.external_preparations()?,
        )),
        ExternalCommand::Compare {
            preparation,
            candidates,
            view,
        } => Ok(Response::ExternalComparison(
            context
                .open()?
                .compare_external(preparation, &candidates, view.into())?,
        )),
        ExternalCommand::Evidence {
            target,
            operation,
            view,
            baseline,
        } => {
            let project = context.open()?;
            let view = match view {
                EvidenceView::Review => {
                    return Ok(Response::PatchReview(project.external_patch_review(
                        &target.photo,
                        &target.revision,
                        operation,
                        baseline.as_ref(),
                    )?));
                }
                EvidenceView::Native => ExternalView::Native,
                EvidenceView::Context => ExternalView::Context,
                EvidenceView::Masks => ExternalView::Masks,
                EvidenceView::Difference => ExternalView::Difference,
                EvidenceView::Diagnostics => ExternalView::Diagnostics,
            };
            if baseline.is_some() {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "--baseline requires --view review",
                ));
            }
            Ok(Response::ExternalComparison(
                project.external_patch_evidence(
                    &target.photo,
                    &target.revision,
                    operation,
                    view,
                )?,
            ))
        }
        ExternalCommand::Decide {
            preparation,
            candidate,
            decision,
        } => Ok(Response::ExternalCandidate(
            context
                .open()?
                .decide_external(preparation, candidate, decision.into(), request)?,
        )),
        ExternalCommand::Portrait { definition } => Ok(Response::PortraitReview(
            context
                .open()?
                .preview_portrait(read_json(&definition)?, request)?,
        )),
        ExternalCommand::AcceptPortrait {
            preparation,
            review,
        } => Ok(Response::Photo(context.open()?.accept_portrait(
            preparation,
            review,
            request,
        )?)),
        ExternalCommand::Align { definition } => Ok(Response::ExternalAlignment(
            context.open()?.align_external(read_json(&definition)?)?,
        )),
        ExternalCommand::Preview { definition } => Ok(Response::PatchReview(
            Project::open_for_review(context.path()?)?
                .preview_external_patch(&read_json(&definition)?)?,
        )),
        ExternalCommand::Apply { definition, review } => {
            let application: PatchApplication = read_json(&definition)?;
            let (replace, index) = (application.replace, application.index);
            let mut project = context.open()?;
            let revision = project.apply_external(application, request)?;
            if !review {
                return Ok(Response::Revision(revision));
            }
            let ops = &revision.graph.operations;
            let operation_id = replace.unwrap_or_else(|| ops[index.unwrap_or(ops.len() - 1)].id);
            let result = project.external_patch_review(
                &revision.photo_id.to_string(),
                &Selection::Revision(revision.id),
                operation_id,
                None,
            );
            let (review, review_error) = match result {
                Ok(sheet) => (Some(sheet), None),
                Err(error) => (None, Some(error)),
            };
            Ok(Response::ReviewedPatch {
                revision,
                operation_id,
                review,
                review_error,
            })
        }
        ExternalCommand::Inspect { target, operation } => Ok(Response::PatchDependency(
            context
                .open()?
                .inspect_external_patch(&target.photo, &target.revision, operation)?,
        )),
    }
}
