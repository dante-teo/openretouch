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
    /// Idempotency key for creation, import, tagging, editing, navigation and render jobs.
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
    Capabilities { feature: Option<String> },
    /// Print the JSON Schema for CLI responses or an engine data contract.
    Schema {
        #[arg(value_enum, default_value_t = SchemaName::Response)]
        name: SchemaName,
    },
    /// Create, open, or check a project.
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },
    /// Import photos or recursively scan directories for JPEG, PNG and TIFF.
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
    /// Map between an artifact panel and the original, orientation-corrected photo.
    Coords {
        #[command(subcommand)]
        command: CoordsCommand,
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
    /// Export one photo at full resolution as JPEG or 16-bit PNG.
    Export {
        #[command(flatten)]
        target: Target,
        #[command(flatten)]
        output: Output,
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
    Graph,
    Coordinates,
    Artifact,
    RenderRequest,
    PhotoQuery,
}

#[derive(Subcommand)]
enum ProjectCommand {
    /// Create a new project. Its parent directory must exist.
    Create,
    /// Open a project and report its database version and photo count.
    Open,
    /// Open a project and report its database version and photo count.
    Info,
    /// Check SQLite, revision graphs and the hash of every imported original.
    Validate,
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
}
impl From<SortArg> for Sort {
    fn from(value: SortArg) -> Self {
        match value {
            SortArg::Imported => Self::Imported,
            SortArg::Name => Self::Name,
            SortArg::Rating => Self::Rating,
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

#[derive(Args)]
struct Output {
    /// New path ending in .png, .jpg or .jpeg; parent directory must exist.
    #[arg(short, long, value_name = "FILE")]
    output: PathBuf,
    /// JPEG encoding quality (1–100); PNG is lossless.
    #[arg(long, default_value_t = 90, value_parser = clap::value_parser!(u8).range(1..=100))]
    quality: u8,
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
            _ => {
                return Err(Error::new(
                    ErrorCode::Unsupported,
                    "output file extension must be .png, .jpg or .jpeg",
                ));
            }
        };
        Ok(RenderRequest {
            input,
            path: self.output,
            format,
            quality: self.quality,
        })
    }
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
        #[command(flatten)]
        output: Output,
    },
    /// Render 1–200 photos in the supplied order with their short IDs.
    Contact {
        #[arg(required = true, value_delimiter = ',')]
        photos: Vec<String>,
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
    /// Map one subpixel point using a succeeded job's stored artifact metadata.
    Map {
        job: Uuid,
        /// Zero-based mapping index (left-to-right for comparison, input order for contact sheets).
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
enum OpCommand {
    /// Show stable operation IDs and absolute parameters in a revision.
    List {
        #[command(flatten)]
        target: Target,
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
enum JobsCommand {
    /// List persisted jobs from most recent to oldest.
    List {
        #[command(flatten)]
        paging: Paging,
    },
    /// Read job state, plan and any artifact metadata or failure.
    Show { job: Uuid },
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
}

fn capabilities() -> Capabilities {
    let commands = Cli::command()
        .get_subcommands()
        .map(|command| command.get_name().to_owned())
        .collect();
    Capabilities {
        protocol: PROTOCOL,
        commands,
        supported: vec![
            "jpeg_import",
            "png_import",
            "tiff_import",
            "jpeg_export",
            "png_export",
            "icc",
            "exposure",
            "crop",
            "roi",
            "comparison",
            "contact_sheet",
            "history",
            "jobs",
        ],
        unsupported: vec![
            "raw_import",
            "heic_import",
            "semantic_segmentation",
            "face_landmarks",
            "pose_landmarks",
            "sam2",
            "healing",
            "cloning",
            "skin_retouching",
            "liquify",
            "generative_editing",
            "watermark_presets",
            "batch_recipes",
            "project_archive",
            "gui",
        ],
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
    Supported(String),
    Schema(Value),
    Project(ProjectInfo),
    Validation(Validation),
    Imported(Vec<Photo>),
    Photo(Photo),
    Photos(Page<Photo>),
    ProjectedPhotos(Page<BTreeMap<String, Value>>),
    Revision(Revision),
    History(Page<Revision>),
    Job(Job),
    Jobs(Page<Job>),
    Point(Point),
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

fn schema(name: SchemaName) -> Result<Response> {
    Ok(Response::Schema(serde_json::to_value(match name {
        SchemaName::Response => schema_for!(Envelope),
        SchemaName::Operation => schema_for!(Operation),
        SchemaName::Graph => schema_for!(Graph),
        SchemaName::Coordinates => schema_for!(Mapping),
        SchemaName::Artifact => schema_for!(Artifact),
        SchemaName::RenderRequest => schema_for!(RenderRequest),
        SchemaName::PhotoQuery => schema_for!(PhotoQuery),
    })?))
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
        Command::Capabilities { feature: None } => Ok(Response::Capabilities(capabilities())),
        Command::Capabilities {
            feature: Some(feature),
        } => {
            if capabilities().supported.contains(&feature.as_str()) {
                Ok(Response::Supported(feature))
            } else {
                Err(Error::new(
                    ErrorCode::Unsupported,
                    format!("capability {feature} is unavailable"),
                ))
            }
        }
        Command::Schema { name } => schema(name),
        Command::Project { command } => match command {
            ProjectCommand::Create => Ok(Response::Project(Project::create(path()?, request)?)),
            ProjectCommand::Open | ProjectCommand::Info => Ok(Response::Project(open()?.info()?)),
            ProjectCommand::Validate => Ok(Response::Validation(open()?.validate()?)),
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
                output,
            } => render(
                RenderInput::Compare {
                    photo,
                    before,
                    after,
                    max_edge,
                },
                output,
            ),
            InspectCommand::Contact {
                photos,
                revision,
                columns,
                cell,
                output,
            } => render(
                RenderInput::Contact {
                    photos,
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
                    panel,
                    direction,
                    x,
                    y,
                },
        } => {
            let job = open()?.job(job)?;
            if !matches!(job.status, JobStatus::Succeeded) {
                return Err(Error::new(
                    ErrorCode::JobConflict,
                    "coordinate mapping requires a succeeded job",
                ));
            }
            let artifact = job
                .artifact
                .ok_or_else(|| Error::new(ErrorCode::NotFound, "job has no artifact"))?;
            let mapping = artifact.mappings.get(panel).ok_or_else(|| {
                Error::new(
                    ErrorCode::InvalidArgument,
                    "artifact panel index is out of range",
                )
            })?;
            Ok(Response::Point(mapping.map(
                Point { x, y },
                matches!(direction, Direction::ToSource),
            )?))
        }
        Command::Op { command } => {
            let mut project = open()?;
            match command {
                OpCommand::List { target } => Ok(Response::Revision(
                    project.revision(&target.photo, &target.revision)?,
                )),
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
                    ev,
                    rect,
                    strength,
                    enabled,
                    guard,
                } => {
                    let adjustment = ev
                        .map(|ev| Adjustment::Exposure { ev })
                        .or_else(|| rect.map(|rect| Adjustment::Crop { rect }));
                    if adjustment.is_none() && strength.is_none() && enabled.is_none() {
                        return Err(Error::new(
                            ErrorCode::InvalidArgument,
                            "provide at least one parameter to update",
                        ));
                    }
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
        Command::Render { target, output } | Command::Export { target, output } => {
            render(single(target, None, None), output)
        }
        Command::Jobs { command } => match command {
            JobsCommand::List { paging } => {
                Ok(Response::Jobs(open()?.jobs(paging.offset, paging.limit)?))
            }
            JobsCommand::Show { job } => Ok(Response::Job(open()?.job(job)?)),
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
            "Commands: {}\nSupported: {}\nUnavailable: {}",
            data.commands.join(", "),
            data.supported.join(", "),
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
