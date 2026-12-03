use std::{
    collections::BTreeMap,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
};

use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use openretouch_engine::*;
use schemars::{JsonSchema, schema_for};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

mod discovery;
mod receipts;
mod skill;

const PROTOCOL: u32 = 1;

#[derive(Parser)]
#[command(
    version,
    about = "Persistent, non-destructive photo editing from the command line",
    propagate_version = true
)]
struct Cli {
    /// Emit one JSON response on stdout, including on errors.
    #[arg(long, global = true)]
    json: bool,
    /// Path to an existing .orp project, except when creating one.
    #[arg(long, global = true, value_name = "DIRECTORY")]
    project: Option<PathBuf>,
    /// Idempotency key for project mutations and render jobs.
    #[arg(long, global = true, value_name = "ID")]
    request_id: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show the platform and linked runtime versions.
    Doctor,
    /// Discover supported features, or check a single named capability.
    Capabilities {
        feature: Option<String>,
        /// Show one group of photographic workflows and their public inputs.
        #[arg(long, value_enum, conflicts_with = "feature")]
        category: Option<discovery::Category>,
        /// Include the complete feature index and model details.
        #[arg(long, conflicts_with_all = ["category", "feature"])]
        details: bool,
    },
    /// Print the JSON Schema for CLI responses or an engine data contract.
    Schema {
        #[arg(value_enum, default_value_t = SchemaName::Response)]
        name: SchemaName,
        /// Include one tagged variant and only the definitions it uses.
        #[arg(long)]
        variant: Option<String>,
    },
    /// Install the bundled Photo Retoucher skill for a project.
    Skill {
        #[command(subcommand)]
        command: skill::SkillCommand,
    },
    /// Create, open, or check a project.
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },
    /// Import photos or recursively scan directories for RAW, HEIC, JPEG, PNG and TIFF.
    Import {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Keep absolute references instead of copying source bytes into the project.
        #[arg(long)]
        reference: bool,
    },
    /// List, describe or tag imported photos.
    Photos {
        #[command(subcommand)]
        command: PhotosCommand,
    },
    /// Create a preview, native ROI, before/after image or contact sheet.
    Inspect {
        #[command(subcommand)]
        command: InspectCommand,
    },
    /// Rank suspicious edited regions and inspect aligned photographic evidence.
    Review {
        #[command(subcommand)]
        command: ReviewCommand,
    },
    /// Map between an artifact panel and the original, orientation-corrected photo.
    Coords {
        #[command(subcommand)]
        command: CoordsCommand,
    },
    /// Inspect a built-in output profile or compatible custom ICC file.
    Profile {
        #[arg(value_enum, default_value = "srgb", conflicts_with = "icc")]
        profile: ProfileArg,
        #[arg(long)]
        icc: Option<PathBuf>,
    },
    /// Create, exchange, and synchronize reusable adjustment presets.
    Presets {
        #[command(subcommand)]
        command: PresetsCommand,
    },
    /// Group photographic edits under a shared strength and compare alternatives.
    Styles {
        #[command(subcommand)]
        command: StylesCommand,
    },
    /// Import, inspect, and remove reference photographs.
    References {
        #[command(subcommand)]
        command: ReferencesCommand,
    },
    /// Measure or save image color statistics and apply reference-based matching.
    Samples {
        #[command(subcommand)]
        command: SamplesCommand,
    },
    /// Reprocess the original sensor file with absolute development settings.
    Raw {
        #[command(subcommand)]
        command: RawCommand,
    },
    /// Resolve, inspect, refine or export source-oriented soft masks.
    Masks {
        #[command(subcommand)]
        command: MasksCommand,
    },
    /// Configure and run explicit local CPU vision inference.
    Vision {
        #[command(subcommand)]
        command: VisionCommand,
    },
    /// Inspect subject proposals and bind user-confirmed roles, sides and regions.
    Subjects {
        #[command(subcommand)]
        command: SubjectsCommand,
    },
    /// Review and repair portrait details and inspect native-resolution evidence.
    Retouch {
        #[command(subcommand)]
        command: RetouchCommand,
    },
    /// Prepare inputs, import alternatives and apply editable external patches.
    External {
        #[command(subcommand)]
        command: ExternalCommand,
    },
    /// List or change the operations in a photo revision.
    Op {
        #[command(subcommand)]
        command: OpCommand,
    },
    /// Inspect saved revisions or move the current revision pointer.
    History {
        #[command(subcommand)]
        command: HistoryCommand,
    },
    /// Render one photo at its full native revision resolution.
    Render {
        #[command(flatten)]
        target: Target,
        #[command(flatten)]
        output: Output,
    },
    /// Export one photo as JPEG, PNG or TIFF.
    Export {
        #[command(flatten)]
        target: Target,
        #[command(flatten)]
        output: Output,
        /// One-off JSON settings using the export-options schema.
        #[arg(long, conflicts_with_all=["preset", "profile", "icc", "bits", "metadata", "metadata_fields", "metadata_tags", "gamut_compression"])]
        settings: Option<PathBuf>,
        /// Reuse a saved export preset. The output extension must match its format.
        #[arg(long, conflicts_with_all=["quality", "profile", "icc", "bits", "metadata", "metadata_fields", "metadata_tags", "gamut_compression"])]
        preset: Option<Uuid>,
    },
    /// Plan, inspect and run persistent recipe and delivery batches.
    Batch {
        #[command(subcommand)]
        command: BatchCommand,
    },
    /// Import, inspect and save reusable delivery settings.
    ExportPresets {
        #[command(subcommand)]
        command: ExportPresetsCommand,
    },
    /// Persist a self-contained SVG or PNG for use in exports.
    Watermarks {
        #[command(subcommand)]
        command: WatermarksCommand,
    },
    /// List, inspect, cancel or retry persisted render jobs.
    Jobs {
        #[command(subcommand)]
        command: JobsCommand,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum SchemaName {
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
    QualityInspection,
}

#[derive(Args, Clone, Copy)]
struct NativeRoi {
    /// Source or input-stage pixel rectangle x,y,width,height.
    #[arg(long, value_parser = parse_roi)]
    roi: Option<PixelRegion>,
}

fn parse_roi(value: &str) -> std::result::Result<PixelRegion, &'static str> {
    let parts: Vec<_> = value
        .split(',')
        .map(str::parse::<u32>)
        .collect::<std::result::Result<_, _>>()
        .map_err(|_| "use x,y,width,height in integer pixels")?;
    let [x, y, width, height] = parts.as_slice() else {
        return Err("use x,y,width,height in integer pixels");
    };
    Ok(PixelRegion {
        x: *x,
        y: *y,
        width: *width,
        height: *height,
    })
}

#[derive(Subcommand)]
enum MasksCommand {
    /// Save a new immutable mask and a version of its selection recipe.
    Resolve {
        photo: String,
        definition: PathBuf,
    },
    List {
        photo: String,
    },
    /// Show parameters and dependency status against a photo revision.
    Show {
        id: Uuid,
        #[arg(long, default_value = "current")]
        revision: Selection,
    },
    /// Locate coverage transitions and threshold edges on the native mask grid.
    Boundary {
        id: Uuid,
        #[command(flatten)]
        area: NativeRoi,
    },
    /// Export a native 16-bit grayscale PNG with linear coverage samples.
    Export {
        id: Uuid,
        #[arg(short, long)]
        output: PathBuf,
        #[command(flatten)]
        area: NativeRoi,
    },
    /// Render a tint overlay or a transparent view through the normal job system.
    Overlay {
        id: Uuid,
        #[command(flatten)]
        area: NativeRoi,
        #[arg(long)]
        transparent: bool,
        /// Highlight the fractional-coverage band and the 50% contour.
        #[arg(long)]
        boundary: bool,
        #[command(flatten)]
        output: Output,
    },
    /// Inspect the effective weight of a localized operation after protection and strength.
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
    /// Arrange mask overlays from multiple photographs on a mapped contact sheet.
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
enum VisionCommand {
    /// List the qualified platform, models, providers and supported region proposals.
    Models,
    /// Register exact user-supplied model files, runtimes and the native worker.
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
    /// Produce a color-coded subject, bounding box and landmark overlay.
    Overlay {
        analysis: Uuid,
        #[command(flatten)]
        area: NativeRoi,
        #[arg(long)]
        max_edge: Option<u32>,
        /// Show semantic class colors instead of subject boxes and landmarks.
        #[arg(long)]
        semantic: bool,
        #[command(flatten)]
        output: Output,
    },
}

#[derive(Subcommand)]
enum SubjectsCommand {
    Show { photo: String, subject: Uuid },
    BindRole { photo: String, input: PathBuf },
    BindRegion { photo: String, input: PathBuf },
    CorrectLaterality { photo: String, input: PathBuf },
}

#[derive(Subcommand)]
enum ProjectCommand {
    /// Create a new project. Its parent directory must exist.
    Create,
    /// Open a project and report its database version and photo count.
    Info,
    /// Preview saved operation changes for a historical project.
    MigrateOperations {
        /// Commit the conversion and accept that some edited pixels may render differently.
        #[arg(long)]
        accept_rendering_changes: bool,
    },
    /// Check SQLite, revision graphs and the hash of every imported original.
    Validate,
    /// Report project-owned file sizes and safely reclaimable storage.
    Size {
        /// Include individual paths and retention reasons.
        #[arg(long)]
        details: bool,
    },
    /// Plan storage cleanup, or apply a previously reviewed plan.
    Clean {
        /// Inspect the cleanup plan without removing files (the default).
        #[arg(long, conflicts_with = "apply")]
        dry_run: bool,
        /// Confirm a plan ID from a dry-run with the same selection.
        #[arg(long, value_name = "PLAN_ID")]
        apply: Option<String>,
        /// Select render_cache, review_cache, inspection, temporary or orphans.
        #[arg(long = "category", value_delimiter = ',', value_parser = parse_storage_category)]
        categories: Vec<StorageCategory>,
        /// Preserve every file in these storage categories.
        #[arg(long = "preserve-category", value_delimiter = ',', value_parser = parse_storage_category)]
        preserve_categories: Vec<StorageCategory>,
        /// Preserve a project-relative file or directory. Repeat as needed.
        #[arg(long = "preserve")]
        preserve: Vec<PathBuf>,
        /// Include individual paths and retention reasons.
        #[arg(long)]
        details: bool,
    },
    /// Write a verified portable project directory.
    Package {
        destination: PathBuf,
        /// Keep the active edits, original baselines and required dependencies.
        #[arg(long)]
        current_revision_only: bool,
    },
    /// Validate a portable directory and its dependencies.
    ValidatePackage { package: PathBuf },
    /// Restore a portable directory to a new --project PATH.orp.
    Restore { package: PathBuf },
}

fn parse_storage_category(value: &str) -> std::result::Result<StorageCategory, String> {
    serde_json::from_value(Value::String(value.to_owned())).map_err(|error| error.to_string())
}

#[derive(Clone, Copy, ValueEnum)]
enum FlagArg {
    None,
    Pick,
    Reject,
}
impl From<FlagArg> for Flag {
    fn from(value: FlagArg) -> Self {
        match value {
            FlagArg::None => Self::None,
            FlagArg::Pick => Self::Pick,
            FlagArg::Reject => Self::Reject,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum SortArg {
    Imported,
    Name,
    Rating,
    CaptureTime,
    Flag,
}
impl From<SortArg> for Sort {
    fn from(value: SortArg) -> Self {
        match value {
            SortArg::Imported => Self::Imported,
            SortArg::Name => Self::Name,
            SortArg::Rating => Self::Rating,
            SortArg::CaptureTime => Self::CaptureTime,
            SortArg::Flag => Self::Flag,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
#[value(rename_all = "snake_case")]
enum Field {
    Id,
    ShortId,
    Name,
    OriginalPath,
    Mode,
    AssetHash,
    Rating,
    Flag,
    Source,
    InitialRevision,
    CurrentRevision,
}

#[derive(Args, Clone)]
struct Paging {
    /// Maximum items in this page (1–200).
    #[arg(long, default_value_t = 50, value_parser = clap::value_parser!(u32).range(1..=200))]
    limit: u32,
    /// Number of matching items to skip (0–2147483647).
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u32).range(0..=2147483647))]
    offset: u32,
}

#[derive(Subcommand)]
enum PhotosCommand {
    /// Filter and page through the existing photo catalog using a JSON selection.
    Select {
        input: PathBuf,
        #[command(flatten)]
        paging: Paging,
    },
    /// Set a photo's tags, groups and review status from JSON.
    Catalog { photo: String, input: PathBuf },
    /// List photos with filters, sorting, pagination and optional field projection.
    List {
        #[arg(long, value_parser = clap::value_parser!(u8).range(0..=5))]
        min_rating: Option<u8>,
        #[arg(long, value_enum)]
        flag: Option<FlagArg>,
        #[arg(long, value_enum, default_value_t = SortArg::Imported)]
        sort: SortArg,
        #[arg(long)]
        descending: bool,
        /// Comma-separated photo fields to include.
        #[arg(long, value_enum, value_delimiter = ',')]
        fields: Vec<Field>,
        #[command(flatten)]
        paging: Paging,
    },
    /// Show source metadata and revision IDs for a photo.
    Show { photo: String },
    /// Assign an absolute rating (0–5), flag or both.
    Tag {
        photo: String,
        #[arg(long, value_parser = clap::value_parser!(u8).range(0..=5))]
        rating: Option<u8>,
        #[arg(long, value_enum)]
        flag: Option<FlagArg>,
    },
}

#[derive(Args)]
struct Target {
    /// Photo UUID or short ID.
    photo: String,
    /// current, original, or a saved revision UUID.
    #[arg(long, default_value = "current")]
    revision: Selection,
}

#[derive(Clone, Copy, Default, ValueEnum)]
enum ProfileArg {
    #[default]
    Srgb,
    DisplayP3,
    AdobeRgb,
    ProphotoRgb,
}

#[derive(Clone, Copy, Default, ValueEnum)]
enum MetadataArg {
    #[default]
    Strip,
    Copyright,
    Camera,
    Custom,
}

#[derive(Clone, Copy, ValueEnum)]
enum MetadataFieldArg {
    Capture,
    Camera,
    Exposure,
    Copyright,
    Gps,
}

#[derive(Args)]
struct Output {
    /// New path ending in .png, .jpg, .jpeg, .tif or .tiff; parent directory must exist.
    #[arg(short, long, value_name = "FILE")]
    output: PathBuf,
    /// JPEG encoding quality (1–100); PNG is lossless.
    #[arg(long, default_value_t = 90, value_parser = clap::value_parser!(u8).range(1..=100))]
    quality: u8,
    /// Destination RGB profile. Defaults to sRGB.
    #[arg(long, value_enum)]
    profile: Option<ProfileArg>,
    /// Embed and convert into this compatible RGB ICC file.
    #[arg(long, conflicts_with = "profile")]
    icc: Option<PathBuf>,
    /// Output sample depth. Defaults to 8 for JPEG and 16 otherwise.
    #[arg(long)]
    bits: Option<u8>,
    /// Policy for copying selected Exif fields from the original.
    /// Compress chroma near the built-in output profile's gamut boundary.
    #[arg(long)]
    gamut_compression: bool,
    #[arg(long, value_enum, default_value = "strip")]
    metadata: MetadataArg,
    /// Fields to copy when using custom metadata. GPS requires explicit selection.
    #[arg(long, value_enum, value_delimiter = ',')]
    metadata_fields: Vec<MetadataFieldArg>,
    /// Exact EXIF names, such as DateTimeOriginal or Artist, for custom metadata.
    #[arg(long, value_delimiter = ',')]
    metadata_tags: Vec<String>,
}

impl Output {
    fn request(self, input: RenderInput) -> Result<RenderRequest> {
        let format = match self
            .output
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("png") => OutputFormat::Png,
            Some("jpg" | "jpeg") => OutputFormat::Jpeg,
            Some("tif" | "tiff") => OutputFormat::Tiff,
            _ => {
                return Err(Error::new(
                    ErrorCode::Unsupported,
                    "output file extension must be PNG, JPEG or TIFF",
                ));
            }
        };
        let profile = select_profile(self.profile.unwrap_or_default(), self.icc)?;
        if !matches!(self.metadata, MetadataArg::Custom)
            && (!self.metadata_fields.is_empty() || !self.metadata_tags.is_empty())
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "--metadata-fields and --metadata-tags require --metadata custom",
            ));
        }
        let metadata = match self.metadata {
            MetadataArg::Strip => MetadataPolicy::Strip,
            MetadataArg::Copyright => MetadataPolicy::Copyright,
            MetadataArg::Camera => MetadataPolicy::Camera,
            MetadataArg::Custom => MetadataPolicy::Custom {
                tags: self.metadata_tags,
                fields: self
                    .metadata_fields
                    .into_iter()
                    .map(|field| match field {
                        MetadataFieldArg::Capture => MetadataField::Capture,
                        MetadataFieldArg::Camera => MetadataField::Camera,
                        MetadataFieldArg::Exposure => MetadataField::Exposure,
                        MetadataFieldArg::Copyright => MetadataField::Copyright,
                        MetadataFieldArg::Gps => MetadataField::Gps,
                    })
                    .collect(),
            },
        };
        Ok(RenderRequest {
            input,
            path: self.output,
            format,
            quality: self.quality,
            options: ExportOptions {
                profile,
                gamut_mapping: if self.gamut_compression {
                    GamutMapping::Compress
                } else {
                    GamutMapping::Clip
                },
                bits: self.bits,
                metadata,
                ..Default::default()
            },
        })
    }
}

fn select_profile(profile: ProfileArg, icc_file: Option<PathBuf>) -> Result<ExportProfile> {
    let profile = if let Some(path) = icc_file {
        let file = std::fs::File::open(&path)?;
        if file.metadata()?.len() > 1024 * 1024 {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "custom ICC must be at most 1 MiB",
            ));
        }
        use io::Read;
        let mut icc = Vec::new();
        file.take(1024 * 1024 + 1).read_to_end(&mut icc)?;
        ExportProfile::Custom { icc }
    } else {
        match profile {
            ProfileArg::Srgb => ExportProfile::Srgb,
            ProfileArg::DisplayP3 => ExportProfile::DisplayP3,
            ProfileArg::AdobeRgb => ExportProfile::AdobeRgb,
            ProfileArg::ProphotoRgb => ExportProfile::ProPhotoRgb,
        }
    };
    Ok(profile)
}

#[derive(Args)]
struct ReviewFilters {
    /// Only inspect these operation UUIDs.
    #[arg(long = "operation", value_delimiter = ',')]
    operations: Vec<Uuid>,
    /// Only inspect these retouch group or preset UUIDs.
    #[arg(long = "group", value_delimiter = ',')]
    groups: Vec<Uuid>,
    /// JSON array of operation-specific expected and excluded reference mask UUIDs.
    #[arg(long)]
    intent: Option<PathBuf>,
    /// Only return findings intersecting this orientation-corrected source ROI.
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
enum ReviewCommand {
    /// Review all current photos, or select photos and exact revisions.
    #[command(group(clap::ArgGroup::new("review_output").args(["artifacts_dir", "temporary_artifacts"])))]
    Batch {
        /// Photo UUID or short ID, repeatable or comma-separated.
        #[arg(long = "photo", value_delimiter = ',', conflicts_with = "targets")]
        photos: Vec<String>,
        /// Explicit PHOTO=current, PHOTO=original or PHOTO=REVISION_UUID, repeatable.
        #[arg(long = "target", value_parser = parse_review_target)]
        targets: Vec<ReviewTarget>,
        #[arg(long, default_value = "current", conflicts_with = "targets")]
        revision: Selection,
        #[command(flatten)]
        filters: ReviewFilters,
        /// Issue category, repeatable or comma-separated. Use the JSON issue names.
        #[arg(long = "issue", value_delimiter = ',', value_parser = parse_review_issue)]
        issues: Vec<ReviewIssue>,
        /// Lowest included priority, one of low, medium or high.
        #[arg(long, default_value = "low", value_parser = parse_review_priority)]
        min_priority: ReviewPriority,
        #[arg(long, default_value_t = 50, value_parser = clap::value_parser!(u32).range(0..=10000))]
        limit: u32,
        /// Write comparison PNGs for the highest ranked findings to this directory.
        #[arg(long)]
        artifacts_dir: Option<PathBuf>,
        /// Generate disposable project-managed evidence.
        #[arg(long, conflicts_with = "artifacts_dir")]
        temporary_artifacts: bool,
        #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u32).range(0..=24))]
        artifact_limit: u32,
        /// Add this many surrounding native pixels on each side.
        #[arg(long, default_value_t = 24, value_parser = clap::value_parser!(u32).range(0..=1024))]
        context: u32,
        /// Keep one pixel per operation-grid pixel in the evidence panels.
        #[arg(long, requires = "review_output")]
        native: bool,
        /// Also write a labeled contact sheet of those findings.
        #[arg(long, requires = "review_output")]
        contact_sheet: bool,
        /// Add issue-specific diagnostic panels to generated finding artifacts.
        #[arg(long, requires = "review_output")]
        diagnostics: bool,
        /// Include editable operation definitions for findings with generated artifacts.
        #[arg(long, requires = "review_output")]
        include_operation: bool,
    },
    /// Compare prior findings against the current or a pinned replacement revision.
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
    /// Render and diagnose one proposed operation update without changing the current revision.
    Trial {
        definition: PathBuf,
        #[arg(long)]
        artifacts_dir: Option<PathBuf>,
        /// Region on the final revision grid for a native comparison alongside the full preview.
        #[arg(long, value_parser = parse_roi)]
        compare_roi: Option<PixelRegion>,
        #[arg(long = "finding", value_delimiter = ',')]
        findings: Vec<String>,
        #[command(flatten)]
        filters: ReviewFilters,
    },
    /// Commit a selected trial and optionally recheck it in the same call.
    Accept {
        definition: PathBuf,
        #[arg(long)]
        verify: bool,
        #[arg(long = "finding", value_delimiter = ',', requires = "verify")]
        findings: Vec<String>,
        #[command(flatten)]
        filters: ReviewFilters,
    },
    /// Regenerate evidence for one finding from its pinned photo and revision.
    Inspect {
        #[command(flatten)]
        target: Target,
        finding: String,
        #[command(flatten)]
        filters: ReviewFilters,
        /// Output directory, defaulting to the project's review artifact directory.
        #[arg(long)]
        artifacts_dir: Option<PathBuf>,
        #[arg(long, default_value_t = 24, value_parser = clap::value_parser!(u32).range(0..=1024))]
        context: u32,
        /// Fit the evidence panels inside 360 pixels instead of retaining native scale.
        #[arg(long)]
        preview: bool,
        /// Include texture, color, displacement or registration evidence as applicable.
        #[arg(long)]
        diagnostics: bool,
        /// Include the operation's saved editable definition in the response.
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

#[derive(Subcommand)]
enum InspectCommand {
    /// Fit a preview inside a square without upscaling.
    Image {
        #[command(flatten)]
        target: Target,
        /// Long edge limit in pixels (1–32768).
        #[arg(long, default_value_t = 1600, value_parser = clap::value_parser!(u32).range(1..=32768))]
        max_edge: u32,
        #[command(flatten)]
        output: Output,
    },
    /// Read an integer pixel rectangle from the native revision render.
    Roi {
        #[command(flatten)]
        target: Target,
        #[arg(long)]
        x: u32,
        #[arg(long)]
        y: u32,
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=32768))]
        width: u32,
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=32768))]
        height: u32,
        #[command(flatten)]
        output: Output,
    },
    /// Put two rendered revisions side by side, left then right.
    Compare {
        photo: String,
        /// Left panel revision (current, original, or revision UUID).
        #[arg(long, default_value = "original")]
        before: Selection,
        /// Right panel revision (current, original, or revision UUID).
        #[arg(long, default_value = "current")]
        after: Selection,
        #[arg(long, default_value_t = 1200, value_parser = clap::value_parser!(u32).range(1..=32768))]
        max_edge: u32,
        /// Compare aligned pixels from the native revision grid.
        #[arg(long, value_parser = parse_roi, conflicts_with = "max_edge")]
        roi: Option<PixelRegion>,
        #[command(flatten)]
        output: Output,
    },
    /// Compare a saved revision with one operation bypassed on the left.
    Operation {
        #[command(flatten)]
        target: Target,
        operation: Uuid,
        #[arg(long, default_value_t = 1200, value_parser = clap::value_parser!(u32).range(1..=32768))]
        max_edge: u32,
        /// Compare aligned pixels from the native revision grid.
        #[arg(long, value_parser = parse_roi, conflicts_with = "max_edge")]
        roi: Option<PixelRegion>,
        #[command(flatten)]
        output: Output,
    },
    /// Measure tonal, gamut, color and detail changes on a native pixel rectangle.
    Quality {
        #[command(flatten)]
        target: Target,
        #[arg(long, value_parser = parse_roi)]
        roi: PixelRegion,
        #[arg(long, conflicts_with = "operation")]
        before: Option<Selection>,
        #[arg(long)]
        operation: Option<Uuid>,
        #[arg(long, value_enum, default_value = "srgb")]
        profile: ProfileArg,
    },
    /// Show sRGB black clipping in blue and white/channel clipping in red.
    Clipping {
        #[command(flatten)]
        target: Target,
        #[arg(long, default_value_t = 1200, value_parser = clap::value_parser!(u32).range(1..=32768))]
        max_edge: u32,
        #[command(flatten)]
        output: Output,
    },
    /// Render 1–200 photos with their short IDs, in the supplied order by default.
    Contact {
        #[arg(required = true, value_delimiter = ',')]
        photos: Vec<String>,
        /// Order panels by the selected field. Imported uses project import order.
        #[arg(long, value_enum)]
        sort: Option<SortArg>,
        #[arg(long, requires = "sort")]
        descending: bool,
        /// Revision selection for each photo (typically current or original).
        #[arg(long, default_value = "current")]
        revision: Selection,
        #[arg(long, default_value_t = 4, value_parser = clap::value_parser!(u32).range(1..=20))]
        columns: u32,
        #[arg(long, default_value_t = 320, value_parser = clap::value_parser!(u32).range(128..=1024))]
        cell: u32,
        #[command(flatten)]
        output: Output,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Direction {
    ToSource,
    ToArtifact,
}

#[derive(Subcommand)]
enum CoordsCommand {
    /// Map one subpixel point using a job panel or a saved mapping from any evidence.
    Map {
        #[arg(required_unless_present = "mapping")]
        job: Option<Uuid>,
        /// JSON mapping object from review, mask, external or render evidence, or - for stdin.
        #[arg(long, conflicts_with_all = ["job", "panel"])]
        mapping: Option<PathBuf>,
        /// Zero-based index in the artifact's panel order.
        #[arg(long, default_value_t = 0)]
        panel: usize,
        #[arg(long, value_enum, default_value_t = Direction::ToSource)]
        direction: Direction,
        #[arg(long)]
        x: f64,
        #[arg(long)]
        y: f64,
    },
}

#[derive(Args)]
struct Guard {
    /// Apply only if this UUID is still the current revision.
    #[arg(long)]
    expect_revision: Option<Uuid>,
}

#[derive(Args)]
struct AddOptions {
    /// Independent operation strength (0–1).
    #[arg(long, default_value_t = 1.0)]
    strength: f64,
    /// Zero-based insertion index; omit to append.
    #[arg(long)]
    index: Option<usize>,
    #[command(flatten)]
    guard: Guard,
}

#[derive(Args)]
struct CropArgs {
    /// Source-oriented left edge in pixels.
    #[arg(long)]
    x: f64,
    /// Source-oriented top edge in pixels.
    #[arg(long)]
    y: f64,
    /// Source-oriented width (at least one pixel).
    #[arg(long)]
    width: f64,
    /// Source-oriented height (at least one pixel).
    #[arg(long)]
    height: f64,
}
impl From<CropArgs> for Rect {
    fn from(r: CropArgs) -> Self {
        Self {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        }
    }
}

#[derive(Subcommand)]
enum PresetsCommand {
    /// Capture portable adjustments and qualified reshape slot types from a revision.
    Create {
        name: String,
        #[command(flatten)]
        target: Target,
        /// Comma-separated operation UUIDs. Omit to capture all portable operations.
        #[arg(long, value_delimiter = ',')]
        operations: Vec<Uuid>,
    },
    List,
    Show {
        id: Uuid,
        #[arg(long)]
        edition: Option<u32>,
    },
    /// Validate a portable preset JSON file.
    Validate {
        file: PathBuf,
    },
    Import {
        file: PathBuf,
        #[arg(long)]
        expect_edition: Option<u32>,
    },
    Export {
        id: Uuid,
        #[arg(long)]
        edition: Option<u32>,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Resolve subject-role bindings and qualify explicit per-photo reshape mappings.
    Synchronize {
        id: Uuid,
        input: PathBuf,
        #[arg(long)]
        edition: Option<u32>,
    },
    /// Remove the recipe-owned slots from one photo, preserving overrides by default.
    Remove {
        id: Uuid,
        photo: String,
        #[command(flatten)]
        guard: Guard,
        #[arg(long)]
        include_overrides: bool,
    },
    Apply {
        id: Uuid,
        #[arg(long)]
        edition: Option<u32>,
        #[arg(
            value_delimiter = ',',
            required_unless_present = "targets",
            conflicts_with = "targets"
        )]
        photos: Vec<String>,
        #[arg(long)]
        expect_revision: Option<Uuid>,
        /// JSON array of photos with optional expected revisions.
        #[arg(long)]
        targets: Option<PathBuf>,
        /// JSON synchronization options for categories and override resets.
        #[arg(long)]
        sync: Option<PathBuf>,
    },
}

#[derive(Args)]
struct StylePhotos {
    /// Comma-separated photo UUIDs or short IDs.
    #[arg(value_delimiter = ',', conflicts_with = "targets")]
    photos: Vec<String>,
    /// JSON array of photos and optional expected revisions (schema preset-targets).
    #[arg(long)]
    targets: Option<PathBuf>,
    /// Guard one positional photo.
    #[arg(long)]
    expect_revision: Option<Uuid>,
}

impl StylePhotos {
    fn targets(self) -> Result<Vec<PresetTarget>> {
        let from_file = self.targets.is_some();
        let targets = preset_targets(self.photos, self.targets, self.expect_revision)?;
        if from_file && targets.is_empty() {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "--targets must name at least one photo",
            ));
        }
        Ok(targets)
    }
}

fn preset_targets(
    photos: Vec<String>,
    targets: Option<PathBuf>,
    expect_revision: Option<Uuid>,
) -> Result<Vec<PresetTarget>> {
    if expect_revision.is_some() && photos.len() != 1 {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            "--expect-revision is for one positional photo; use --targets for group guards",
        ));
    }
    if let Some(path) = targets {
        return read_json(&path);
    }
    Ok(photos
        .into_iter()
        .map(|photo| PresetTarget {
            photo,
            expect_revision,
        })
        .collect())
}

#[derive(Subcommand)]
enum StylesCommand {
    /// Group existing operations at their current strength and position.
    Create {
        name: String,
        photo: String,
        #[arg(
            long,
            value_delimiter = ',',
            required_unless_present = "slots",
            conflicts_with = "slots"
        )]
        operations: Vec<Uuid>,
        /// Capture operations with optional portable semantic bindings (schema style-capture).
        #[arg(long)]
        slots: Option<PathBuf>,
        #[command(flatten)]
        guard: Guard,
    },
    List,
    /// Show the definition or inspect one photo and its effective strengths.
    Show {
        id: Uuid,
        photo: Option<String>,
        #[arg(long, default_value = "current")]
        revision: Selection,
    },
    /// List saved collection-wide settings. Use photo history for instance undo and redo.
    History {
        id: Uuid,
    },
    /// Apply a compatible preset as a style or update the existing instance.
    Apply {
        id: Uuid,
        #[command(flatten)]
        photos: StylePhotos,
        #[arg(long)]
        edition: Option<u32>,
        /// Advanced target and synchronization options (schema semantic-preset-sync).
        #[arg(long, conflicts_with_all = ["photos", "targets", "expect_revision", "reset_operation_overrides"])]
        input: Option<PathBuf>,
        #[arg(long)]
        reset_operation_overrides: bool,
    },
    /// Assign absolute settings for all instances, or override them on selected photos.
    Set {
        id: Uuid,
        #[command(flatten)]
        photos: StylePhotos,
        /// Strength from 0 to 1.
        #[arg(long)]
        strength: Option<f64>,
        #[arg(long, value_parser = clap::value_parser!(bool))]
        enabled: Option<bool>,
        #[arg(long)]
        reset_strength: bool,
        #[arg(long)]
        reset_enabled: bool,
        #[arg(long, conflicts_with_all = ["strength", "enabled", "reset_strength", "reset_enabled"])]
        change: Option<PathBuf>,
        /// Reject a change if the shared settings have moved past this generation.
        #[arg(long)]
        expect_generation: Option<u32>,
    },
    /// Remove the style and its operations from selected photos.
    Remove {
        id: Uuid,
        #[command(flatten)]
        photos: StylePhotos,
    },
    /// Render alternative strengths from pinned revisions without accepting edits.
    Compare {
        id: Uuid,
        #[arg(
            value_delimiter = ',',
            required_unless_present = "targets",
            conflicts_with = "targets"
        )]
        photos: Vec<String>,
        /// JSON with per-photo revision selections (schema style-render-targets).
        #[arg(long, conflicts_with = "revision")]
        targets: Option<PathBuf>,
        #[arg(long, default_value = "current")]
        revision: Selection,
        #[arg(long, value_delimiter = ',', default_value = "0,0.3,0.5,0.7,1")]
        strengths: Vec<f64>,
        /// Tile edge for full-image views, 128–1600.
        #[arg(long, default_value_t = 480)]
        cell: u32,
        #[command(flatten)]
        roi: NativeRoi,
        #[command(flatten)]
        output: Output,
    },
}

#[derive(Subcommand)]
enum ReferencesCommand {
    Import { path: PathBuf },
    List,
    Show { id: Uuid },
    Remove { id: Uuid },
}

#[derive(Clone, Copy, ValueEnum)]
enum SampleSpaceArg {
    LinearRec2020,
    Srgb,
    Oklab,
}

impl From<SampleSpaceArg> for SampleSpace {
    fn from(value: SampleSpaceArg) -> Self {
        match value {
            SampleSpaceArg::LinearRec2020 => Self::LinearRec2020,
            SampleSpaceArg::Srgb => Self::Srgb,
            SampleSpaceArg::Oklab => Self::Oklab,
        }
    }
}

#[derive(Args)]
struct SamplingArgs {
    /// JSON source descriptor selecting a project photo or reference.
    #[arg(long)]
    input: PathBuf,
    /// JSON native-resolution region. Omit to sample the full image.
    #[arg(long)]
    region: Option<PathBuf>,
    /// Color space reported by the three channel distributions.
    #[arg(long, value_enum, default_value = "linear-rec2020")]
    space: SampleSpaceArg,
}

impl SamplingArgs {
    fn load(self) -> Result<(SampleInput, SampleRegion, SampleSpace)> {
        Ok((
            read_json(&self.input)?,
            self.region
                .as_deref()
                .map(read_json)
                .transpose()?
                .unwrap_or_default(),
            self.space.into(),
        ))
    }
}

#[derive(Subcommand)]
enum SamplesCommand {
    Measure {
        #[command(flatten)]
        args: SamplingArgs,
    },
    Save {
        name: String,
        #[command(flatten)]
        args: SamplingArgs,
    },
    List,
    Show {
        id: Uuid,
    },
    Match {
        photo: String,
        /// JSON match settings containing a named reference sample.
        #[arg(long)]
        settings: PathBuf,
        #[command(flatten)]
        guard: Guard,
    },
}

#[derive(Subcommand)]
enum RawCommand {
    /// Develop a RAW photo with the complete settings in a JSON file.
    Develop {
        photo: String,
        #[arg(long, value_name = "FILE")]
        settings: PathBuf,
        #[command(flatten)]
        guard: Guard,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum RetouchViewArg {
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
enum RetouchCommand {
    /// Detect, review and repair individual flyaway paths.
    Hair {
        #[command(subcommand)]
        command: HairCommand,
    },
    /// Measure a retouch operation against its exact input stage.
    Report {
        #[command(flatten)]
        target: Target,
        operation: Uuid,
    },
    /// Render before/after, mask, difference, donor, band or geometry evidence at native resolution.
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
    /// Suggest native contour segments and constraints from existing subject evidence.
    ProposeContour {
        #[command(flatten)]
        target: Target,
        #[arg(value_name = "FILE")]
        parameters: PathBuf,
    },
    /// Compile a verified facial or body contour into editable liquify strokes.
    Reshape {
        photo: String,
        #[arg(value_name = "FILE")]
        parameters: PathBuf,
        #[command(flatten)]
        guard: Guard,
    },
    /// Compile a verified upper-arm contour into editable liquify strokes.
    UpperArm {
        photo: String,
        #[arg(value_name = "FILE")]
        parameters: PathBuf,
        #[command(flatten)]
        guard: Guard,
    },
    /// Apply R13 reconstruction to an authored region exposed by the previous reshape.
    RepairExposure {
        photo: String,
        #[arg(value_name = "FILE")]
        parameters: PathBuf,
        #[command(flatten)]
        guard: Guard,
    },
    /// Save possible spots for review without editing the photograph.
    Detect {
        #[command(flatten)]
        target: Target,
        #[arg(value_name = "FILE")]
        parameters: PathBuf,
    },
    /// Overlay reviewed and unreviewed spots on the detector's input revision.
    CandidateOverlay {
        set: Uuid,
        #[command(flatten)]
        roi: NativeRoi,
        #[command(flatten)]
        output: Output,
    },
    /// Read a saved set of blemish candidates.
    Candidates { set: Uuid },
    /// Assign acceptance, rejection or group to listed candidate IDs.
    Review {
        set: Uuid,
        #[arg(value_name = "FILE")]
        decisions: PathBuf,
    },
    /// Heal listed accepted blemishes with explicit donor choices.
    Repair {
        set: Uuid,
        #[arg(value_name = "FILE")]
        candidates: PathBuf,
        #[arg(long)]
        expect_revision: Uuid,
    },
}

#[derive(Subcommand)]
enum HairCommand {
    /// Detect candidate strands on a pinned native revision.
    Detect {
        #[command(flatten)]
        target: Target,
        #[arg(value_name = "FILE")]
        parameters: PathBuf,
    },
    /// Read saved strand paths, context, measurements and review status.
    Candidates { set: Uuid },
    /// Export candidate paths and bounds over the detector input.
    Overlay {
        set: Uuid,
        #[command(flatten)]
        roi: NativeRoi,
        #[command(flatten)]
        output: Output,
    },
    /// Accept, reject or revise individual paths and widths.
    Review {
        set: Uuid,
        #[arg(value_name = "FILE")]
        decisions: PathBuf,
    },
    /// Apply explicitly accepted strands as individually editable operations.
    Repair {
        set: Uuid,
        #[arg(value_name = "FILE")]
        candidates: PathBuf,
        #[arg(long)]
        expect_revision: Uuid,
    },
}

#[derive(Subcommand)]
enum ExternalCommand {
    /// Export a pinned image or crop, masks, references, and a coordinate manifest.
    Prepare { definition: PathBuf },
    /// Import an external image as an alternative without changing the active revision.
    Import { definition: PathBuf },
    /// Show an input manifest and its imported alternatives.
    Show { preparation: Uuid },
    /// List saved preparations and alternatives.
    List,
    /// Render native, contextual, protection or difference evidence.
    Compare {
        preparation: Uuid,
        #[arg(long = "candidate")]
        candidates: Vec<Uuid>,
        #[arg(long, value_enum, default_value_t = ExternalViewArg::Native)]
        view: ExternalViewArg,
    },
    /// Save a review decision without changing the active revision.
    Decide {
        preparation: Uuid,
        candidate: Uuid,
        #[arg(value_enum)]
        decision: ExternalDecisionArg,
    },
    /// Propose or inspect registration against the pinned input.
    Align { definition: PathBuf },
    /// Apply or replace an external patch using a JSON definition and expected revision.
    Apply { definition: PathBuf },
    /// Render an accepted patch's actual blend and restoration evidence.
    Evidence {
        #[command(flatten)]
        target: Target,
        operation: Uuid,
        #[arg(long, value_enum, default_value_t = ExternalViewArg::Native)]
        view: ExternalViewArg,
    },
    /// Inspect an external patch's dependency state.
    Inspect {
        #[command(flatten)]
        target: Target,
        operation: Uuid,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum ExternalViewArg {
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
enum ExternalDecisionArg {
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

#[derive(Subcommand)]
enum OpCommand {
    /// List operations, or retrieve one editable definition with --operation.
    List {
        #[command(flatten)]
        target: Target,
        #[arg(long, conflicts_with = "details")]
        operation: Option<Uuid>,
        /// Include the full editing graph and absolute parameters.
        #[arg(long)]
        details: bool,
    },
    /// Apply ordered edits with explicit revision guards and one compact receipt.
    Apply {
        /// JSON file using the compound-request schema, or - for stdin.
        definition: PathBuf,
    },
    /// Add an adjustment from JSON. Use schema adjustment to see the accepted parameters.
    Add {
        photo: String,
        #[arg(long, value_name = "FILE")]
        parameters: PathBuf,
        #[command(flatten)]
        options: AddOptions,
    },
    /// Apply a calibrated Lensfun distortion profile before composition.
    LensProfile {
        photo: String,
        /// Lensfun database XML file or directory.
        #[arg(long)]
        database: Option<PathBuf>,
        /// Camera make override. Defaults to imported EXIF.
        #[arg(long)]
        camera_make: Option<String>,
        /// Camera model override. Defaults to imported EXIF.
        #[arg(long)]
        camera_model: Option<String>,
        /// Exact Lensfun lens model override. Defaults to imported EXIF.
        #[arg(long)]
        lens_model: Option<String>,
        /// Actual shot focal length in millimeters. Defaults to imported EXIF.
        #[arg(long)]
        focal_mm: Option<f64>,
        /// Replace this lens operation and keep its operation ID.
        #[arg(long, conflicts_with = "index")]
        replace: Option<Uuid>,
        /// Lens correction strength (0–1).
        #[arg(long, default_value_t = 1.0)]
        strength: f64,
        /// Zero-based insertion index. Defaults to the start of the edit list.
        #[arg(long)]
        index: Option<usize>,
        #[command(flatten)]
        guard: Guard,
    },
    /// Add an exposure adjustment (−10 to +10 EV).
    Exposure {
        photo: String,
        #[arg(long, allow_negative_numbers = true)]
        ev: f64,
        #[command(flatten)]
        options: AddOptions,
    },
    /// Add a crop using source-oriented pixel edges.
    Crop {
        photo: String,
        #[command(flatten)]
        rect: CropArgs,
        #[command(flatten)]
        options: AddOptions,
    },
    /// Assign absolute adjustment parameters, strength or enabled state.
    Update {
        photo: String,
        operation: Uuid,
        /// JSON file containing an Adjustment object.
        #[arg(long, conflicts_with_all = ["ev", "rect"])]
        parameters: Option<PathBuf>,
        /// Absolute exposure in EV (−10 to +10).
        #[arg(long, allow_negative_numbers = true, conflicts_with = "rect")]
        ev: Option<f64>,
        /// Absolute source-oriented crop x,y,width,height separated with commas.
        #[arg(long, value_name = "X,Y,WIDTH,HEIGHT", value_parser = parse_rect)]
        rect: Option<Rect>,
        /// Independent operation strength (0–1).
        #[arg(long)]
        strength: Option<f64>,
        #[arg(long, value_parser = clap::value_parser!(bool))]
        enabled: Option<bool>,
        #[command(flatten)]
        guard: Guard,
    },
    /// Move an operation to a zero-based index in the resulting graph.
    Move {
        photo: String,
        operation: Uuid,
        #[arg(long)]
        index: usize,
        #[command(flatten)]
        guard: Guard,
    },
    /// Remove an operation from the current graph.
    Remove {
        photo: String,
        operation: Uuid,
        #[command(flatten)]
        guard: Guard,
    },
}

fn parse_rect(value: &str) -> std::result::Result<Rect, &'static str> {
    let values: Vec<f64> = value
        .split(',')
        .map(str::parse)
        .collect::<std::result::Result<_, _>>()
        .map_err(|_| "use four numbers: x,y,width,height")?;
    let [x, y, width, height] = values.as_slice() else {
        return Err("use four numbers: x,y,width,height");
    };
    Ok(Rect {
        x: *x,
        y: *y,
        width: *width,
        height: *height,
    })
}

#[derive(Subcommand)]
enum HistoryCommand {
    /// List immutable revisions from most recent to oldest.
    List {
        photo: String,
        #[command(flatten)]
        paging: Paging,
    },
    /// Show one revision and its graph.
    Show {
        #[command(flatten)]
        target: Target,
    },
    /// Restore the parent revision for one photo.
    Undo {
        photo: String,
        #[command(flatten)]
        guard: Guard,
    },
    /// Restore a revision saved by undo.
    Redo {
        photo: String,
        #[command(flatten)]
        guard: Guard,
    },
}

#[derive(Subcommand)]
enum BatchCommand {
    /// Freeze the selected photographs, recipe edition, bindings and output paths.
    Plan {
        input: PathBuf,
        /// Inspect the plan without storing it or altering edits or outputs.
        #[arg(long, conflicts_with = "run")]
        dry_run: bool,
        /// Run the persisted plan immediately. Inspect with --dry-run beforehand when needed.
        #[arg(long)]
        run: bool,
        /// Include full per-photo dependencies, issues, and deliverables.
        #[arg(long)]
        details: bool,
    },
    /// List batches with their overall status and photo counts.
    List {
        #[command(flatten)]
        paging: Paging,
    },
    /// Show saved batch status and incomplete photos.
    Show {
        batch: Uuid,
        #[arg(long)]
        details: bool,
    },
    /// Page through the photo results of a batch.
    Photos {
        batch: Uuid,
        #[command(flatten)]
        paging: Paging,
    },
    /// Run a saved plan.
    Run {
        batch: Uuid,
        #[arg(long)]
        details: bool,
    },
    /// Resume a batch or retry one photo using the saved inputs.
    Resume {
        batch: Uuid,
        /// Full photo UUID or short ID.
        #[arg(long)]
        photo: Option<String>,
        #[arg(long)]
        details: bool,
    },
    /// Ask a worker to stop between photos or deliverables.
    Cancel { batch: Uuid },
}

#[derive(Subcommand)]
enum ExportPresetsCommand {
    /// Validate a JSON definition without saving it.
    Validate { input: PathBuf },
    /// Save a validated preset under its JSON ID.
    Import { input: PathBuf },
    /// List stored export presets.
    List,
    /// Show one stored export preset.
    Show { preset: Uuid },
    /// Write a preset definition to a new JSON file.
    Save { preset: Uuid, output: PathBuf },
}

#[derive(Subcommand)]
enum WatermarksCommand {
    /// Import a PNG or an SVG with outlined lettering, then return its content hash.
    Import { input: PathBuf },
}

#[derive(Subcommand)]
enum JobsCommand {
    /// List persisted jobs from most recent to oldest.
    List {
        #[command(flatten)]
        paging: Paging,
    },
    /// Read job state, plan and any artifact metadata or failure.
    Show { job: Uuid },
    /// Check that the published artifact still matches its recorded checksum.
    Verify { job: Uuid },
    /// Prevent a running job from publishing its artifact.
    Cancel { job: Uuid },
    /// Continue an interrupted publication or start another attempt at the same pinned revisions.
    Retry { job: Uuid },
}

#[derive(Serialize, JsonSchema)]
struct Capabilities {
    protocol: u32,
    commands: Vec<String>,
    supported: Vec<&'static str>,
    unsupported: Vec<&'static str>,
    optional_features: Vec<&'static str>,
    optional_vision: VisionCapabilities,
}

fn capabilities() -> Capabilities {
    let commands = Cli::command()
        .get_subcommands()
        .map(|command| command.get_name().to_owned())
        .collect();
    Capabilities {
        protocol: PROTOCOL,
        commands,
        optional_features: vec![
            "semantic_segmentation",
            "subject_detection",
            "face_landmarks",
            "pose_landmarks",
            "sam2",
        ],
        optional_vision: VisionCapabilities::discover(),
        supported: vec![
            "skill_install",
            "jpeg_import",
            "png_import",
            "tiff_import",
            "heic_import",
            "raw_import",
            "raw_development",
            "jpeg_export",
            "png_export",
            "tiff_export",
            "output_profiles",
            "metadata_policies",
            "geometry",
            "lens_profile",
            "references",
            "color_sampling",
            "reference_matching",
            "presets",
            "semantic_preset_sync",
            "style_groups",
            "style_strength_comparison",
            "persistent_soft_masks",
            "localized_adjustments",
            "mask_protection",
            "mask_inspection",
            "mask_algebra",
            "native_mask_boundary_refinement",
            "cropped_mask_patches",
            "source_color_selections",
            "operation_comparison",
            "clipping_visualization",
            "icc",
            "exposure",
            "photographic_adjustments",
            "curves",
            "color_grading",
            "crop",
            "roi",
            "comparison",
            "contact_sheet",
            "batch_visual_review",
            "correction_trials",
            "incremental_review_verification",
            "history",
            "jobs",
            "export_verification",
            "export_presets",
            "collection_selection",
            "batch_recipes",
            "export_resize",
            "jpeg_subsampling",
            "watermark_presets",
            "portable_project_directories",
            "operation_migration",
            "current_revision_packages",
            "mapped_reshape_recipes",
            "healing",
            "classical_inpainting",
            "cloning",
            "skin_retouching",
            "spatial_skin_harmonization",
            "frequency_separation",
            "dodge_and_burn",
            "liquify",
            "constrained_liquify",
            "contour_proposals",
            "retouch_evidence",
            "blemish_review",
            "flyaway_review",
            "strand_repair",
            "semantic_upper_arm_reshape",
            "semantic_face_reshape",
            "semantic_waist_reshape",
            "semantic_leg_reshape",
            "semantic_retouch_presets",
            "external_patch_integration",
            "external_patch_registration",
            "project_storage_management",
        ],
        unsupported: vec!["generative_editing", "project_archive", "gui"],
    }
}

#[derive(Serialize, JsonSchema)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
enum Response {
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

fn schema(name: SchemaName, variant: Option<&str>) -> Result<Response> {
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
        SchemaName::QualityInspection => schema_for!(QualityInspection),
    })?;
    Ok(Response::Schema(match variant {
        Some(variant) => discovery::scope_schema(schema, variant)?,
        None => schema,
    }))
}

fn read_json<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Result<T> {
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

fn single(target: Target, roi: Option<PixelRegion>, max_edge: Option<u32>) -> RenderInput {
    RenderInput::Single {
        photo: target.photo,
        selection: target.revision,
        roi,
        max_edge,
    }
}

fn edit(
    project: &mut Project,
    photo: String,
    edit: Edit,
    guard: Guard,
    request: Option<&str>,
) -> Result<Response> {
    Ok(Response::Revision(project.edit(
        &photo,
        edit,
        guard.expect_revision,
        request,
    )?))
}

fn run(cli: Cli) -> Result<Response> {
    let request = cli.request_id.as_deref();
    let path = || {
        cli.project
            .as_deref()
            .ok_or_else(|| Error::new(ErrorCode::InvalidArgument, "provide --project PATH.orp"))
    };
    let open = || Project::open(path()?);
    let render = |input, output: Output| {
        Ok(Response::Job(
            open()?.render(output.request(input)?, request)?,
        ))
    };
    match cli.command {
        Command::Doctor => Ok(Response::Diagnostics(doctor())),
        Command::Capabilities {
            feature: None,
            category: Some(category),
            ..
        } => Ok(Response::CapabilityCategory(category.describe())),
        Command::Capabilities {
            feature: None,
            details: true,
            ..
        } => Ok(Response::Capabilities(capabilities())),
        Command::Capabilities { feature: None, .. } => {
            Ok(Response::CapabilityIndex(discovery::CapabilityIndex::new()))
        }
        Command::Capabilities {
            feature: Some(feature),
            ..
        } => {
            let capabilities = capabilities();
            if capabilities.supported.contains(&feature.as_str()) {
                Ok(Response::Supported(feature))
            } else if capabilities.optional_features.contains(&feature.as_str())
                && capabilities.optional_vision.compatible_platform
            {
                Ok(Response::VisionModels(capabilities.optional_vision))
            } else {
                Err(Error::new(
                    ErrorCode::Unsupported,
                    format!("capability {feature} is unavailable"),
                ))
            }
        }
        Command::Schema { name, variant } => schema(name, variant.as_deref()),
        Command::Skill {
            command: skill::SkillCommand::Install { agent, force },
        } => Ok(Response::SavedPath(skill::install(agent, force)?)),
        Command::Retouch { command } => match command {
            RetouchCommand::Hair { command } => match command {
                HairCommand::Detect { target, parameters } => {
                    Ok(Response::Flyaways(open()?.detect_flyaways(
                        &target.photo,
                        &target.revision,
                        read_json(&parameters)?,
                        request,
                    )?))
                }
                HairCommand::Candidates { set } => Ok(Response::Flyaways(open()?.flyaways(set)?)),
                HairCommand::Overlay { set, roi, output } => {
                    render(RenderInput::FlyawayEvidence { set, roi: roi.roi }, output)
                }
                HairCommand::Review { set, decisions } => Ok(Response::Flyaways(
                    open()?.review_flyaways(set, read_json(&decisions)?, request)?,
                )),
                HairCommand::Repair {
                    set,
                    candidates,
                    expect_revision,
                } => Ok(Response::Revision(open()?.repair_flyaways(
                    set,
                    read_json(&candidates)?,
                    expect_revision,
                    request,
                )?)),
            },
            RetouchCommand::Report { target, operation } => Ok(Response::RetouchReport(
                open()?.retouch_report(&target.photo, &target.revision, operation)?,
            )),
            RetouchCommand::Inspect {
                target,
                operation,
                view,
                roi,
                output,
            } => render(
                RenderInput::RetouchEvidence {
                    photo: target.photo,
                    selection: target.revision,
                    operation,
                    view: view.into(),
                    roi: roi.roi,
                },
                output,
            ),
            RetouchCommand::ProposeContour { target, parameters } => {
                Ok(Response::ContourProposals(open()?.propose_contour(
                    &target.photo,
                    &target.revision,
                    read_json(&parameters)?,
                )?))
            }
            RetouchCommand::Reshape {
                photo,
                parameters,
                guard,
            } => Ok(Response::Revision(open()?.reshape_contour(
                &photo,
                read_json(&parameters)?,
                guard.expect_revision,
                request,
            )?)),
            RetouchCommand::UpperArm {
                photo,
                parameters,
                guard,
            } => Ok(Response::Revision(open()?.reshape_upper_arm(
                &photo,
                read_json(&parameters)?,
                guard.expect_revision,
                request,
            )?)),
            RetouchCommand::RepairExposure {
                photo,
                parameters,
                guard,
            } => Ok(Response::Revision(open()?.repair_reshape_exposure(
                &photo,
                read_json(&parameters)?,
                guard.expect_revision,
                request,
            )?)),
            RetouchCommand::Detect { target, parameters } => {
                Ok(Response::Blemishes(open()?.detect_blemishes(
                    &target.photo,
                    &target.revision,
                    read_json(&parameters)?,
                    request,
                )?))
            }
            RetouchCommand::CandidateOverlay { set, roi, output } => {
                render(RenderInput::BlemishEvidence { set, roi: roi.roi }, output)
            }
            RetouchCommand::Candidates { set } => Ok(Response::Blemishes(open()?.blemishes(set)?)),
            RetouchCommand::Review { set, decisions } => Ok(Response::Blemishes(
                open()?.review_blemishes(set, read_json(&decisions)?, request)?,
            )),
            RetouchCommand::Repair {
                set,
                candidates,
                expect_revision,
            } => Ok(Response::Revision(open()?.repair_blemishes(
                set,
                read_json(&candidates)?,
                expect_revision,
                request,
            )?)),
        },
        Command::Masks { command } => match command {
            MasksCommand::Resolve { photo, definition } => Ok(Response::Mask(
                open()?.resolve_mask(&photo, read_json(&definition)?, request)?,
            )),
            MasksCommand::List { photo } => Ok(Response::Masks(open()?.masks(&photo)?)),
            MasksCommand::Show { id, revision } => {
                Ok(Response::Mask(open()?.inspect_mask(id, &revision)?))
            }
            MasksCommand::Boundary { id, area } => {
                Ok(Response::MaskBoundary(open()?.mask_boundary(id, area.roi)?))
            }
            MasksCommand::Export { id, output, area } => Ok(Response::MaskExport(
                open()?.export_mask(id, &output, area.roi)?,
            )),
            MasksCommand::Overlay {
                id,
                area,
                transparent,
                boundary,
                output,
            } => render(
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
            } => render(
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
            } => render(
                RenderInput::MaskContact {
                    masks,
                    columns,
                    cell,
                },
                output,
            ),
        },
        Command::Vision { command } => match command {
            VisionCommand::Models => Ok(Response::VisionModels(VisionCapabilities::discover())),
            VisionCommand::Install { config } => Ok(Response::VisionInstallation(
                open()?.vision_install(read_json(&config)?, request)?,
            )),
            VisionCommand::Installations => Ok(Response::VisionInstallations(
                open()?.vision_installations()?,
            )),
            VisionCommand::Check { installation } => Ok(Response::VisionInstallation(
                open()?.vision_check(installation)?,
            )),
            VisionCommand::Analyze { photo, input } => Ok(Response::VisionAnalysis(
                open()?.vision_analyze(&photo, read_json(&input)?, request)?,
            )),
            VisionCommand::List { photo } => {
                Ok(Response::VisionAnalyses(open()?.vision_analyses(&photo)?))
            }
            VisionCommand::Show { analysis } => {
                Ok(Response::VisionAnalysis(open()?.vision_analysis(analysis)?))
            }
            VisionCommand::Cancel { id } => {
                open()?.vision_cancel(id)?;
                Ok(Response::VisionCanceled(id))
            }
            VisionCommand::Overlay {
                analysis,
                area,
                max_edge,
                semantic,
                output,
            } => render(
                RenderInput::SubjectEvidence {
                    analysis,
                    roi: area.roi,
                    max_edge,
                    semantic,
                },
                output,
            ),
        },
        Command::Subjects { command } => match command {
            SubjectsCommand::Show { photo, subject } => {
                Ok(Response::Subject(open()?.inspect_subject(&photo, subject)?))
            }
            SubjectsCommand::BindRole { photo, input } => Ok(Response::Subject(
                open()?.bind_subject_role(&photo, read_json(&input)?, request)?,
            )),
            SubjectsCommand::BindRegion { photo, input } => Ok(Response::Subject(
                open()?.bind_subject_region(&photo, read_json(&input)?, request)?,
            )),
            SubjectsCommand::CorrectLaterality { photo, input } => Ok(Response::Subject(
                open()?.correct_subject(&photo, read_json(&input)?, request)?,
            )),
        },
        Command::Project { command } => match command {
            ProjectCommand::Create => Ok(Response::Project(Project::create(path()?, request)?)),
            ProjectCommand::Info => Ok(Response::Project(open()?.info()?)),
            ProjectCommand::MigrateOperations {
                accept_rendering_changes,
            } => {
                let report = Project::migrate_operations(path()?, accept_rendering_changes)?;
                Ok(Response::OperationMigration(report))
            }
            ProjectCommand::Validate => Ok(Response::Validation(open()?.validate()?)),
            ProjectCommand::Size { details } => Ok(Response::ProjectStorage(
                Project::storage_size(path()?, details)?,
            )),
            ProjectCommand::Clean {
                dry_run: _,
                apply,
                categories,
                preserve_categories,
                preserve,
                details,
            } => {
                let options = CleanupOptions {
                    categories: categories.into_iter().collect(),
                    preserve_categories: preserve_categories.into_iter().collect(),
                    preserve: preserve.into_iter().collect(),
                    details,
                };
                match apply {
                    Some(token) => Ok(Response::CleanupResult(Project::clean_storage(
                        path()?,
                        &options,
                        &token,
                    )?)),
                    None => Ok(Response::CleanupPlan(Project::plan_cleanup(
                        path()?,
                        &options,
                    )?)),
                }
            }
            ProjectCommand::Package {
                destination,
                current_revision_only,
            } => {
                let scope = if current_revision_only {
                    PackageScope::CurrentRevisionOnly
                } else {
                    PackageScope::FullHistory
                };
                Ok(Response::PackageManifest(
                    open()?.package_with_scope(&destination, scope)?,
                ))
            }
            ProjectCommand::ValidatePackage { package } => Ok(Response::PackageManifest(
                Project::validate_package(&package)?,
            )),
            ProjectCommand::Restore { package } => Ok(Response::Project(Project::restore_package(
                &package,
                path()?,
            )?)),
        },
        Command::Import { paths, reference } => Ok(Response::Imported(open()?.import(
            &paths,
            if reference {
                ImportMode::Reference
            } else {
                ImportMode::Copy
            },
            request,
        )?)),
        Command::Photos { command } => match command {
            PhotosCommand::Select { input, paging } => Ok(Response::CollectionPhotos(
                open()?.select_collection(&read_json(&input)?, paging.offset, paging.limit)?,
            )),
            PhotosCommand::Catalog { photo, input } => Ok(Response::CollectionPhoto(
                open()?.set_collection_metadata(&photo, read_json(&input)?, request)?,
            )),
            PhotosCommand::List {
                min_rating,
                flag,
                sort,
                descending,
                fields,
                paging,
            } => {
                let page = open()?.photos(&PhotoQuery {
                    min_rating,
                    flag: flag.map(Into::into),
                    sort: sort.into(),
                    descending,
                    limit: paging.limit,
                    offset: paging.offset,
                })?;
                if fields.is_empty() {
                    return Ok(Response::Photos(page));
                }
                let fields: Vec<_> = fields
                    .iter()
                    .map(|field| {
                        field
                            .to_possible_value()
                            .expect("field is visible")
                            .get_name()
                            .to_owned()
                    })
                    .collect();
                let items = page
                    .items
                    .into_iter()
                    .map(|photo| -> Result<_> {
                        let value = serde_json::to_value(photo)?;
                        Ok(fields
                            .iter()
                            .map(|key| (key.clone(), value[key].clone()))
                            .collect())
                    })
                    .collect::<Result<_>>()?;
                Ok(Response::ProjectedPhotos(Page {
                    items,
                    total: page.total,
                    limit: page.limit,
                    offset: page.offset,
                }))
            }
            PhotosCommand::Show { photo } => Ok(Response::Photo(open()?.photo(&photo)?)),
            PhotosCommand::Tag {
                photo,
                rating,
                flag,
            } => Ok(Response::Photo(open()?.tag(
                &photo,
                rating,
                flag.map(Into::into),
                request,
            )?)),
        },
        Command::Review { command } => {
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
                let mut project = open()?;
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
                        receipts::CorrectionAcceptance::new(
                            revision,
                            definition.operation,
                            verification,
                        ),
                    ));
                }
                return Ok(Response::Revision(revision));
            }
            let project = Project::open_for_review(path()?)?;
            match command {
                ReviewCommand::Batch {
                    photos,
                    mut targets,
                    revision,
                    filters,
                    issues,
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
                ReviewCommand::Accept { .. } => unreachable!("accept opens an editable project"),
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
        Command::Inspect { command } => match command {
            InspectCommand::Image {
                target,
                max_edge,
                output,
            } => render(single(target, None, Some(max_edge)), output),
            InspectCommand::Roi {
                target,
                x,
                y,
                width,
                height,
                output,
            } => render(
                single(
                    target,
                    Some(PixelRegion {
                        x,
                        y,
                        width,
                        height,
                    }),
                    None,
                ),
                output,
            ),
            InspectCommand::Compare {
                photo,
                before,
                after,
                max_edge,
                roi,
                output,
            } => render(
                RenderInput::Compare {
                    photo,
                    before,
                    after,
                    max_edge,
                    roi,
                },
                output,
            ),
            InspectCommand::Operation {
                target,
                operation,
                max_edge,
                roi,
                output,
            } => render(
                RenderInput::OperationComparison {
                    photo: target.photo,
                    selection: target.revision,
                    operation,
                    max_edge,
                    roi,
                },
                output,
            ),
            InspectCommand::Quality {
                target,
                roi,
                before,
                operation,
                profile,
            } => Ok(Response::QualityInspection(open()?.inspect_quality(
                &target.photo,
                &target.revision,
                before.as_ref(),
                operation,
                roi,
                select_profile(profile, None)?,
            )?)),
            InspectCommand::Clipping {
                target,
                max_edge,
                output,
            } => render(
                RenderInput::Clipping {
                    photo: target.photo,
                    selection: target.revision,
                    max_edge,
                },
                output,
            ),
            InspectCommand::Contact {
                photos,
                sort,
                descending,
                revision,
                columns,
                cell,
                output,
            } => render(
                RenderInput::Contact {
                    photos,
                    sort: sort.map(Into::into),
                    descending,
                    selection: revision,
                    columns,
                    cell,
                },
                output,
            ),
        },
        Command::Coords {
            command:
                CoordsCommand::Map {
                    job,
                    mapping,
                    panel,
                    direction,
                    x,
                    y,
                },
        } => {
            let mapping: Mapping = if let Some(mapping) = mapping {
                read_json(&mapping)?
            } else {
                open()?
                    .verified_artifact(job.expect("required unless mapping is given"))?
                    .mappings
                    .into_iter()
                    .nth(panel)
                    .ok_or_else(|| {
                        Error::new(
                            ErrorCode::InvalidArgument,
                            "artifact panel index is out of range",
                        )
                    })?
            };
            Ok(Response::Point(mapping.map(
                Point { x, y },
                matches!(direction, Direction::ToSource),
            )?))
        }
        Command::Profile { profile, icc } => {
            Ok(Response::Profile(select_profile(profile, icc)?.info()?))
        }
        Command::Styles { command } => match command {
            StylesCommand::Create {
                name,
                photo,
                operations,
                slots,
                guard,
            } => {
                let slots: Vec<StyleCaptureSlot> = if let Some(path) = slots {
                    read_json(&path)?
                } else {
                    operations
                        .into_iter()
                        .map(|operation| StyleCaptureSlot {
                            operation,
                            semantic: None,
                        })
                        .collect()
                };
                Ok(Response::Style(open()?.style_capture(
                    name,
                    &PresetTarget {
                        photo,
                        expect_revision: guard.expect_revision,
                    },
                    &slots,
                    request,
                )?))
            }
            StylesCommand::List => Ok(Response::Styles(open()?.style_list()?)),
            StylesCommand::Show {
                id,
                photo,
                revision,
            } => Ok(Response::Style(open()?.style_inspect(
                id,
                photo.as_deref().map(|photo| (photo, &revision)),
            )?)),
            StylesCommand::History { id } => Ok(Response::StyleHistory(open()?.style_history(id)?)),
            StylesCommand::Apply {
                id,
                photos,
                edition,
                input,
                reset_operation_overrides,
            } => {
                let input: SemanticPresetSync = if let Some(path) = input {
                    read_json(&path)?
                } else {
                    SemanticPresetSync {
                        targets: photos.targets()?,
                        sync: PresetSync {
                            reset_overrides: reset_operation_overrides,
                            ..Default::default()
                        },
                        missing: MissingRegionPolicy::Reject,
                        reshape_mappings: vec![],
                    }
                };
                Ok(Response::SemanticSync(
                    open()?.style_apply(id, edition, &input, request)?,
                ))
            }
            StylesCommand::Set {
                id,
                photos,
                strength,
                enabled,
                reset_strength,
                reset_enabled,
                change,
                expect_generation,
            } => {
                let change = match change {
                    Some(path) => read_json(&path)?,
                    None => StyleChange {
                        strength,
                        enabled,
                        reset_strength,
                        reset_enabled,
                    },
                };
                Ok(Response::StyleUpdate(open()?.style_set(
                    id,
                    &photos.targets()?,
                    &change,
                    expect_generation,
                    request,
                )?))
            }
            StylesCommand::Remove { id, photos } => Ok(Response::Revisions(open()?.style_remove(
                id,
                &photos.targets()?,
                request,
            )?)),
            StylesCommand::Compare {
                id,
                photos,
                targets,
                revision,
                strengths,
                cell,
                roi,
                output,
            } => {
                let targets = if let Some(path) = targets {
                    read_json(&path)?
                } else {
                    photos
                        .into_iter()
                        .map(|photo| StyleRenderTarget {
                            photo,
                            selection: revision.clone(),
                        })
                        .collect()
                };
                render(
                    RenderInput::StyleComparison {
                        style: id,
                        targets,
                        strengths,
                        roi: roi.roi,
                        cell,
                    },
                    output,
                )
            }
        },
        Command::Presets { command } => {
            if let PresetsCommand::Validate { file } = command {
                let preset: Preset = read_json(&file)?;
                preset.validate()?;
                return Ok(Response::Preset(preset));
            }
            let mut project = open()?;
            match command {
                PresetsCommand::Create {
                    name,
                    target,
                    operations,
                } => Ok(Response::Preset(project.preset_create(
                    name,
                    &target.photo,
                    &target.revision,
                    &operations,
                    request,
                )?)),
                PresetsCommand::List => Ok(Response::Presets(project.presets()?)),
                PresetsCommand::Show { id, edition } => {
                    Ok(Response::Preset(project.preset(id, edition)?))
                }
                PresetsCommand::Import {
                    file,
                    expect_edition,
                } => Ok(Response::Preset(project.preset_import(
                    read_json(&file)?,
                    expect_edition,
                    request,
                )?)),
                PresetsCommand::Export {
                    id,
                    edition,
                    output,
                } => Ok(Response::SavedPath(
                    project.preset_export(id, edition, &output)?,
                )),
                PresetsCommand::Synchronize { id, input, edition } => Ok(Response::SemanticSync(
                    project.preset_synchronize(id, edition, &read_json(&input)?, request)?,
                )),
                PresetsCommand::Remove {
                    id,
                    photo,
                    guard,
                    include_overrides,
                } => Ok(Response::Revision(project.preset_remove(
                    id,
                    &PresetTarget {
                        photo,
                        expect_revision: guard.expect_revision,
                    },
                    &PresetSync {
                        reset_overrides: include_overrides,
                        ..Default::default()
                    },
                    request,
                )?)),
                PresetsCommand::Apply {
                    id,
                    edition,
                    photos,
                    expect_revision,
                    targets,
                    sync,
                } => {
                    let targets = preset_targets(photos, targets, expect_revision)?;
                    let sync = sync
                        .as_deref()
                        .map(read_json)
                        .transpose()?
                        .unwrap_or_default();
                    Ok(Response::Revisions(
                        project.preset_apply(id, edition, &targets, &sync, request)?,
                    ))
                }
                PresetsCommand::Validate { .. } => unreachable!(),
            }
        }
        Command::References { command } => {
            let mut project = open()?;
            match command {
                ReferencesCommand::Import { path } => Ok(Response::Reference(
                    project.reference_import(&path, request)?,
                )),
                ReferencesCommand::List => Ok(Response::References(project.references()?)),
                ReferencesCommand::Show { id } => Ok(Response::Reference(project.reference(id)?)),
                ReferencesCommand::Remove { id } => {
                    Ok(Response::Reference(project.reference_remove(id, request)?))
                }
            }
        }
        Command::Samples { command } => {
            let mut project = open()?;
            match command {
                SamplesCommand::Measure { args } => {
                    let (input, region, space) = args.load()?;
                    Ok(Response::Statistics(
                        project.sample(&input, &region, space)?,
                    ))
                }
                SamplesCommand::Save { name, args } => {
                    let (input, region, space) = args.load()?;
                    Ok(Response::Sample(
                        project.sample_save(name, input, region, space, request)?,
                    ))
                }
                SamplesCommand::List => Ok(Response::Samples(project.samples()?)),
                SamplesCommand::Show { id } => Ok(Response::Sample(project.named_sample(id)?)),
                SamplesCommand::Match {
                    photo,
                    settings,
                    guard,
                } => Ok(Response::Revision(project.match_sample(
                    &photo,
                    read_json(&settings)?,
                    guard.expect_revision,
                    request,
                )?)),
            }
        }
        Command::Raw {
            command:
                RawCommand::Develop {
                    photo,
                    settings,
                    guard,
                },
        } => Ok(Response::Revision(open()?.develop_raw(
            &photo,
            read_json(&settings)?,
            guard.expect_revision,
            request,
        )?)),
        Command::External { command } => match command {
            ExternalCommand::Prepare { definition } => Ok(Response::ExternalPreparation(
                open()?.prepare_external(read_json(&definition)?, request)?,
            )),
            ExternalCommand::Import { definition } => Ok(Response::ExternalCandidate(
                open()?.import_external(read_json(&definition)?, request)?,
            )),
            ExternalCommand::Show { preparation } => Ok(Response::ExternalPreparation(
                open()?.external_preparation(preparation)?,
            )),
            ExternalCommand::List => Ok(Response::ExternalPreparations(
                open()?.external_preparations()?,
            )),
            ExternalCommand::Compare {
                preparation,
                candidates,
                view,
            } => Ok(Response::ExternalComparison(open()?.compare_external(
                preparation,
                &candidates,
                view.into(),
            )?)),
            ExternalCommand::Evidence {
                target,
                operation,
                view,
            } => Ok(Response::ExternalComparison(
                open()?.external_patch_evidence(
                    &target.photo,
                    &target.revision,
                    operation,
                    view.into(),
                )?,
            )),
            ExternalCommand::Decide {
                preparation,
                candidate,
                decision,
            } => Ok(Response::ExternalCandidate(open()?.decide_external(
                preparation,
                candidate,
                decision.into(),
                request,
            )?)),
            ExternalCommand::Align { definition } => Ok(Response::ExternalAlignment(
                open()?.align_external(read_json(&definition)?)?,
            )),
            ExternalCommand::Apply { definition } => Ok(Response::Revision(
                open()?.apply_external(read_json(&definition)?, request)?,
            )),
            ExternalCommand::Inspect { target, operation } => Ok(Response::PatchDependency(
                open()?.inspect_external_patch(&target.photo, &target.revision, operation)?,
            )),
        },
        Command::Op { command } => {
            let mut project = open()?;
            match command {
                OpCommand::List {
                    target,
                    operation,
                    details,
                } => {
                    let revision = project.revision(&target.photo, &target.revision)?;
                    if let Some(id) = operation {
                        let definition =
                            discovery::OperationDefinition::from_revision(revision, id)?;
                        Ok(Response::Operation(definition))
                    } else if details {
                        Ok(Response::Revision(revision))
                    } else {
                        Ok(Response::Operations(discovery::Operations::from_revision(
                            &revision,
                        )))
                    }
                }
                OpCommand::Apply { definition } => Ok(Response::Compound(
                    project.apply_compound(read_json(&definition)?, request)?,
                )),
                OpCommand::Add {
                    photo,
                    parameters,
                    options,
                } => edit(
                    &mut project,
                    photo,
                    Edit::Add {
                        adjustment: read_json(&parameters)?,
                        strength: options.strength,
                        index: options.index,
                    },
                    options.guard,
                    request,
                ),
                OpCommand::LensProfile {
                    photo,
                    database,
                    camera_make,
                    camera_model,
                    lens_model,
                    focal_mm,
                    replace,
                    strength,
                    index,
                    guard,
                } => {
                    let selection = LensSelection {
                        database,
                        camera_make,
                        camera_model,
                        lens_model,
                        focal_mm,
                        replace,
                    };
                    Ok(Response::Revision(project.correct_lens(
                        &photo,
                        selection,
                        strength,
                        index,
                        guard.expect_revision,
                        request,
                    )?))
                }
                OpCommand::Exposure { photo, ev, options } => edit(
                    &mut project,
                    photo,
                    Edit::Add {
                        adjustment: Adjustment::Exposure { ev },
                        strength: options.strength,
                        index: options.index,
                    },
                    options.guard,
                    request,
                ),
                OpCommand::Crop {
                    photo,
                    rect,
                    options,
                } => edit(
                    &mut project,
                    photo,
                    Edit::Add {
                        adjustment: Adjustment::Crop { rect: rect.into() },
                        strength: options.strength,
                        index: options.index,
                    },
                    options.guard,
                    request,
                ),
                OpCommand::Update {
                    photo,
                    operation,
                    parameters,
                    ev,
                    rect,
                    strength,
                    enabled,
                    guard,
                } => {
                    let adjustment = parameters
                        .as_deref()
                        .map(read_json)
                        .transpose()?
                        .or_else(|| ev.map(|ev| Adjustment::Exposure { ev }))
                        .or_else(|| rect.map(|rect| Adjustment::Crop { rect }));
                    edit(
                        &mut project,
                        photo,
                        Edit::Update {
                            id: operation,
                            adjustment,
                            strength,
                            enabled,
                        },
                        guard,
                        request,
                    )
                }
                OpCommand::Move {
                    photo,
                    operation,
                    index,
                    guard,
                } => edit(
                    &mut project,
                    photo,
                    Edit::Move {
                        id: operation,
                        index,
                    },
                    guard,
                    request,
                ),
                OpCommand::Remove {
                    photo,
                    operation,
                    guard,
                } => edit(
                    &mut project,
                    photo,
                    Edit::Remove { id: operation },
                    guard,
                    request,
                ),
            }
        }
        Command::History { command } => {
            let mut project = open()?;
            match command {
                HistoryCommand::List { photo, paging } => Ok(Response::History(project.history(
                    &photo,
                    paging.offset,
                    paging.limit,
                )?)),
                HistoryCommand::Show { target } => Ok(Response::Revision(
                    project.revision(&target.photo, &target.revision)?,
                )),
                HistoryCommand::Undo { photo, guard } => Ok(Response::Revision(project.navigate(
                    &photo,
                    Navigation::Undo,
                    guard.expect_revision,
                    request,
                )?)),
                HistoryCommand::Redo { photo, guard } => Ok(Response::Revision(project.navigate(
                    &photo,
                    Navigation::Redo,
                    guard.expect_revision,
                    request,
                )?)),
            }
        }
        Command::Render { target, output } => render(single(target, None, None), output),
        Command::Export {
            target,
            output,
            settings,
            preset,
        } => {
            let mut project = open()?;
            let mut render = output.request(single(target, None, None))?;
            if let Some(settings) = settings {
                render.options = read_json(&settings)?;
            }
            if let Some(id) = preset {
                let preset = project.export_preset(id)?;
                if render.format != preset.format {
                    return Err(Error::new(
                        ErrorCode::InvalidArgument,
                        "output extension differs from the saved export format",
                    ));
                }
                render.quality = preset.quality;
                render.options = preset.options;
            }
            Ok(Response::Job(project.render(render, request)?))
        }
        Command::ExportPresets { command } => match command {
            ExportPresetsCommand::Validate { input } => {
                let preset: ExportPreset = read_json(&input)?;
                preset.validate()?;
                Ok(Response::ExportPreset(preset))
            }
            ExportPresetsCommand::Import { input } => Ok(Response::ExportPreset(
                open()?.import_export_preset(read_json(&input)?, request)?,
            )),
            ExportPresetsCommand::List => Ok(Response::ExportPresets(open()?.export_presets()?)),
            ExportPresetsCommand::Show { preset } => {
                Ok(Response::ExportPreset(open()?.export_preset(preset)?))
            }
            ExportPresetsCommand::Save { preset, output } => Ok(Response::SavedPath(
                open()?.save_export_preset(preset, &output)?,
            )),
        },
        Command::Watermarks { command } => match command {
            WatermarksCommand::Import { input } => {
                Ok(Response::WatermarkAsset(open()?.import_watermark(&input)?))
            }
        },
        Command::Batch { command } => match command {
            BatchCommand::Plan {
                input,
                dry_run,
                run,
                details,
            } => {
                let mut project = open()?;
                let batch = project.plan_batch(&read_json(&input)?, dry_run, request)?;
                let batch = if run {
                    project.run_batch(batch.id, None, false).map_err(|mut error| {
                        let context = error.context.get_or_insert_with(Box::default);
                        context.batch_id = Some(batch.id);
                        context.recovery.get_or_insert_with(|| {
                            "Inspect the saved batch and use batch resume after resolving the error.".into()
                        });
                        error
                    })?
                } else {
                    batch
                };
                Ok(receipts::batch(batch, details || dry_run))
            }
            BatchCommand::List { paging } => Ok(Response::Batches(
                open()?.batches(paging.offset, paging.limit)?,
            )),
            BatchCommand::Show { batch, details } => {
                Ok(receipts::batch(open()?.batch(batch)?, details))
            }
            BatchCommand::Photos { batch, paging } => Ok(Response::BatchPhotos(
                open()?.batch_photos(batch, paging.offset, paging.limit)?,
            )),
            BatchCommand::Run { batch, details } => Ok(receipts::batch(
                open()?.run_batch(batch, None, false)?,
                details,
            )),
            BatchCommand::Resume {
                batch,
                photo,
                details,
            } => {
                let mut project = open()?;
                let photo = photo
                    .map(|id| project.photo(&id).map(|photo| photo.id))
                    .transpose()?;
                Ok(receipts::batch(
                    project.run_batch(batch, photo, true)?,
                    details,
                ))
            }
            BatchCommand::Cancel { batch } => Ok(Response::Batch(open()?.cancel_batch(batch)?)),
        },
        Command::Jobs { command } => match command {
            JobsCommand::List { paging } => {
                Ok(Response::Jobs(open()?.jobs(paging.offset, paging.limit)?))
            }
            JobsCommand::Show { job } => Ok(Response::Job(open()?.job(job)?)),
            JobsCommand::Verify { job } => Ok(Response::Artifact(open()?.verified_artifact(job)?)),
            JobsCommand::Cancel { job } => Ok(Response::Job(open()?.cancel_job(job, request)?)),
            JobsCommand::Retry { job } => Ok(Response::Job(open()?.retry_job(job, request)?)),
        },
    }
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

fn main() -> ExitCode {
    let json = std::env::args_os()
        .skip(1)
        .take_while(|arg| arg != "--")
        .any(|arg| arg == "--json");
    let result = match Cli::try_parse() {
        Ok(cli) => run(cli),
        Err(error) if error.kind() == clap::error::ErrorKind::DisplayHelp => {
            Ok(Response::Help(error.to_string()))
        }
        Err(error) if error.kind() == clap::error::ErrorKind::DisplayVersion => {
            Ok(Response::Version(error.to_string()))
        }
        Err(error) => Err(Error::new(
            ErrorCode::InvalidArgument,
            error.to_string().trim().to_owned(),
        )),
    };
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
