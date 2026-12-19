use clap::{Args, Subcommand, ValueEnum};
use openretouch_engine::*;
use std::path::PathBuf;

use super::Context;
use crate::protocol::{Response, read_json};

#[derive(Subcommand)]
pub(super) enum ProjectCommand {
    #[command(about = "Create a new JSON project. Its parent directory must exist")]
    Create,
    #[command(about = "Report the project format version and photo count")]
    Info,
    #[command(about = "Check saved edit history and the contents of imported photos")]
    Validate,
    #[command(about = "Write one embedded asset to an explicit destination")]
    ExtractAsset { asset: PathBuf, output: PathBuf },
}

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum FlagArg {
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
pub(super) enum SortArg {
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
pub(super) enum Field {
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
pub(super) struct Paging {
    #[arg(help = "Maximum items in this page (1–200)")]
    #[arg(long, default_value_t = 50, value_parser = clap::value_parser!(u32).range(1..=200))]
    pub(super) limit: u32,
    #[arg(help = "Number of matching items to skip (0–2147483647)")]
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u32).range(0..=2147483647))]
    pub(super) offset: u32,
}

#[derive(Subcommand)]
pub(super) enum PhotosCommand {
    #[command(about = "Filter and page through the existing photo catalog using a JSON selection")]
    Select {
        input: PathBuf,
        #[command(flatten)]
        paging: Paging,
    },
    #[command(about = "Set a photo's tags, groups and review status from JSON")]
    Catalog { photo: String, input: PathBuf },
    #[command(
        about = "List photos with filters, sorting, pagination and optional field projection"
    )]
    List {
        #[arg(long, value_parser = clap::value_parser!(u8).range(0..=5))]
        min_rating: Option<u8>,
        #[arg(long, value_enum)]
        flag: Option<FlagArg>,
        #[arg(long, value_enum, default_value_t = SortArg::Imported)]
        sort: SortArg,
        #[arg(long)]
        descending: bool,
        #[arg(help = "Comma-separated photo fields to include")]
        #[arg(long, value_enum, value_delimiter = ',')]
        fields: Vec<Field>,
        #[command(flatten)]
        paging: Paging,
    },
    #[command(about = "Show source metadata and revision IDs for a photo")]
    Show { photo: String },
    #[command(about = "Update the path to a moved original with the same contents")]
    Relink { photo: String, path: PathBuf },
    #[command(about = "Assign an absolute rating (0–5), flag or both")]
    Tag {
        photo: String,
        #[arg(long, value_parser = clap::value_parser!(u8).range(0..=5))]
        rating: Option<u8>,
        #[arg(long, value_enum)]
        flag: Option<FlagArg>,
    },
}

pub(super) fn project(context: &Context<'_>, command: ProjectCommand) -> Result<Response> {
    let request = context.request;
    match command {
        ProjectCommand::Create => Ok(Response::Project(Project::create(
            context.path()?,
            request,
        )?)),
        ProjectCommand::Info => Ok(Response::Project(context.open()?.info()?)),
        ProjectCommand::Validate => Ok(Response::Validation(context.open()?.validate()?)),
        ProjectCommand::ExtractAsset { asset, output } => Ok(Response::SavedPath(
            context.open()?.extract_asset(&asset, &output)?,
        )),
    }
}

pub(super) fn import(context: &Context<'_>, paths: Vec<PathBuf>, copy: bool) -> Result<Response> {
    let request = context.request;
    Ok(Response::Imported(context.open()?.import(
        &paths,
        if copy {
            ImportMode::Copy
        } else {
            ImportMode::Reference
        },
        request,
    )?))
}

pub(super) fn photos(context: &Context<'_>, command: PhotosCommand) -> Result<Response> {
    let request = context.request;
    match command {
        PhotosCommand::Select { input, paging } => Ok(Response::CollectionPhotos(
            context
                .open()?
                .select_collection(&read_json(&input)?, paging.offset, paging.limit)?,
        )),
        PhotosCommand::Catalog { photo, input } => Ok(Response::CollectionPhoto(
            context
                .open()?
                .set_collection_metadata(&photo, read_json(&input)?, request)?,
        )),
        PhotosCommand::List {
            min_rating,
            flag,
            sort,
            descending,
            fields,
            paging,
        } => {
            let page = context.open()?.photos(&PhotoQuery {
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
        PhotosCommand::Relink { photo, path } => Ok(Response::Photo(
            context.open()?.relink(&photo, &path, request)?,
        )),
        PhotosCommand::Show { photo } => Ok(Response::Photo(context.open()?.photo(&photo)?)),
        PhotosCommand::Tag {
            photo,
            rating,
            flag,
        } => Ok(Response::Photo(context.open()?.tag(
            &photo,
            rating,
            flag.map(Into::into),
            request,
        )?)),
    }
}
