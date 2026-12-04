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

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum SchemaName {
    Response,
    Operation,
    Adjustment,
    Photographic,
    SkinCorrection,
    Region,
    CompoundRequest,
    RawSettings,
    SampleInput,
    SampleRegion,
    MatchSettings,
    Preset,
    PresetSync,
    PresetTargets,
    SemanticPresetSync,
    StyleCapture,
    StyleChange,
    StyleInspection,
    StyleRenderTargets,
    Graph,
    Coordinates,
    Artifact,
    RenderRequest,
    PhotoQuery,
    SelectionDefinition,
    ResolveSelection,
    Mask,
    MaskBoundary,
    LocalMask,
    VisionConfig,
    AnalyzePhoto,
    BindRole,
    BindRegion,
    CorrectSubject,
    Retouch,
    RetouchReport,
    DetectBlemishes,
    DetectFlyaways,
    FlyawayDecisions,
    FlyawayRepairs,
    BlemishDecisions,
    BlemishRepairs,
    UpperArmReshape,
    ContourReshape,
    ContourProposalRequest,
    ContourProposals,
    ExposureRepair,
    ExternalRequest,
    ExternalManifest,
    ImportExternal,
    PatchApplication,
    ExternalAlignmentRequest,
    ExternalAlignment,
    PackageManifest,
    ProjectStorage,
    CleanupPlan,
    CleanupResult,
    ExportPreset,
    ExportOptions,
    Watermark,
    CollectionSelection,
    CollectionMetadata,
    BatchRequest,
    ReviewIntent,
    ReviewReport,
    ReviewFinding,
    ReviewVerification,
    CorrectionTrialRequest,
    CorrectionTrial,
    RevisionTrialRequest,
    RevisionTrial,
    QualityInspection,
}

#[derive(Serialize, JsonSchema)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub(crate) enum Response {
    Help(String),
    Version(String),
    Diagnostics(Diagnostics),
    Capabilities(Capabilities),
    CapabilityIndex(discovery::CapabilityIndex),
    CapabilityCategory(discovery::CapabilityCategory),
    Supported(String),
    Schema(Value),
    Project(ProjectInfo),
    OperationMigration(OperationMigration),
    Validation(Validation),
    PackageManifest(PackageManifest),
    ProjectStorage(StorageReport),
    CleanupPlan(CleanupPlan),
    CleanupResult(CleanupResult),
    ExportPreset(ExportPreset),
    ExportPresets(Vec<ExportPreset>),
    WatermarkAsset(String),
    Batch(Batch),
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
    Operations(discovery::Operations),
    Operation(discovery::OperationDefinition),
    History(Page<Revision>),
    Job(Job),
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
    ExternalAlignment(ExternalAlignment),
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
    let schema = serde_json::to_value(match name {
        SchemaName::Response => schema_for!(Envelope),
        SchemaName::Preset => schema_for!(Preset),
        SchemaName::PresetSync => schema_for!(PresetSync),
        SchemaName::PresetTargets => schema_for!(Vec<PresetTarget>),
        SchemaName::SemanticPresetSync => schema_for!(SemanticPresetSync),
        SchemaName::StyleCapture => schema_for!(Vec<StyleCaptureSlot>),
        SchemaName::StyleChange => schema_for!(StyleChange),
        SchemaName::StyleInspection => schema_for!(StyleInspection),
        SchemaName::StyleRenderTargets => schema_for!(Vec<StyleRenderTarget>),
        SchemaName::RawSettings => schema_for!(RawSettings),
        SchemaName::SampleInput => schema_for!(SampleInput),
        SchemaName::SampleRegion => schema_for!(SampleRegion),
        SchemaName::MatchSettings => schema_for!(MatchSettings),
        SchemaName::Adjustment => schema_for!(Adjustment),
        SchemaName::Photographic => schema_for!(Photographic),
        SchemaName::SkinCorrection => schema_for!(SkinCorrection),
        SchemaName::Region => schema_for!(Region),
        SchemaName::CompoundRequest => schema_for!(CompoundRequest),
        SchemaName::Operation => schema_for!(Operation),
        SchemaName::Graph => schema_for!(Graph),
        SchemaName::Coordinates => schema_for!(Mapping),
        SchemaName::Artifact => schema_for!(Artifact),
        SchemaName::RenderRequest => schema_for!(RenderRequest),
        SchemaName::PhotoQuery => schema_for!(PhotoQuery),
        SchemaName::SelectionDefinition => schema_for!(SelectionDefinition),
        SchemaName::ResolveSelection => schema_for!(ResolveSelection),
        SchemaName::Mask => schema_for!(ResolvedMask),
        SchemaName::MaskBoundary => schema_for!(MaskBoundary),
        SchemaName::LocalMask => schema_for!(LocalMask),
        SchemaName::VisionConfig => schema_for!(VisionConfig),
        SchemaName::AnalyzePhoto => schema_for!(AnalyzePhoto),
        SchemaName::BindRole => schema_for!(BindRole),
        SchemaName::BindRegion => schema_for!(BindRegion),
        SchemaName::CorrectSubject => schema_for!(CorrectSubject),
        SchemaName::Retouch => schema_for!(Retouch),
        SchemaName::RetouchReport => schema_for!(RetouchReport),
        SchemaName::DetectBlemishes => schema_for!(DetectBlemishes),
        SchemaName::DetectFlyaways => schema_for!(DetectFlyaways),
        SchemaName::FlyawayDecisions => schema_for!(Vec<FlyawayDecision>),
        SchemaName::FlyawayRepairs => schema_for!(Vec<FlyawayRepair>),
        SchemaName::BlemishDecisions => schema_for!(Vec<BlemishDecision>),
        SchemaName::BlemishRepairs => schema_for!(Vec<BlemishRepair>),
        SchemaName::UpperArmReshape => schema_for!(UpperArmReshape),
        SchemaName::ContourReshape => schema_for!(ContourReshape),
        SchemaName::ContourProposalRequest => schema_for!(ContourProposalRequest),
        SchemaName::ContourProposals => schema_for!(ContourProposals),
        SchemaName::ExposureRepair => schema_for!(ExposureRepair),
        SchemaName::ExternalRequest => schema_for!(ExternalRequest),
        SchemaName::ExternalManifest => schema_for!(ExternalManifest),
        SchemaName::ImportExternal => schema_for!(ImportExternal),
        SchemaName::PatchApplication => schema_for!(PatchApplication),
        SchemaName::ExternalAlignmentRequest => schema_for!(ExternalAlignmentRequest),
        SchemaName::ExternalAlignment => schema_for!(ExternalAlignment),
        SchemaName::PackageManifest => schema_for!(PackageManifest),
        SchemaName::ProjectStorage => schema_for!(StorageReport),
        SchemaName::CleanupPlan => schema_for!(CleanupPlan),
        SchemaName::CleanupResult => schema_for!(CleanupResult),
        SchemaName::ExportPreset => schema_for!(ExportPreset),
        SchemaName::ExportOptions => schema_for!(ExportOptions),
        SchemaName::Watermark => schema_for!(Watermark),
        SchemaName::CollectionSelection => schema_for!(CollectionSelection),
        SchemaName::CollectionMetadata => schema_for!(CollectionMetadata),
        SchemaName::BatchRequest => schema_for!(BatchRequest),
        SchemaName::ReviewIntent => schema_for!(Vec<ReviewIntent>),
        SchemaName::ReviewReport => schema_for!(ReviewReport),
        SchemaName::ReviewFinding => schema_for!(ReviewFinding),
        SchemaName::ReviewVerification => schema_for!(ReviewVerification),
        SchemaName::CorrectionTrialRequest => schema_for!(CorrectionTrialRequest),
        SchemaName::CorrectionTrial => schema_for!(CorrectionTrial),
        SchemaName::RevisionTrialRequest => schema_for!(RevisionTrialRequest),
        SchemaName::RevisionTrial => schema_for!(RevisionTrial),
        SchemaName::QualityInspection => schema_for!(QualityInspection),
    })?;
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
        Response::Help(text) | Response::Version(text) => write!(output, "{text}"),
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
        Response::OperationMigration(data) => {
            writeln!(
                output,
                "{} {} records, {} edits or exports may render differently, {} stale stage references",
                if data.applied {
                    "Migrated"
                } else {
                    "Migration would update"
                },
                data.changed_records,
                data.changed_rendering,
                data.unresolved_stage_dependencies,
            )?;
            for item in &data.incompatible_records {
                writeln!(output, "{item}")?;
            }
            Ok(())
        }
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
    let code = result
        .as_ref()
        .err()
        .map_or(0, |error| error.code.exit_status() as u8);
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
