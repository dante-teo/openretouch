use clap::{Args, Subcommand, ValueEnum};
use openretouch_engine::*;
use serde_json::Value;
use std::path::PathBuf;

use super::Context;
use crate::protocol::{Response, read_json};

#[derive(Subcommand)]
pub(super) enum ProjectCommand {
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
    /// Maximum items in this page (1–200).
    #[arg(long, default_value_t = 50, value_parser = clap::value_parser!(u32).range(1..=200))]
    pub(super) limit: u32,
    /// Number of matching items to skip (0–2147483647).
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u32).range(0..=2147483647))]
    pub(super) offset: u32,
}

#[derive(Subcommand)]
pub(super) enum PhotosCommand {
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

pub(super) fn project(context: &Context<'_>, command: ProjectCommand) -> Result<Response> {
    let request = context.request;
    match command {
        ProjectCommand::Create => Ok(Response::Project(Project::create(
            context.path()?,
            request,
        )?)),
        ProjectCommand::Info => Ok(Response::Project(context.open()?.info()?)),
        ProjectCommand::MigrateOperations {
            accept_rendering_changes,
        } => {
            let report = Project::migrate_operations(context.path()?, accept_rendering_changes)?;
            Ok(Response::OperationMigration(report))
        }
        ProjectCommand::Validate => Ok(Response::Validation(context.open()?.validate()?)),
        ProjectCommand::Size { details } => Ok(Response::ProjectStorage(Project::storage_size(
            context.path()?,
            details,
        )?)),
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
                    context.path()?,
                    &options,
                    &token,
                )?)),
                None => Ok(Response::CleanupPlan(Project::plan_cleanup(
                    context.path()?,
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
                context.open()?.package_with_scope(&destination, scope)?,
            ))
        }
        ProjectCommand::ValidatePackage { package } => Ok(Response::PackageManifest(
            Project::validate_package(&package)?,
        )),
        ProjectCommand::Restore { package } => Ok(Response::Project(Project::restore_package(
            &package,
            context.path()?,
        )?)),
    }
}

pub(super) fn import(
    context: &Context<'_>,
    paths: Vec<PathBuf>,
    reference: bool,
) -> Result<Response> {
    let request = context.request;
    Ok(Response::Imported(context.open()?.import(
        &paths,
        if reference {
            ImportMode::Reference
        } else {
            ImportMode::Copy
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
