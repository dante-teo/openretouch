use std::{
    cell::RefCell,
    collections::BTreeMap,
    fs::{self, File, Metadata},
    io::{self, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use rusqlite::{
    Connection, OptionalExtension, Transaction, TransactionBehavior, params_from_iter,
    types::{Value as SqlValue, ValueRef},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    Error, ErrorCode, Result, assets,
    project::{BASE_SCHEMA_VERSION, sync_dir},
};

const PORTRAIT_SCHEMA_VERSION: u32 = 2;
const SOURCE_SCHEMA_VERSION: u32 = 3;
const REFINEMENT_SCHEMA_VERSION: u32 = 4;
const MINI_SCHEMA_VERSION: u32 = 5;

pub(crate) fn required_version(db: &Connection) -> Result<u32> {
    let refinement_version: Option<u32> = db.query_row(
        "SELECT MAX(CASE WHEN json_extract(review.value,'$.refinement.status') IS NULL
                         THEN ?1 ELSE ?2 END)
         FROM external_preparations, json_each(record,'$.portraits') AS review
         WHERE json_extract(review.value,'$.refinement') IS NOT NULL",
        [REFINEMENT_SCHEMA_VERSION, MINI_SCHEMA_VERSION],
        |row| row.get(0),
    )?;
    if let Some(version) = refinement_version {
        return Ok(version);
    }
    let has_sources: bool = db.query_row(
        "SELECT EXISTS (
            SELECT 1 FROM revisions AS r, json_each(r.graph, '$.operations') AS op
            WHERE instr(r.graph, '\"sources\"') > 0
              AND json_extract(op.value, '$.adjustment.type') = 'external_patch'
              AND json_extract(op.value, '$.adjustment.parameters.blend.sources') IS NOT NULL
        )",
        [],
        |row| row.get(0),
    )?;
    if has_sources {
        return Ok(SOURCE_SCHEMA_VERSION);
    }
    let has_portraits: bool = db.query_row(
        "SELECT EXISTS (
            SELECT 1 FROM external_preparations
            WHERE json_array_length(record, '$.portraits') > 0
               OR EXISTS (
                   SELECT 1 FROM json_each(record, '$.candidates') AS candidate
                   WHERE json_extract(candidate.value, '$.original') IS NOT NULL
               )
        )",
        [],
        |row| row.get(0),
    )?;
    Ok(if has_portraits {
        PORTRAIT_SCHEMA_VERSION
    } else {
        BASE_SCHEMA_VERSION
    })
}

type Row = BTreeMap<String, Value>;
type Tables = BTreeMap<String, Vec<Row>>;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    tables: Tables,
    assets: BTreeMap<PathBuf, String>,
}

fn table_names(db: &Connection) -> Result<Vec<String>> {
    Ok(db
        .prepare("SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

fn structured_column(name: &str) -> bool {
    matches!(
        name,
        "graph" | "record" | "source_json" | "raw_json" | "response"
    )
}

fn save_tables(db: &Connection) -> Result<Tables> {
    let mut tables = Tables::new();
    for table in table_names(db)? {
        let mut statement = db.prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))?;
        let names: Vec<_> = statement
            .column_names()
            .into_iter()
            .map(str::to_owned)
            .collect();
        let mut data = Vec::new();
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let mut fields = Row::new();
            for (index, name) in names.iter().enumerate() {
                let value = match row.get_ref(index)? {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(value) => Value::from(value),
                    ValueRef::Real(value) => Value::from(value),
                    ValueRef::Text(value) if structured_column(name) => {
                        serde_json::from_slice(value)?
                    }
                    ValueRef::Text(value) => {
                        let text = std::str::from_utf8(value)
                            .map_err(|e| Error::invalid_project(e.to_string()))?;
                        Value::from(text)
                    }
                    ValueRef::Blob(_) => {
                        return Err(Error::invalid_project("unexpected binary project record"));
                    }
                };
                fields.insert(name.clone(), value);
            }
            data.push(fields);
        }
        tables.insert(table, data);
    }
    Ok(tables)
}

fn load_tables(db: &Connection, mut tables: Tables) -> Result<()> {
    let names = table_names(db)?;
    if !tables.keys().eq(names.iter()) {
        return Err(Error::invalid_project("invalid project tables"));
    }
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    tx.pragma_update(None, "defer_foreign_keys", true)?;
    for table in &names {
        tx.execute(&format!("DELETE FROM {table}"), [])?;
    }
    for table in names {
        let query = tx.prepare(&format!("SELECT * FROM {table} LIMIT 0"))?;
        let columns = query.column_names();
        let args = vec!["?"; columns.len()].join(",");
        let mut insert = tx.prepare(&format!("INSERT INTO {table} VALUES ({args})"))?;
        for mut row in tables.remove(&table).expect("validated table name") {
            let mut values = Vec::with_capacity(columns.len());
            for name in &columns {
                let value = row
                    .remove(*name)
                    .ok_or_else(|| Error::invalid_project(format!("missing {table}.{name}")))?;
                let value = match value {
                    Value::Null if *name != "response" => SqlValue::Null,
                    value if structured_column(name) => {
                        SqlValue::Text(serde_json::to_string(&value)?)
                    }
                    Value::String(value) => SqlValue::Text(value),
                    Value::Number(value) if value.is_i64() => {
                        SqlValue::Integer(value.as_i64().unwrap())
                    }
                    Value::Number(value) => SqlValue::Real(
                        value
                            .as_f64()
                            .ok_or_else(|| Error::invalid_project("invalid project number"))?,
                    ),
                    _ => {
                        return Err(Error::invalid_project(format!(
                            "invalid value for {table}.{name}"
                        )));
                    }
                };
                values.push(value);
            }
            if !row.is_empty() {
                return Err(Error::invalid_project(format!(
                    "unexpected columns in {table}"
                )));
            }
            insert.execute(params_from_iter(values))?;
        }
    }
    if tx
        .query_row("PRAGMA foreign_key_check", [], |_| Ok(()))
        .optional()?
        .is_some()
    {
        return Err(Error::invalid_project(
            "project contains an invalid cross-reference",
        ));
    }
    let projects: i64 = tx.query_row("SELECT count(*) FROM project", [], |row| row.get(0))?;
    if projects != 1 {
        return Err(Error::invalid_project(
            "project must have exactly one identity",
        ));
    }
    tx.commit()?;
    Ok(())
}

fn load(file: File, db: &Connection, root: &Path) -> Result<()> {
    let document: Document = serde_json::from_reader(BufReader::new(file))
        .map_err(|e| Error::invalid_project(format!("invalid OpenRetouch JSON: {e}")))?;
    if !matches!(
        document.version,
        BASE_SCHEMA_VERSION
            | PORTRAIT_SCHEMA_VERSION
            | SOURCE_SCHEMA_VERSION
            | REFINEMENT_SCHEMA_VERSION
            | MINI_SCHEMA_VERSION
    ) {
        return Err(Error::new(
            ErrorCode::Unsupported,
            format!("unsupported project format version {}", document.version),
        ));
    }
    for (asset, contents) in document.assets {
        if !assets::asset_path_allowed(&asset) {
            return Err(Error::invalid_project(format!(
                "invalid project asset path {}",
                asset.display()
            )));
        }
        let path = root.join(asset);
        let parent = path.parent().expect("asset has a parent");
        fs::create_dir_all(parent)?;
        if !path.exists() {
            let bytes = STANDARD
                .decode(contents)
                .map_err(|e| Error::invalid_project(format!("invalid project asset: {e}")))?;
            let mut staged = crate::storage::staging_file(parent)?;
            staged.write_all(&bytes)?;
            staged.persist_noclobber(&path).map_err(|e| e.error)?;
        }
    }
    load_tables(db, document.tables)
}

fn stage(path: &Path, db: &Connection, root: &Path) -> Result<tempfile::NamedTempFile> {
    let photos = assets::photos(db)?;
    let references = assets::records(db, "SELECT record FROM reference_images")?;
    let mut material = BTreeMap::new();
    for relative in assets::dependencies(root, db, &photos, &references)? {
        let mut source = assets::open_regular(root, &relative)?;
        let mut encoded = Vec::new();
        let mut writer = base64::write::EncoderWriter::new(&mut encoded, &STANDARD);
        io::copy(&mut source, &mut writer)?;
        writer.finish()?;
        drop(writer);
        material.insert(
            relative,
            String::from_utf8(encoded).expect("base64 is ASCII"),
        );
    }
    let document = Document {
        version: required_version(db)?,
        tables: save_tables(db)?,
        assets: material,
    };
    let mut staged = tempfile::Builder::new()
        .prefix(".openretouch-save-")
        .tempfile_in(path.parent().expect("absolute project path"))?;
    {
        let mut writer = BufWriter::new(staged.as_file_mut());
        serde_json::to_writer_pretty(&mut writer, &document)?;
        writer.write_all(b"\n")?;
        writer.flush()?;
    }
    staged.as_file().sync_all()?;
    Ok(staged)
}

#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl Stamp {
    fn new(metadata: Metadata) -> io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            len: metadata.len(),
            modified: metadata.modified()?,
            #[cfg(unix)]
            identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ),
        })
    }
}

pub(crate) struct WriteTransaction<'a> {
    tx: Transaction<'a>,
    lock: File,
}

impl<'a> std::ops::Deref for WriteTransaction<'a> {
    type Target = Transaction<'a>;

    fn deref(&self) -> &Self::Target {
        &self.tx
    }
}

pub(crate) struct ProjectFile {
    pub(crate) path: PathBuf,
    stamp: RefCell<Stamp>,
    read_only: bool,
}

impl ProjectFile {
    pub(crate) fn create(path: &Path, db: &Connection, root: &Path) -> Result<()> {
        stage(path, db, root)?
            .persist_noclobber(path)
            .map_err(|e| {
                if e.error.kind() == io::ErrorKind::AlreadyExists {
                    Error::new(
                        ErrorCode::AlreadyExists,
                        format!("{} already exists", path.display()),
                    )
                } else {
                    e.error.into()
                }
            })?;
        sync_dir(path.parent().unwrap())
    }

    pub(crate) fn open(
        path: PathBuf,
        db: &Connection,
        root: &Path,
        read_only: bool,
    ) -> Result<Self> {
        let file = Self::read(&path)?;
        let stamp = Stamp::new(file.metadata()?)?;
        load(file, db, root)?;
        Ok(Self {
            path,
            stamp: RefCell::new(stamp),
            read_only,
        })
    }

    fn read(path: &Path) -> Result<File> {
        assets::open_regular(path.parent().unwrap(), Path::new(path.file_name().unwrap())).map_err(
            |error| {
                if error.kind() == io::ErrorKind::NotFound {
                    Error::new(
                        ErrorCode::NotFound,
                        format!("project {} does not exist", path.display()),
                    )
                } else {
                    error.into()
                }
            },
        )
    }

    pub(crate) fn refresh(&self, db: &Connection, root: &Path) -> Result<()> {
        if !db.is_autocommit() || self.read_only {
            return Ok(());
        }
        let file = Self::read(&self.path)?;
        let stamp = Stamp::new(file.metadata()?)?;
        if *self.stamp.borrow() != stamp {
            load(file, db, root)?;
            self.stamp.replace(stamp);
        }
        Ok(())
    }

    pub(crate) fn begin_write<'a>(
        &self,
        db: &'a Connection,
        root: &Path,
    ) -> Result<WriteTransaction<'a>> {
        if self.read_only {
            return Err(Error::argument("project is open for review only"));
        }
        loop {
            let lock = Self::read(&self.path)?;
            lock.lock()?;
            let stamp = Stamp::new(lock.metadata()?)?;
            if stamp != Stamp::new(fs::symlink_metadata(&self.path)?)? {
                continue;
            }
            if *self.stamp.borrow() != stamp {
                load(lock.try_clone()?, db, root)?;
                self.stamp.replace(stamp);
            }
            let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
            return Ok(WriteTransaction { tx, lock });
        }
    }

    pub(crate) fn commit(&self, write: WriteTransaction<'_>, root: &Path) -> Result<()> {
        let WriteTransaction { tx, lock } = write;
        let parent = self.path.parent().unwrap();
        if *self.stamp.borrow() != Stamp::new(fs::symlink_metadata(&self.path)?)? {
            return Err(Error::new(
                ErrorCode::RevisionConflict,
                "project changed while editing; reopen and retry",
            ));
        }
        let staged = stage(&self.path, &tx, root)?;
        staged
            .as_file()
            .set_permissions(lock.metadata()?.permissions())?;
        tx.commit()?;
        let published = staged.persist(&self.path).map_err(|error| error.error)?;
        self.stamp.replace(Stamp::new(published.metadata()?)?);
        sync_dir(parent)
    }
}

#[test]
fn mixed_portrait_reviews_require_the_newest_reader() {
    let db = Connection::open_in_memory().unwrap();
    db.execute("CREATE TABLE external_preparations(record TEXT)", [])
        .unwrap();
    let insert = |refinement: Value| {
        let record = serde_json::json!({"portraits":[{"refinement": refinement}]});
        db.execute(
            "INSERT INTO external_preparations VALUES (?1)",
            [record.to_string()],
        )
        .unwrap();
    };
    insert(serde_json::json!({"max_fine_fraction":0.1,"structure_error":[0.,0.,0.]}));
    assert_eq!(required_version(&db).unwrap(), 4);
    insert(serde_json::json!({"status":"unchanged","correction":null}));
    assert_eq!(required_version(&db).unwrap(), 5);
}
