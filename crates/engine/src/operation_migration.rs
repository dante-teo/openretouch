use std::collections::HashMap;

use rusqlite::{Connection, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, value::RawValue};

use crate::{
    Adjustment, Error, ErrorCode, Graph, Result,
    model::{Stage, operation_stage_with_identity, stages},
    project::photo_in,
};

// These records can embed adjustments, output options or a pinned stage identity.
const RECORDS: &[(&str, &str)] = &[
    ("revisions", "graph"),
    ("presets", "record"),
    ("export_presets", "record"),
    ("batches", "record"),
    ("batch_photos", "record"),
    ("jobs", "record"),
    ("requests", "response"),
    ("external_preparations", "record"),
    ("resolved_masks", "record"),
    ("vision_analyses", "record"),
    ("blemish_sets", "record"),
    ("flyaway_sets", "record"),
];

#[derive(Debug, Default, JsonSchema, Serialize)]
pub struct OperationMigration {
    pub applied: bool,
    pub changed_records: usize,
    pub adjustments: usize,
    pub changed_rendering: usize,
    pub unresolved_stage_dependencies: usize,
    pub incompatible_records: Vec<String>,
}

#[derive(Deserialize)]
struct StoredGraph<'a> {
    #[serde(borrow)]
    operations: Vec<StoredOperation<'a>>,
}

#[derive(Deserialize)]
struct StoredOperation<'a> {
    #[serde(borrow)]
    adjustment: &'a RawValue,
}

#[derive(Default)]
struct StageUpdates {
    // A missing replacement means the same stage used different rendering.
    keys: HashMap<String, Option<String>>,
    transforms: HashMap<String, String>,
}

impl StageUpdates {
    fn record(&mut self, old: Stage, new: &Stage, identical_pixels: bool, identical_grid: bool) {
        if old.key != new.key {
            self.keys
                .insert(old.key, identical_pixels.then(|| new.key.clone()));
        }
        if identical_grid && old.transform_id != new.transform_id {
            self.transforms
                .insert(old.transform_id, new.transform_id.clone());
        }
    }

    fn rebind_external(&self, object: &mut Map<String, Value>) {
        let Some(manifest) = object.get("manifest") else {
            return;
        };
        let Some(stage) = manifest.get("stage_key").and_then(Value::as_str) else {
            return;
        };
        let Some(transform) = manifest
            .pointer("/mapping/transform_id")
            .and_then(Value::as_str)
        else {
            return;
        };
        let deformation = manifest.get("deformation_key").and_then(Value::as_str);
        let new_stage = self
            .keys
            .get(stage)
            .and_then(Option::as_deref)
            .unwrap_or(stage);
        let new_transform = self
            .transforms
            .get(transform)
            .map_or(transform, String::as_str);
        let new_deformation =
            deformation.map(|key| self.transforms.get(key).map_or(key, String::as_str));
        if new_stage != stage || new_transform != transform || new_deformation != deformation {
            object.insert(
                "stage_binding".into(),
                serde_json::json!({
                    "stage_key": new_stage,
                    "transform_id": new_transform,
                    "deformation_key": new_deformation,
                }),
            );
        }
    }

    fn update(&self, object: &mut Map<String, Value>, report: &mut OperationMigration) {
        for field in ["input_stage_key", "stage_key"] {
            if let Some(value) = object.get_mut(field)
                && let Some(update) = value.as_str().and_then(|key| self.keys.get(key))
            {
                if let Some(key) = update {
                    *value = Value::from(key.as_str());
                } else {
                    report.unresolved_stage_dependencies += 1;
                }
            }
        }
        if let Some(value) = object.get_mut("transform_id")
            && let Some(transform) = value.as_str().and_then(|key| self.transforms.get(key))
        {
            *value = Value::from(transform.as_str());
        }
    }
}

fn unsupported(reason: impl Into<String>) -> Error {
    Error::new(ErrorCode::Unsupported, reason)
}

fn has_table(db: &Connection, table: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [table],
        |row| row.get(0),
    )?)
}

pub(crate) fn require_current(db: &Connection) -> Result<()> {
    for &(table, column) in RECORDS {
        // Only the edit and delivery records can contain an obsolete selector.
        if !matches!(
            table,
            "revisions"
                | "presets"
                | "export_presets"
                | "batches"
                | "batch_photos"
                | "jobs"
                | "requests"
        ) || !has_table(db, table)?
        {
            continue;
        }
        let legacy: bool = db.query_row(
            &format!(
                "SELECT EXISTS(
                   SELECT 1 FROM {table}, json_tree({table}.{column}) AS obj
                   WHERE obj.type='object' AND (
                     (json_extract(obj.value, '$.type') IN
                       ('photographic','localized','lens_profile','geometry','external_patch','retouch')
                       AND json_type(obj.value, '$.version') IS NOT NULL)
                     OR json_type(obj.value, '$.edge_aware_sharpening') IS NOT NULL
                     OR (json_type(obj.value, '$.sharpening') IN ('integer','real')
                         AND json_extract(obj.value, '$.sharpening') > 0)
                   )
                 )"
            ),
            [],
            |row| row.get(0),
        )?;
        if legacy {
            return Err(unsupported(
                "project contains historical editing or export operations; run project migrate-operations to review the changes",
            ));
        }
    }
    Ok(())
}

fn convert_adjustment(db: &Connection, value: &mut Value) -> Result<bool> {
    let op = value
        .as_object_mut()
        .ok_or_else(|| unsupported("invalid adjustment record"))?;
    let kind = op
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let Some(version) = op.remove("version") else {
        return Ok(false);
    };
    let version = version
        .as_u64()
        .ok_or_else(|| unsupported("invalid historical operation version"))?;
    let params = op.get_mut("parameters").and_then(Value::as_object_mut);
    let changed = match (kind.as_str(), version) {
        ("geometry" | "lens_profile", 1) => false,
        ("external_patch", 1..=2) => false,
        ("photographic" | "localized", 1..=2) => {
            let params = params.ok_or_else(|| unsupported("missing photographic parameters"))?;
            match params
                .get("operator")
                .and_then(Value::as_str)
                .unwrap_or_default()
            {
                "match" if params.get("refinement").is_none_or(Value::is_null) => {
                    let chroma = params.get("chroma_delta").and_then(Value::as_array);
                    if chroma.is_some_and(|delta| delta.iter().any(|v| v.as_f64() != Some(0.0))) {
                        let l = params
                            .get("provenance")
                            .and_then(|value| value.pointer("/subject_average_oklab/0"))
                            .and_then(Value::as_f64)
                            .unwrap_or(0.18_f64.cbrt())
                            .max(0.08);
                        let normalized = chroma
                            .unwrap()
                            .iter()
                            .map(|value| {
                                Value::from((value.as_f64().unwrap_or(0.0) / l).clamp(-0.25, 0.25))
                            })
                            .collect();
                        params.insert("chroma_delta".into(), Value::Array(normalized));
                    }
                    params.remove("refinement");
                    true
                }
                "tone" | "white_balance" | "color" | "grade" | "curve" | "detail" => version == 1,
                _ => false,
            }
        }
        ("retouch", 1..=3) => {
            let params = params.ok_or_else(|| unsupported("missing retouch parameters"))?;
            match (params.get("tool").and_then(Value::as_str), version) {
                (Some("clone" | "heal" | "inpaint"), 3) => {
                    params.insert("mode".into(), Value::from("strand"));
                    false
                }
                (Some("clone" | "heal" | "inpaint" | "liquify"), 1) => true,
                (Some("clone" | "heal" | "inpaint" | "liquify"), 2) => false,
                (Some("frequency" | "frequency_v2"), 1) => {
                    let tool = if params["tool"] == "frequency" {
                        "fixed_frequency"
                    } else {
                        "frequency"
                    };
                    params.insert("tool".into(), Value::from(tool));
                    false
                }
                (Some("skin"), 1) => convert_skin(params)?,
                (Some("dodge" | "burn"), 1) => false,
                _ => {
                    return Err(unsupported(format!(
                        "unsupported historical retouch tool or version {version}"
                    )));
                }
            }
        }
        _ => {
            return Err(unsupported(format!(
                "unsupported historical {kind} version {version}"
            )));
        }
    };
    let adjustment = serde_json::from_value::<Adjustment>(value.clone())
        .map_err(|error| unsupported(error.to_string()))?;
    if let Adjustment::ExternalPatch { parameters } = adjustment {
        parameters
            .validate()
            .map_err(|error| unsupported(format!("historical external patch: {error}")))?;
        return parameters
            .migration_changes_resampling(db)
            .map_err(|error| unsupported(format!("historical external patch: {error}")));
    }
    Ok(changed)
}

fn convert_skin(params: &mut Map<String, Value>) -> Result<bool> {
    let correction = params
        .get_mut("correction")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| unsupported("missing skin correction"))?;
    let kind = correction
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match kind {
        "harmonize_v2" => {
            correction.insert("type".into(), Value::from("harmonize"));
        }
        "refine_texture_v2" => {
            let settings = correction
                .remove("settings")
                .ok_or_else(|| unsupported("missing adaptive frequency settings"))?;
            params.clear();
            params.insert("tool".into(), Value::from("frequency"));
            params.insert("settings".into(), settings);
        }
        "smooth" | "tone_even" | "texture_recover" => {
            let recover = kind == "texture_recover";
            let luminance_only = kind == "tone_even";
            let amount = correction
                .get("amount")
                .and_then(Value::as_f64)
                .unwrap_or(if recover { 0.15 } else { 0.35 }) as f32;
            let radius = correction.get("radius").cloned();
            *params = serde_json::json!({
                "tool": "fixed_frequency",
                "settings": {
                    "radius": radius,
                    "smoothing": if recover { 0.0 } else { amount },
                    "texture": if recover { 1.0 + amount } else { 1.0 },
                    "luminance_only": luminance_only
                }
            })
            .as_object()
            .unwrap()
            .clone();
        }
        _ => {}
    }
    Ok(false)
}

fn walk(
    value: &mut Value,
    visit: &mut impl FnMut(&mut Map<String, Value>) -> Result<()>,
) -> Result<()> {
    match value {
        Value::Object(object) => {
            visit(object)?;
            let external = object.contains_key("pinned_input");
            for (name, next) in object {
                if !external || name != "manifest" {
                    walk(next, visit)?;
                }
            }
        }
        Value::Array(values) => {
            for next in values {
                walk(next, visit)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn migrate_records(db: &Connection, apply: bool) -> Result<OperationMigration> {
    let mut report = OperationMigration::default();
    let mut pending = Vec::new();
    let mut stage_updates = StageUpdates::default();
    for &(table, column) in RECORDS {
        if !has_table(db, table)? {
            continue;
        }
        let select = if table == "revisions" {
            ", photo_id"
        } else {
            ""
        };
        let mut statement = db.prepare(&format!("SELECT rowid,{column}{select} FROM {table}"))?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let rowid: i64 = row.get(0)?;
            let raw: String = row.get(1)?;
            let original: Value = serde_json::from_str(&raw)?;
            let mut record = original.clone();
            let mut changed_ops = Vec::new();
            let result = walk(&mut record, &mut |object| {
                if let Some(adjustment) = object.get_mut("adjustment") {
                    let historical = adjustment.get("version").is_some();
                    let changed = convert_adjustment(db, adjustment)?;
                    changed_ops.push(changed);
                    report.adjustments += usize::from(historical);
                    report.changed_rendering += usize::from(changed);
                }
                if let Some(options) = object.get_mut("options").and_then(Value::as_object_mut) {
                    let edge = options
                        .remove("edge_aware_sharpening")
                        .and_then(|value| value.as_bool());
                    if edge != Some(true)
                        && options
                            .get("sharpening")
                            .and_then(Value::as_f64)
                            .is_some_and(|amount| amount > 0.0)
                    {
                        report.changed_rendering += 1;
                    }
                }
                Ok(())
            });
            if let Err(error) = result {
                report
                    .incompatible_records
                    .push(format!("{table} row {rowid}: {error}"));
                continue;
            }
            if table == "revisions" && record != original {
                let photo = photo_in(db, &row.get::<_, String>(2)?)?;
                let old: StoredGraph<'_> = serde_json::from_str(&raw)?;
                let graph: Graph = serde_json::from_value(record.clone())?;
                let new = stages(&photo, &graph)?;
                let mut old_stage = new[0].clone();
                let mut identical_pixels = true;
                let mut identical_grid = true;
                for (((op, saved), changed), current) in graph
                    .operations
                    .iter()
                    .zip(old.operations)
                    .zip(changed_ops)
                    .zip(&new[1..])
                {
                    let strength = graph.operation_strength(op);
                    let previous = old_stage.clone();
                    old_stage =
                        operation_stage_with_identity(&previous, op, strength, saved.adjustment)?;
                    if op.enabled && strength != 0.0 && changed && old_stage.key != previous.key {
                        identical_pixels = false;
                        if matches!(
                            &op.adjustment,
                            Adjustment::Retouch {
                                parameters: crate::Retouch::Liquify { .. },
                                ..
                            }
                        ) {
                            identical_grid = false;
                        }
                    }
                    stage_updates.record(
                        old_stage.clone(),
                        current,
                        identical_pixels,
                        identical_grid,
                    );
                }
            }
            pending.push((table, column, rowid, original, record));
        }
    }
    for (table, column, rowid, old, mut new) in pending {
        walk(&mut new, &mut |object| {
            if object.contains_key("pinned_input") {
                stage_updates.rebind_external(object);
            }
            stage_updates.update(object, &mut report);
            Ok(())
        })?;
        if old != new {
            report.changed_records += 1;
            if apply && report.incompatible_records.is_empty() {
                db.execute(
                    &format!("UPDATE {table} SET {column}=?1 WHERE rowid=?2"),
                    params![serde_json::to_string(&new)?, rowid],
                )?;
            }
        }
    }
    report.applied = apply && report.incompatible_records.is_empty();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Edit, ImportMode, Project, Selection};

    #[test]
    fn migration_preserves_original_and_rebinds_an_equivalent_repair_prefix() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("historical.orp");
        let input = temp.path().join("source.png");
        image::RgbImage::from_fn(28, 24, |x, y| image::Rgb([x as u8 + 60, y as u8 + 80, 100]))
            .save(&input)
            .unwrap();
        Project::create(&root, None).unwrap();
        let mut project = Project::open(&root).unwrap();
        let photo = project
            .import(&[input], ImportMode::Copy, None)
            .unwrap()
            .remove(0);
        let add = |project: &mut Project, adjustment: Value| {
            project
                .edit(
                    &photo.short_id,
                    Edit::Add {
                        adjustment: serde_json::from_value(adjustment).unwrap(),
                        strength: 1.0,
                        index: None,
                    },
                    None,
                    None,
                )
                .unwrap()
        };
        let tone = add(
            &mut project,
            serde_json::json!({
                "type": "photographic",
                "parameters": {"operator": "tone", "brightness": 0.25}
            }),
        );
        let repair = add(
            &mut project,
            serde_json::json!({
                "type": "retouch",
                "parameters": {"tool": "clone", "source": {"type": "input"}, "strokes": [{
                    "stroke": {"id": uuid::Uuid::new_v4(), "path": [{"x": 8.5, "y": 8.5}],
                               "brush": {"radius": 2.0}},
                    "donor": {"type": "point", "point": {"x": 17.5, "y": 8.5}}
                }]}
            }),
        );
        let preparation = project
            .prepare_external(
                serde_json::from_value(serde_json::json!({
                    "photo": photo.short_id,
                    "revision": {"type":"revision", "id":tone.id},
                    "stage": 1,
                    "crop": {"x": 2, "y": 2, "width": 10, "height": 10}
                }))
                .unwrap(),
                None,
            )
            .unwrap();
        let prefix = stages(&photo, &tone.graph).unwrap();
        let mut legacy_tone = serde_json::to_value(&tone.graph.operations[0].adjustment).unwrap();
        legacy_tone["version"] = 2.into();
        let identity = serde_json::value::to_raw_value(&legacy_tone).unwrap();
        let old_stage =
            operation_stage_with_identity(&prefix[0], &tone.graph.operations[0], 1.0, &identity)
                .unwrap();
        assert_ne!(old_stage.key, prefix[1].key);

        let mut old_preparation = serde_json::to_value(&preparation).unwrap();
        old_preparation["manifest"]["stage_key"] = Value::from(old_stage.key.as_str());
        let manifest = root.join(&preparation.manifest.manifest_path);
        let manifest_contents = serde_json::to_vec_pretty(&old_preparation["manifest"]).unwrap();
        std::fs::write(&manifest, &manifest_contents).unwrap();
        project
            .db
            .execute(
                "UPDATE external_preparations SET record=?1 WHERE id=?2",
                params![old_preparation.to_string(), preparation.id.to_string()],
            )
            .unwrap();

        let mut old_tone = serde_json::to_value(&tone.graph).unwrap();
        old_tone["operations"][0]["adjustment"] = legacy_tone.clone();
        let mut old_repair = serde_json::to_value(&repair.graph).unwrap();
        old_repair["operations"][0]["adjustment"] = legacy_tone;
        old_repair["operations"][1]["adjustment"]["version"] = 2.into();
        old_repair["operations"][1]["anchor"]["input_stage_key"] = old_stage.key.into();
        for (id, graph) in [(tone.id, old_tone), (repair.id, old_repair)] {
            project
                .db
                .execute(
                    "UPDATE revisions SET graph=?1 WHERE id=?2",
                    params![graph.to_string(), id.to_string()],
                )
                .unwrap();
        }
        project.db.pragma_update(None, "user_version", 12).unwrap();
        drop(project);

        let database = root.join("project.sqlite3");
        let before = std::fs::read(&database).unwrap();
        assert!(matches!(Project::open(&root), Err(error) if error.code == ErrorCode::Unsupported));
        let preview = Project::migrate_operations(&root, false).unwrap();
        assert!(!preview.applied);
        assert_eq!(preview.adjustments, 3);
        assert_eq!(preview.changed_rendering, 0);
        assert_eq!(preview.unresolved_stage_dependencies, 0);
        assert_eq!(std::fs::read(&database).unwrap(), before);

        let committed = Project::migrate_operations(&root, true).unwrap();
        assert!(committed.applied);
        assert_eq!(committed.changed_records, 3);
        let reopened = Project::open(&root).unwrap();
        let result = reopened
            .retouch_report(
                &photo.short_id,
                &Selection::Current,
                repair.graph.operations[1].id,
            )
            .unwrap();
        let rebound = reopened.external_preparation(preparation.id).unwrap();
        assert_eq!(rebound.stage_key(), prefix[1].key);
        assert_ne!(rebound.manifest.stage_key, prefix[1].key);
        assert_eq!(std::fs::read(&manifest).unwrap(), manifest_contents);
        assert!(result.changed_pixels > 0);
        assert_eq!(reopened.validate().unwrap().checked_sources, 1);
    }

    #[test]
    fn unsupported_operations_prevent_commit() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("blocked.orp");
        let source = temp.path().join("input.png");
        image::RgbImage::new(6, 7).save(&source).unwrap();
        Project::create(&root, None).unwrap();
        let mut project = Project::open(&root).unwrap();
        project.import(&[source], ImportMode::Copy, None).unwrap();
        project
            .db
            .execute(
                "UPDATE revisions SET graph=json_set(graph, '$.operations',
                 json('[{\"adjustment\":{\"type\":\"retouch\",\"version\":99}}]'))",
                [],
            )
            .unwrap();
        project.db.pragma_update(None, "user_version", 12).unwrap();
        drop(project);
        let path = root.join("project.sqlite3");
        let before = std::fs::read(&path).unwrap();

        let report = Project::migrate_operations(&root, true).unwrap();
        assert!(!report.applied);
        assert_eq!(report.incompatible_records.len(), 1);
        assert_eq!(std::fs::read(path).unwrap(), before);
    }
}
