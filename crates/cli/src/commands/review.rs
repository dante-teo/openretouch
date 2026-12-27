use clap::{Args, Subcommand};
use openretouch_engine::*;
use serde_json::Value;
use std::path::PathBuf;
use uuid::Uuid;

use super::Context;
use super::{
    delivery::{ProfileArg, Target, select_profile},
    parse_roi,
};
use crate::protocol::{Response, read_json};
use crate::receipts;

#[derive(Args)]
pub(super) struct AfterExport {
    #[arg(
        long,
        help = "Decode the delivered file and save an offline comparison beside it"
    )]
    review: bool,
    #[arg(
        long,
        requires = "review",
        help = "New directory for the review instead of OUTPUT_STEM.review"
    )]
    review_dir: Option<PathBuf>,
    #[command(flatten)]
    selection: ExportSelection,
}

#[derive(Args)]
pub(super) struct ExportSelection {
    #[arg(long, help = "Previous full export file or job UUID on the same grid")]
    baseline: Option<PathBuf>,
    #[arg(
        long,
        help = "Reopen locations from a review manifest or downloaded notes JSON"
    )]
    reuse_regions: Option<PathBuf>,
    #[arg(
        long = "operation",
        value_delimiter = ',',
        help = "External patch UUIDs, default all active patches"
    )]
    operations: Vec<Uuid>,
    #[arg(long = "roi", value_parser = parse_roi, help = "Add an exported-pixel region x,y,width,height, repeatable")]
    regions: Vec<PixelRegion>,
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u8).range(0..=24),
        help = "Also write native comparison PNGs for the first N locations (up to 24)")]
    sheet_limit: u8,
}

impl ExportSelection {
    fn options(self, output: Option<PathBuf>) -> ExportReviewOptions {
        ExportReviewOptions {
            output,
            baseline: self.baseline,
            reuse_regions: self.reuse_regions,
            operations: self.operations,
            regions: self.regions,
            sheet_limit: self.sheet_limit,
        }
    }
}

impl AfterExport {
    pub(super) fn options(self) -> Result<Option<ExportReviewOptions>> {
        let options = self.selection.options(self.review_dir);
        if !self.review
            && (options.baseline.is_some()
                || options.reuse_regions.is_some()
                || options.sheet_limit > 0
                || !options.operations.is_empty()
                || !options.regions.is_empty())
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "export review options require --review",
            ));
        }
        Ok(self.review.then_some(options))
    }
}

#[derive(Args)]
pub(super) struct ReviewFilters {
    #[arg(help = "Only inspect these operation UUIDs")]
    #[arg(long = "operation", value_delimiter = ',')]
    operations: Vec<Uuid>,
    #[arg(help = "Only inspect these retouch group or preset UUIDs")]
    #[arg(long = "group", value_delimiter = ',')]
    groups: Vec<Uuid>,
    #[arg(help = "JSON array of operation-specific expected and excluded reference mask UUIDs")]
    #[arg(long)]
    intent: Option<PathBuf>,
    #[arg(help = "Only return findings intersecting this orientation-corrected source ROI")]
    #[arg(long, value_parser = parse_roi)]
    roi: Option<PixelRegion>,
}

impl ReviewFilters {
    fn scope(self, targets: Vec<ReviewTarget>) -> Result<ReviewScope> {
        Ok(ReviewScope {
            targets,
            operations: self.operations,
            groups: self.groups,
            intent: self
                .intent
                .as_deref()
                .map(read_json)
                .transpose()?
                .unwrap_or_default(),
            roi: self.roi,
        })
    }
}

#[derive(Subcommand)]
pub(super) enum ReviewCommand {
    #[command(
        about = "Reopen a verified export at 100% with patch masks, repair definitions and saved locations"
    )]
    Export {
        #[arg(help = "Exported file in this project or its job UUID")]
        file: PathBuf,
        #[arg(
            short,
            long,
            help = "New directory for the review (default OUTPUT_STEM.review)"
        )]
        output: Option<PathBuf>,
        #[command(flatten)]
        selection: ExportSelection,
    },
    #[command(about = "Review all current photos, or select photos and exact revisions")]
    #[command(group(clap::ArgGroup::new("review_output").args(["artifacts_dir", "temporary_artifacts"])))]
    Batch {
        #[arg(help = "Photo UUID or short ID, repeatable or comma-separated")]
        #[arg(long = "photo", value_delimiter = ',', conflicts_with = "targets")]
        photos: Vec<String>,
        #[arg(help = "Explicit PHOTO=current, PHOTO=original or PHOTO=REVISION_UUID, repeatable")]
        #[arg(long = "target", value_parser = parse_review_target)]
        targets: Vec<ReviewTarget>,
        #[arg(long, default_value = "current", conflicts_with = "targets")]
        revision: Selection,
        #[command(flatten)]
        filters: ReviewFilters,
        #[arg(help = "Issue category, repeatable or comma-separated. Use the JSON issue names")]
        #[arg(long = "issue", value_delimiter = ',', value_parser = parse_review_issue)]
        issues: Vec<ReviewIssue>,
        #[arg(help = "Output RGB profile for final-image clipping. Defaults to sRGB")]
        #[arg(long, value_enum)]
        profile: Option<ProfileArg>,
        #[arg(help = "Custom output ICC profile for final-image clipping")]
        #[arg(long, conflicts_with = "profile")]
        icc: Option<PathBuf>,
        #[arg(help = "Apply the same built-in profile gamut compression as export")]
        #[arg(long, conflicts_with = "icc")]
        gamut_compression: bool,
        #[arg(help = "Lowest included priority, one of low, medium or high")]
        #[arg(long, default_value = "low", value_parser = parse_review_priority)]
        min_priority: ReviewPriority,
        #[arg(long, default_value_t = 50, value_parser = clap::value_parser!(u32).range(0..=10000))]
        limit: u32,
        #[arg(help = "Write comparison PNGs for the highest ranked findings to this directory")]
        #[arg(long)]
        artifacts_dir: Option<PathBuf>,
        #[arg(help = "Generate disposable project-managed evidence")]
        #[arg(long, conflicts_with = "artifacts_dir")]
        temporary_artifacts: bool,
        #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u32).range(0..=24))]
        artifact_limit: u32,
        #[arg(help = "Add this many surrounding native pixels on each side")]
        #[arg(long, default_value_t = 24, value_parser = clap::value_parser!(u32).range(0..=1024))]
        context: u32,
        #[arg(help = "Keep one pixel per operation-grid pixel in the evidence panels")]
        #[arg(long, requires = "review_output")]
        native: bool,
        #[arg(help = "Also write a labeled contact sheet of those findings")]
        #[arg(long, requires = "review_output")]
        contact_sheet: bool,
        #[arg(help = "Add issue-specific diagnostic panels to generated finding artifacts")]
        #[arg(long, requires = "review_output")]
        diagnostics: bool,
        #[arg(
            help = "Include editable operation definitions for findings with generated artifacts"
        )]
        #[arg(long, requires = "review_output")]
        include_operation: bool,
    },
    #[command(
        about = "Compare prior findings against the current or a pinned replacement revision"
    )]
    Verify {
        #[command(flatten)]
        target: Target,
        #[arg(long)]
        before: Uuid,
        #[arg(long = "finding", value_delimiter = ',')]
        findings: Vec<String>,
        #[command(flatten)]
        filters: ReviewFilters,
        #[arg(long, default_value_t = 50, value_parser = clap::value_parser!(u32).range(0..=10000))]
        limit: u32,
    },
    #[command(
        about = "Render and diagnose one proposed operation update without changing the current revision"
    )]
    Trial {
        definition: PathBuf,
        #[arg(long)]
        artifacts_dir: Option<PathBuf>,
        #[arg(
            help = "Region on the final revision grid for a native comparison alongside the full preview"
        )]
        #[arg(long, value_parser = parse_roi)]
        compare_roi: Option<PixelRegion>,
        #[arg(long = "finding", value_delimiter = ',')]
        findings: Vec<String>,
        #[command(flatten)]
        filters: ReviewFilters,
    },
    #[command(about = "Commit a selected trial and optionally recheck it in the same call")]
    Accept {
        definition: PathBuf,
        #[arg(long)]
        verify: bool,
        #[arg(long = "finding", value_delimiter = ',', requires = "verify")]
        findings: Vec<String>,
        #[command(flatten)]
        filters: ReviewFilters,
    },
    #[command(
        about = "Preview ordered edits and compatible downstream re-anchors without committing"
    )]
    TrialEdits {
        #[arg(help = "JSON file using the revision-trial-request schema, or - for stdin")]
        definition: PathBuf,
        #[arg(long)]
        artifacts_dir: Option<PathBuf>,
        #[arg(help = "Native ROI on the final revision grid")]
        #[arg(long, value_parser = parse_roi)]
        compare_roi: Option<PixelRegion>,
    },
    #[command(
        about = "Commit explicitly reviewed edits and re-anchors against the expected revision"
    )]
    AcceptEdits {
        #[arg(help = "JSON file using the revision-trial-request schema, or - for stdin")]
        definition: PathBuf,
    },
    #[command(about = "Regenerate evidence for one finding from its pinned photo and revision")]
    Inspect {
        #[command(flatten)]
        target: Target,
        finding: String,
        #[command(flatten)]
        filters: ReviewFilters,
        #[arg(help = "Output directory, defaulting to the project's review artifact directory")]
        #[arg(long)]
        artifacts_dir: Option<PathBuf>,
        #[arg(long, default_value_t = 24, value_parser = clap::value_parser!(u32).range(0..=1024))]
        context: u32,
        #[arg(
            help = "Fit the evidence panels inside 360 pixels instead of retaining native scale"
        )]
        #[arg(long)]
        preview: bool,
        #[arg(
            help = "Include texture, color, displacement or registration evidence as applicable"
        )]
        #[arg(long)]
        diagnostics: bool,
        #[arg(help = "Include the operation's saved editable definition in the response")]
        #[arg(long)]
        include_operation: bool,
    },
}

fn parse_review_target(value: &str) -> std::result::Result<ReviewTarget, &'static str> {
    let (photo, revision) = value.split_once('=').ok_or("use PHOTO=REVISION")?;
    if photo.is_empty() {
        return Err("provide the photo UUID or short ID");
    }
    Ok(ReviewTarget {
        photo: photo.into(),
        revision: revision
            .parse()
            .map_err(|_| "use current, original, or a revision UUID")?,
    })
}

fn parse_review_issue(value: &str) -> std::result::Result<ReviewIssue, String> {
    serde_json::from_value(Value::String(value.replace('-', "_"))).map_err(|e| e.to_string())
}

fn parse_review_priority(value: &str) -> std::result::Result<ReviewPriority, String> {
    serde_json::from_value(Value::String(value.into())).map_err(|e| e.to_string())
}

pub(super) fn review(context: &Context<'_>, command: ReviewCommand) -> Result<Response> {
    let request = context.request;
    if let ReviewCommand::Accept {
        definition,
        verify,
        findings,
        filters,
    } = command
    {
        let definition: CorrectionTrialRequest = read_json(&definition)?;
        let scope = if verify {
            Some(filters.scope(vec![])?)
        } else {
            if !filters.operations.is_empty()
                || !filters.groups.is_empty()
                || filters.intent.is_some()
                || filters.roi.is_some()
            {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "accept uses review filters with --verify",
                ));
            }
            None
        };
        let mut project = context.open()?;
        let revision = project.accept_correction(&definition, request)?;
        if let Some(mut scope) = scope {
            if scope.operations.is_empty() {
                scope.operations.push(definition.operation);
            }
            let verification = project.verify_correction(
                &definition.photo,
                definition.expected_revision,
                &Selection::Revision(revision.id),
                &scope,
                &findings,
                20,
            );
            return Ok(Response::CorrectionAcceptance(
                receipts::CorrectionAcceptance::new(revision, definition.operation, verification),
            ));
        }
        return Ok(Response::Revision(revision));
    }
    if let ReviewCommand::AcceptEdits { definition } = command {
        let definition = read_json(&definition)?;
        return Ok(Response::Revision(
            context.open()?.accept_trial_edits(&definition, request)?,
        ));
    }
    let project = Project::open_for_review(context.path()?)?;
    match command {
        ReviewCommand::Export {
            file,
            output,
            selection,
        } => Ok(Response::ExportReview(
            project.review_export(&file, selection.options(output))?,
        )),
        ReviewCommand::Batch {
            photos,
            mut targets,
            revision,
            filters,
            issues,
            profile,
            icc,
            gamut_compression,
            min_priority,
            limit,
            artifacts_dir,
            temporary_artifacts,
            artifact_limit,
            context,
            native,
            contact_sheet,
            diagnostics,
            include_operation,
        } => {
            targets.extend(photos.into_iter().map(|photo| ReviewTarget {
                photo,
                revision: revision.clone(),
            }));
            let scope = filters.scope(targets)?;
            let directory = match artifacts_dir {
                Some(directory) => Some(project.retained_review_directory(&directory)?),
                None if temporary_artifacts => Some(project.review_artifact_directory()),
                None => None,
            };
            let output = directory.map(|directory| ReviewOutput {
                directory,
                limit: artifact_limit as usize,
                context,
                native,
                contact_sheet,
                diagnostics,
            });
            let mut report = project.review_batch(&ReviewOptions {
                scope,
                revision,
                issues,
                min_priority,
                limit: limit as usize,
                output,
                final_profile: select_profile(profile.unwrap_or_default(), icc)?,
                final_gamut_mapping: if gamut_compression {
                    GamutMapping::Compress
                } else {
                    GamutMapping::Clip
                },
            })?;
            if include_operation {
                for finding in report
                    .findings
                    .iter_mut()
                    .filter(|finding| finding.artifact.is_some())
                {
                    let revision = project.revision(
                        &finding.photo_short_id,
                        &Selection::Revision(finding.revision_id),
                    )?;
                    finding.operation = revision
                        .graph
                        .operations
                        .into_iter()
                        .find(|operation| operation.id == finding.operation_id);
                }
            }
            Ok(Response::ReviewReport(report))
        }
        ReviewCommand::Verify {
            target,
            before,
            findings,
            filters,
            limit,
        } => Ok(Response::ReviewVerification(project.verify_correction(
            &target.photo,
            before,
            &target.revision,
            &filters.scope(vec![])?,
            &findings,
            limit as usize,
        )?)),
        ReviewCommand::Trial {
            definition,
            artifacts_dir,
            compare_roi,
            findings,
            filters,
        } => {
            let definition = read_json(&definition)?;
            let directory = match artifacts_dir {
                Some(directory) => project.retained_review_directory(&directory)?,
                None => project.review_artifact_directory(),
            };
            Ok(Response::CorrectionTrial(project.trial_correction(
                &definition,
                &filters.scope(vec![])?,
                &findings,
                &directory,
                compare_roi,
            )?))
        }
        ReviewCommand::TrialEdits {
            definition,
            artifacts_dir,
            compare_roi,
        } => {
            let definition = read_json(&definition)?;
            let directory = match artifacts_dir {
                Some(directory) => project.retained_review_directory(&directory)?,
                None => project.review_artifact_directory(),
            };
            Ok(Response::RevisionTrial(project.trial_edits(
                &definition,
                &directory,
                compare_roi,
            )?))
        }
        ReviewCommand::Accept { .. } | ReviewCommand::AcceptEdits { .. } => {
            unreachable!("accept opens an editable project")
        }
        ReviewCommand::Inspect {
            target,
            finding,
            filters,
            artifacts_dir,
            context,
            preview,
            diagnostics,
            include_operation,
        } => {
            let scope = filters.scope(vec![ReviewTarget {
                photo: target.photo,
                revision: target.revision,
            }])?;
            let output = ReviewOutput {
                directory: match artifacts_dir {
                    Some(directory) => project.retained_review_directory(&directory)?,
                    None => project.review_artifact_directory(),
                },
                limit: 1,
                context,
                native: !preview,
                contact_sheet: false,
                diagnostics,
            };
            Ok(Response::ReviewFinding(project.review_finding(
                &scope,
                &finding,
                &output,
                include_operation,
            )?))
        }
    }
}
