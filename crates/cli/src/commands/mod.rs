mod catalog;
mod delivery;
mod editing;
mod retouch;
mod review;

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use clap::{Args, Parser, Subcommand};
use openretouch_engine::{
    Error, ErrorCode, ExportProgress, PixelRegion, Project, Rect, RenderInput, Result, doctor,
};
use uuid::Uuid;

use self::{
    catalog::{PhotosCommand, ProjectCommand},
    delivery::{
        BatchCommand, CoordsCommand, ExportPresetsCommand, InspectCommand, JobsCommand, Output,
        ProfileArg, Target, UpscaleArgs, WatermarksCommand,
    },
    editing::{
        HistoryCommand, OpCommand, PresetsCommand, RawCommand, ReferencesCommand, SamplesCommand,
        StylesCommand,
    },
    retouch::{ExternalCommand, MasksCommand, RetouchCommand, SubjectsCommand, VisionCommand},
    review::ReviewCommand,
};
use crate::{
    discovery,
    protocol::{self, Response, SchemaName},
    skill,
};

#[derive(Parser)]
#[command(
    version,
    about = "Persistent, non-destructive photo editing from the command line",
    propagate_version = true
)]
pub(crate) struct Cli {
    #[arg(help = "Emit one JSON response on stdout, including on errors")]
    #[arg(long, global = true)]
    json: bool,
    #[arg(help = "Live export updates on stderr. Auto uses interactive terminals without --json")]
    #[arg(long, global = true, value_enum, default_value_t = ProgressMode::Auto)]
    progress: ProgressMode,
    #[arg(help = "Path to a .json project file")]
    #[arg(long, global = true, value_name = "FILE")]
    project: Option<PathBuf>,
    #[arg(help = "Idempotency key for project mutations and render jobs")]
    #[arg(long, global = true, value_name = "ID")]
    request_id: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Show the platform and linked runtime versions")]
    Doctor {
        #[arg(
            long,
            help = "Run a small Fast inference with the configured local worker, runtime and model"
        )]
        fast: bool,
    },
    #[command(about = "Discover supported features, or check a single named capability")]
    Capabilities {
        feature: Option<String>,
        #[arg(help = "Show one group of photographic workflows and their public inputs")]
        #[arg(long, value_enum, conflicts_with = "feature")]
        category: Option<discovery::Category>,
        #[arg(help = "Include the complete feature index and model details")]
        #[arg(long, conflicts_with_all = ["category", "feature"])]
        details: bool,
    },
    #[command(about = "Print the JSON Schema for CLI responses or an engine data contract")]
    Schema {
        #[arg(value_enum, default_value_t = SchemaName::Response)]
        name: SchemaName,
        #[arg(help = "Include one tagged variant and only the definitions it uses")]
        #[arg(long)]
        variant: Option<String>,
    },
    #[command(about = "Show or install the Photo Retoucher skill")]
    Skill {
        #[command(subcommand)]
        command: skill::SkillCommand,
    },
    #[command(about = "Create, open, or check a project")]
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },
    #[command(
        about = "Import photos or recursively scan directories for RAW, HEIC, JPEG, PNG and TIFF"
    )]
    Import {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        #[arg(help = "Embed a copy of each original in the project file")]
        #[arg(long)]
        copy: bool,
    },
    #[command(about = "List, describe or tag imported photos")]
    Photos {
        #[command(subcommand)]
        command: PhotosCommand,
    },
    #[command(about = "Create a preview, native ROI, before/after image or contact sheet")]
    Inspect {
        #[command(subcommand)]
        command: InspectCommand,
    },
    #[command(about = "Rank suspicious edited regions and inspect aligned photographic evidence")]
    Review {
        #[command(subcommand)]
        command: ReviewCommand,
    },
    #[command(
        about = "Map between an artifact panel and the original, orientation-corrected photo"
    )]
    Coords {
        #[command(subcommand)]
        command: CoordsCommand,
    },
    #[command(about = "Inspect a built-in output profile or compatible custom ICC file")]
    Profile {
        #[arg(value_enum, default_value = "srgb", conflicts_with = "icc")]
        profile: ProfileArg,
        #[arg(long)]
        icc: Option<PathBuf>,
    },
    #[command(about = "Create, exchange, and synchronize reusable adjustment presets")]
    Presets {
        #[command(subcommand)]
        command: PresetsCommand,
    },
    #[command(about = "Group photographic edits under a shared strength and compare alternatives")]
    Styles {
        #[command(subcommand)]
        command: StylesCommand,
    },
    #[command(about = "Import, inspect, and remove reference photographs")]
    References {
        #[command(subcommand)]
        command: ReferencesCommand,
    },
    #[command(about = "Measure or save image color statistics and apply reference-based matching")]
    Samples {
        #[command(subcommand)]
        command: SamplesCommand,
    },
    #[command(about = "Reprocess the original sensor file with absolute development settings")]
    Raw {
        #[command(subcommand)]
        command: RawCommand,
    },
    #[command(about = "Resolve, inspect, refine or export source-oriented soft masks")]
    Masks {
        #[command(subcommand)]
        command: MasksCommand,
    },
    #[command(about = "Configure and run explicit local CPU vision inference")]
    Vision {
        #[command(subcommand)]
        command: VisionCommand,
    },
    #[command(about = "Inspect subject proposals and bind user-confirmed roles, sides and regions")]
    Subjects {
        #[command(subcommand)]
        command: SubjectsCommand,
    },
    #[command(about = "Review and repair portrait details and inspect native-resolution evidence")]
    Retouch {
        #[command(subcommand)]
        command: RetouchCommand,
    },
    #[command(about = "Prepare inputs, import alternatives and apply editable external patches")]
    External {
        #[command(subcommand)]
        command: ExternalCommand,
    },
    #[command(about = "List or change the operations in a photo revision")]
    Op {
        #[command(subcommand)]
        command: OpCommand,
    },
    #[command(about = "Inspect saved revisions or move the current revision pointer")]
    History {
        #[command(subcommand)]
        command: HistoryCommand,
    },
    #[command(about = "Render one photo at its full native revision resolution")]
    Render {
        #[command(flatten)]
        target: Target,
        #[command(flatten)]
        output: Output,
    },
    #[command(about = "Export one photo as JPEG, PNG or TIFF")]
    Export {
        #[command(flatten)]
        target: Target,
        #[command(flatten)]
        output: Output,
        #[arg(help = "One-off JSON settings using the export-options schema")]
        #[arg(long, conflicts_with_all=["preset", "profile", "icc", "bits", "metadata", "metadata_fields", "metadata_tags", "gamut_compression"])]
        settings: Option<PathBuf>,
        #[arg(help = "Reuse a saved export preset. The output extension must match its format")]
        #[arg(long, conflicts_with_all=["quality", "profile", "icc", "bits", "metadata", "metadata_fields", "metadata_tags", "gamut_compression"])]
        preset: Option<Uuid>,
        #[command(flatten)]
        upscale: UpscaleArgs,
        #[command(flatten)]
        review: review::AfterExport,
    },
    #[command(about = "Plan, inspect and run persistent recipe and delivery batches")]
    Batch {
        #[command(subcommand)]
        command: BatchCommand,
    },
    #[command(about = "Import, inspect and save reusable delivery settings")]
    ExportPresets {
        #[command(subcommand)]
        command: ExportPresetsCommand,
    },
    #[command(about = "Persist a self-contained SVG or PNG for use in exports")]
    Watermarks {
        #[command(subcommand)]
        command: WatermarksCommand,
    },
    #[command(about = "List, inspect, cancel or retry persisted render jobs")]
    Jobs {
        #[command(subcommand)]
        command: JobsCommand,
    },
}

#[derive(Args, Clone, Copy)]
pub(super) struct NativeRoi {
    #[arg(help = "Source or input-stage pixel rectangle x,y,width,height")]
    #[arg(long, value_parser = parse_roi)]
    pub(super) roi: Option<PixelRegion>,
}

fn coordinates<T: std::str::FromStr>(value: &str) -> Option<[T; 4]> {
    let mut parts = value.split(',');
    let mut next = || parts.next()?.parse().ok();
    let values = [next()?, next()?, next()?, next()?];
    parts.next().is_none().then_some(values)
}

fn parse_roi(value: &str) -> std::result::Result<PixelRegion, &'static str> {
    let [x, y, width, height] =
        coordinates(value).ok_or("use x,y,width,height in integer pixels")?;
    Ok(PixelRegion {
        x,
        y,
        width,
        height,
    })
}

#[derive(Args)]
pub(super) struct Guard {
    #[arg(help = "Apply only if this UUID is still the current revision")]
    #[arg(long)]
    pub(super) expect_revision: Option<Uuid>,
}

fn parse_rect(value: &str) -> std::result::Result<Rect, &'static str> {
    let [x, y, width, height] = coordinates(value).ok_or("use four numbers: x,y,width,height")?;
    Ok(Rect {
        x,
        y,
        width,
        height,
    })
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum ProgressMode {
    Auto,
    Off,
    Human,
    Json,
}

fn json_progress(event: &ExportProgress) {
    if let Ok(line) = serde_json::to_string(event) {
        let _ = writeln!(std::io::stderr().lock(), "{line}");
    }
}

fn human_progress(event: &ExportProgress) {
    use openretouch_engine::ExportStage;
    let stage = match event.stage {
        ExportStage::Preparing => "Preparing",
        ExportStage::LoadingModel => "Loading model",
        ExportStage::Inference => "Inference",
        ExportStage::Compositing => "Compositing",
        ExportStage::Encoding => "Encoding",
        ExportStage::Publishing => "Publishing",
    };
    let seconds = event.elapsed_ms / 1000;
    let tiles = event
        .completed_tiles
        .zip(event.total_tiles)
        .map(|(n, t)| format!(" · {n}/{t} tiles"))
        .unwrap_or_default();
    let _ = writeln!(
        std::io::stderr().lock(),
        "Photo {}/{} · {:.8} · {stage}{} · {:02}:{:02}",
        event.photo_index,
        event.photo_count,
        event.photo_id.to_string(),
        tiles,
        seconds / 60,
        seconds % 60
    );
}

fn human_batch_photo(index: usize, count: usize, photo: &openretouch_engine::BatchPhoto) {
    let mut out = std::io::stderr().lock();
    let _ = writeln!(
        out,
        "Photo {index}/{count} · {} · {:?} · {}/{} outputs · {} ms",
        photo.short_id,
        photo.status,
        photo.completed_outputs(),
        photo.outputs.len(),
        photo.elapsed_ms.unwrap_or_default()
    );
    if let Some(error) = &photo.error {
        let _ = writeln!(out, "  {}", error.message);
    }
    for (output, error) in photo.outputs.iter().zip(&photo.output_errors) {
        if let Some(error) = error {
            let _ = writeln!(out, "  {} · {}", output.path.display(), error.message);
        }
    }
}

struct Context<'a> {
    progress: ProgressMode,
    project: Option<&'a Path>,
    request: Option<&'a str>,
}

impl Context<'_> {
    fn path(&self) -> Result<&Path> {
        self.project
            .ok_or_else(|| Error::new(ErrorCode::InvalidArgument, "provide --project PATH.json"))
    }

    fn open(&self) -> Result<Project> {
        let mut project = Project::open(self.path()?)?;
        match self.progress {
            ProgressMode::Json => {
                project.set_progress_observer(json_progress);
                project.set_json_render_profiles(true);
            }
            ProgressMode::Human => {
                project.set_progress_observer(human_progress);
                project.set_batch_photo_observer(human_batch_photo);
            }
            ProgressMode::Off | ProgressMode::Auto => {}
        }
        Ok(project)
    }

    fn render(&self, input: RenderInput, output: Output) -> Result<Response> {
        Ok(Response::Job(
            self.open()?.render(output.request(input)?, self.request)?,
        ))
    }
}

pub(crate) fn run(cli: Cli) -> Result<Response> {
    let context = Context {
        progress: match cli.progress {
            ProgressMode::Auto if !cli.json && std::io::stderr().is_terminal() => {
                ProgressMode::Human
            }
            mode => mode,
        },
        project: cli.project.as_deref(),
        request: cli.request_id.as_deref(),
    };
    match cli.command {
        Command::Doctor { fast: true } => {
            Ok(Response::FastDiagnostics(openretouch_engine::check_fast()?))
        }
        Command::Doctor { fast: false } => Ok(Response::Diagnostics(doctor())),
        Command::Capabilities {
            feature,
            category,
            details,
        } => discovery::discover(feature, category, details),
        Command::Schema { name, variant } => protocol::schema(name, variant.as_deref()),
        Command::Skill {
            command: skill::SkillCommand::Show,
        } => Ok(Response::Skill(skill::photo_retoucher())),
        Command::Skill {
            command: skill::SkillCommand::Install { agent, force },
        } => Ok(Response::SavedPath(skill::install(agent, force)?)),
        Command::Retouch { command } => retouch::retouch(&context, command),
        Command::Masks { command } => retouch::masks(&context, command),
        Command::Vision { command } => retouch::vision(&context, command),
        Command::Subjects { command } => retouch::subjects(&context, command),
        Command::Project { command } => catalog::project(&context, command),
        Command::Import { paths, copy } => catalog::import(&context, paths, copy),
        Command::Photos { command } => catalog::photos(&context, command),
        Command::Review { command } => review::review(&context, command),
        Command::Inspect { command } => delivery::inspect(&context, command),
        Command::Coords { command } => delivery::coords(&context, command),
        Command::Profile { profile, icc } => delivery::profile(profile, icc),
        Command::Styles { command } => editing::styles(&context, command),
        Command::Presets { command } => editing::presets(&context, command),
        Command::References { command } => editing::references(&context, command),
        Command::Samples { command } => editing::samples(&context, command),
        Command::Raw { command } => editing::raw(&context, command),
        Command::External { command } => retouch::external(&context, command),
        Command::Op { command } => editing::op(&context, command),
        Command::History { command } => editing::history(&context, command),
        Command::Render { target, output } => delivery::render(&context, target, output),
        Command::Export {
            target,
            output,
            settings,
            preset,
            upscale,
            review,
        } => delivery::export(&context, target, output, settings, preset, upscale, review),
        Command::ExportPresets { command } => delivery::export_presets(&context, command),
        Command::Watermarks { command } => delivery::watermarks(&context, command),
        Command::Batch { command } => delivery::batch(&context, command),
        Command::Jobs { command } => delivery::jobs(&context, command),
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_rect, parse_roi};

    #[test]
    fn coordinate_parsers_keep_distinct_numeric_domains() {
        assert_eq!(parse_roi("2,3,4,5").unwrap().height, 5);
        assert_eq!(parse_rect("-0.5,3,4,5").unwrap().x, -0.5);
        assert!(parse_roi("-0.5,3,4,5").is_err());
        for input in ["1,2,3", "1,2,3,4,", "1,,3,4", "1,2,3,4,5"] {
            assert_eq!(
                parse_rect(input).unwrap_err(),
                "use four numbers: x,y,width,height"
            );
            assert_eq!(
                parse_roi(input).unwrap_err(),
                "use x,y,width,height in integer pixels"
            );
        }
    }
}
