use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io,
    path::{Path, PathBuf},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Error, ErrorCode, ImportMode, Project, Result, Validation, package};

pub(crate) const RENDER_CACHE: &str = "cache-v1";
pub(crate) const REVIEW_CACHE: &str = "review-cache-v1";
pub(crate) const INSPECTION: &str = "inspection-v1";
pub(crate) const TEMP_PREFIX: &str = ".openretouch-stage-";

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum StorageCategory {
    Originals,
    Database,
    RawDevelopment,
    SemanticAnalysis,
    Masks,
    References,
    ExternalPatches,
    Candidates,
    Watermarks,
    Deliverables,
    RenderCache,
    ReviewCache,
    Inspection,
    Temporary,
    Locks,
    Orphans,
    Unknown,
}

impl StorageCategory {
    fn disposable(self) -> bool {
        matches!(
            self,
            Self::RenderCache
                | Self::ReviewCache
                | Self::Inspection
                | Self::Temporary
                | Self::Orphans
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StorageRetention {
    Required,
    Rebuildable,
    Temporary,
    Retained,
    Orphan,
    Unknown,
}

#[derive(Debug, Clone, Default, Serialize, JsonSchema)]
pub struct StorageUsage {
    pub files: u64,
    pub logical_bytes: u64,
    pub allocated_bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize, JsonSchema)]
pub struct StorageSummary {
    pub usage: StorageUsage,
    pub eligible: StorageUsage,
    pub retention: BTreeMap<StorageRetention, StorageUsage>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct StorageFile {
    pub path: PathBuf,
    pub category: StorageCategory,
    pub retention: StorageRetention,
    pub logical_bytes: u64,
    pub allocated_bytes: u64,
    pub eligible: bool,
    pub reason: &'static str,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct StorageReport {
    pub project_id: Uuid,
    pub total: StorageUsage,
    pub eligible: StorageUsage,
    pub categories: BTreeMap<StorageCategory, StorageSummary>,
    pub external_sources: u64,
    pub conflicts: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<StorageFile>>,
}

#[derive(Debug, Clone, Default)]
pub struct CleanupOptions {
    pub categories: BTreeSet<StorageCategory>,
    pub preserve_categories: BTreeSet<StorageCategory>,
    pub preserve: BTreeSet<PathBuf>,
    pub details: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct CleanupPlan {
    #[serde(flatten)]
    pub storage: StorageReport,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct CleanupSkipped {
    pub path: PathBuf,
    pub reason: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct CleanupResult {
    pub plan_id: String,
    pub reclaimed: StorageUsage,
    pub before: StorageUsage,
    pub after: StorageUsage,
    pub skipped: Vec<CleanupSkipped>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed: Option<Vec<PathBuf>>,
    pub preserved: BTreeMap<StorageCategory, StorageSummary>,
    pub integrity: Option<Validation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integrity_error: Option<Error>,
}

pub(crate) fn cache_name(directory: &str, name: &str) -> bool {
    package::is_digest(name)
        || (directory == RENDER_CACHE
            && name
                .strip_prefix(crate::model::SOURCE_CACHE_PREFIX)
                .is_some_and(package::is_digest))
        || (directory == REVIEW_CACHE
            && name
                .strip_prefix("artifact-")
                .is_some_and(package::is_digest))
}

pub(crate) fn inspection_name(name: &str) -> bool {
    fn hex(text: &str, len: usize) -> bool {
        text.len() == len && text.bytes().all(|c| c.is_ascii_hexdigit())
    }
    let Some(stem) = name.strip_suffix(".png") else {
        return false;
    };
    let stem = stem
        .rsplit_once("-variant-")
        .filter(|(_, digest)| package::is_digest(digest))
        .map_or(stem, |(stem, _)| stem);
    let stem = stem.strip_suffix("-unresolved").unwrap_or(stem);
    if let Some(key) = stem.strip_prefix("review-contact-") {
        hex(key, 20)
    } else if let Some(key) = stem
        .strip_prefix("alignment-")
        .or_else(|| stem.strip_prefix("comparison-"))
    {
        package::is_digest(key)
    } else if let Some(key) = stem.strip_prefix("correction-") {
        hex(key, 24)
    } else if let Some(key) = stem.strip_prefix("review-") {
        key.split_once('-')
            .is_some_and(|(finding, digest)| hex(finding, 24) && hex(digest, 12))
    } else {
        false
    }
}

pub(crate) fn staging_file(directory: &Path) -> io::Result<tempfile::NamedTempFile> {
    tempfile::Builder::new()
        .prefix(TEMP_PREFIX)
        .tempfile_in(directory)
}

#[cfg(any(target_vendor = "apple", target_os = "linux"))]
mod supported {
    use super::*;
    use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, Stat, openat, statat, unlinkat};
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt, path::Component};

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct Identity {
        // rustix uses platform-specific integer types for the stat fields.
        device: u64,
        inode: u64,
        links: u64,
        size: u64,
        blocks: u64,
        changed: (i64, i64),
        modified: (i64, i64),
    }

    impl From<Stat> for Identity {
        #[allow(clippy::unnecessary_cast)]
        fn from(stat: Stat) -> Self {
            Self {
                device: stat.st_dev as u64,
                inode: stat.st_ino as u64,
                links: stat.st_nlink as u64,
                size: stat.st_size.max(0) as u64,
                blocks: stat.st_blocks.max(0) as u64,
                changed: (stat.st_ctime as i64, stat.st_ctime_nsec as i64),
                modified: (stat.st_mtime as i64, stat.st_mtime_nsec as i64),
            }
        }
    }

    #[derive(Debug)]
    struct Entry {
        identity: Identity,
        file: StorageFile,
    }

    #[derive(Default)]
    struct Dependencies {
        required: BTreeMap<PathBuf, StorageCategory>,
        external_sources: BTreeSet<PathBuf>,
    }

    fn dependencies(project: &Project) -> Result<Dependencies> {
        use StorageCategory::*;
        let photos = package::photos(&project.db)?;
        let references = project.references()?;
        let mut deps = Dependencies::default();
        for path in package::dependencies(&project.root, &project.db, &photos, &references)? {
            let category = match path
                .components()
                .next()
                .and_then(|c| c.as_os_str().to_str())
            {
                Some(package::DATABASE) => Database,
                Some("originals") => References,
                Some("developed-v1") => RawDevelopment,
                Some("masks-v1") => Masks,
                Some("vision-v1") => SemanticAnalysis,
                Some("watermarks-v1") => Watermarks,
                Some("external") => ExternalPatches,
                _ => {
                    return Err(Error::new(
                        ErrorCode::InvalidProject,
                        "unsupported dependency",
                    ));
                }
            };
            deps.required.insert(path, category);
        }
        for photo in photos.iter() {
            if photo.mode == ImportMode::Copy {
                let path = Path::new("originals").join(&photo.asset_hash);
                if photo.original_path != path {
                    return Err(Error::new(
                        ErrorCode::InvalidProject,
                        "invalid original path",
                    ));
                }
                deps.required.insert(path, Originals);
            }
        }
        for (photo, category) in photos.iter().map(|photo| (photo, Originals)).chain(
            references
                .iter()
                .map(|reference| (&reference.photo, References)),
        ) {
            if photo.mode == ImportMode::Reference {
                let path = photo
                    .original_path
                    .canonicalize()
                    .unwrap_or_else(|_| photo.original_path.clone());
                if let Ok(relative) = path.strip_prefix(&project.root) {
                    deps.required.insert(relative.to_owned(), category);
                } else {
                    deps.external_sources.insert(path);
                }
                let copy = Path::new("originals").join(&photo.asset_hash);
                if !project.root.join(&copy).exists() {
                    deps.required.remove(&copy);
                }
            }
        }
        for preparation in package::records::<crate::ExternalPreparation>(
            &project.db,
            "SELECT record FROM external_preparations",
        )? {
            for candidate in preparation.candidates {
                deps.required.insert(candidate.asset.path, Candidates);
            }
        }
        Ok(deps)
    }

    fn classification(
        root: &Path,
        path: &Path,
        kind: FileType,
        deps: &Dependencies,
        abandoned_workspace: bool,
    ) -> (StorageCategory, StorageRetention, &'static str) {
        use StorageCategory::*;
        use StorageRetention::{Orphan, Rebuildable, Required, Retained};
        if kind != FileType::RegularFile {
            return (
                Unknown,
                StorageRetention::Unknown,
                "unsafe or non-regular filesystem entry",
            );
        }
        if let Some(&category) = deps.required.get(path) {
            return (category, Required, "full-history project dependency");
        }
        let Some(value) = path.to_str().filter(|_| package::normal_path(path)) else {
            return (Unknown, StorageRetention::Unknown, "unsupported path");
        };
        let parts: Vec<_> = value.split('/').collect();
        match parts.as_slice() {
            ["project.sqlite3-journal" | "project.sqlite3-wal" | "project.sqlite3-shm"] => {
                (Database, Required, "SQLite transaction state")
            }
            [RENDER_CACHE | REVIEW_CACHE | INSPECTION, "budget.lock"]
            | ["vision-v1", "active.lock"] => (Locks, Retained, "shared storage coordination"),
            ["job-locks", name] if Uuid::parse_str(name).is_ok() => {
                (Locks, Retained, "resumable job coordination")
            }
            [RENDER_CACHE, name] if cache_name(RENDER_CACHE, name) => (
                RenderCache,
                Rebuildable,
                "render stage can be reconstructed",
            ),
            [REVIEW_CACHE, name] if cache_name(REVIEW_CACHE, name) => (
                ReviewCache,
                Rebuildable,
                "review result can be reconstructed",
            ),
            [INSPECTION, name] if inspection_name(name) => (
                Inspection,
                StorageRetention::Temporary,
                "automatic review evidence can be regenerated",
            ),
            [dir, name] if managed_stage_dir(dir) && stage_name(name) => (
                StorageCategory::Temporary,
                StorageRetention::Temporary,
                "abandoned OpenRetouch staging file",
            ),
            ["external", id, name] if Uuid::parse_str(id).is_ok() && stage_name(name) => (
                StorageCategory::Temporary,
                StorageRetention::Temporary,
                "abandoned external staging file",
            ),
            _ if abandoned_workspace => (
                StorageCategory::Temporary,
                StorageRetention::Temporary,
                "abandoned OpenRetouch workspace output",
            ),
            ["originals", digest] if package::is_digest(digest) => {
                (Originals, Retained, "project-owned original")
            }
            ["watermarks-v1", digest] if package::is_digest(digest) => {
                (Watermarks, Retained, "registered watermark may be reused")
            }
            ["review-artifacts-v1", name] if name.ends_with(".png") => (
                Deliverables,
                Retained,
                "legacy review output with ambiguous ownership",
            ),
            [.., name] if inspection_name(name) => (
                Deliverables,
                Retained,
                "explicit or legacy evidence outside managed inspection storage",
            ),
            ["developed-v1", name] if name.ends_with(".json") || name.ends_with(".lock") => {
                (RawDevelopment, Retained, "RAW development index or lock")
            }
            ["developed-v1", name] if name.strip_suffix(".tif").is_some_and(package::is_digest) => {
                (RawDevelopment, Retained, "legacy RAW materialization")
            }
            ["vision-v1", digest]
                if verified_digest(root, path, digest, |file| {
                    file.metadata()
                        .is_ok_and(|metadata| crate::vision::frozen_grid_size(metadata.len()))
                }) =>
            {
                (
                    Orphans,
                    Orphan,
                    "verified semantic asset outside the full-history closure",
                )
            }
            ["developed-v1", name]
                if name
                    .strip_prefix("tiff-")
                    .and_then(|s| s.strip_suffix(".tif"))
                    .is_some_and(|digest| verified_digest(root, path, digest, is_tiff)) =>
            {
                (
                    Orphans,
                    Orphan,
                    "verified RAW asset outside the full-history closure",
                )
            }
            _ => (
                Unknown,
                StorageRetention::Unknown,
                "ownership or dependencies are uncertain",
            ),
        }
    }

    fn verified_digest(
        root: &Path,
        path: &Path,
        digest: &str,
        format: impl Fn(&mut File) -> bool,
    ) -> bool {
        if !package::is_digest(digest) {
            return false;
        }
        let Ok(mut file) = package::open_regular(root, path) else {
            return false;
        };
        format(&mut file)
            && crate::project::hash_file(&mut file).is_ok_and(|actual| actual == digest)
    }

    fn is_tiff(file: &mut File) -> bool {
        use std::io::Read;
        let mut magic = [0; 4];
        file.read_exact(&mut magic).is_ok()
            && matches!(
                &magic,
                b"II\x2a\0" | b"MM\0\x2a" | b"II\x2b\0" | b"MM\0\x2b"
            )
    }

    fn managed_stage_dir(dir: &str) -> bool {
        matches!(
            dir,
            RENDER_CACHE
                | REVIEW_CACHE
                | INSPECTION
                | "originals"
                | "developed-v1"
                | "vision-v1"
                | "masks-v1"
                | "watermarks-v1"
        )
    }

    fn stage_name(name: &str) -> bool {
        name.strip_prefix(TEMP_PREFIX).is_some_and(|suffix| {
            suffix.len() == 6 && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
        })
    }

    fn workspace_output(path: &Path) -> bool {
        let Some(value) = path.to_str() else {
            return false;
        };
        let parts: Vec<_> = value.split('/').collect();
        match parts.as_slice() {
            ["developed-v1", workspace, name] if stage_name(workspace) => {
                matches!(*name, "settings.pp3" | "developed.tif")
                    || name
                        .strip_prefix("source.")
                        .is_some_and(crate::raw::supported_extension)
            }
            ["vision-v1", workspace, name] if stage_name(workspace) => {
                matches!(
                    *name,
                    "input.json" | "photo.png" | "results.json" | "classes.f32" | "worker.log"
                ) || name
                    .strip_prefix("subject-")
                    .and_then(|s| s.strip_suffix(".f32"))
                    .is_some_and(|s| s.parse::<u32>().is_ok())
            }
            _ => false,
        }
    }

    fn directory_at(parent: &File, name: &OsStr) -> io::Result<File> {
        Ok(File::from(openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?))
    }

    fn inventory(
        directory: &File,
        base: &Path,
        device: u64,
        root: &Path,
        deps: &Dependencies,
        entries: &mut Vec<Entry>,
    ) -> io::Result<()> {
        for entry in Dir::read_from(directory)? {
            let entry = entry?;
            let name = OsStr::from_bytes(entry.file_name().to_bytes());
            if name == "." || name == ".." {
                continue;
            }
            let path = base.join(name);
            let stat = match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => stat,
                Err(rustix::io::Errno::NOENT) => continue,
                Err(error) => return Err(error.into()),
            };
            let kind = FileType::from_raw_mode(stat.st_mode);
            let identity = Identity::from(stat);
            if kind == FileType::Directory && identity.device == device {
                match directory_at(directory, name) {
                    Ok(child) => inventory(&child, &path, device, root, deps, entries)?,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                }
                continue;
            }
            let (mut category, mut retention, mut reason) =
                classification(root, &path, kind, deps, workspace_output(&path));
            if identity.device != device {
                (category, retention, reason) = (
                    StorageCategory::Unknown,
                    StorageRetention::Unknown,
                    "entry is on another filesystem",
                );
            }
            let file = StorageFile {
                path: PathBuf::from(path.to_string_lossy().into_owned()),
                category,
                retention,
                logical_bytes: identity.size,
                allocated_bytes: identity.blocks.saturating_mul(512),
                eligible: false,
                reason,
            };
            entries.push(Entry { identity, file });
        }
        Ok(())
    }

    fn increment(usage: &mut StorageUsage, file: &StorageFile, add_bytes: bool) {
        usage.files += 1;
        if add_bytes {
            usage.logical_bytes += file.logical_bytes;
            usage.allocated_bytes += file.allocated_bytes;
        }
    }

    fn report(
        project: &Project,
        root: &File,
        options: &CleanupOptions,
        conflict: Option<String>,
    ) -> Result<(StorageReport, Vec<Entry>)> {
        let deps = dependencies(project)?;
        let mut entries = Vec::new();
        let device = Identity::from(rustix::fs::fstat(root).map_err(io::Error::from)?).device;
        inventory(
            root,
            Path::new(""),
            device,
            &project.root,
            &deps,
            &mut entries,
        )?;
        entries.sort_by_key(|entry| (entry.file.category, entry.file.path.clone()));
        let mut report = StorageReport {
            project_id: project.info()?.id,
            total: StorageUsage::default(),
            eligible: StorageUsage::default(),
            categories: BTreeMap::new(),
            external_sources: deps.external_sources.len() as u64,
            conflicts: conflict.into_iter().collect(),
            files: None,
        };
        for path in deps.required.keys() {
            if let Err(error) = package::open_regular(&project.root, path) {
                report
                    .conflicts
                    .push(format!("required file {}: {error}", path.display()));
            }
        }
        let mut inodes = BTreeSet::new();
        let mut removed = Vec::new();
        let selected = |category: StorageCategory| {
            if options.categories.is_empty() {
                category != StorageCategory::Orphans
            } else {
                options.categories.contains(&category)
            }
        };
        for mut entry in entries {
            let file = &mut entry.file;
            let disposable = file.category.disposable();
            if disposable {
                if options.preserve_categories.contains(&file.category)
                    || options
                        .preserve
                        .iter()
                        .any(|path| file.path.starts_with(path))
                {
                    file.reason = "explicitly preserved by caller";
                } else if entry.identity.links != 1 {
                    file.reason = "hard link is shared or link count is unavailable";
                } else if selected(file.category) {
                    // A conflicted inventory is informative but grants no deletion authority.
                    file.eligible = report.conflicts.is_empty();
                    if !file.eligible {
                        file.reason = "cleanup is blocked";
                    }
                } else if file.category == StorageCategory::Orphans {
                    file.reason =
                        "verified asset outside the full-history closure; opt-in required";
                } else {
                    file.reason = "category was not selected";
                }
            }
            let add_bytes = inodes.insert((entry.identity.device, entry.identity.inode));
            let category = report.categories.entry(file.category).or_default();
            increment(&mut category.usage, file, add_bytes);
            increment(
                category.retention.entry(file.retention).or_default(),
                file,
                add_bytes,
            );
            increment(&mut report.total, file, add_bytes);
            if file.eligible {
                increment(&mut category.eligible, file, add_bytes);
                increment(&mut report.eligible, file, add_bytes);
            }
            if options.details {
                report.files.get_or_insert_with(Vec::new).push(file.clone());
            }
            if file.eligible {
                removed.push(entry);
            }
        }
        if options.details {
            report.files.get_or_insert_with(Vec::new);
        }
        Ok((report, removed))
    }

    fn plan_id(project: &Project, options: &CleanupOptions, entries: &[Entry]) -> Result<String> {
        let mut hash = blake3::Hasher::new();
        hash.update(b"openretouch-cleanup-plan-v1");
        hash.update(project.root.as_os_str().as_bytes());
        hash.update(&project.db.serialize("main")?);
        hash.update(&serde_json::to_vec(&(
            &options.categories,
            &options.preserve_categories,
            &options.preserve,
        ))?);
        for entry in entries {
            let file = &entry.file;
            hash.update(&serde_json::to_vec(&(&file.path, file.category))?);
            let identity = &entry.identity;
            for value in [
                identity.device,
                identity.inode,
                identity.links,
                identity.size,
                identity.blocks,
            ] {
                hash.update(&value.to_le_bytes());
            }
            for value in [
                identity.changed.0,
                identity.changed.1,
                identity.modified.0,
                identity.modified.1,
            ] {
                hash.update(&value.to_le_bytes());
            }
        }
        Ok(hash.finalize().to_string())
    }

    fn remove(root: &File, entry: &Entry) -> io::Result<()> {
        let path = &entry.file.path;
        if !package::normal_path(path) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "unsafe path"));
        }
        let (name, parents) = path
            .components()
            .collect::<Vec<_>>()
            .split_last()
            .map(|(name, parents)| (*name, parents.to_owned()))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty path"))?;
        let mut directory = root.try_clone()?;
        for part in parents {
            let Component::Normal(name) = part else {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "unsafe path"));
            };
            directory = directory_at(&directory, name)?;
        }
        let name = name.as_os_str();
        let stat = statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
            || Identity::from(stat) != entry.identity
        {
            return Err(io::Error::other("entry changed after planning"));
        }
        unlinkat(&directory, name, AtFlags::empty())?;
        // A crash here leaves either version of this directory entry safe for the project.
        let _ = directory.sync_all();
        Ok(())
    }

    fn check_options(options: &CleanupOptions) -> Result<()> {
        if options.categories.iter().any(|c| !c.disposable()) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "cleanup categories must be disposable",
            ));
        }
        if options.preserve.iter().any(|p| !package::normal_path(p)) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "preserve paths must be project-relative without parent traversal",
            ));
        }
        Ok(())
    }

    pub(super) fn plan(path: &Path, options: &CleanupOptions, bind: bool) -> Result<CleanupPlan> {
        check_options(options)?;
        let (project, conflict) = Project::open_storage(path, false)?;
        let root = project.storage_handle()?;
        let _snapshot = project.db.unchecked_transaction()?;
        let (storage, entries) = report(&project, &root, options, conflict)?;
        let plan_id = (bind && storage.conflicts.is_empty())
            .then(|| plan_id(&project, options, &entries))
            .transpose()?;
        Ok(CleanupPlan { storage, plan_id })
    }

    pub(super) fn apply(
        path: &Path,
        options: &CleanupOptions,
        confirmation: &str,
    ) -> Result<CleanupResult> {
        check_options(options)?;
        let (project, _) = Project::open_storage(path, true)?;
        let database = rusqlite::Connection::open_with_flags(
            project.root.join(package::DATABASE),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        database.busy_timeout(std::time::Duration::ZERO)?;
        let _database_lock = rusqlite::Transaction::new_unchecked(
            &database,
            rusqlite::TransactionBehavior::Immediate,
        )
        .map_err(|error| {
            if matches!(
                error.sqlite_error_code(),
                Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
            ) {
                Error::new(
                    ErrorCode::JobConflict,
                    "another operation is writing the project database",
                )
            } else {
                error.into()
            }
        })?;
        let root = project.storage_handle()?;
        let snapshot = project.db.unchecked_transaction()?;
        let (before, entries) = report(&project, &root, options, None)?;
        if !before.conflicts.is_empty() {
            return Err(Error::new(
                ErrorCode::InvalidProject,
                before.conflicts.join("; "),
            ));
        }
        if plan_id(&project, options, &entries)? != confirmation {
            return Err(Error::new(
                ErrorCode::RevisionConflict,
                "cleanup plan is out of date or its options changed. Run a new dry-run.",
            ));
        }
        drop(snapshot);

        // Package and project validators cover the full retained history and check its assets.
        project.validate()?;
        let mut result = CleanupResult {
            plan_id: confirmation.into(),
            reclaimed: StorageUsage::default(),
            before: before.total,
            after: StorageUsage::default(),
            skipped: Vec::new(),
            removed: options.details.then(Vec::new),
            preserved: BTreeMap::new(),
            integrity: None,
            integrity_error: None,
        };
        for entry in entries {
            match remove(&root, &entry) {
                Ok(()) => {
                    increment(&mut result.reclaimed, &entry.file, true);
                    if let Some(removed) = &mut result.removed {
                        removed.push(entry.file.path);
                    }
                }
                Err(error) => result.skipped.push(CleanupSkipped {
                    path: entry.file.path,
                    reason: error.to_string(),
                }),
            }
        }
        let (after, _) = report(&project, &root, &CleanupOptions::default(), None)?;
        result.after = after.total;
        result.preserved = after.categories;
        match project.validate() {
            Ok(validation) => result.integrity = Some(validation),
            Err(error) => result.integrity_error = Some(error),
        }
        Ok(result)
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        use std::fs;

        #[test]
        fn interrupted_unlinks_leave_a_valid_project_and_require_a_fresh_plan() {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("interrupted.orp");
            Project::create(&path, None).unwrap();
            let cache = path.join(RENDER_CACHE);
            fs::create_dir(&cache).unwrap();
            for name in ["a".repeat(64), "b".repeat(64)] {
                fs::write(cache.join(name), b"broken but disposable").unwrap();
            }
            let semantic = path.join("vision-v1");
            fs::create_dir(&semantic).unwrap();
            let bytes = vec![0; 256 * 256 * size_of::<f32>()];
            let digest = blake3::hash(&bytes).to_string();
            let orphan = semantic.join(&digest);
            fs::write(&orphan, bytes).unwrap();
            let unknown = semantic.join(blake3::hash(b"unverified file").to_string());
            fs::write(&unknown, b"unverified file").unwrap();

            let options = CleanupOptions::default();
            let (project, conflict) = Project::open_storage(&path, true).unwrap();
            let root = project.storage_handle().unwrap();
            let (_, entries) = report(&project, &root, &options, conflict).unwrap();
            let stale = plan_id(&project, &options, &entries).unwrap();
            assert_eq!(entries.len(), 2);
            remove(&root, &entries[0]).unwrap();
            // Simulate a process exiting between successive unlinks.
            drop(root);
            drop(project);
            assert!(Project::open(&path).unwrap().validate().is_ok());
            let mut database = rusqlite::Connection::open(path.join(package::DATABASE)).unwrap();
            let held = database
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .unwrap();
            assert_eq!(
                apply(&path, &options, &stale).unwrap_err().code,
                ErrorCode::JobConflict
            );
            held.rollback().unwrap();
            assert_eq!(
                apply(&path, &options, &stale).unwrap_err().code,
                ErrorCode::RevisionConflict
            );
            let mut options = CleanupOptions {
                categories: BTreeSet::from([
                    StorageCategory::Orphans,
                    StorageCategory::RenderCache,
                ]),
                ..Default::default()
            };
            options.details = true;
            let plan = plan(&path, &options, true).unwrap();
            assert_eq!(plan.storage.eligible.files, 2);
            let result = apply(&path, &options, plan.plan_id.as_deref().unwrap()).unwrap();
            assert!(result.integrity.is_some());
            assert_eq!(result.reclaimed.files, 2);
            assert!(!orphan.exists());
            assert!(unknown.is_file());
        }
    }
}

impl Project {
    pub fn storage_size(path: &Path, details: bool) -> Result<StorageReport> {
        let options = CleanupOptions {
            details,
            ..Default::default()
        };
        Ok(storage_plan(path, &options, false)?.storage)
    }

    pub fn plan_cleanup(path: &Path, options: &CleanupOptions) -> Result<CleanupPlan> {
        storage_plan(path, options, true)
    }

    pub fn clean_storage(
        path: &Path,
        options: &CleanupOptions,
        plan_id: &str,
    ) -> Result<CleanupResult> {
        #[cfg(any(target_vendor = "apple", target_os = "linux"))]
        return supported::apply(path, options, plan_id);
        #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
        {
            let _ = (path, options, plan_id);
            Err(Error::new(
                ErrorCode::Unsupported,
                "safe cleanup requires macOS or Linux",
            ))
        }
    }
}

fn storage_plan(path: &Path, options: &CleanupOptions, bind: bool) -> Result<CleanupPlan> {
    #[cfg(any(target_vendor = "apple", target_os = "linux"))]
    return supported::plan(path, options, bind);
    #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
    {
        let _ = (path, options, bind);
        Err(Error::new(
            ErrorCode::Unsupported,
            "storage inspection requires macOS or Linux",
        ))
    }
}
