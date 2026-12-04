use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde::{Serialize, de::DeserializeOwned};
use uuid::Uuid;

use crate::{color, model::stages, *};

pub(crate) const APPLICATION_ID: u32 = 0x4f52_4554;
pub(crate) const SCHEMA_VERSION: u32 = 13;
pub(crate) const PHOTO_COLUMNS: &str = "id, short_id, name, source_path, mode, asset_hash, rating, flag, source_json, initial, current, raw_json";

const MIGRATIONS: &[&str] = &[
    "CREATE TABLE project (id TEXT NOT NULL PRIMARY KEY);
     CREATE TABLE photos (
        seq INTEGER PRIMARY KEY, id TEXT UNIQUE NOT NULL, short_id TEXT UNIQUE NOT NULL,
        name TEXT NOT NULL, source_path TEXT NOT NULL, mode TEXT NOT NULL CHECK(mode IN ('copy','reference')),
        asset_hash TEXT NOT NULL, rating INTEGER NOT NULL DEFAULT 0 CHECK(rating BETWEEN 0 AND 5),
        flag TEXT NOT NULL DEFAULT 'none' CHECK(flag IN ('none','pick','reject')), source_json TEXT NOT NULL,
        initial TEXT NOT NULL REFERENCES revisions(id) DEFERRABLE INITIALLY DEFERRED,
        current TEXT NOT NULL REFERENCES revisions(id) DEFERRABLE INITIALLY DEFERRED
     );
     CREATE TABLE revisions (
        seq INTEGER PRIMARY KEY, id TEXT UNIQUE NOT NULL, photo_id TEXT NOT NULL REFERENCES photos(id),
        parent TEXT REFERENCES revisions(id), created_at INTEGER NOT NULL, graph TEXT NOT NULL
     );
     CREATE INDEX revisions_by_photo ON revisions(photo_id, seq);
     CREATE TABLE redo (
        photo_id TEXT NOT NULL REFERENCES photos(id), from_id TEXT NOT NULL REFERENCES revisions(id),
        to_id TEXT NOT NULL REFERENCES revisions(id), PRIMARY KEY(photo_id, from_id)
     );
     CREATE TABLE requests (id TEXT PRIMARY KEY, signature TEXT NOT NULL, response TEXT NOT NULL);",
    "CREATE TABLE jobs (seq INTEGER PRIMARY KEY, id TEXT UNIQUE NOT NULL, record TEXT NOT NULL);",
    "ALTER TABLE photos ADD COLUMN raw_json TEXT;",
    "CREATE TABLE reference_images (seq INTEGER PRIMARY KEY, id TEXT UNIQUE NOT NULL, record TEXT NOT NULL);
     CREATE TABLE color_samples (seq INTEGER PRIMARY KEY, id TEXT UNIQUE NOT NULL, record TEXT NOT NULL);",
    "CREATE TABLE presets (id TEXT NOT NULL, edition INTEGER NOT NULL, record TEXT NOT NULL, PRIMARY KEY(id, edition));",
    "CREATE TABLE selection_recipes (id TEXT NOT NULL, version INTEGER NOT NULL, photo_id TEXT NOT NULL REFERENCES photos(id), record TEXT NOT NULL, PRIMARY KEY(id,version));
     CREATE TABLE resolved_masks (id TEXT PRIMARY KEY, photo_id TEXT NOT NULL REFERENCES photos(id), recipe_id TEXT NOT NULL, recipe_version INTEGER NOT NULL, record TEXT NOT NULL,
        FOREIGN KEY(recipe_id,recipe_version) REFERENCES selection_recipes(id,version));
     CREATE INDEX masks_by_photo ON resolved_masks(photo_id);
     CREATE TABLE vision_analyses (id TEXT PRIMARY KEY, photo_id TEXT NOT NULL REFERENCES photos(id), cache_key TEXT NOT NULL UNIQUE, record TEXT NOT NULL);
     CREATE TABLE vision_subjects (id TEXT PRIMARY KEY, photo_id TEXT NOT NULL REFERENCES photos(id), analysis_id TEXT NOT NULL REFERENCES vision_analyses(id));
     CREATE INDEX analyses_by_photo ON vision_analyses(photo_id);
     CREATE TABLE subject_laterality (subject_id TEXT PRIMARY KEY REFERENCES vision_subjects(id), record TEXT NOT NULL);
     CREATE TABLE subject_regions (subject_id TEXT NOT NULL REFERENCES vision_subjects(id), region TEXT NOT NULL, mask_id TEXT NOT NULL REFERENCES resolved_masks(id), PRIMARY KEY(subject_id,region));
     CREATE TABLE vision_installations (id TEXT PRIMARY KEY, record TEXT NOT NULL);
     CREATE TABLE subject_roles (photo_id TEXT NOT NULL REFERENCES photos(id), name TEXT NOT NULL, subject_id TEXT NOT NULL REFERENCES vision_subjects(id), PRIMARY KEY(photo_id,name));",
    "CREATE TABLE blemish_sets (id TEXT PRIMARY KEY, photo_id TEXT NOT NULL REFERENCES photos(id), revision_id TEXT NOT NULL REFERENCES revisions(id), record TEXT NOT NULL);",
    "CREATE TABLE external_preparations (id TEXT PRIMARY KEY, photo_id TEXT NOT NULL REFERENCES photos(id), record TEXT NOT NULL);",
    "CREATE TABLE export_presets (id TEXT PRIMARY KEY, record TEXT NOT NULL);
     CREATE TABLE photo_labels (photo_id TEXT NOT NULL REFERENCES photos(id), kind TEXT NOT NULL CHECK(kind IN ('tag','group')),
         label TEXT NOT NULL, PRIMARY KEY(photo_id, kind, label));
     CREATE INDEX photo_labels_lookup ON photo_labels(kind, label, photo_id);
     CREATE TABLE photo_reviews (photo_id TEXT PRIMARY KEY REFERENCES photos(id), status TEXT NOT NULL);
     CREATE TABLE batches (seq INTEGER PRIMARY KEY, id TEXT UNIQUE NOT NULL, cancel_requested INTEGER NOT NULL DEFAULT 0, record TEXT NOT NULL);
     CREATE TABLE batch_photos (batch_id TEXT NOT NULL REFERENCES batches(id) ON DELETE CASCADE, position INTEGER NOT NULL,
         completed INTEGER NOT NULL DEFAULT 0, record TEXT NOT NULL, PRIMARY KEY(batch_id, position));",
    "CREATE TABLE snapshot_revisions (id TEXT PRIMARY KEY REFERENCES revisions(id));",
    "CREATE TABLE style_defaults (id TEXT NOT NULL, generation INTEGER NOT NULL, record TEXT NOT NULL,
         PRIMARY KEY(id, generation));",
    "CREATE TABLE flyaway_sets (id TEXT PRIMARY KEY, photo_id TEXT NOT NULL REFERENCES photos(id), revision_id TEXT NOT NULL REFERENCES revisions(id), record TEXT NOT NULL);
     CREATE INDEX flyaway_sets_revision ON flyaway_sets(photo_id,revision_id);",
    "-- Marks the consolidated editing-operation format.",
];

pub struct Project {
    pub(crate) root: PathBuf,
    pub(crate) db: Connection,
    pub(crate) _access: Option<File>,
    pub(crate) render_execution: std::cell::Cell<Option<crate::render::RenderExecution>>,
    pub(crate) render_mask: std::cell::RefCell<Option<crate::selection::MaskSnapshot>>,
}

pub(crate) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(i64::MAX)
}

fn sql_value<T: DeserializeOwned>(s: String, index: usize) -> rusqlite::Result<T> {
    serde_json::from_str(&s).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

fn row_uuid(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<Uuid> {
    let text: String = row.get(column)?;
    Uuid::parse_str(&text).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, Box::new(e))
    })
}

pub(crate) fn row_photo(row: &rusqlite::Row<'_>) -> rusqlite::Result<Photo> {
    let tag = |column| -> rusqlite::Result<String> {
        Ok(format!("\"{}\"", row.get::<_, String>(column)?))
    };
    Ok(Photo {
        id: row_uuid(row, 0)?,
        short_id: row.get(1)?,
        name: row.get(2)?,
        original_path: PathBuf::from(row.get::<_, String>(3)?),
        mode: sql_value(tag(4)?, 4)?,
        asset_hash: row.get(5)?,
        rating: row.get(6)?,
        flag: sql_value(tag(7)?, 7)?,
        source: sql_value(row.get(8)?, 8)?,
        initial_revision: row_uuid(row, 9)?,
        current_revision: row_uuid(row, 10)?,
        raw_baseline: row
            .get::<_, Option<String>>(11)?
            .map(|json| sql_value(json, 11))
            .transpose()?,
    })
}

fn row_revision(row: &rusqlite::Row<'_>) -> rusqlite::Result<Revision> {
    let parent: Option<String> = row.get(2)?;
    Ok(Revision {
        id: row_uuid(row, 0)?,
        photo_id: row_uuid(row, 1)?,
        parent_id: parent
            .as_ref()
            .map(|id| Uuid::parse_str(id))
            .transpose()
            .map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    2,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?,
        created_at: row.get(3)?,
        graph: sql_value(row.get(4)?, 4)?,
    })
}

pub(crate) fn photo_in(db: &Connection, id: &str) -> Result<Photo> {
    db.query_row(
        &format!("SELECT {PHOTO_COLUMNS} FROM photos WHERE id = ?1 OR short_id = ?1"),
        [id],
        row_photo,
    )
    .optional()?
    .ok_or_else(|| Error::new(ErrorCode::NotFound, format!("photo {id} was not found")))
}

pub(crate) fn revision_in(db: &Connection, photo: Uuid, revision: Uuid) -> Result<Revision> {
    db.query_row("SELECT id, photo_id, parent, created_at, graph FROM revisions WHERE id = ?1 AND photo_id = ?2",
        params![revision.to_string(), photo.to_string()], row_revision).optional()?.ok_or_else(||
        Error::new(ErrorCode::NotFound, format!("revision {revision} was not found for photo {photo}")))
}

pub(crate) fn visible_revision_in(
    db: &Connection,
    photo: Uuid,
    revision: Uuid,
) -> Result<Revision> {
    if db
        .query_row(
            "SELECT 1 FROM snapshot_revisions WHERE id=?1",
            [revision.to_string()],
            |_| Ok(()),
        )
        .optional()?
        .is_some()
    {
        return Err(Error::new(
            ErrorCode::NotFound,
            format!("revision {revision} is a private snapshot dependency"),
        ));
    }
    revision_in(db, photo, revision)
}

fn insert_revision(db: &Connection, revision: &Revision) -> Result<()> {
    db.execute(
        "INSERT INTO revisions(id, photo_id, parent, created_at, graph) VALUES (?1,?2,?3,?4,?5)",
        params![
            revision.id.to_string(),
            revision.photo_id.to_string(),
            revision.parent_id.map(|id| id.to_string()),
            revision.created_at,
            serde_json::to_string(&revision.graph)?
        ],
    )?;
    Ok(())
}

pub(crate) fn commit_revision(db: &Connection, mut revision: Revision) -> Result<Revision> {
    revision.parent_id = Some(revision.id);
    revision.id = Uuid::new_v4();
    revision.created_at = now();
    insert_revision(db, &revision)?;
    db.execute(
        "UPDATE photos SET current = ?1 WHERE id = ?2",
        params![revision.id.to_string(), revision.photo_id.to_string()],
    )?;
    db.execute(
        "DELETE FROM redo WHERE photo_id = ?1",
        [revision.photo_id.to_string()],
    )?;
    Ok(revision)
}

pub(crate) fn prepare_edit(
    db: &Connection,
    photo: &Photo,
    revision: &mut Revision,
    edit: Edit,
) -> Result<()> {
    let edited = match &edit {
        Edit::Move { id, .. } | Edit::Update { id, .. } => Some(*id),
        _ => None,
    };
    let inserted_patch = match &edit {
        Edit::Add {
            adjustment: Adjustment::ExternalPatch { .. },
            index,
            ..
        } => Some(index.unwrap_or(revision.graph.operations.len())),
        _ => None,
    };
    revision.graph.edit(photo, revision.id, edit)?;
    crate::selection::validate_local_refs(db, photo, revision)?;
    if let Some(id) = edited.or_else(|| inserted_patch.map(|i| revision.graph.operations[i].id)) {
        crate::external::patch::validate_placement(db, photo, revision, id)?;
    }
    Ok(())
}

fn connect(path: &Path, create: bool) -> Result<Connection> {
    let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    if create {
        flags |= OpenFlags::SQLITE_OPEN_CREATE;
    }
    let db = Connection::open_with_flags(path, flags)?;
    db.busy_timeout(Duration::from_secs(20))?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL; PRAGMA fullfsync=ON;")?;
    Ok(db)
}

fn migrate(db: &mut Connection, create: Option<Uuid>) -> Result<()> {
    let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let application: u32 = db.pragma_query_value(None, "application_id", |row| row.get(0))?;
    if create.is_none() && (application != APPLICATION_ID || version == 0) {
        return Err(Error::new(
            ErrorCode::InvalidProject,
            "database is missing its OpenRetouch signature",
        ));
    }
    if version == SCHEMA_VERSION {
        return Ok(());
    }
    if version > SCHEMA_VERSION {
        return Err(Error::new(
            ErrorCode::Unsupported,
            format!("project schema {version} is newer than supported schema {SCHEMA_VERSION}"),
        ));
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: u32 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if create.is_none() && version < SCHEMA_VERSION {
        crate::operation_migration::require_current(&tx)?;
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", index as u32 + 1)?;
    }
    if let Some(id) = create {
        tx.pragma_update(None, "application_id", APPLICATION_ID)?;
        tx.execute("INSERT INTO project(id) VALUES (?1)", [id.to_string()])?;
    }
    tx.commit()?;
    Ok(())
}

pub(crate) fn check_suffix(path: &Path) -> Result<()> {
    if path.extension().and_then(|e| e.to_str()) != Some("orp") {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            "project directory must end in .orp",
        ));
    }
    Ok(())
}

pub(crate) fn sync_dir(path: &Path) -> Result<()> {
    File::open(path)?.sync_all()?;
    Ok(())
}

pub(crate) fn hash_file(file: &mut File) -> Result<String> {
    file.rewind()?;
    let mut hash = blake3::Hasher::new();
    io::copy(file, &mut hash)?;
    file.rewind()?;
    Ok(hash.finalize().to_hex().to_string())
}

pub(crate) fn hash_path(path: &Path) -> Result<String> {
    hash_file(&mut File::open(path)?)
}

pub(crate) fn path_text(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| Error::new(ErrorCode::InvalidArgument, "paths must use valid UTF-8"))
}

#[cfg(any(target_vendor = "apple", target_os = "linux"))]
pub(crate) fn publish_project(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).map_err(Into::into)
}

#[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
pub(crate) fn publish_project(_from: &Path, _to: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "atomic directory creation requires macOS or Linux",
    ))
}

fn flag_text(flag: Flag) -> &'static str {
    match flag {
        Flag::None => "none",
        Flag::Pick => "pick",
        Flag::Reject => "reject",
    }
}

pub(crate) fn validate_page(offset: u32, limit: u32) -> Result<()> {
    if !(1..=200).contains(&limit) || offset > i32::MAX as u32 {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            "use a limit of 1–200 and an offset of at most 2147483647",
        ));
    }
    Ok(())
}

fn source_paths(input: &Path) -> Result<Vec<PathBuf>> {
    fn walk(dir: &Path, paths: &mut Vec<PathBuf>) -> Result<()> {
        let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<io::Result<_>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let kind = entry.file_type()?;
            let extension = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if kind.is_dir() && extension != "orp" {
                walk(&path, paths)?;
            }
            if kind.is_file()
                && (matches!(
                    extension.as_str(),
                    "jpg" | "jpeg" | "png" | "tif" | "tiff" | "heic" | "heif"
                ) || raw::supported_extension(&extension))
            {
                paths.push(path);
            }
        }
        Ok(())
    }
    let source = input.canonicalize().map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            Error::new(
                ErrorCode::NotFound,
                format!("{} does not exist", input.display()),
            )
        } else {
            e.into()
        }
    })?;
    if source.is_file() {
        let extension = |path: &Path| {
            path.extension()
                .and_then(|value| value.to_str())
                .unwrap_or("")
                .to_ascii_lowercase()
        };
        // Several RAW formats use TIFF containers and may carry an ordinary preview as their first IFD.
        for path in [input, source.as_path()] {
            let format = extension(path);
            if raw::raw_extension(&format) && !raw::supported_extension(&format) {
                return Err(Error::new(
                    ErrorCode::Unsupported,
                    format!("unsupported RAW format {format}"),
                ));
            }
            if raw::supported_extension(&format) && format != extension(&source) {
                return Err(Error::new(
                    ErrorCode::Unsupported,
                    "RAW reference must retain its file extension",
                ));
            }
        }
        return Ok(vec![source]);
    }
    if !source.is_dir() || source.extension().and_then(|e| e.to_str()) == Some("orp") {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            "import requires a regular photo or a source directory",
        ));
    }
    let mut paths = Vec::new();
    walk(&source, &mut paths)?;
    if paths.is_empty() {
        return Err(Error::new(
            ErrorCode::NotFound,
            format!("no supported photos found in {}", input.display()),
        ));
    }
    Ok(paths)
}

pub(crate) fn signature(command: &str, value: &impl Serialize) -> Result<String> {
    Ok(blake3::hash(&serde_json::to_vec(&(command, value))?)
        .to_hex()
        .to_string())
}

fn validate_request(request: Option<&str>) -> Result<()> {
    let Some(request) = request else {
        return Ok(());
    };
    if request.len() > 128 || request.trim().is_empty() || request.chars().any(char::is_control) {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            "request ID must be 1–128 bytes without control characters",
        ));
    }
    Ok(())
}

pub(crate) fn receipt<T: DeserializeOwned>(
    db: &Connection,
    request: Option<&str>,
    signature: &str,
) -> Result<Option<T>> {
    validate_request(request)?;
    let Some(request) = request else {
        return Ok(None);
    };
    let row: Option<(String, String)> = db
        .query_row(
            "SELECT signature, response FROM requests WHERE id = ?1",
            [request],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match row {
        Some((saved, response)) if saved == signature => Ok(Some(serde_json::from_str(&response)?)),
        Some(_) => Err(Error::new(
            ErrorCode::RequestConflict,
            "request ID was already used with different arguments",
        )),
        None => Ok(None),
    }
}

pub(crate) fn save_receipt(
    db: &Connection,
    request: Option<&str>,
    signature: &str,
    result: &impl Serialize,
) -> Result<()> {
    if let Some(request) = request {
        db.execute(
            "INSERT INTO requests(id, signature, response) VALUES (?1,?2,?3)",
            params![request, signature, serde_json::to_string(result)?],
        )?;
    }
    Ok(())
}

pub(crate) fn check_expected(photo: &Photo, expected: Option<Uuid>) -> Result<()> {
    if let Some(expected) = expected
        && expected != photo.current_revision
    {
        return Err(Error::new(
            ErrorCode::RevisionConflict,
            format!(
                "expected revision {expected}, current revision is {}",
                photo.current_revision
            ),
        )
        .with_context(|context| {
            context.photo = Some(photo.short_id.clone());
            context.expected_revision = Some(expected);
            context.current_revision = Some(photo.current_revision);
            context.recovery =
                Some("Inspect the current revision before retrying with a new guard.".into());
        }));
    }
    Ok(())
}

impl Project {
    pub fn create(path: &Path, request: Option<&str>) -> Result<ProjectInfo> {
        check_suffix(path)?;
        path_text(path)?;
        let absolute = std::path::absolute(path)?;
        let parent = absolute
            .parent()
            .expect("a .orp path has a parent")
            .canonicalize()?;
        let root = parent.join(absolute.file_name().expect("a .orp path has a file name"));
        let key = signature("project create", &())?;
        validate_request(request)?;
        let reopen = || -> Result<ProjectInfo> {
            if request.is_some()
                && let Ok(project) = Self::open(&root)
                && let Some(id) = receipt(&project.db, request, &key)?
            {
                return Ok(ProjectInfo {
                    id,
                    path: root.clone(),
                    schema_version: SCHEMA_VERSION,
                    photos: 0,
                });
            }
            Err(Error::new(
                ErrorCode::AlreadyExists,
                format!("{} already exists", root.display()),
            ))
        };
        if root.symlink_metadata().is_ok() {
            return reopen();
        }
        let stage = tempfile::Builder::new()
            .prefix(".openretouch-project-")
            .tempdir_in(&parent)?;
        fs::create_dir(stage.path().join("originals"))?;
        let mut db = connect(&stage.path().join("project.sqlite3"), true)?;
        let id = Uuid::new_v4();
        migrate(&mut db, Some(id))?;
        save_receipt(&db, request, &key, &id)?;
        drop(db);
        sync_dir(stage.path())?;
        match publish_project(stage.path(), &root) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return reopen(),
            Err(error) => return Err(error.into()),
        }
        sync_dir(&parent)?;
        Ok(ProjectInfo {
            id,
            path: root,
            schema_version: SCHEMA_VERSION,
            photos: 0,
        })
    }

    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with_access(path, false)
    }

    /// Open without migrating the database or permitting editing transactions.
    pub fn open_for_review(path: &Path) -> Result<Self> {
        Self::open_with_access(path, true)
    }

    fn locate(path: &Path) -> Result<(PathBuf, PathBuf)> {
        check_suffix(path)?;
        let root = path.canonicalize().map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                Error::new(
                    ErrorCode::NotFound,
                    format!("project {} does not exist", path.display()),
                )
            } else {
                e.into()
            }
        })?;
        let database = root.join("project.sqlite3");
        if !database.symlink_metadata().is_ok_and(|m| m.is_file())
            || !root
                .join("originals")
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir())
        {
            return Err(Error::new(
                ErrorCode::InvalidProject,
                "project database or originals directory is missing",
            ));
        }
        Ok((root, database))
    }

    /// Inspect or explicitly apply the saved operation conversion in one transaction.
    pub fn migrate_operations(path: &Path, apply: bool) -> Result<OperationMigration> {
        let (root, database) = Self::locate(path)?;
        let _access = Self::lock_access(&root, false)?;
        let mut db = if apply {
            connect(&database, false)?
        } else {
            Connection::open_with_flags(
                database,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
            )?
        };
        db.busy_timeout(Duration::from_secs(20))?;
        let tx = db.transaction_with_behavior(if apply {
            TransactionBehavior::Immediate
        } else {
            TransactionBehavior::Deferred
        })?;
        let application: u32 = tx.pragma_query_value(None, "application_id", |row| row.get(0))?;
        let version: u32 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if application != APPLICATION_ID || version == 0 {
            return Err(Error::new(
                ErrorCode::InvalidProject,
                "missing OpenRetouch database signature",
            ));
        }
        if version > SCHEMA_VERSION {
            return Err(Error::new(
                ErrorCode::Unsupported,
                "project schema is newer than supported",
            ));
        }
        if version == SCHEMA_VERSION {
            return Ok(OperationMigration::default());
        }
        let report = crate::operation_migration::migrate_records(&tx, apply)?;
        if report.applied {
            for (index, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
                tx.execute_batch(sql)?;
                tx.pragma_update(None, "user_version", index as u32 + 1)?;
            }
            tx.commit()?;
        }
        Ok(report)
    }

    fn open_with_access(path: &Path, read_only: bool) -> Result<Self> {
        let (root, database) = Self::locate(path)?;
        let access = Self::lock_access(&root, false)?;
        Self::open_located(root, database, read_only, access)
    }

    pub(crate) fn lock_access(root: &Path, exclusive: bool) -> Result<Option<File>> {
        #[cfg(any(target_vendor = "apple", target_os = "linux"))]
        {
            let file = Self::read_directory(root)?;
            let lock = if exclusive {
                file.try_lock()
            } else {
                file.try_lock_shared()
            };
            lock.map_err(|error| match error {
                std::fs::TryLockError::WouldBlock => Error::new(
                    ErrorCode::JobConflict,
                    if exclusive {
                        "project is open in another process or operation"
                    } else {
                        "project cleanup or storage planning is active"
                    },
                ),
                std::fs::TryLockError::Error(error) => error.into(),
            })?;
            Ok(Some(file))
        }
        #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
        {
            let _ = root;
            if exclusive {
                return Err(Error::new(
                    ErrorCode::Unsupported,
                    "safe cleanup requires macOS or Linux",
                ));
            }
            Ok(None)
        }
    }

    #[cfg(any(target_vendor = "apple", target_os = "linux"))]
    pub(crate) fn read_directory(path: &Path) -> io::Result<File> {
        use rustix::fs::{Mode, OFlags, open};
        Ok(File::from(open(
            path,
            OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
        )?))
    }

    #[cfg(any(target_vendor = "apple", target_os = "linux"))]
    pub(crate) fn storage_handle(&self) -> Result<File> {
        Ok(match &self._access {
            Some(file) => file.try_clone()?,
            None => Self::read_directory(&self.root)?,
        })
    }

    pub(crate) fn open_storage(path: &Path, require_idle: bool) -> Result<(Self, Option<String>)> {
        if let Some(name) = path.file_name()
            && path
                .with_file_name(name)
                .symlink_metadata()
                .is_ok_and(|m| m.is_symlink())
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "storage commands require the project directory itself",
            ));
        }
        let (root, database) = Self::locate(path)?;
        let (access, conflict) = match Self::lock_access(&root, true) {
            Ok(access) => (access, None),
            Err(error) if error.code == ErrorCode::JobConflict && !require_idle => {
                (None, Some(error.message))
            }
            Err(error) => return Err(error),
        };
        Ok((Self::open_located(root, database, true, access)?, conflict))
    }

    fn open_located(
        root: PathBuf,
        database: PathBuf,
        read_only: bool,
        access: Option<File>,
    ) -> Result<Self> {
        let db = if read_only {
            let db = Connection::open_with_flags(
                database,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
            )?;
            db.busy_timeout(Duration::from_secs(20))?;
            let application: u32 =
                db.pragma_query_value(None, "application_id", |row| row.get(0))?;
            let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
            if application != APPLICATION_ID || version == 0 {
                return Err(Error::new(
                    ErrorCode::InvalidProject,
                    "database is missing its OpenRetouch signature",
                ));
            }
            if version < SCHEMA_VERSION {
                crate::operation_migration::require_current(&db)?;
            }
            if !(10..=SCHEMA_VERSION).contains(&version) {
                return Err(Error::new(
                    ErrorCode::Unsupported,
                    format!(
                        "read-only review requires project schema 10 through {SCHEMA_VERSION}; found {version}"
                    ),
                ));
            }
            db
        } else {
            let mut db = connect(&database, false)?;
            migrate(&mut db, None)?;
            db
        };
        Ok(Self {
            root,
            db,
            _access: access,
            render_execution: Default::default(),
            render_mask: Default::default(),
        })
    }

    pub fn info(&self) -> Result<ProjectInfo> {
        Ok(ProjectInfo {
            id: self
                .db
                .query_row("SELECT id FROM project", [], |row| row_uuid(row, 0))?,
            path: self.root.clone(),
            schema_version: self
                .db
                .pragma_query_value(None, "user_version", |row| row.get(0))?,
            photos: self
                .db
                .query_row("SELECT COUNT(*) FROM photos", [], |row| {
                    row.get::<_, i64>(0)
                })? as u64,
        })
    }

    pub fn validate(&self) -> Result<Validation> {
        let tx = self.db.unchecked_transaction()?;
        let project = self.info()?;
        let integrity: String = tx.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        if integrity != "ok"
            || tx
                .query_row("PRAGMA foreign_key_check", [], |_| Ok(()))
                .optional()?
                .is_some()
        {
            return Err(Error::new(
                ErrorCode::InvalidProject,
                format!("database integrity or foreign key check failed: {integrity}"),
            ));
        }
        crate::external::store::validate_assets(self, &tx)?;
        for preset in self.export_presets()? {
            preset.validate()?;
            for mark in preset.options.watermarks {
                crate::watermark::load(self, &mark.asset)?;
            }
        }
        let mut checked_revisions = 0;
        let mut photos = tx.prepare(&format!("SELECT {PHOTO_COLUMNS} FROM photos"))?;
        for photo in photos.query_map([], row_photo)? {
            let photo = photo?;
            self.open_verified_source(&photo)?;
            if let Some(development) = &photo.raw_baseline {
                self.open_development(&photo, development)?;
            }
            let initial = revision_in(&tx, photo.id, photo.initial_revision)?;
            if initial.parent_id.is_some()
                || !initial.graph.operations.is_empty()
                || initial.graph.raw_develop.is_some()
                || !initial.graph.styles.is_empty()
            {
                return Err(Error::new(
                    ErrorCode::InvalidProject,
                    "initial revision must have an empty graph and no parent",
                ));
            }
            revision_in(&tx, photo.id, photo.current_revision)?;
            let mut revisions = tx.prepare("SELECT id, photo_id, parent, created_at, graph FROM revisions WHERE photo_id = ?1 ORDER BY seq")?;
            let mut seen = std::collections::HashSet::new();
            let mut developments = std::collections::HashSet::new();
            for revision in revisions.query_map([photo.id.to_string()], row_revision)? {
                let revision = revision?;
                if revision.id != initial.id
                    && !revision.parent_id.is_some_and(|id| seen.contains(&id))
                {
                    return Err(Error::new(
                        ErrorCode::InvalidProject,
                        "revision graph is not rooted in the photo's initial revision",
                    ));
                }
                stages(&photo, &revision.graph)?;
                if let Some(development) = &revision.graph.raw_develop
                    && developments.insert((
                        development.dependency_blake3.clone(),
                        development.tiff_blake3.clone(),
                    ))
                {
                    self.open_development(&photo, development)?;
                }
                crate::selection::validate_local_refs(&self.db, &photo, &revision)?;
                seen.insert(revision.id);
                checked_revisions += 1;
            }
        }
        let mut masks = self.db.prepare("SELECT record FROM resolved_masks")?;
        let mut verified = std::collections::HashSet::new();
        for row in masks.query_map([], |row| row.get::<_, String>(0))? {
            let mask: crate::ResolvedMask = serde_json::from_str(&row?)?;
            if verified.insert((mask.asset_blake3.clone(), mask.width, mask.height)) {
                crate::selection::load(self, &mask)?;
            }
        }
        crate::vision::validate_evidence(self)?;
        let references = self.references()?;
        for reference in &references {
            let photo = &reference.photo;
            self.open_verified_source(photo)?;
            if let Some(development) = &photo.raw_baseline {
                self.open_development(photo, development)?;
            }
        }
        Ok(Validation {
            checked_sources: project.photos,
            checked_references: references.len() as u64,
            project,
            checked_revisions,
        })
    }

    pub fn import(
        &mut self,
        inputs: &[PathBuf],
        mode: ImportMode,
        request: Option<&str>,
    ) -> Result<Vec<Photo>> {
        if inputs.is_empty() {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "provide at least one import path",
            ));
        }
        let args = inputs
            .iter()
            .map(std::path::absolute)
            .collect::<io::Result<Vec<_>>>()?;
        let key = signature("import", &(&args, mode))?;
        if let Some(photos) = receipt(&self.db, request, &key)? {
            return Ok(photos);
        }
        let paths = args
            .iter()
            .map(|path| source_paths(path))
            .collect::<Result<Vec<_>>>()?;
        let photos = paths
            .into_iter()
            .flatten()
            .map(|path| self.prepare_import(path, mode))
            .collect::<Result<Vec<_>>>()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(photos) = receipt(&tx, request, &key)? {
            return Ok(photos);
        }
        for photo in &photos {
            let mode = match photo.mode {
                ImportMode::Copy => "copy",
                ImportMode::Reference => "reference",
            };
            tx.execute("INSERT INTO photos(id, short_id, name, source_path, mode, asset_hash, source_json, initial, current, raw_json)
                VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?8,?9)", params![photo.id.to_string(), photo.short_id, photo.name,
                    path_text(&photo.original_path)?, mode, photo.asset_hash, serde_json::to_string(&photo.source)?, photo.initial_revision.to_string(), photo.raw_baseline.as_ref().map(serde_json::to_string).transpose()?])?;
            insert_revision(
                &tx,
                &Revision {
                    id: photo.initial_revision,
                    photo_id: photo.id,
                    parent_id: None,
                    created_at: now(),
                    graph: Graph::default(),
                },
            )?;
        }
        save_receipt(&tx, request, &key, &photos)?;
        tx.commit()?;
        Ok(photos)
    }

    pub(crate) fn prepare_import(&self, source: PathBuf, mode: ImportMode) -> Result<Photo> {
        if mode == ImportMode::Reference
            && [
                crate::storage::RENDER_CACHE,
                crate::storage::REVIEW_CACHE,
                crate::storage::INSPECTION,
            ]
            .iter()
            .any(|dir| source.starts_with(self.root.join(dir)))
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "copy disposable evidence into the project or reference a retained source",
            ));
        }
        let name =
            path_text(source.file_name().map(Path::new).ok_or_else(|| {
                Error::new(ErrorCode::InvalidArgument, "source has no file name")
            })?)?
            .to_owned();
        let originals = self.root.join("originals");
        let mut snapshot = crate::storage::staging_file(&originals)?;
        io::copy(&mut File::open(&source)?, snapshot.as_file_mut())?;
        let asset_hash = hash_file(snapshot.as_file_mut())?;
        let extension = source
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let (metadata, raw_baseline) = if raw::supported_extension(&extension) {
            let (development, metadata) = raw::develop(
                &self.root,
                snapshot.as_file_mut(),
                &extension,
                &asset_hash,
                &RawSettings::default(),
            )?;
            (metadata, Some(development))
        } else {
            (color::decode(snapshot.as_file_mut())?.0, None)
        };
        let original_path = match mode {
            ImportMode::Copy => {
                let relative = Path::new("originals").join(&asset_hash);
                let dest = self.root.join(&relative);
                let mut permissions = snapshot.as_file().metadata()?.permissions();
                permissions.set_readonly(true);
                snapshot.as_file().set_permissions(permissions)?;
                snapshot.as_file().sync_all()?;
                if let Err(error) = snapshot.persist_noclobber(&dest) {
                    if error.error.kind() != io::ErrorKind::AlreadyExists {
                        return Err(error.error.into());
                    }
                    if hash_path(&dest)? != asset_hash {
                        return Err(Error::new(
                            ErrorCode::SourceModified,
                            format!("stored original {} has been modified", dest.display()),
                        ));
                    }
                }
                sync_dir(&originals)?;
                relative
            }
            ImportMode::Reference => {
                if hash_path(&source)? != asset_hash {
                    return Err(Error::new(
                        ErrorCode::SourceModified,
                        format!("{} changed during import", source.display()),
                    ));
                }
                source
            }
        };
        let id = Uuid::new_v4();
        let short_id = format!("p-{}", &id.simple().to_string()[..12]);
        let revision = Uuid::new_v4();
        Ok(Photo {
            id,
            short_id,
            name,
            original_path,
            mode,
            asset_hash,
            rating: 0,
            flag: Flag::None,
            source: metadata,
            raw_baseline,
            initial_revision: revision,
            current_revision: revision,
        })
    }

    pub(crate) fn hash_render_file(&self, file: &mut File) -> Result<String> {
        if self.render_execution.get().is_none() {
            return hash_file(file);
        }
        file.rewind()?;
        let mut hash = blake3::Hasher::new();
        let mut buffer = [0; 64 * 1024];
        loop {
            self.check_render_cancellation()?;
            match file.read(&mut buffer) {
                Ok(0) => break,
                Ok(bytes) => {
                    hash.update(&buffer[..bytes]);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            }
        }
        file.rewind()?;
        Ok(hash.finalize().to_hex().to_string())
    }

    pub(crate) fn open_verified_source(&self, photo: &Photo) -> Result<File> {
        let source = match photo.mode {
            ImportMode::Copy => {
                let expected = Path::new("originals").join(&photo.asset_hash);
                if photo.asset_hash.len() != 64
                    || !photo.asset_hash.bytes().all(|c| c.is_ascii_hexdigit())
                    || photo.original_path != expected
                {
                    return Err(Error::new(
                        ErrorCode::InvalidProject,
                        "invalid stored asset path or hash",
                    ));
                }
                self.root.join(&photo.original_path)
            }
            ImportMode::Reference => photo.original_path.clone(),
        };
        let modified = |reason: &str| {
            Error::new(
                ErrorCode::SourceModified,
                format!("source {} {reason}", source.display()),
            )
        };
        let mut file = File::open(&source).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                modified("is missing")
            } else {
                e.into()
            }
        })?;
        if crate::render_profile::measure("source_verification", || {
            self.hash_render_file(&mut file)
        })? != photo.asset_hash
        {
            return Err(modified("no longer has the imported content"));
        }
        Ok(file)
    }

    pub(crate) fn open_development(
        &self,
        photo: &Photo,
        development: &RawDevelopment,
    ) -> Result<File> {
        raw::open(
            &self.root,
            &photo.asset_hash,
            development,
            photo.source.width,
            photo.source.height,
        )
    }

    pub(crate) fn read_photo_source<T>(
        &self,
        photo: &Photo,
        original: &mut File,
        development: Option<&RawDevelopment>,
        read: impl FnOnce(&mut File) -> Result<T>,
    ) -> Result<T> {
        let result = if let Some(development) = development {
            let mut tiff = self.open_development(photo, development)?;
            let result = read(&mut tiff)?;
            if crate::render_profile::measure("source_verification", || {
                self.hash_render_file(&mut tiff)
            })? != development.tiff_blake3
            {
                return Err(Error::new(
                    ErrorCode::InvalidProject,
                    "RAW development changed while reading",
                ));
            }
            result
        } else {
            read(original)?
        };
        if crate::render_profile::measure("source_verification", || {
            self.hash_render_file(original)
        })? != photo.asset_hash
        {
            return Err(Error::new(
                ErrorCode::SourceModified,
                "source changed while reading",
            ));
        }
        Ok(result)
    }

    pub fn photo(&self, id: &str) -> Result<Photo> {
        photo_in(&self.db, id)
    }

    pub fn photos(&self, query: &PhotoQuery) -> Result<Page<Photo>> {
        validate_page(query.offset, query.limit)?;
        if query.min_rating.is_some_and(|rating| rating > 5) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "rating must be between 0 and 5",
            ));
        }
        let order = crate::collection::sort_order(query.sort, query.descending);
        let filter = "WHERE rating >= ?1 AND (?2 IS NULL OR flag = ?2)";
        let rating = query.min_rating.unwrap_or(0);
        let flag = query.flag.map(flag_text);
        let tx = self.db.unchecked_transaction()?;
        let total = tx.query_row(
            &format!("SELECT COUNT(*) FROM photos {filter}"),
            params![rating, flag],
            |row| row.get::<_, i64>(0),
        )? as u64;
        let mut statement = tx.prepare(&format!(
            "SELECT {PHOTO_COLUMNS} FROM photos {filter} ORDER BY {order} LIMIT ?3 OFFSET ?4"
        ))?;
        let items = statement
            .query_map(params![rating, flag, query.limit, query.offset], row_photo)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Page {
            items,
            total,
            offset: query.offset,
            limit: query.limit,
        })
    }

    pub(crate) fn mutation<T: DeserializeOwned + Serialize>(
        &self,
        request: Option<&str>,
        key: &str,
        apply: impl FnOnce(&Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        if let Some(response) = receipt(&tx, request, key)? {
            return Ok(response);
        }
        let response = apply(&tx)?;
        save_receipt(&tx, request, key, &response)?;
        tx.commit()?;
        Ok(response)
    }

    pub fn sort_selection(
        &self,
        ids: &[String],
        sort: Sort,
        descending: bool,
    ) -> Result<Vec<String>> {
        let mut query = self.db.prepare(&format!(
            "SELECT {PHOTO_COLUMNS}, seq FROM photos WHERE id = ?1 OR short_id = ?1"
        ))?;
        let photos = ids.iter().map(|id| {
            query
                .query_row([id], |row| Ok((row_photo(row)?, row.get::<_, i64>("seq")?)))
                .optional()?
                .ok_or_else(|| Error::new(ErrorCode::NotFound, format!("photo {id} was not found")))
        });
        let mut photos = photos.collect::<Result<Vec<_>>>()?;
        photos.sort_by(|(a, a_seq), (b, b_seq)| {
            let order = match sort {
                Sort::Imported => a_seq.cmp(b_seq),
                Sort::Name => a
                    .name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase()),
                Sort::Rating => a.rating.cmp(&b.rating),
                Sort::CaptureTime => a
                    .source
                    .exif
                    .get("DateTimeOriginal")
                    .cmp(&b.source.exif.get("DateTimeOriginal")),
                Sort::Flag => {
                    let rank = |flag| match flag {
                        Flag::Reject => 0,
                        Flag::None => 1,
                        Flag::Pick => 2,
                    };
                    rank(a.flag).cmp(&rank(b.flag))
                }
            };
            if descending { order.reverse() } else { order }
        });
        Ok(photos
            .into_iter()
            .map(|(photo, _)| photo.id.to_string())
            .collect())
    }

    pub fn tag(
        &mut self,
        id: &str,
        rating: Option<u8>,
        flag: Option<Flag>,
        request: Option<&str>,
    ) -> Result<Photo> {
        self.mutation(request, &signature("photos tag", &(id, rating, flag))?, |tx| {
            if rating.is_none() && flag.is_none() || rating.is_some_and(|rating| rating > 5) {
                return Err(Error::new(ErrorCode::InvalidArgument, "provide a rating from 0 to 5, a flag, or both"));
            }
            let photo = photo_in(tx, id)?;
            tx.execute("UPDATE photos SET rating = COALESCE(?1,rating), flag = COALESCE(?2,flag) WHERE id = ?3", params![rating, flag.map(flag_text), photo.id.to_string()])?;
            photo_in(tx, &photo.id.to_string())
        })
    }

    pub fn revision(&self, id: &str, selection: &Selection) -> Result<Revision> {
        let photo = self.photo(id)?;
        let id = match selection {
            Selection::Current => photo.current_revision,
            Selection::Original => photo.initial_revision,
            Selection::Revision(id) => *id,
        };
        visible_revision_in(&self.db, photo.id, id)
    }

    pub fn history(&self, id: &str, offset: u32, limit: u32) -> Result<Page<Revision>> {
        validate_page(offset, limit)?;
        let tx = self.db.unchecked_transaction()?;
        let id = photo_in(&tx, id)?.id.to_string();
        let total = tx.query_row(
            "SELECT COUNT(*) FROM revisions WHERE photo_id = ?1 AND id NOT IN (SELECT id FROM snapshot_revisions)",
            [&id],
            |row| row.get::<_, i64>(0),
        )? as u64;
        let mut statement = tx.prepare("SELECT id, photo_id, parent, created_at, graph FROM revisions WHERE photo_id = ?1 AND id NOT IN (SELECT id FROM snapshot_revisions) ORDER BY seq DESC LIMIT ?2 OFFSET ?3")?;
        let items = statement
            .query_map(params![id, limit, offset], row_revision)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Page {
            items,
            total,
            offset,
            limit,
        })
    }

    pub fn edit(
        &mut self,
        id: &str,
        edit: Edit,
        expected: Option<Uuid>,
        request: Option<&str>,
    ) -> Result<Revision> {
        let key = signature("op", &(id, &edit, expected))?;
        self.edit_with_signature(id, edit, expected, request, &key)
    }

    pub(crate) fn edit_with_signature(
        &mut self,
        id: &str,
        edit: Edit,
        expected: Option<Uuid>,
        request: Option<&str>,
        key: &str,
    ) -> Result<Revision> {
        edit.validate_numbers()?;
        self.mutation(request, key, |tx| {
            let photo = photo_in(tx, id)?;
            check_expected(&photo, expected)?;
            let mut revision = revision_in(tx, photo.id, photo.current_revision)?;
            prepare_edit(tx, &photo, &mut revision, edit)?;
            commit_revision(tx, revision)
        })
    }

    pub fn develop_raw(
        &mut self,
        id: &str,
        settings: RawSettings,
        expected: Option<Uuid>,
        request: Option<&str>,
    ) -> Result<Revision> {
        let key = signature("raw.develop", &(id, &settings, expected))?;
        if let Some(result) = receipt(&self.db, request, &key)? {
            return Ok(result);
        }
        let photo = self.photo(id)?;
        check_expected(&photo, expected)?;
        let baseline = photo.raw_baseline.as_ref().ok_or_else(|| {
            Error::new(
                ErrorCode::Unsupported,
                "RAW development requires an imported RAW source",
            )
        })?;
        let current = revision_in(&self.db, photo.id, photo.current_revision)?;
        let active = current.graph.raw_develop.as_ref().unwrap_or(baseline);
        let mut source = self.open_verified_source(&photo)?;
        let development = if active.settings == settings {
            None
        } else if baseline.settings == settings {
            Some(baseline.clone())
        } else {
            Some(
                raw::develop(
                    &self.root,
                    &mut source,
                    &photo.source.format,
                    &photo.asset_hash,
                    &settings,
                )?
                .0,
            )
        };
        self.mutation(request, &key, |tx| {
            let latest = photo_in(tx, id)?;
            check_expected(&latest, Some(photo.current_revision))?;
            let Some(development) = development else {
                return Ok(current);
            };
            let mut revision = current;
            revision.graph.raw_develop = (development.dependency_blake3
                != baseline.dependency_blake3)
                .then_some(development);
            stages(&latest, &revision.graph)?;
            commit_revision(tx, revision)
        })
    }

    pub fn navigate(
        &mut self,
        id: &str,
        direction: Navigation,
        expected: Option<Uuid>,
        request: Option<&str>,
    ) -> Result<Revision> {
        self.mutation(request, &signature("history", &(id, direction, expected))?, |tx| {
            let photo = photo_in(tx, id)?;
            check_expected(&photo, expected)?;
            let current = revision_in(tx, photo.id, photo.current_revision)?;
            let to = match direction {
                Navigation::Undo => {
                    let parent = current.parent_id.ok_or_else(|| Error::new(ErrorCode::NotFound, "already at the original revision"))?;
                    tx.execute("INSERT OR REPLACE INTO redo(photo_id, from_id, to_id) VALUES (?1,?2,?3)", params![photo.id.to_string(), parent.to_string(), current.id.to_string()])?;
                    parent
                }
                Navigation::Redo => {
                    let next = tx.query_row("SELECT to_id FROM redo WHERE photo_id = ?1 AND from_id = ?2", params![photo.id.to_string(), current.id.to_string()], |row| row_uuid(row, 0))
                        .optional()?.ok_or_else(|| Error::new(ErrorCode::NotFound, "no redo revision is available"))?;
                    tx.execute("DELETE FROM redo WHERE photo_id = ?1 AND from_id = ?2", params![photo.id.to_string(), current.id.to_string()])?;
                    next
                }
            };
            let revision = revision_in(tx, photo.id, to)?;
            tx.execute("UPDATE photos SET current = ?1 WHERE id = ?2", params![to.to_string(), photo.id.to_string()])?;
            Ok(revision)
        })
    }

    pub(crate) fn lifecycle_lock(&self, id: Uuid) -> Result<File> {
        let directory = self.root.join("job-locks");
        fs::create_dir_all(&directory)?;
        let path = directory.join(id.to_string());
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?;
        file.try_lock().map_err(|e| match e {
            std::fs::TryLockError::WouldBlock => Error::new(
                ErrorCode::JobConflict,
                format!("job {id} already has an active worker"),
            ),
            std::fs::TryLockError::Error(e) => e.into(),
        })?;
        Ok(file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_mutation_during_a_read_is_detected_through_a_writable_alias() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("alias.orp");
        Project::create(&root, None).unwrap();
        let mut project = Project::open(&root).unwrap();
        let source = dir.path().join("source.png");
        let alias = dir.path().join("alias.png");
        image::RgbImage::new(8, 9).save(&source).unwrap();
        fs::hard_link(&source, &alias).unwrap();
        let photo = project
            .import(&[source], ImportMode::Reference, None)
            .unwrap()
            .remove(0);
        let mut original = project.open_verified_source(&photo).unwrap();
        let error = project
            .read_photo_source(&photo, &mut original, None, |file| {
                color::decode(file)?;
                image::RgbImage::from_pixel(8, 9, image::Rgb([40, 20, 30])).save(&alias)?;
                Ok(())
            })
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::SourceModified);
        assert_eq!(
            project.open_verified_source(&photo).unwrap_err().code,
            ErrorCode::SourceModified
        );
    }

    #[test]
    fn migrates_v1_and_reopens_after_move() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("old.orp");
        let created = Project::create(&root, Some("create")).unwrap();
        let mut project = Project::open(&root).unwrap();
        let input = dir.path().join("input.png");
        image::RgbImage::new(7, 6).save(&input).unwrap();
        let photos = project.import(&[input], ImportMode::Copy, None).unwrap();
        let id = &photos[0].short_id;
        assert_eq!(Project::create(&root, Some("create")).unwrap().photos, 0);
        assert_eq!(
            Project::create(&root, Some("create")).unwrap().id,
            created.id
        );
        assert_eq!(
            Project::create(&root, None).unwrap_err().code,
            ErrorCode::AlreadyExists
        );
        project
            .db
            .execute_batch("DROP TABLE style_defaults; PRAGMA user_version=10;")
            .unwrap();
        let review = Project::open_for_review(&root).unwrap();
        assert_eq!(review.info().unwrap().schema_version, 10);
        assert_eq!(
            review.photo(id).unwrap().current_revision,
            photos[0].initial_revision
        );
        drop(review);
        project
            .db
            .execute_batch(
                "DROP TABLE snapshot_revisions;
                 DROP TABLE batch_photos;
                 DROP TABLE batches;
                 DROP TABLE photo_reviews;
                 DROP TABLE photo_labels;
                 DROP TABLE export_presets;
                 DROP TABLE external_preparations;
                 DROP TABLE flyaway_sets;
                 DROP TABLE blemish_sets;
                 DROP TABLE subject_roles;
                 DROP TABLE subject_regions;
                 DROP TABLE subject_laterality;
                 DROP TABLE vision_subjects;
                 DROP TABLE vision_analyses;
                 DROP TABLE vision_installations;
                 DROP TABLE resolved_masks;
                 DROP TABLE selection_recipes;
                 DROP TABLE jobs;
                 DROP TABLE reference_images;
                 DROP TABLE color_samples;
                 DROP TABLE presets;
                 ALTER TABLE photos DROP COLUMN raw_json;
                 PRAGMA user_version=1;",
            )
            .unwrap();
        drop(project);
        let moved = dir.path().join("new.orp");
        fs::rename(root, &moved).unwrap();
        let reopened = Project::open(&moved).unwrap();
        assert_eq!(reopened.info().unwrap().id, created.id);
        assert_eq!(reopened.info().unwrap().schema_version, SCHEMA_VERSION);
        assert_eq!(reopened.jobs(0, 10).unwrap().total, 0);
        assert_eq!(
            reopened.photo(id).unwrap().current_revision,
            photos[0].initial_revision
        );
        assert_eq!(reopened.validate().unwrap().checked_sources, 1);
    }

    #[test]
    fn failed_import_and_partial_publication_never_commit_references() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("photos.orp");
        Project::create(&root, None).unwrap();
        let mut project = Project::open(&root).unwrap();
        let valid = dir.path().join("a.png");
        let invalid = dir.path().join("b.png");
        image::RgbImage::new(8, 9).save(&valid).unwrap();
        fs::write(&invalid, b"incomplete").unwrap();
        let orphan = root.join("originals/orphaned-temporary-file");
        fs::write(&orphan, b"interrupted incoming bytes").unwrap();
        assert!(
            project
                .import(&[valid.clone(), invalid], ImportMode::Copy, Some("import"))
                .is_err()
        );
        drop(project);
        let mut reopened = Project::open(&root).unwrap();
        assert_eq!(reopened.validate().unwrap().checked_sources, 0);
        let result = reopened
            .import(&[valid], ImportMode::Copy, Some("import"))
            .unwrap();
        assert!(orphan.exists());
        assert_eq!(
            hash_path(&root.join(&result[0].original_path)).unwrap(),
            result[0].asset_hash
        );
        assert_eq!(reopened.validate().unwrap().checked_sources, 1);
    }
}
