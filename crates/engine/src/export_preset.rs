use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

use rusqlite::{OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Error, ErrorCode, ExportOptions, OutputFormat, Project, Result,
    project::{signature, sync_dir},
};

const fn default_quality() -> u8 {
    90
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExportPreset {
    #[schemars(range(min = 1, max = 1))]
    pub version: u32,
    pub id: Uuid,
    pub name: String,
    pub format: OutputFormat,
    #[serde(default = "default_quality")]
    #[schemars(range(min = 1, max = 100))]
    pub quality: u8,
    #[serde(default)]
    pub options: ExportOptions,
}

impl ExportPreset {
    pub fn validate(&self) -> Result<()> {
        if self.version != 1 {
            return Err(Error::new(
                ErrorCode::Unsupported,
                "unsupported export preset version",
            ));
        }
        if self.id.is_nil()
            || self.name.trim().is_empty()
            || self.name.len() > 128
            || self.name.chars().any(char::is_control)
            || !(1..=100).contains(&self.quality)
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "invalid export preset ID, name or quality",
            ));
        }
        self.options.validate(self.format)?;
        self.options.profile.icc()?;
        Ok(())
    }
}

impl Project {
    pub fn export_presets(&self) -> Result<Vec<ExportPreset>> {
        let mut query = self
            .db
            .prepare("SELECT record FROM export_presets ORDER BY id")?;
        query
            .query_map([], |row| row.get::<_, String>(0))?
            .map(|raw| Ok(serde_json::from_str(&raw?)?))
            .collect()
    }

    pub fn export_preset(&self, id: Uuid) -> Result<ExportPreset> {
        let record: String = self
            .db
            .query_row(
                "SELECT record FROM export_presets WHERE id=?1",
                [id.to_string()],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| {
                Error::new(
                    ErrorCode::NotFound,
                    format!("export preset {id} was not found"),
                )
            })?;
        Ok(serde_json::from_str(&record)?)
    }

    pub fn import_export_preset(
        &mut self,
        preset: ExportPreset,
        request: Option<&str>,
    ) -> Result<ExportPreset> {
        preset.validate()?;
        for watermark in &preset.options.watermarks {
            crate::watermark::load(self, &watermark.asset)?;
        }
        let key = signature("export-presets import", &preset)?;
        self.mutation(request, &key, |tx| {
            let raw = serde_json::to_string(&preset)?;
            let added = tx.execute(
                "INSERT OR IGNORE INTO export_presets (id, record) VALUES (?1,?2)",
                params![preset.id.to_string(), raw],
            )?;
            if added == 0 {
                let stored: String = tx.query_row(
                    "SELECT record FROM export_presets WHERE id=?1",
                    [preset.id.to_string()],
                    |row| row.get(0),
                )?;
                if serde_json::from_str::<ExportPreset>(&stored)? != preset {
                    return Err(Error::new(
                        ErrorCode::AlreadyExists,
                        "export preset ID already belongs to a different definition",
                    ));
                }
            }
            Ok(preset)
        })
    }

    pub fn save_export_preset(&self, id: Uuid, path: &Path) -> Result<PathBuf> {
        let preset = self.export_preset(id)?;
        let absolute = std::path::absolute(path)?;
        let parent = absolute
            .parent()
            .ok_or_else(|| {
                Error::new(
                    ErrorCode::InvalidArgument,
                    "output needs a parent directory",
                )
            })?
            .canonicalize()?;
        let name = absolute
            .file_name()
            .ok_or_else(|| Error::new(ErrorCode::InvalidArgument, "output needs a file name"))?;
        let destination = parent.join(name);
        if destination.starts_with(&self.root) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "preset output must be outside the project",
            ));
        }
        let mut stage = tempfile::NamedTempFile::new_in(&parent)?;
        serde_json::to_writer_pretty(&mut stage, &preset)?;
        stage.write_all(b"\n")?;
        stage.as_file().sync_all()?;
        stage.persist_noclobber(&destination).map_err(|e| {
            if e.error.kind() == io::ErrorKind::AlreadyExists {
                Error::new(
                    ErrorCode::OutputCollision,
                    format!("{} already exists", destination.display()),
                )
            } else {
                e.error.into()
            }
        })?;
        sync_dir(&parent)?;
        Ok(destination)
    }
}
