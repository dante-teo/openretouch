use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Write},
    path::{Component, Path, PathBuf},
};

use rusqlite::{Connection, OpenFlags, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;

use crate::{
    Error, ErrorCode, ExternalPreparation, Graph, ImportMode, Photo, Project, RawDevelopment,
    ReferenceImage, ResolvedMask, Result, VisionAnalysis,
    project::{
        PHOTO_COLUMNS, check_suffix, hash_file, path_text, publish_project, row_photo, sync_dir,
    },
};

pub(crate) const DATABASE: &str = "project.sqlite3";
const MANIFEST: &str = "openretouch-package.json";

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PackageEntry {
    pub path: PathBuf,
    pub bytes: u64,
    pub blake3: String,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageScope {
    #[default]
    FullHistory,
    CurrentRevisionOnly,
}

impl PackageScope {
    fn is_full(&self) -> bool {
        *self == Self::FullHistory
    }
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PackageManifest {
    pub version: u32,
    pub project_id: Uuid,
    pub project_schema: u32,
    pub files: Vec<PackageEntry>,
    #[serde(default, skip_serializing_if = "PackageScope::is_full")]
    pub scope: PackageScope,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub support_revisions: u64,
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::InvalidProject, message)
}

pub(crate) fn is_digest(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn normal_path(path: &Path) -> bool {
    let Some(text) = path.to_str() else {
        return false;
    };
    !text.contains('\\')
        && !text.contains(':')
        && text
            .split('/')
            .all(|part| !part.is_empty() && !matches!(part, "." | ".."))
}

fn manifest_path_allowed(path: &Path) -> bool {
    if !normal_path(path) {
        return false;
    }
    let parts: Vec<_> = path
        .to_str()
        .expect("normal UTF-8 path")
        .split('/')
        .collect();
    match parts.as_slice() {
        [DATABASE] => true,
        [
            "originals" | "masks-v1" | "vision-v1" | "watermarks-v1",
            digest,
        ] => is_digest(digest),
        ["developed-v1", name] => name
            .strip_suffix(".tif")
            .is_some_and(|stem| is_digest(stem.strip_prefix("tiff-").unwrap_or(stem))),
        ["external", id, name] => Uuid::parse_str(id).is_ok() && !name.starts_with('.'),
        _ => false,
    }
}

#[cfg(any(target_vendor = "apple", target_os = "linux"))]
pub(crate) fn open_regular(root: &Path, relative: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, openat};
    let mut parent = Project::read_directory(root)?;
    let mut components = relative.components().peekable();
    while let Some(component) = components.next() {
        let Component::Normal(name) = component else {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "unsafe path"));
        };
        let mut flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        if components.peek().is_some() {
            flags |= OFlags::DIRECTORY;
        }
        parent = File::from(openat(&parent, name, flags, Mode::empty())?);
    }
    if !parent.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    Ok(parent)
}

#[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
pub(crate) fn open_regular(_root: &Path, _relative: &Path) -> io::Result<File> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "safe package access requires macOS or Linux",
    ))
}

fn file_at(root: &Path, relative: &Path) -> Result<File> {
    open_regular(root, relative)
        .map_err(|e| invalid(format!("package dependency {}: {e}", relative.display())))
}

pub(crate) fn records<T: DeserializeOwned>(db: &Connection, sql: &str) -> Result<Vec<T>> {
    let mut query = db.prepare(sql)?;
    query
        .query_map([], |row| row.get::<_, String>(0))?
        .map(|row| Ok(serde_json::from_str(&row?)?))
        .collect()
}

fn add_digest(deps: &mut BTreeSet<PathBuf>, dir: &str, digest: &str) -> Result<()> {
    if !is_digest(digest) {
        return Err(invalid(format!("invalid {dir} asset digest")));
    }
    deps.insert(Path::new(dir).join(digest));
    Ok(())
}

fn add_raw(deps: &mut BTreeSet<PathBuf>, root: &Path, raw: &RawDevelopment) -> Result<()> {
    if !is_digest(&raw.tiff_blake3) || !is_digest(&raw.dependency_blake3) {
        return Err(invalid("invalid RAW dependency digest"));
    }
    let current = Path::new("developed-v1").join(format!("tiff-{}.tif", raw.tiff_blake3));
    let path = match open_regular(root, &current) {
        Ok(_) => current,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Path::new("developed-v1").join(format!("{}.tif", raw.dependency_blake3))
        }
        Err(error) => return Err(invalid(format!("{}: {error}", current.display()))),
    };
    deps.insert(path);
    Ok(())
}

pub(crate) fn dependencies(
    root: &Path,
    db: &Connection,
    photos: &[Photo],
    references: &[ReferenceImage],
) -> Result<BTreeSet<PathBuf>> {
    let mut deps = BTreeSet::from([PathBuf::from(DATABASE)]);
    for photo in photos
        .iter()
        .chain(references.iter().map(|item| &item.photo))
    {
        add_digest(&mut deps, "originals", &photo.asset_hash)?;
        if let Some(development) = &photo.raw_baseline {
            add_raw(&mut deps, root, development)?;
        }
    }
    for graph in records::<Graph>(db, "SELECT graph FROM revisions")? {
        if let Some(development) = &graph.raw_develop {
            add_raw(&mut deps, root, development)?;
        }
    }
    for mask in records::<ResolvedMask>(db, "SELECT record FROM resolved_masks")? {
        add_digest(&mut deps, "masks-v1", &mask.asset_blake3)?;
    }
    for analysis in records::<VisionAnalysis>(db, "SELECT record FROM vision_analyses")? {
        add_digest(&mut deps, "vision-v1", &analysis.semantic_margins.blake3)?;
        for subject in analysis.subjects {
            add_digest(&mut deps, "vision-v1", &subject.mask_logits.blake3)?;
        }
    }
    for preparation in
        records::<ExternalPreparation>(db, "SELECT record FROM external_preparations")?
    {
        let dir = Path::new("external").join(preparation.id.to_string());
        deps.insert(dir.join("manifest.json"));
        for asset in preparation.assets() {
            if !asset.path.starts_with(&dir) || !manifest_path_allowed(&asset.path) {
                return Err(invalid("unsafe external dependency path"));
            }
            deps.insert(asset.path.clone());
        }
    }
    for preset in records::<crate::ExportPreset>(db, "SELECT record FROM export_presets")? {
        for mark in preset.options.watermarks {
            deps.insert(crate::watermark::relative_path(&mark.asset)?);
        }
    }
    Ok(deps)
}

pub(crate) fn photos(db: &Connection) -> Result<Vec<Photo>> {
    Ok(db
        .prepare(&format!("SELECT {PHOTO_COLUMNS} FROM photos"))?
        .query_map([], row_photo)?
        .collect::<rusqlite::Result<_>>()?)
}

fn copy_file(mut source: File, destination: &Path) -> Result<File> {
    fs::create_dir_all(destination.parent().expect("asset has a directory"))?;
    let mut output = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(destination)?;
    io::copy(&mut source, &mut output)?;
    output.sync_all()?;
    Ok(output)
}

fn describe(path: PathBuf, mut file: File) -> Result<PackageEntry> {
    Ok(PackageEntry {
        path,
        bytes: file.metadata()?.len(),
        blake3: hash_file(&mut file)?,
    })
}

fn publication_path(path: &Path) -> Result<PathBuf> {
    path_text(path)?;
    let absolute = std::path::absolute(path)?;
    let name = absolute.file_name().ok_or_else(|| {
        Error::new(
            ErrorCode::InvalidArgument,
            "destination needs a directory name",
        )
    })?;
    let destination = absolute
        .parent()
        .expect("absolute destination")
        .canonicalize()?
        .join(name);
    match destination.symlink_metadata() {
        Ok(_) => Err(Error::new(
            ErrorCode::AlreadyExists,
            format!("{} already exists", destination.display()),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(destination),
        Err(error) => Err(error.into()),
    }
}

fn publish(stage: &Path, destination: &Path, files: &[PackageEntry]) -> Result<()> {
    let mut directories = BTreeSet::new();
    directories.insert(stage.join("originals"));
    for entry in files {
        let mut dir = stage.join(&entry.path);
        while let Some(parent) = dir.parent().filter(|parent| *parent != stage) {
            directories.insert(parent.to_owned());
            dir = parent.to_owned();
        }
    }
    for dir in directories.iter().rev() {
        sync_dir(dir)?;
    }
    sync_dir(stage)?;
    publish_project(stage, destination).map_err(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists {
            Error::new(
                ErrorCode::AlreadyExists,
                format!("{} already exists", destination.display()),
            )
        } else {
            e.into()
        }
    })?;
    sync_dir(destination.parent().expect("absolute destination"))
}

fn read_manifest(root: &Path) -> Result<PackageManifest> {
    let file = file_at(root, Path::new(MANIFEST))?;
    if file.metadata()?.len() > 32 * 1024 * 1024 {
        return Err(invalid("package manifest is too large"));
    }
    let manifest: PackageManifest = serde_json::from_reader(BufReader::new(file))
        .map_err(|e| invalid(format!("invalid package manifest: {e}")))?;
    if !matches!(
        (manifest.version, manifest.scope),
        (1, PackageScope::FullHistory) | (2, PackageScope::CurrentRevisionOnly)
    ) {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "unsupported package version",
        ));
    }
    let mut paths = BTreeSet::new();
    for entry in &manifest.files {
        if !manifest_path_allowed(&entry.path)
            || !is_digest(&entry.blake3)
            || !paths.insert(&entry.path)
        {
            return Err(invalid(format!(
                "invalid or duplicate package entry {}",
                entry.path.display()
            )));
        }
    }
    if !paths.contains(&PathBuf::from(DATABASE)) {
        return Err(invalid("package database is missing from the manifest"));
    }
    Ok(manifest)
}

fn check_entry(entry: &PackageEntry, mut file: File) -> Result<()> {
    if file.metadata()?.len() != entry.bytes || hash_file(&mut file)? != entry.blake3 {
        return Err(invalid(format!(
            "package dependency {} has changed",
            entry.path.display()
        )));
    }
    Ok(())
}

fn validate_snapshot(root: &Path, manifest: &PackageManifest) -> Result<()> {
    for suffix in ["-journal", "-wal", "-shm"] {
        if !matches!(root.join(format!("{DATABASE}{suffix}")).symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound)
        {
            return Err(invalid("package contains an unexpected SQLite sidecar"));
        }
    }
    let db = Connection::open_with_flags(root.join(DATABASE), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let project = Project {
        root: root.to_owned(),
        db,
        _access: Project::lock_access(root, false)?,
        render_execution: Default::default(),
        render_mask: Default::default(),
    };
    let schema: u32 = project
        .db
        .pragma_query_value(None, "user_version", |row| row.get(0))?;
    let application: u32 = project
        .db
        .pragma_query_value(None, "application_id", |row| row.get(0))?;
    if application != crate::project::APPLICATION_ID
        || schema != manifest.project_schema
        || !(9..=crate::project::SCHEMA_VERSION).contains(&schema)
        || (manifest.scope == PackageScope::CurrentRevisionOnly && schema < 10)
        || project.info()?.id != manifest.project_id
    {
        return Err(invalid(
            "package database identity or schema does not match",
        ));
    }
    let photos = photos(&project.db)?;
    let references = project.references()?;
    for photo in photos
        .iter()
        .chain(references.iter().map(|item| &item.photo))
    {
        if photo.mode != ImportMode::Copy
            || photo.original_path != Path::new("originals").join(&photo.asset_hash)
        {
            return Err(invalid("package contains a nonportable original path"));
        }
    }
    let expected = dependencies(root, &project.db, &photos, &references)?;
    let listed: BTreeSet<_> = manifest
        .files
        .iter()
        .map(|entry| entry.path.clone())
        .collect();
    if expected != listed {
        return Err(invalid(
            "package manifest does not match the dependencies in its database",
        ));
    }
    if manifest.scope == PackageScope::CurrentRevisionOnly {
        crate::package_current::validate(&project.db, &photos, manifest.support_revisions)?;
    }
    project.validate()?;
    Ok(())
}

impl Project {
    pub fn package(&self, destination: &Path) -> Result<PackageManifest> {
        self.package_with_scope(destination, PackageScope::FullHistory)
    }

    pub fn package_with_scope(
        &self,
        destination: &Path,
        scope: PackageScope,
    ) -> Result<PackageManifest> {
        let destination = publication_path(destination)?;
        if destination.starts_with(&self.root) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "package must be outside the project",
            ));
        }
        let stage = tempfile::Builder::new()
            .prefix(".openretouch-package-")
            .tempdir_in(destination.parent().expect("absolute destination"))?;
        fs::create_dir(stage.path().join("originals"))?;
        let database = stage.path().join(DATABASE);
        self.db.execute("VACUUM INTO ?1", [path_text(&database)?])?;
        let mut db = Connection::open(&database)?;
        let photos = photos(&db)?;
        let mut references: Vec<ReferenceImage> =
            records(&db, "SELECT record FROM reference_images")?;
        db.pragma_update(None, "foreign_keys", true)?;
        let tx = db.transaction()?;
        tx.pragma_update(None, "defer_foreign_keys", true)?;
        let support_revisions = if scope == PackageScope::CurrentRevisionOnly {
            crate::package_current::prune(&tx, &photos)?
        } else {
            0
        };
        let deps = dependencies(&self.root, &tx, &photos, &references)?;
        tx.execute_batch("PRAGMA secure_delete=ON; DELETE FROM jobs; DELETE FROM batch_photos; DELETE FROM batches; DELETE FROM requests; DELETE FROM vision_installations;")?;
        let mut originals = BTreeSet::new();
        for photo in photos
            .iter()
            .chain(references.iter().map(|item| &item.photo))
        {
            if originals.insert(photo.asset_hash.clone()) {
                let path = Path::new("originals").join(&photo.asset_hash);
                let source = match photo.mode {
                    ImportMode::Copy if photo.original_path == path => file_at(&self.root, &path)?,
                    ImportMode::Copy => return Err(invalid("invalid project original path")),
                    ImportMode::Reference => self.open_verified_source(photo)?,
                };
                let mut copied = copy_file(source, &stage.path().join(&path))?;
                if hash_file(&mut copied)? != photo.asset_hash {
                    return Err(Error::new(
                        ErrorCode::SourceModified,
                        format!("original {} changed during packaging", photo.id),
                    ));
                }
            }
        }
        for photo in &photos {
            tx.execute(
                "UPDATE photos SET mode='copy', source_path=?1 WHERE id=?2",
                params![
                    format!("originals/{}", photo.asset_hash),
                    photo.id.to_string()
                ],
            )?;
        }
        for reference in &mut references {
            reference.photo.mode = ImportMode::Copy;
            reference.photo.original_path =
                Path::new("originals").join(&reference.photo.asset_hash);
            tx.execute(
                "UPDATE reference_images SET record=?1 WHERE id=?2",
                params![serde_json::to_string(reference)?, reference.id.to_string(),],
            )?;
        }
        tx.commit()?;
        db.execute_batch("VACUUM")?;
        let project_schema = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let project_id: String = db.query_row("SELECT id FROM project", [], |row| row.get(0))?;
        let project_id = Uuid::parse_str(&project_id)
            .map_err(|e| invalid(format!("invalid project ID: {e}")))?;
        drop(db);
        File::open(&database)?.sync_all()?;
        let mut files = Vec::with_capacity(deps.len());
        for relative in deps {
            let file = if relative == Path::new(DATABASE) || relative.starts_with("originals") {
                file_at(stage.path(), &relative)?
            } else {
                copy_file(
                    file_at(&self.root, &relative)?,
                    &stage.path().join(&relative),
                )?
            };
            files.push(describe(relative, file)?);
        }
        let manifest = PackageManifest {
            version: if scope.is_full() { 1 } else { 2 },
            project_id,
            project_schema,
            files,
            scope,
            support_revisions,
        };
        validate_snapshot(stage.path(), &manifest)?;
        let mut file = File::create(stage.path().join(MANIFEST))?;
        serde_json::to_writer_pretty(&mut file, &manifest)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        publish(stage.path(), &destination, &manifest.files)?;
        Ok(manifest)
    }

    pub fn validate_package(package: &Path) -> Result<PackageManifest> {
        let root = package.canonicalize()?;
        let manifest = read_manifest(&root)?;
        for entry in &manifest.files {
            check_entry(entry, file_at(&root, &entry.path)?)?;
        }
        validate_snapshot(&root, &manifest)?;
        Ok(manifest)
    }

    pub fn restore_package(package: &Path, destination: &Path) -> Result<crate::ProjectInfo> {
        check_suffix(destination)?;
        let destination = publication_path(destination)?;
        let package = package.canonicalize()?;
        if destination.starts_with(&package) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "restore outside the package directory",
            ));
        }
        let manifest = read_manifest(&package)?;
        let stage = tempfile::Builder::new()
            .prefix(".openretouch-restore-")
            .tempdir_in(destination.parent().expect("absolute destination"))?;
        fs::create_dir(stage.path().join("originals"))?;
        for entry in &manifest.files {
            let input = file_at(&package, &entry.path)?;
            if input.metadata()?.len() != entry.bytes {
                return Err(invalid(format!(
                    "package dependency {} has changed size",
                    entry.path.display()
                )));
            }
            let output = copy_file(input, &stage.path().join(&entry.path))?;
            check_entry(entry, output)?;
        }
        validate_snapshot(stage.path(), &manifest)?;
        publish(stage.path(), &destination, &manifest.files)?;
        Self::open(&destination)?.info()
    }
}
