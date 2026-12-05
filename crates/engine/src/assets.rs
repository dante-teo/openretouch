use std::{
    collections::BTreeSet,
    fs::File,
    io,
    path::{Component, Path, PathBuf},
};

use rusqlite::Connection;
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::{
    Error, ErrorCode, ExternalPreparation, Graph, ImportMode, Photo, Project, RawDevelopment,
    ReferenceImage, ResolvedMask, Result, VisionAnalysis,
    project::{PHOTO_COLUMNS, row_photo},
};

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

pub(crate) fn asset_path_allowed(path: &Path) -> bool {
    if !normal_path(path) {
        return false;
    }
    let parts: Vec<_> = path
        .to_str()
        .expect("normal UTF-8 path")
        .split('/')
        .collect();
    match parts.as_slice() {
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
    let mut deps = BTreeSet::new();
    for photo in photos
        .iter()
        .chain(references.iter().map(|item| &item.photo))
    {
        if photo.mode == ImportMode::Copy {
            add_digest(&mut deps, "originals", &photo.asset_hash)?;
        }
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
            if !asset.path.starts_with(&dir) || !asset_path_allowed(&asset.path) {
                return Err(invalid("unsafe external dependency path"));
            }
            deps.insert(asset.path.clone());
        }
    }
    let mut watermarks = db.prepare("SELECT digest FROM watermarks")?;
    for mark in watermarks.query_map([], |row| row.get::<_, String>(0))? {
        deps.insert(crate::watermark::relative_path(&mark?)?);
    }
    Ok(deps)
}

pub(crate) fn photos(db: &Connection) -> Result<Vec<Photo>> {
    Ok(db
        .prepare(&format!("SELECT {PHOTO_COLUMNS} FROM photos"))?
        .query_map([], row_photo)?
        .collect::<rusqlite::Result<_>>()?)
}
