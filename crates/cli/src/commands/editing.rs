use clap::{Args, Subcommand, ValueEnum};
use openretouch_engine::*;
use std::path::PathBuf;
use uuid::Uuid;

use super::Context;
use super::{
    Guard, NativeRoi,
    catalog::Paging,
    delivery::{Output, Target},
    parse_rect,
};
use crate::discovery;
use crate::protocol::{Response, read_json};

#[derive(Args)]
pub(super) struct AddOptions {
    #[arg(help = "Independent operation strength (0–1)")]
    #[arg(long, default_value_t = 1.0)]
    strength: f64,
    #[arg(help = "Zero-based insertion index; omit to append")]
    #[arg(long)]
    index: Option<usize>,
    #[command(flatten)]
    guard: Guard,
}

#[derive(Args)]
pub(super) struct CropArgs {
    #[arg(help = "Source-oriented left edge in pixels")]
    #[arg(long)]
    x: f64,
    #[arg(help = "Source-oriented top edge in pixels")]
    #[arg(long)]
    y: f64,
    #[arg(help = "Source-oriented width (at least one pixel)")]
    #[arg(long)]
    width: f64,
    #[arg(help = "Source-oriented height (at least one pixel)")]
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
pub(super) enum PresetsCommand {
    #[command(
        about = "Capture portable adjustments and qualified reshape slot types from a revision"
    )]
    Create {
        name: String,
        #[command(flatten)]
        target: Target,
        #[arg(help = "Comma-separated operation UUIDs. Omit to capture all portable operations")]
        #[arg(long, value_delimiter = ',')]
        operations: Vec<Uuid>,
    },
    List,
    Show {
        id: Uuid,
        #[arg(long)]
        edition: Option<u32>,
    },
    #[command(about = "Validate a portable preset JSON file")]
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
    #[command(
        about = "Resolve subject-role bindings and qualify explicit per-photo reshape mappings"
    )]
    Synchronize {
        id: Uuid,
        input: PathBuf,
        #[arg(long)]
        edition: Option<u32>,
    },
    #[command(
        about = "Remove the recipe-owned slots from one photo, preserving overrides by default"
    )]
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
        #[arg(help = "JSON array of photos with optional expected revisions")]
        #[arg(long)]
        targets: Option<PathBuf>,
        #[arg(help = "JSON synchronization options for categories and override resets")]
        #[arg(long)]
        sync: Option<PathBuf>,
    },
}

#[derive(Args)]
pub(super) struct StylePhotos {
    #[arg(help = "Comma-separated photo UUIDs or short IDs")]
    #[arg(value_delimiter = ',', conflicts_with = "targets")]
    photos: Vec<String>,
    #[arg(help = "JSON array of photos and optional expected revisions (schema preset-targets)")]
    #[arg(long)]
    targets: Option<PathBuf>,
    #[arg(help = "Guard one positional photo")]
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
pub(super) enum StylesCommand {
    #[command(about = "Group existing operations at their current strength and position")]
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
        #[arg(
            help = "Capture operations with optional portable semantic bindings (schema style-capture)"
        )]
        #[arg(long)]
        slots: Option<PathBuf>,
        #[command(flatten)]
        guard: Guard,
    },
    List,
    #[command(about = "Show the definition or inspect one photo and its effective strengths")]
    Show {
        id: Uuid,
        photo: Option<String>,
        #[arg(long, default_value = "current")]
        revision: Selection,
    },
    #[command(
        about = "List saved collection-wide settings. Use photo history for instance undo and redo"
    )]
    History {
        id: Uuid,
    },
    #[command(about = "Apply a compatible preset as a style or update the existing instance")]
    Apply {
        id: Uuid,
        #[command(flatten)]
        photos: StylePhotos,
        #[arg(long)]
        edition: Option<u32>,
        #[arg(help = "Advanced target and synchronization options (schema semantic-preset-sync)")]
        #[arg(long, conflicts_with_all = ["photos", "targets", "expect_revision", "reset_operation_overrides"])]
        input: Option<PathBuf>,
        #[arg(long)]
        reset_operation_overrides: bool,
    },
    #[command(
        about = "Assign absolute settings for all instances, or override them on selected photos"
    )]
    Set {
        id: Uuid,
        #[command(flatten)]
        photos: StylePhotos,
        #[arg(help = "Strength from 0 to 1")]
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
        #[arg(help = "Reject a change if the shared settings have moved past this generation")]
        #[arg(long)]
        expect_generation: Option<u32>,
    },
    #[command(about = "Remove the style and its operations from selected photos")]
    Remove {
        id: Uuid,
        #[command(flatten)]
        photos: StylePhotos,
    },
    #[command(about = "Render alternative strengths from pinned revisions without accepting edits")]
    Compare {
        id: Uuid,
        #[arg(
            value_delimiter = ',',
            required_unless_present = "targets",
            conflicts_with = "targets"
        )]
        photos: Vec<String>,
        #[arg(help = "JSON with per-photo revision selections (schema style-render-targets)")]
        #[arg(long, conflicts_with = "revision")]
        targets: Option<PathBuf>,
        #[arg(long, default_value = "current")]
        revision: Selection,
        #[arg(long, value_delimiter = ',', default_value = "0,0.3,0.5,0.7,1")]
        strengths: Vec<f64>,
        #[arg(help = "Tile edge for full-image views, 128–1600")]
        #[arg(long, default_value_t = 480)]
        cell: u32,
        #[command(flatten)]
        roi: NativeRoi,
        #[command(flatten)]
        output: Output,
    },
}

#[derive(Subcommand)]
pub(super) enum ReferencesCommand {
    Import { path: PathBuf },
    List,
    Show { id: Uuid },
    Remove { id: Uuid },
}

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum SampleSpaceArg {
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
pub(super) struct SamplingArgs {
    #[arg(help = "JSON source descriptor selecting a project photo or reference")]
    #[arg(long)]
    input: PathBuf,
    #[arg(help = "JSON native-resolution region. Omit to sample the full image")]
    #[arg(long)]
    region: Option<PathBuf>,
    #[arg(help = "Color space reported by the three channel distributions")]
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
pub(super) enum SamplesCommand {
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
        #[arg(help = "JSON match settings containing a named reference sample")]
        #[arg(long)]
        settings: PathBuf,
        #[command(flatten)]
        guard: Guard,
    },
}

#[derive(Subcommand)]
pub(super) enum RawCommand {
    #[command(about = "Develop a RAW photo with the complete settings in a JSON file")]
    Develop {
        photo: String,
        #[arg(long, value_name = "FILE")]
        settings: PathBuf,
        #[command(flatten)]
        guard: Guard,
    },
}

#[derive(Subcommand)]
pub(super) enum OpCommand {
    #[command(about = "List operations, or retrieve one editable definition with --operation")]
    List {
        #[command(flatten)]
        target: Target,
        #[arg(long, conflicts_with = "details")]
        operation: Option<Uuid>,
        #[arg(help = "Include the full editing graph and absolute parameters")]
        #[arg(long)]
        details: bool,
    },
    #[command(about = "Apply ordered edits with explicit revision guards and one compact receipt")]
    Apply {
        #[arg(help = "JSON file using the compound-request schema, or - for stdin")]
        definition: PathBuf,
        #[arg(
            help = "Trial-render the request and report readiness without saving edits or selections"
        )]
        #[arg(long)]
        preflight: bool,
        #[arg(help = "Write native crops and mask overlays for failed regional skin samples here")]
        #[arg(long, requires = "preflight", value_name = "DIRECTORY")]
        evidence_dir: Option<PathBuf>,
    },
    #[command(
        about = "Add an adjustment from JSON. Use schema adjustment to see the accepted parameters"
    )]
    Add {
        photo: String,
        #[arg(long, value_name = "FILE")]
        parameters: PathBuf,
        #[command(flatten)]
        options: AddOptions,
    },
    #[command(about = "Apply a calibrated Lensfun distortion profile before composition")]
    LensProfile {
        photo: String,
        #[arg(help = "Lensfun database XML file or directory")]
        #[arg(long)]
        database: Option<PathBuf>,
        #[arg(help = "Camera make override. Defaults to imported EXIF")]
        #[arg(long)]
        camera_make: Option<String>,
        #[arg(help = "Camera model override. Defaults to imported EXIF")]
        #[arg(long)]
        camera_model: Option<String>,
        #[arg(help = "Exact Lensfun lens model override. Defaults to imported EXIF")]
        #[arg(long)]
        lens_model: Option<String>,
        #[arg(help = "Actual shot focal length in millimeters. Defaults to imported EXIF")]
        #[arg(long)]
        focal_mm: Option<f64>,
        #[arg(help = "Replace this lens operation and keep its operation ID")]
        #[arg(long, conflicts_with = "index")]
        replace: Option<Uuid>,
        #[arg(help = "Lens correction strength (0–1)")]
        #[arg(long, default_value_t = 1.0)]
        strength: f64,
        #[arg(help = "Zero-based insertion index. Defaults to the start of the edit list")]
        #[arg(long)]
        index: Option<usize>,
        #[command(flatten)]
        guard: Guard,
    },
    #[command(about = "Add an exposure adjustment (−10 to +10 EV)")]
    Exposure {
        photo: String,
        #[arg(long, allow_negative_numbers = true)]
        ev: f64,
        #[command(flatten)]
        options: AddOptions,
    },
    #[command(about = "Add a crop using source-oriented pixel edges")]
    Crop {
        photo: String,
        #[command(flatten)]
        rect: CropArgs,
        #[command(flatten)]
        options: AddOptions,
    },
    #[command(about = "Assign absolute adjustment parameters, strength or enabled state")]
    Update {
        photo: String,
        operation: Uuid,
        #[arg(help = "JSON file containing an Adjustment object")]
        #[arg(long, conflicts_with_all = ["ev", "rect"])]
        parameters: Option<PathBuf>,
        #[arg(help = "Absolute exposure in EV (−10 to +10)")]
        #[arg(long, allow_negative_numbers = true, conflicts_with = "rect")]
        ev: Option<f64>,
        #[arg(help = "Absolute source-oriented crop x,y,width,height separated with commas")]
        #[arg(long, value_name = "X,Y,WIDTH,HEIGHT", value_parser = parse_rect)]
        rect: Option<Rect>,
        #[arg(help = "Independent operation strength (0–1)")]
        #[arg(long)]
        strength: Option<f64>,
        #[arg(long, value_parser = clap::value_parser!(bool))]
        enabled: Option<bool>,
        #[command(flatten)]
        guard: Guard,
    },
    #[command(about = "Move an operation to a zero-based index in the resulting graph")]
    Move {
        photo: String,
        operation: Uuid,
        #[arg(long)]
        index: usize,
        #[command(flatten)]
        guard: Guard,
    },
    #[command(about = "Remove an operation from the current graph")]
    Remove {
        photo: String,
        operation: Uuid,
        #[command(flatten)]
        guard: Guard,
    },
}

#[derive(Subcommand)]
pub(super) enum HistoryCommand {
    #[command(about = "List immutable revisions from most recent to oldest")]
    List {
        photo: String,
        #[command(flatten)]
        paging: Paging,
    },
    #[command(about = "Show one revision and its graph")]
    Show {
        #[command(flatten)]
        target: Target,
    },
    #[command(about = "Restore the parent revision for one photo")]
    Undo {
        photo: String,
        #[command(flatten)]
        guard: Guard,
    },
    #[command(about = "Restore a revision saved by undo")]
    Redo {
        photo: String,
        #[command(flatten)]
        guard: Guard,
    },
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

pub(super) fn styles(context: &Context<'_>, command: StylesCommand) -> Result<Response> {
    let request = context.request;
    match command {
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
            Ok(Response::Style(context.open()?.style_capture(
                name,
                &PresetTarget {
                    photo,
                    expect_revision: guard.expect_revision,
                },
                &slots,
                request,
            )?))
        }
        StylesCommand::List => Ok(Response::Styles(context.open()?.style_list()?)),
        StylesCommand::Show {
            id,
            photo,
            revision,
        } => Ok(Response::Style(context.open()?.style_inspect(
            id,
            photo.as_deref().map(|photo| (photo, &revision)),
        )?)),
        StylesCommand::History { id } => {
            Ok(Response::StyleHistory(context.open()?.style_history(id)?))
        }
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
                context.open()?.style_apply(id, edition, &input, request)?,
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
            Ok(Response::StyleUpdate(context.open()?.style_set(
                id,
                &photos.targets()?,
                &change,
                expect_generation,
                request,
            )?))
        }
        StylesCommand::Remove { id, photos } => Ok(Response::Revisions(
            context
                .open()?
                .style_remove(id, &photos.targets()?, request)?,
        )),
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
            context.render(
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
    }
}

pub(super) fn presets(context: &Context<'_>, command: PresetsCommand) -> Result<Response> {
    let request = context.request;
    if let PresetsCommand::Validate { file } = command {
        let preset: Preset = read_json(&file)?;
        preset.validate()?;
        return Ok(Response::Preset(preset));
    }
    let mut project = context.open()?;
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
        PresetsCommand::Show { id, edition } => Ok(Response::Preset(project.preset(id, edition)?)),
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

pub(super) fn references(context: &Context<'_>, command: ReferencesCommand) -> Result<Response> {
    let request = context.request;
    let mut project = context.open()?;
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

pub(super) fn samples(context: &Context<'_>, command: SamplesCommand) -> Result<Response> {
    let request = context.request;
    let mut project = context.open()?;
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

pub(super) fn op(context: &Context<'_>, command: OpCommand) -> Result<Response> {
    let request = context.request;
    let mut project = context.open()?;
    match command {
        OpCommand::List {
            target,
            operation,
            details,
        } => {
            let revision = project.revision(&target.photo, &target.revision)?;
            if let Some(id) = operation {
                let definition = discovery::OperationDefinition::from_revision(revision, id)?;
                Ok(Response::Operation(definition))
            } else if details {
                Ok(Response::Revision(revision))
            } else {
                Ok(Response::Operations(discovery::Operations::from_revision(
                    &revision,
                )))
            }
        }
        OpCommand::Apply {
            definition,
            preflight,
            evidence_dir,
        } => {
            let input = read_json(&definition)?;
            if preflight {
                Ok(Response::CompoundPreflight(
                    project.preflight_compound(input, evidence_dir.as_deref())?,
                ))
            } else {
                Ok(Response::Compound(project.apply_compound(input, request)?))
            }
        }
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

pub(super) fn history(context: &Context<'_>, command: HistoryCommand) -> Result<Response> {
    let request = context.request;
    let mut project = context.open()?;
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

pub(super) fn raw(context: &Context<'_>, command: RawCommand) -> Result<Response> {
    let request = context.request;
    let RawCommand::Develop {
        photo,
        settings,
        guard,
    } = command;
    Ok(Response::Revision(context.open()?.develop_raw(
        &photo,
        read_json(&settings)?,
        guard.expect_revision,
        request,
    )?))
}
