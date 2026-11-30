use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use rusqlite::{Connection, OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Adjustment, Error, ErrorCode, Graph, Operation, Photographic, Project, Result, Revision,
    Selection,
    model::stages,
    project::{
        check_expected, commit_revision, photo_in, receipt, revision_in, signature, sync_dir,
    },
};

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetCategory {
    Tone,
    WhiteBalance,
    Color,
    Curves,
    Detail,
    Match,
}

impl PresetCategory {
    fn of(adjustment: &Adjustment) -> Result<Self> {
        let category = match adjustment {
            Adjustment::Exposure { .. } => Self::Tone,
            Adjustment::Photographic {
                parameters,
                mask: None,
                ..
            } => match parameters {
                Photographic::Exposure { .. } | Photographic::Tone { .. } => Self::Tone,
                Photographic::WhiteBalance { .. } => Self::WhiteBalance,
                Photographic::Color { .. }
                | Photographic::ChannelBalance { .. }
                | Photographic::Grade { .. } => Self::Color,
                Photographic::Levels { .. } | Photographic::Curve { .. } => Self::Curves,
                Photographic::Detail { .. } => Self::Detail,
                Photographic::Match { .. } => Self::Match,
            },
            _ => {
                return Err(Error::new(
                    ErrorCode::Unsupported,
                    "presets support global photographic operations",
                ));
            }
        };
        Ok(category)
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PresetItem {
    pub slot_id: Uuid,
    pub adjustment: Adjustment,
    pub enabled: bool,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub strength: f64,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    #[schemars(range(min = 1, max = 1))]
    pub version: u32,
    pub id: Uuid,
    pub edition: u32,
    pub name: String,
    #[schemars(length(min = 1, max = 128))]
    pub items: Vec<PresetItem>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct PresetBinding {
    pub preset_id: Uuid,
    pub slot_id: Uuid,
    pub edition: u32,
    pub category: PresetCategory,
    pub overridden: bool,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PresetTarget {
    pub photo: String,
    pub expect_revision: Option<Uuid>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PresetSync {
    pub categories: Vec<PresetCategory>,
    pub reset_overrides: bool,
}

impl Preset {
    pub fn validate(&self) -> Result<()> {
        if self.version != 1 {
            return Err(Error::new(
                ErrorCode::Unsupported,
                "unsupported preset JSON version",
            ));
        }
        if self.id.is_nil()
            || self.edition == 0
            || self.name.trim().is_empty()
            || self.name.len() > 128
            || self.name.chars().any(char::is_control)
            || !(1..=128).contains(&self.items.len())
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "preset needs an ID, positive edition, valid name, and 1–128 items",
            ));
        }
        let mut slots = HashSet::with_capacity(self.items.len());
        for item in &self.items {
            PresetCategory::of(&item.adjustment)?;
            if item.slot_id.is_nil() || !slots.insert(item.slot_id) {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "preset slots must have distinct, non-empty UUIDs",
                ));
            }
            item.adjustment.validate_parameters(item.strength)?;
        }
        Ok(())
    }
}

impl PresetItem {
    fn operation(&self, id: Uuid, preset: &Preset, category: PresetCategory) -> Operation {
        Operation {
            id,
            enabled: self.enabled,
            strength: self.strength,
            adjustment: self.adjustment.clone(),
            anchor: None,
            preset: Some(PresetBinding {
                preset_id: preset.id,
                slot_id: self.slot_id,
                edition: preset.edition,
                category,
                overridden: false,
            }),
        }
    }
}

fn preset_in(db: &Connection, id: Uuid, edition: Option<u32>) -> Result<Preset> {
    let raw: String = db.query_row(
        "SELECT record FROM presets WHERE id = ?1 AND (?2 IS NULL OR edition = ?2) ORDER BY edition DESC LIMIT 1",
        params![id.to_string(), edition], |row| row.get(0)
    ).optional()?.ok_or_else(|| Error::new(ErrorCode::NotFound, format!("preset {id} edition {edition:?} was not found")))?;
    let preset: Preset = serde_json::from_str(&raw)?;
    preset.validate()?;
    Ok(preset)
}

fn file_export(preset: &Preset, root: &Path, path: &Path) -> Result<PathBuf> {
    let path = std::path::absolute(path)?;
    let parent = path
        .parent()
        .ok_or_else(|| {
            Error::new(
                ErrorCode::InvalidArgument,
                "preset output needs an existing parent",
            )
        })?
        .canonicalize()?;
    let name = path.file_name().ok_or_else(|| {
        Error::new(
            ErrorCode::InvalidArgument,
            "preset output needs a file name",
        )
    })?;
    let path = parent.join(name);
    if parent.starts_with(root) {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            "write preset JSON outside the project",
        ));
    }
    let bytes = serde_json::to_string_pretty(preset)? + "\n";
    if path.exists() && fs::read(&path)? == bytes.as_bytes() {
        return Ok(path);
    }
    let mut temp = tempfile::NamedTempFile::new_in(&parent)?;
    temp.write_all(bytes.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(&path).map_err(|e| {
        if e.error.kind() == std::io::ErrorKind::AlreadyExists {
            Error::new(ErrorCode::OutputCollision, "preset output already exists")
        } else {
            e.error.into()
        }
    })?;
    sync_dir(&parent)?;
    Ok(path)
}

impl Project {
    pub fn presets(&self) -> Result<Vec<Preset>> {
        let mut query = self.db.prepare("SELECT record FROM presets JOIN (SELECT id, MAX(edition) AS latest FROM presets GROUP BY id) USING(id) WHERE edition = latest ORDER BY presets.id")?;
        query
            .query_map([], |row| row.get::<_, String>(0))?
            .map(|row| serde_json::from_str(&row?).map_err(Into::into))
            .collect()
    }

    pub fn preset(&self, id: Uuid, edition: Option<u32>) -> Result<Preset> {
        preset_in(&self.db, id, edition)
    }

    pub fn preset_export(&self, id: Uuid, edition: Option<u32>, path: &Path) -> Result<PathBuf> {
        file_export(&self.preset(id, edition)?, &self.root, path)
    }

    pub fn preset_create(
        &mut self,
        name: String,
        photo: &str,
        selection: &Selection,
        operations: &[Uuid],
        request: Option<&str>,
    ) -> Result<Preset> {
        let key = signature("presets create", &(&name, photo, selection, operations))?;
        self.mutation(request, &key, |tx| {
            let photo = photo_in(tx, photo)?;
            let revision_id = match selection {
                Selection::Current => photo.current_revision,
                Selection::Original => photo.initial_revision,
                Selection::Revision(id) => *id,
            };
            let revision = revision_in(tx, photo.id, revision_id)?;
            let operations: HashSet<_> = operations.iter().copied().collect();
            let mut items = Vec::new();
            for op in revision.graph.operations {
                let portable = PresetCategory::of(&op.adjustment).is_ok();
                if (operations.is_empty() && portable) || operations.contains(&op.id) {
                    items.push(PresetItem {
                        slot_id: Uuid::new_v4(),
                        adjustment: op.adjustment,
                        enabled: op.enabled,
                        strength: op.strength,
                    });
                }
            }
            if !operations.is_empty() && operations.len() != items.len() {
                return Err(Error::new(
                    ErrorCode::NotFound,
                    "one or more selected preset operations were not found",
                ));
            }
            let preset = Preset {
                version: 1,
                id: Uuid::new_v4(),
                edition: 1,
                name,
                items,
            };
            store(tx, &preset)?;
            Ok(preset)
        })
    }

    pub fn preset_import(
        &mut self,
        preset: Preset,
        expect_edition: Option<u32>,
        request: Option<&str>,
    ) -> Result<Preset> {
        let key = signature("presets import", &(&preset, expect_edition))?;
        self.mutation(request, &key, |tx| {
            preset.validate()?;
            let saved = preset_in(tx, preset.id, None);
            match saved {
                Ok(existing) if existing == preset => return Ok(existing),
                Ok(existing) => {
                    if expect_edition != Some(existing.edition) || existing.edition.checked_add(1) != Some(preset.edition) {
                        return Err(Error::new(ErrorCode::RevisionConflict,
                            format!("preset is at edition {}; provide --expect-edition and the next edition in the JSON", existing.edition)));
                    }
                    validate_slot_history(tx, &preset)?;
                }
                Err(e) if e.code == ErrorCode::NotFound && expect_edition.is_none() => {}
                Err(e) => return Err(e),
            }
            store(tx, &preset)?;
            Ok(preset)
        })
    }

    pub fn preset_apply(
        &mut self,
        id: Uuid,
        edition: Option<u32>,
        targets: &[PresetTarget],
        sync: &PresetSync,
        request: Option<&str>,
    ) -> Result<Vec<Revision>> {
        if !(1..=200).contains(&targets.len()) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "apply a preset to between 1 and 200 targets",
            ));
        }
        let key = signature("presets apply", &(id, edition, targets, sync))?;
        if let Some(saved) = receipt(&self.db, request, &key)? {
            return Ok(saved);
        }
        self.mutation(request, &key, |tx| {
            let preset = preset_in(tx, id, edition)?;
            let mut seen = HashSet::with_capacity(targets.len());
            let mut revisions = Vec::with_capacity(targets.len());
            for target in targets {
                let photo = photo_in(tx, &target.photo)?;
                if !seen.insert(photo.id) {
                    return Err(Error::new(
                        ErrorCode::InvalidArgument,
                        "preset targets contain the same photo twice",
                    ));
                }
                check_expected(&photo, target.expect_revision)?;
                let mut revision = revision_in(tx, photo.id, photo.current_revision)?;
                if synchronize(&preset, &mut revision.graph, sync)? {
                    stages(&photo, &revision.graph)?;
                    revision = commit_revision(tx, revision)?;
                }
                revisions.push(revision);
            }
            Ok(revisions)
        })
    }
}

fn validate_slot_history(db: &Connection, preset: &Preset) -> Result<()> {
    let categories = preset
        .items
        .iter()
        .map(|item| Ok((item.slot_id, PresetCategory::of(&item.adjustment)?)))
        .collect::<Result<HashMap<_, _>>>()?;
    let mut query = db.prepare("SELECT record FROM presets WHERE id = ?1")?;
    let records = query.query_map([preset.id.to_string()], |row| row.get::<_, String>(0))?;
    for record in records {
        let previous: Preset = serde_json::from_str(&record?)?;
        for item in previous.items {
            if let Some(category) = categories.get(&item.slot_id)
                && *category != PresetCategory::of(&item.adjustment)?
            {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "preset slot categories are stable; use a new slot ID for a different category",
                ));
            }
        }
    }
    Ok(())
}

fn store(db: &Connection, preset: &Preset) -> Result<()> {
    preset.validate()?;
    db.execute(
        "INSERT INTO presets(id, edition, record) VALUES (?1,?2,?3)",
        params![
            preset.id.to_string(),
            preset.edition,
            serde_json::to_string(preset)?
        ],
    )?;
    Ok(())
}

fn synchronize(preset: &Preset, graph: &mut Graph, sync: &PresetSync) -> Result<bool> {
    let selected = |category| sync.categories.is_empty() || sync.categories.contains(&category);
    let belongs = |binding: &PresetBinding| binding.preset_id == preset.id;
    let has_slot = |slot_id| preset.items.iter().any(|item| item.slot_id == slot_id);
    let original_operations = graph.operations.clone();
    let original_tombstones = graph.preset_removals.clone();
    if sync.reset_overrides {
        graph
            .preset_removals
            .retain(|binding| !belongs(binding) || !selected(binding.category));
    }
    graph.operations.retain(|op| {
        op.preset.as_ref().is_none_or(|binding| {
            !belongs(binding)
                || !selected(binding.category)
                || has_slot(binding.slot_id)
                || (binding.overridden && !sync.reset_overrides)
        })
    });
    for item in &preset.items {
        let category = PresetCategory::of(&item.adjustment)?;
        if !selected(category)
            || graph
                .preset_removals
                .iter()
                .any(|binding| belongs(binding) && binding.slot_id == item.slot_id)
        {
            continue;
        }
        let existing = graph.operations.iter_mut().find(|op| {
            op.preset
                .as_ref()
                .is_some_and(|binding| belongs(binding) && binding.slot_id == item.slot_id)
        });
        match existing {
            Some(existing)
                if existing
                    .preset
                    .as_ref()
                    .is_some_and(|binding| !binding.overridden || sync.reset_overrides) =>
            {
                *existing = item.operation(existing.id, preset, category);
            }
            Some(_) => {}
            None => graph
                .operations
                .push(item.operation(Uuid::new_v4(), preset, category)),
        }
    }
    let mut ordered = Vec::new();
    for (index, op) in graph.operations.iter().enumerate() {
        if let Some(binding) = &op.preset
            && belongs(binding)
            && selected(binding.category)
            && !binding.overridden
            && let Some(position) = preset
                .items
                .iter()
                .position(|item| item.slot_id == binding.slot_id)
        {
            ordered.push((index, position, op.clone()));
        }
    }
    let indices: Vec<_> = ordered.iter().map(|(i, _, _)| *i).collect();
    ordered.sort_by_key(|(_, position, _)| *position);
    for (index, (_, _, op)) in indices.into_iter().zip(ordered) {
        graph.operations[index] = op;
    }
    Ok(graph.operations != original_operations || graph.preset_removals != original_tombstones)
}
