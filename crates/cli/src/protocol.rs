use std::{
    collections::BTreeMap,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
};

use clap::ValueEnum;
use openretouch_engine::*;
use schemars::{JsonSchema, schema_for};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use crate::{discovery, discovery::Capabilities, receipts};

pub(crate) const PROTOCOL: u32 = 1;

macro_rules! schemas {
    ($($name:ident => $ty:ty,)+) => {
        #[derive(Clone, Copy, ValueEnum)]
        pub(crate) enum SchemaName {
            $($name,)+
        }

        impl SchemaName {
            fn definition(self) -> schemars::Schema {
                match self {
                    $(Self::$name => schema_for!($ty),)+
                }
            }
        }
    };
}

schemas! {
    Response => Envelope,
    Operation => Operation,
    Adjustment => Adjustment,
    Photographic => Photographic,
    SkinCorrection => SkinCorrection,
    Region => Region,
    CompoundRequest => CompoundRequest,
    CompoundPreflight => CompoundPreflight,
    RawSettings => RawSettings,
    SampleInput => SampleInput,
    SampleRegion => SampleRegion,
    MatchSettings => MatchSettings,
    Preset => Preset,
    PresetSync => PresetSync,
    PresetTargets => Vec<PresetTarget>,
    SemanticPresetSync => SemanticPresetSync,
    StyleCapture => Vec<StyleCaptureSlot>,
    StyleChange => StyleChange,
    StyleInspection => StyleInspection,
    StyleRenderTargets => Vec<StyleRenderTarget>,
    Graph => Graph,
    Coordinates => Mapping,
    Artifact => Artifact,
    RenderRequest => RenderRequest,
    PhotoQuery => PhotoQuery,
    SelectionDefinition => SelectionDefinition,
    ResolveSelection => ResolveSelection,
    Mask => ResolvedMask,
    MaskBoundary => MaskBoundary,
    LocalMask => LocalMask,
    VisionConfig => VisionConfig,
    AnalyzePhoto => AnalyzePhoto,
    BindRole => BindRole,
    BindRegion => BindRegion,
    CorrectSubject => CorrectSubject,
    Retouch => Retouch,
    RetouchReport => RetouchReport,
    DetectBlemishes => DetectBlemishes,
    DetectFlyaways => DetectFlyaways,
    FlyawayDecisions => Vec<FlyawayDecision>,
    FlyawayRepairs => Vec<FlyawayRepair>,
    BlemishDecisions => Vec<BlemishDecision>,
    BlemishRepairs => Vec<BlemishRepair>,
    UpperArmReshape => UpperArmReshape,
    ContourReshape => ContourReshape,
    ContourProposalRequest => ContourProposalRequest,
    ContourProposals => ContourProposals,
    ExposureRepair => ExposureRepair,
    ExternalRequest => ExternalRequest,
    ExternalManifest => ExternalManifest,
    ImportExternal => ImportExternal,
    PatchApplication => PatchApplication,
    PatchReview => PatchReview,
    PatchSources => PatchSources,
    SourceReport => SourceReport,
    ExternalAlignmentRequest => ExternalAlignmentRequest,
    ExternalAlignment => ExternalAlignment,
    PortraitRequest => PortraitRequest,
    PortraitReview => PortraitReview,
    ExportPreset => ExportPreset,
    ExportOptions => ExportOptions,
    ExportReview => ExportReview,
    UpscaleComparison => UpscaleComparison,
    ReviewLocations => ReviewLocations,
    Watermark => Watermark,
    CollectionSelection => CollectionSelection,
    CollectionMetadata => CollectionMetadata,
    BatchRequest => BatchRequest,
    ReviewIntent => Vec<ReviewIntent>,
    ReviewReport => ReviewReport,
    ReviewFinding => ReviewFinding,
    ReviewVerification => ReviewVerification,
    CorrectionTrialRequest => CorrectionTrialRequest,
    CorrectionTrial => CorrectionTrial,
    RevisionTrialRequest => RevisionTrialRequest,
    RevisionTrial => RevisionTrial,
    QualityInspection => QualityInspection,
}

#[derive(Serialize, JsonSchema)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub(crate) enum Response {
    Help(String),
    Version(String),
    Skill(String),
    Diagnostics(Diagnostics),
    FastDiagnostics(FastDiagnostics),
    Capabilities(Capabilities),
    CapabilityIndex(discovery::CapabilityIndex),
    CapabilityCategory(discovery::CapabilityCategory),
    Supported(String),
    Schema(Value),
    Project(ProjectInfo),
    Validation(Validation),
    ExportPreset(ExportPreset),
    ExportPresets(Vec<ExportPreset>),
    WatermarkAsset(String),
    Batch(Batch),
    BatchProgress {
        id: Uuid,
        status: BatchStatus,
        progress: Option<ExportProgress>,
    },
    JobProgress {
        id: Uuid,
        status: JobStatus,
        progress: Option<ExportProgress>,
    },
    BatchReceipt(receipts::BatchReceipt),
    Batches(Page<BatchSummary>),
    BatchPhotos(Page<BatchPhoto>),
    Imported(Vec<Photo>),
    Photo(Photo),
    Photos(Page<Photo>),
    CollectionPhotos(Page<CollectionPhoto>),
    CollectionPhoto(CollectionPhoto),
    ProjectedPhotos(Page<BTreeMap<String, Value>>),
    Revision(Revision),
    Compound(CompoundResult),
    CompoundPreflight(CompoundPreflight),
    Operations(discovery::Operations),
    Operation(discovery::OperationDefinition),
    History(Page<Revision>),
    Job(Job),
    ExportReview(ExportReview),
    UpscaleComparison(UpscaleComparison),
    ReviewedExport {
        job: Job,
        review: Option<ExportReview>,
        review_error: Option<Error>,
    },
    Artifact(Artifact),
    Jobs(Page<Job>),
    Point(Point),
    Reference(ReferenceImage),
    References(Vec<ReferenceImage>),
    Statistics(ColorStatistics),
    Sample(NamedSample),
    Samples(Vec<NamedSample>),
    Preset(Preset),
    Presets(Vec<Preset>),
    Style(StyleInspection),
    Styles(Vec<StyleDefinition>),
    StyleHistory(Vec<StyleDefaults>),
    StyleUpdate(StyleUpdate),
    Revisions(Vec<Revision>),
    SemanticSync(Vec<SemanticSyncResult>),
    SavedPath(PathBuf),
    Profile(ProfileInfo),
    Mask(MaskInspection),
    MaskBoundary(MaskBoundary),
    Masks(Vec<ResolvedMask>),
    MaskExport(MaskExport),
    VisionModels(VisionCapabilities),
    VisionInstallation(VisionInstallation),
    VisionInstallations(Vec<VisionInstallation>),
    VisionAnalysis(VisionAnalysis),
    VisionAnalyses(Vec<Uuid>),
    VisionCanceled(Uuid),
    Subject(SubjectInspection),
    RetouchReport(RetouchReport),
    ContourProposals(ContourProposals),
    Blemishes(BlemishSet),
    Flyaways(FlyawaySet),
    ExternalPreparation(ExternalPreparation),
    ExternalPreparations(Vec<ExternalPreparation>),
    ExternalCandidate(ExternalCandidate),
    ExternalComparison(ExternalComparison),
    PatchReview(PatchReview),
    ReviewedPatch {
        revision: Revision,
        operation_id: Uuid,
        review: Option<PatchReview>,
        review_error: Option<Error>,
    },
    ExternalAlignment(ExternalAlignment),
    PortraitReview(PortraitReview),
    PatchDependency(PatchDependency),
    ReviewReport(ReviewReport),
    ReviewFinding(ReviewFinding),
    ReviewVerification(ReviewVerification),
    CorrectionTrial(CorrectionTrial),
    RevisionTrial(RevisionTrial),
    CorrectionAcceptance(receipts::CorrectionAcceptance),
    QualityInspection(QualityInspection),
}

#[derive(Serialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
enum Envelope {
    Ok {
        schema_version: u32,
        result: Response,
    },
    Error {
        schema_version: u32,
        error: Error,
    },
}

pub(crate) fn schema(name: SchemaName, variant: Option<&str>) -> Result<Response> {
    let schema = serde_json::to_value(name.definition())?;
    Ok(Response::Schema(match variant {
        Some(variant) => discovery::scope_schema(schema, variant)?,
        None => schema,
    }))
}

pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Result<T> {
    let result = if path == std::path::Path::new("-") {
        serde_json::from_reader(io::stdin().lock())
    } else {
        serde_json::from_reader(io::BufReader::new(std::fs::File::open(path)?))
    };
    result.map_err(|error| {
        Error::new(
            ErrorCode::InvalidArgument,
            format!("{}: {error}", path.display()),
        )
    })
}

fn human(response: &Response, output: &mut impl Write) -> io::Result<()> {
    match response {
        Response::Help(text) | Response::Version(text) | Response::Skill(text) => {
            write!(output, "{text}")
        }
        Response::FastDiagnostics(data) => writeln!(
            output,
            "Fast inference passed · provider {}\nWorker {}\nModel {}\nRuntime {}\nTile progress {}",
            data.provider.as_deref().unwrap_or("unknown (older worker)"),
            data.worker.display(),
            data.model.display(),
            data.runtime.display(),
            if data.tile_progress {
                "available"
            } else {
                "unavailable · update openretouch-upscale"
            }
        ),
        Response::Diagnostics(data) => writeln!(
            output,
            "{} · SQLite {} · Little CMS {} · {} render threads",
            data.platform, data.sqlite, data.little_cms, data.render_threads
        ),
        Response::Capabilities(data) => writeln!(
            output,
            "Commands: {}\nSupported: {}\nOptional vision: {}\nUnavailable: {}",
            data.commands.join(", "),
            data.supported.join(", "),
            data.optional_features.join(", "),
            data.unsupported.join(", ")
        ),
        Response::Supported(feature) => writeln!(output, "Supported: {feature}"),
        Response::Project(project) => writeln!(
            output,
            "{} · {} photos · schema {}",
            project.path.display(),
            project.photos,
            project.schema_version
        ),
        Response::Validation(data) => writeln!(
            output,
            "Validated {} originals and {} revisions in {}",
            data.checked_sources,
            data.checked_revisions,
            data.project.path.display()
        ),
        Response::Imported(photos) => {
            for photo in photos {
                writeln!(
                    output,
                    "{}  {}  {}×{}",
                    photo.short_id, photo.name, photo.source.width, photo.source.height
                )?;
            }
            Ok(())
        }
        Response::UpscaleComparison(comparison) => {
            let path = comparison
                .viewer
                .as_ref()
                .or(comparison.sheet.as_ref())
                .expect("comparison destination");
            writeln!(
                output,
                "Quality · {} strengths · {} · {}",
                comparison.variants.len(),
                if comparison.cache_hit {
                    "cached inference"
                } else {
                    "one inference"
                },
                path.display()
            )
        }
        Response::ExportReview(review)
        | Response::ReviewedExport {
            review: Some(review),
            ..
        } => {
            writeln!(
                output,
                "Export {} · {}",
                review.job_id,
                review.artifact.path.display()
            )?;
            writeln!(
                output,
                "{} patches · {} locations · {}",
                review.patches.len(),
                review.inspection.locations.len(),
                review.viewer.display()
            )?;
            for sheet in &review.sheets {
                writeln!(
                    output,
                    "{} · {}",
                    sheet.path.display(),
                    sheet.panels.join(" | ")
                )?;
            }
            writeln!(output, "Manifest {}", review.manifest.display())
        }
        Response::ReviewedExport {
            job,
            review_error: Some(error),
            ..
        } => {
            writeln!(output, "Exported {} · {}", job.id, job.plan.path.display())?;
            writeln!(output, "Review unavailable ({})", error.message)?;
            writeln!(
                output,
                "Retry with review export {} -o NEW_DIRECTORY",
                job.id
            )
        }
        Response::PatchReview(review)
        | Response::ReviewedPatch {
            review: Some(review),
            ..
        } => {
            writeln!(
                output,
                "{} {} · operation {}",
                if review.preview {
                    "Preview on revision"
                } else {
                    "Revision"
                },
                review.revision_id,
                review.operation_id
            )?;
            writeln!(output, "100% · {}", review.panels.join(" | "))?;
            if let Some(sources) = &review.sources {
                for r in &sources.regions {
                    writeln!(
                        output,
                        "{} · {} · {} full, {} blended pixels",
                        r.name,
                        r.source.label.as_deref().unwrap_or("Candidate"),
                        r.full_pixels,
                        r.blended_pixels
                    )?;
                }
                for feature in &sources.geometry {
                    let status = match feature.status {
                        PortraitStatus::Aligned => "aligned",
                        PortraitStatus::Corrected => "correction proposed",
                        PortraitStatus::InsufficientEvidence => "insufficient evidence",
                        PortraitStatus::ReviewAlignment => "review alignment",
                    };
                    writeln!(
                        output,
                        "{} · primary geometry {} · {}/{} matches · landmark weights {:?}",
                        feature.feature,
                        status,
                        feature.matched,
                        feature.attempted,
                        feature.landmark_weights
                    )?;
                }
            }
            for page in &review.sheets {
                let region = page.region;
                writeln!(
                    output,
                    "{}×{} at {},{}  {}",
                    region.width,
                    region.height,
                    region.x,
                    region.y,
                    page.artifact.path.display()
                )?;
            }
            Ok(())
        }
        Response::ReviewedPatch {
            revision,
            operation_id,
            review_error: Some(error),
            ..
        } => {
            writeln!(
                output,
                "Saved revision {} · operation {}",
                revision.id, operation_id
            )?;
            writeln!(output, "Review unavailable ({})", error.message)?;
            writeln!(
                output,
                "Retry with external evidence {} {} --revision {} --view review",
                revision.photo_id, operation_id, revision.id
            )
        }
        Response::Jobs(jobs) => {
            for job in &jobs.items {
                writeln!(
                    output,
                    "{}  {:?}  {}",
                    job.id,
                    job.status,
                    job.plan.path.display()
                )?;
            }
            writeln!(output, "{} matching jobs", jobs.total)
        }
        Response::Point(point) => writeln!(output, "{}, {}", point.x, point.y),
        Response::Schema(value) => writeln!(output, "{}", serde_json::to_string_pretty(value)?),
        _ => {
            let value = serde_json::to_value(response)?;
            writeln!(output, "{}", serde_json::to_string_pretty(&value["data"])?)
        }
    }
}

pub(crate) fn write_result(json: bool, result: Result<Response>) -> ExitCode {
    let code = match &result {
        Err(error) => error.code.exit_status() as u8,
        Ok(Response::CompoundPreflight(report)) if !report.ready => 4,
        Ok(_) => 0,
    };
    let mut stdout = io::stdout().lock();
    let written = if json {
        let envelope = match result {
            Ok(result) => Envelope::Ok {
                schema_version: PROTOCOL,
                result,
            },
            Err(error) => Envelope::Error {
                schema_version: PROTOCOL,
                error,
            },
        };
        serde_json::to_writer(&mut stdout, &envelope)
            .map_err(io::Error::other)
            .and_then(|()| writeln!(stdout))
    } else {
        match result {
            Ok(response) => human(&response, &mut stdout),
            Err(error) => writeln!(io::stderr().lock(), "{}", error.message),
        }
    };
    if let Err(error) = written {
        if error.kind() != io::ErrorKind::BrokenPipe {
            let _ = writeln!(io::stderr().lock(), "{error}");
        }
        return ExitCode::FAILURE;
    }
    ExitCode::from(code)
}
