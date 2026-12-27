use clap::{Args, Subcommand, ValueEnum};
use openretouch_engine::*;
use std::path::PathBuf;
use uuid::Uuid;

use super::Context;
use super::{
    catalog::{Paging, SortArg},
    parse_roi,
};
use crate::protocol::{Response, read_json};
use crate::receipts;

#[derive(Clone, Copy, ValueEnum)]
enum UpscaleArg {
    #[value(alias = "nmkd-superscale-8x")]
    Fast,
    Quality,
}

#[derive(Args)]
pub(super) struct UpscaleArgs {
    #[arg(
        help = "Upscale with Fast (NMKD 8×) or Quality (Kandinsky ImageSR 2.0 Full 4B), up to 7,680 pixels"
    )]
    #[arg(long, value_enum)]
    upscale: Option<UpscaleArg>,
    #[arg(help = "AI contribution from 0 (ordinary resize) to 1 (full enhancement)")]
    #[arg(long)]
    upscale_strength: Option<f32>,
    #[arg(
        long,
        alias = "creativity",
        help = "Quality detail generation, 0–8 (default 4)"
    )]
    upscale_creativity: Option<u8>,
    #[arg(
        long,
        alias = "upscale-factor",
        help = "Quality scale, 1 (enhance), 2 or 4 (default 4)"
    )]
    upscale_level: Option<u8>,
}

impl UpscaleArgs {
    fn apply_to(self, options: &mut ExportOptions) {
        if let Some(mode) = self.upscale {
            options.upscale = Some(match mode {
                UpscaleArg::Quality => ExportUpscale::Quality,
                UpscaleArg::Fast => {
                    options.upscale_level = None;
                    options.upscale_creativity = None;
                    ExportUpscale::NmkdSuperscale8x
                }
            });
        }
        options.upscale_level = self.upscale_level.or(options.upscale_level);
        options.upscale_creativity = self.upscale_creativity.or(options.upscale_creativity);
        options.upscale_strength = self.upscale_strength.or(options.upscale_strength);
    }
}

#[derive(Args)]
pub(super) struct Target {
    #[arg(help = "Photo UUID or short ID")]
    pub(super) photo: String,
    #[arg(help = "current, original, or a saved revision UUID")]
    #[arg(long, default_value = "current")]
    pub(super) revision: Selection,
}

#[derive(Clone, Copy, Default, ValueEnum)]
pub(super) enum ProfileArg {
    #[default]
    Srgb,
    DisplayP3,
    AdobeRgb,
    ProphotoRgb,
}

#[derive(Clone, Copy, Default, ValueEnum)]
pub(super) enum MetadataArg {
    #[default]
    Strip,
    Copyright,
    Camera,
    Custom,
}

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum MetadataFieldArg {
    Capture,
    Camera,
    Exposure,
    Copyright,
    Gps,
}

#[derive(Args)]
pub(super) struct Output {
    #[arg(
        help = "New path ending in .png, .jpg, .jpeg, .tif or .tiff; parent directory must exist"
    )]
    #[arg(short, long, value_name = "FILE")]
    output: PathBuf,
    #[arg(help = "JPEG encoding quality (1–100); PNG is lossless")]
    #[arg(long, default_value_t = 90, value_parser = clap::value_parser!(u8).range(1..=100))]
    quality: u8,
    #[arg(help = "Destination RGB profile. Defaults to sRGB")]
    #[arg(long, value_enum)]
    profile: Option<ProfileArg>,
    #[arg(help = "Embed and convert into this compatible RGB ICC file")]
    #[arg(long, conflicts_with = "profile")]
    icc: Option<PathBuf>,
    #[arg(help = "Output sample depth. Defaults to 8 for JPEG and 16 otherwise")]
    #[arg(long)]
    bits: Option<u8>,
    #[arg(help = "Policy for copying selected Exif fields from the original")]
    #[arg(help = "Compress chroma near the built-in output profile's gamut boundary")]
    #[arg(long)]
    gamut_compression: bool,
    #[arg(long, value_enum, default_value = "strip")]
    metadata: MetadataArg,
    #[arg(help = "Fields to copy when using custom metadata. GPS requires explicit selection")]
    #[arg(long, value_enum, value_delimiter = ',')]
    metadata_fields: Vec<MetadataFieldArg>,
    #[arg(help = "Exact EXIF names, such as DateTimeOriginal or Artist, for custom metadata")]
    #[arg(long, value_delimiter = ',')]
    metadata_tags: Vec<String>,
}

impl Output {
    pub(super) fn request(self, input: RenderInput) -> Result<RenderRequest> {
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

pub(super) fn select_profile(
    profile: ProfileArg,
    icc_file: Option<PathBuf>,
) -> Result<ExportProfile> {
    let profile = if let Some(path) = icc_file {
        let file = std::fs::File::open(&path)?;
        if file.metadata()?.len() > 1024 * 1024 {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "custom ICC must be at most 1 MiB",
            ));
        }
        use std::io::Read;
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

#[derive(Subcommand)]
pub(super) enum InspectCommand {
    #[command(
        about = "Compare Quality strengths from one inference before sharpening, watermarking and encoding"
    )]
    Upscale {
        #[command(flatten)]
        target: Target,
        #[arg(long, help = "Export options, including resize and regional strengths")]
        settings: Option<PathBuf>,
        #[command(flatten)]
        upscale: UpscaleArgs,
        #[arg(
            long,
            value_delimiter = ',',
            default_value = "0.5,0.75,1",
            help = "Two to eight distinct global strengths, in panel order"
        )]
        strengths: Vec<f32>,
        #[arg(long, value_parser = parse_roi, help = "x,y,width,height on the upscaled grid")]
        roi: Option<PixelRegion>,
        #[arg(
            short,
            long,
            help = "New directory for the offline viewer, or new .png for a horizontal comparison"
        )]
        output: PathBuf,
    },
    #[command(about = "Fit a preview inside a square without upscaling")]
    Image {
        #[command(flatten)]
        target: Target,
        #[arg(help = "Long edge limit in pixels (1–32768)")]
        #[arg(long, default_value_t = 1600, value_parser = clap::value_parser!(u32).range(1..=32768))]
        max_edge: u32,
        #[command(flatten)]
        output: Output,
    },
    #[command(about = "Read an integer pixel rectangle from the native revision render")]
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
    #[command(about = "Put two rendered revisions side by side, left then right")]
    Compare {
        photo: String,
        #[arg(help = "Left panel revision (current, original, or revision UUID)")]
        #[arg(long, default_value = "original")]
        before: Selection,
        #[arg(help = "Right panel revision (current, original, or revision UUID)")]
        #[arg(long, default_value = "current")]
        after: Selection,
        #[arg(long, default_value_t = 1200, value_parser = clap::value_parser!(u32).range(1..=32768))]
        max_edge: u32,
        #[arg(help = "Compare aligned pixels from the native revision grid")]
        #[arg(long, value_parser = parse_roi, conflicts_with = "max_edge")]
        roi: Option<PixelRegion>,
        #[command(flatten)]
        output: Output,
    },
    #[command(about = "Compare a saved revision with one operation bypassed on the left")]
    Operation {
        #[command(flatten)]
        target: Target,
        operation: Uuid,
        #[arg(long, default_value_t = 1200, value_parser = clap::value_parser!(u32).range(1..=32768))]
        max_edge: u32,
        #[arg(help = "Compare aligned pixels from the native revision grid")]
        #[arg(long, value_parser = parse_roi, conflicts_with = "max_edge")]
        roi: Option<PixelRegion>,
        #[command(flatten)]
        output: Output,
    },
    #[command(about = "Measure tonal, gamut, color and detail changes on a native pixel rectangle")]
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
    #[command(about = "Show sRGB black clipping in blue and white/channel clipping in red")]
    Clipping {
        #[command(flatten)]
        target: Target,
        #[arg(long, default_value_t = 1200, value_parser = clap::value_parser!(u32).range(1..=32768))]
        max_edge: u32,
        #[command(flatten)]
        output: Output,
    },
    #[command(about = "Render 1–200 photos with their short IDs, in the supplied order by default")]
    Contact {
        #[arg(required = true, value_delimiter = ',')]
        photos: Vec<String>,
        #[arg(help = "Order panels by the selected field. Imported uses project import order")]
        #[arg(long, value_enum)]
        sort: Option<SortArg>,
        #[arg(long, requires = "sort")]
        descending: bool,
        #[arg(help = "Revision selection for each photo (typically current or original)")]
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
pub(super) enum Direction {
    ToSource,
    ToArtifact,
}

#[derive(Subcommand)]
pub(super) enum CoordsCommand {
    #[command(
        about = "Map one subpixel point using a job panel or a saved mapping from any evidence"
    )]
    Map {
        #[arg(required_unless_present = "mapping")]
        job: Option<Uuid>,
        #[arg(
            help = "JSON mapping object from review, mask, external or render evidence, or - for stdin"
        )]
        #[arg(long, conflicts_with_all = ["job", "panel"])]
        mapping: Option<PathBuf>,
        #[arg(help = "Zero-based index in the artifact's panel order")]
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

#[derive(Subcommand)]
pub(super) enum BatchCommand {
    #[command(about = "Freeze the selected photographs, recipe edition, bindings and output paths")]
    Plan {
        input: PathBuf,
        #[arg(help = "Inspect the plan without storing it or altering edits or outputs")]
        #[arg(long, conflicts_with = "run")]
        dry_run: bool,
        #[arg(
            help = "Run the persisted plan immediately. Inspect with --dry-run beforehand when needed"
        )]
        #[arg(long)]
        run: bool,
        #[arg(help = "Include full per-photo dependencies, issues, and deliverables")]
        #[arg(long)]
        details: bool,
    },
    #[command(about = "List batches with their overall status and photo counts")]
    List {
        #[command(flatten)]
        paging: Paging,
    },
    #[command(about = "Show saved batch status and incomplete photos")]
    Show {
        batch: Uuid,
        #[arg(help = "Show current export stage and available tile counts")]
        #[arg(long, conflicts_with = "details")]
        live: bool,
        #[arg(long)]
        details: bool,
    },
    #[command(about = "Page through the photo results of a batch")]
    Photos {
        batch: Uuid,
        #[command(flatten)]
        paging: Paging,
    },
    #[command(about = "Run a saved plan")]
    Run {
        batch: Uuid,
        #[arg(long)]
        details: bool,
    },
    #[command(about = "Resume a batch or retry one photo using the saved inputs")]
    Resume {
        batch: Uuid,
        #[arg(help = "Full photo UUID or short ID")]
        #[arg(long)]
        photo: Option<String>,
        #[arg(long)]
        details: bool,
    },
    #[command(about = "Ask a worker to stop between photos or deliverables")]
    Cancel { batch: Uuid },
}

#[derive(Subcommand)]
pub(super) enum ExportPresetsCommand {
    #[command(about = "Validate a JSON definition without saving it")]
    Validate { input: PathBuf },
    #[command(about = "Save a validated preset under its JSON ID")]
    Import { input: PathBuf },
    #[command(about = "List stored export presets")]
    List,
    #[command(about = "Show one stored export preset")]
    Show { preset: Uuid },
    #[command(about = "Write a preset definition to a new JSON file")]
    Save { preset: Uuid, output: PathBuf },
}

#[derive(Subcommand)]
pub(super) enum WatermarksCommand {
    #[command(
        about = "Import a PNG or an SVG with outlined lettering, then return its content hash"
    )]
    Import { input: PathBuf },
}

#[derive(Subcommand)]
pub(super) enum JobsCommand {
    #[command(about = "List persisted jobs from most recent to oldest")]
    List {
        #[command(flatten)]
        paging: Paging,
    },
    #[command(about = "Read job state, plan and any artifact metadata or failure")]
    Show {
        job: Uuid,
        #[arg(help = "Show current export stage and available tile counts")]
        #[arg(long)]
        live: bool,
    },
    #[command(about = "Check that the published artifact still matches its recorded checksum")]
    Verify { job: Uuid },
    #[command(about = "Prevent a running job from publishing its artifact")]
    Cancel { job: Uuid },
    #[command(
        about = "Continue an interrupted publication or start another attempt at the same pinned revisions"
    )]
    Retry { job: Uuid },
}

fn single(target: Target, roi: Option<PixelRegion>, max_edge: Option<u32>) -> RenderInput {
    RenderInput::Single {
        photo: target.photo,
        selection: target.revision,
        roi,
        max_edge,
    }
}

pub(super) fn inspect(context: &Context<'_>, command: InspectCommand) -> Result<Response> {
    match command {
        InspectCommand::Upscale {
            target,
            settings,
            upscale,
            strengths,
            roi,
            output,
        } => {
            if upscale.upscale_strength.is_some() {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "use --strengths for a comparison",
                ));
            }
            let mut options = settings
                .as_deref()
                .map(read_json)
                .transpose()?
                .unwrap_or_default();
            upscale.apply_to(&mut options);
            Ok(Response::UpscaleComparison(
                Project::open_for_review(context.path()?)?.compare_upscale(
                    &target.photo,
                    &target.revision,
                    options,
                    &strengths,
                    roi,
                    &output,
                )?,
            ))
        }
        InspectCommand::Image {
            target,
            max_edge,
            output,
        } => context.render(single(target, None, Some(max_edge)), output),
        InspectCommand::Roi {
            target,
            x,
            y,
            width,
            height,
            output,
        } => context.render(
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
        } => context.render(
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
        } => context.render(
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
        } => Ok(Response::QualityInspection(
            context.open()?.inspect_quality(
                &target.photo,
                &target.revision,
                before.as_ref(),
                operation,
                roi,
                select_profile(profile, None)?,
            )?,
        )),
        InspectCommand::Clipping {
            target,
            max_edge,
            output,
        } => context.render(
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
        } => context.render(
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
    }
}

pub(super) fn coords(context: &Context<'_>, command: CoordsCommand) -> Result<Response> {
    let CoordsCommand::Map {
        job,
        mapping,
        panel,
        direction,
        x,
        y,
    } = command;
    {
        let mapping: Mapping = if let Some(mapping) = mapping {
            read_json(&mapping)?
        } else {
            context
                .open()?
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
}

pub(super) fn export_presets(
    context: &Context<'_>,
    command: ExportPresetsCommand,
) -> Result<Response> {
    let request = context.request;
    match command {
        ExportPresetsCommand::Validate { input } => {
            let preset: ExportPreset = read_json(&input)?;
            preset.validate()?;
            Ok(Response::ExportPreset(preset))
        }
        ExportPresetsCommand::Import { input } => Ok(Response::ExportPreset(
            context
                .open()?
                .import_export_preset(read_json(&input)?, request)?,
        )),
        ExportPresetsCommand::List => {
            Ok(Response::ExportPresets(context.open()?.export_presets()?))
        }
        ExportPresetsCommand::Show { preset } => Ok(Response::ExportPreset(
            context.open()?.export_preset(preset)?,
        )),
        ExportPresetsCommand::Save { preset, output } => Ok(Response::SavedPath(
            context.open()?.save_export_preset(preset, &output)?,
        )),
    }
}

pub(super) fn watermarks(context: &Context<'_>, command: WatermarksCommand) -> Result<Response> {
    match command {
        WatermarksCommand::Import { input } => Ok(Response::WatermarkAsset(
            context.open()?.import_watermark(&input)?,
        )),
    }
}

pub(super) fn batch(context: &Context<'_>, command: BatchCommand) -> Result<Response> {
    let request = context.request;
    match command {
        BatchCommand::Plan {
            input,
            dry_run,
            run,
            details,
        } => {
            let mut project = context.open()?;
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
            context.open()?.batches(paging.offset, paging.limit)?,
        )),
        BatchCommand::Show {
            batch,
            details,
            live,
        } => {
            let project = context.open()?;
            let batch = project.batch(batch)?;
            if live {
                return Ok(Response::BatchProgress {
                    id: batch.id,
                    status: batch.status,
                    progress: project.batch_progress(&batch),
                });
            }
            Ok(receipts::batch(batch, details))
        }
        BatchCommand::Photos { batch, paging } => Ok(Response::BatchPhotos(
            context
                .open()?
                .batch_photos(batch, paging.offset, paging.limit)?,
        )),
        BatchCommand::Run { batch, details } => Ok(receipts::batch(
            context.open()?.run_batch(batch, None, false)?,
            details,
        )),
        BatchCommand::Resume {
            batch,
            photo,
            details,
        } => {
            let mut project = context.open()?;
            let photo = photo
                .map(|id| project.photo(&id).map(|photo| photo.id))
                .transpose()?;
            Ok(receipts::batch(
                project.run_batch(batch, photo, true)?,
                details,
            ))
        }
        BatchCommand::Cancel { batch } => Ok(Response::Batch(context.open()?.cancel_batch(batch)?)),
    }
}

pub(super) fn jobs(context: &Context<'_>, command: JobsCommand) -> Result<Response> {
    let request = context.request;
    match command {
        JobsCommand::List { paging } => Ok(Response::Jobs(
            context.open()?.jobs(paging.offset, paging.limit)?,
        )),
        JobsCommand::Show { job, live } => {
            let project = context.open()?;
            let job = project.job(job)?;
            if live {
                return Ok(Response::JobProgress {
                    id: job.id,
                    progress: project.job_progress(&job),
                    status: job.status,
                });
            }
            Ok(Response::Job(job))
        }
        JobsCommand::Verify { job } => {
            Ok(Response::Artifact(context.open()?.verified_artifact(job)?))
        }
        JobsCommand::Cancel { job } => Ok(Response::Job(context.open()?.cancel_job(job, request)?)),
        JobsCommand::Retry { job } => Ok(Response::Job(context.open()?.retry_job(job, request)?)),
    }
}

pub(super) fn profile(profile: ProfileArg, icc: Option<PathBuf>) -> Result<Response> {
    Ok(Response::Profile(select_profile(profile, icc)?.info()?))
}

pub(super) fn render(context: &Context<'_>, target: Target, output: Output) -> Result<Response> {
    context.render(single(target, None, None), output)
}

pub(super) fn export(
    context: &Context<'_>,
    target: Target,
    output: Output,
    settings: Option<PathBuf>,
    preset: Option<Uuid>,
    args: UpscaleArgs,
    review: super::review::AfterExport,
) -> Result<Response> {
    let review = review.options()?;
    let request = context.request;
    let mut project = context.open()?;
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
    args.apply_to(&mut render.options);
    let job = project.render(render, request)?;
    if let Some(options) = review {
        let result = project.review_export(std::path::Path::new(&job.id.to_string()), options);
        let (review, review_error) = match result {
            Ok(review) => (Some(review), None),
            Err(error) => (None, Some(error)),
        };
        return Ok(Response::ReviewedExport {
            job,
            review,
            review_error,
        });
    }
    Ok(Response::Job(job))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_override_discards_only_inherited_quality_controls() {
        for (level, creativity) in [(None, None), (Some(2), Some(0))] {
            let mut options = ExportOptions {
                upscale: Some(ExportUpscale::Quality),
                upscale_level: Some(4),
                upscale_creativity: Some(6),
                upscale_strength: Some(0.5),
                ..Default::default()
            };
            UpscaleArgs {
                upscale: Some(UpscaleArg::Fast),
                upscale_level: level,
                upscale_creativity: creativity,
                upscale_strength: None,
            }
            .apply_to(&mut options);
            assert_eq!(options.upscale, Some(ExportUpscale::NmkdSuperscale8x));
            assert_eq!(options.upscale_level, level);
            assert_eq!(options.upscale_creativity, creativity);
            assert_eq!(options.upscale_strength, Some(0.5));
        }
    }
}
