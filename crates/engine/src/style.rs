use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Adjustment, Error, ErrorCode, Graph, Operation, Photo, Preset, PresetBinding, PresetCategory,
    PresetItem, PresetTarget, Project, Result, Revision, Selection, SemanticBinding,
    preset::{preset_in, store},
    project::{check_expected, commit_revision, photo_in, revision_in, row_photo, signature},
};

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct StyleDefaults {
    pub id: Uuid,
    pub generation: u32,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub strength: f64,
    pub enabled: bool,
}

impl StyleDefaults {
    pub(crate) fn initial(id: Uuid) -> Self {
        Self {
            id,
            generation: 1,
            strength: 1.0,
            enabled: true,
        }
    }

    pub(crate) fn store(&self, db: &Connection) -> Result<()> {
        db.execute(
            "INSERT INTO style_defaults(id, generation, record) VALUES (?1, ?2, ?3)",
            params![
                self.id.to_string(),
                self.generation,
                serde_json::to_string(self)?
            ],
        )?;
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct StyleGroup {
    pub shared: StyleDefaults,
    pub edition: u32,
    pub name: String,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub strength_override: Option<f64>,
    pub enabled_override: Option<bool>,
}

impl StyleGroup {
    pub(crate) fn factor(&self) -> f64 {
        if self.enabled() { self.strength() } else { 0.0 }
    }

    fn enabled(&self) -> bool {
        self.enabled_override.unwrap_or(self.shared.enabled)
    }

    fn strength(&self) -> f64 {
        self.strength_override.unwrap_or(self.shared.strength)
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StyleCaptureSlot {
    pub operation: Uuid,
    pub semantic: Option<SemanticBinding>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StyleRenderTarget {
    pub photo: String,
    #[serde(default)]
    pub selection: Selection,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct StyleChange {
    #[schemars(range(min = 0.0, max = 1.0))]
    pub strength: Option<f64>,
    pub enabled: Option<bool>,
    pub reset_strength: bool,
    pub reset_enabled: bool,
}

impl StyleChange {
    fn validate(&self, shared: bool) -> Result<()> {
        if let Some(value) = self.strength {
            check_strength(value)?;
        }
        if (shared && (self.reset_strength || self.reset_enabled))
            || (self.reset_strength && self.strength.is_some())
            || (self.reset_enabled && self.enabled.is_some())
            || (self.strength.is_none()
                && self.enabled.is_none()
                && !self.reset_strength
                && !self.reset_enabled)
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "assign a strength or enabled state; resets apply only to photo overrides and cannot also assign the same setting",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct StyleDefinition {
    pub preset: Preset,
    pub defaults: StyleDefaults,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StyleSettingSource {
    Shared,
    PhotoOverride,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct StyleOperation {
    pub index: usize,
    pub operation: Operation,
    pub effective_strength: f64,
    pub parameter_source: StyleSettingSource,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct StyleInstance {
    pub photo_id: Uuid,
    pub revision_id: Uuid,
    pub group: StyleGroup,
    pub strength: f64,
    pub strength_source: StyleSettingSource,
    pub enabled: bool,
    pub enabled_source: StyleSettingSource,
    pub operations: Vec<StyleOperation>,
    pub removed_slots: Vec<Uuid>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct StyleInspection {
    pub definition: StyleDefinition,
    pub instance: Option<StyleInstance>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct StyleUpdate {
    pub defaults: StyleDefaults,
    pub revisions: Vec<StyleRevision>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct StyleRevision {
    pub photo_id: Uuid,
    pub revision_id: Uuid,
}

pub(crate) fn check_strength(strength: f64) -> Result<()> {
    if !(0.0..=1.0).contains(&strength) {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            "style strength must be in [0, 1]",
        ));
    }
    Ok(())
}

fn validate_adjustment(adjustment: &Adjustment) -> Result<()> {
    match adjustment {
        Adjustment::Exposure { .. }
        | Adjustment::Photographic { .. }
        | Adjustment::Localized { .. } => Ok(()),
        Adjustment::Retouch { parameters, .. } if parameters.uses_style_strength() => Ok(()),
        _ => Err(Error::new(
            ErrorCode::Unsupported,
            "style strength supports exposure, photographic adjustments, spatial skin harmonization and adaptive texture",
        )),
    }
}

pub(crate) fn validate_preset(preset: &Preset) -> Result<()> {
    if !preset.reshapes.is_empty() {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "mapped reshapes have no style strength semantics",
        ));
    }
    for item in &preset.items {
        validate_adjustment(&item.adjustment)?;
    }
    Ok(())
}

pub(crate) fn defaults_in(db: &Connection, id: Uuid) -> Result<Option<StyleDefaults>> {
    let record: Option<String> = db
        .query_row(
            "SELECT record FROM style_defaults WHERE id = ?1 ORDER BY generation DESC LIMIT 1",
            [id.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    record
        .map(|raw| serde_json::from_str(&raw).map_err(Into::into))
        .transpose()
}

fn missing(id: Uuid) -> Error {
    Error::new(ErrorCode::NotFound, format!("style {id} was not found"))
}

fn belongs(op: &Operation, id: Uuid) -> bool {
    op.preset
        .as_ref()
        .is_some_and(|binding| binding.preset_id == id)
}

impl Graph {
    pub(crate) fn style(&self, id: Uuid) -> Result<&StyleGroup> {
        self.styles
            .iter()
            .find(|group| group.shared.id == id)
            .ok_or_else(|| missing(id))
    }

    pub(crate) fn style_mut(&mut self, id: Uuid) -> Result<&mut StyleGroup> {
        self.styles
            .iter_mut()
            .find(|group| group.shared.id == id)
            .ok_or_else(|| missing(id))
    }

    pub(crate) fn operation_strength(&self, op: &Operation) -> f64 {
        op.preset
            .as_ref()
            .and_then(|binding| {
                self.styles
                    .iter()
                    .find(|group| group.shared.id == binding.preset_id)
            })
            .map_or(op.strength, |group| op.strength * group.factor())
    }

    pub(crate) fn validate_styles(&self) -> Result<()> {
        if self.styles.is_empty() {
            return Ok(());
        }
        let mut groups = HashSet::with_capacity(self.styles.len());
        for group in &self.styles {
            if group.shared.id.is_nil()
                || group.shared.generation == 0
                || group.edition == 0
                || !groups.insert(group.shared.id)
            {
                return Err(Error::new(
                    ErrorCode::InvalidGraph,
                    "invalid or duplicate style group",
                ));
            }
            check_strength(group.shared.strength)?;
            if let Some(strength) = group.strength_override {
                check_strength(strength)?;
            }
        }
        for op in &self.operations {
            if op
                .preset
                .as_ref()
                .is_some_and(|binding| groups.contains(&binding.preset_id))
            {
                validate_adjustment(&op.adjustment)?;
            }
        }
        Ok(())
    }

    pub(crate) fn attach_style(&mut self, preset: &Preset, defaults: StyleDefaults) -> bool {
        if let Ok(group) = self.style_mut(preset.id) {
            let changed = group.shared != defaults
                || group.edition != preset.edition
                || group.name != preset.name;
            group.shared = defaults;
            group.edition = preset.edition;
            group.name = preset.name.clone();
            return changed;
        }
        self.styles.push(StyleGroup {
            shared: defaults,
            edition: preset.edition,
            name: preset.name.clone(),
            strength_override: None,
            enabled_override: None,
        });
        true
    }
}

fn source(overridden: bool) -> StyleSettingSource {
    if overridden {
        StyleSettingSource::PhotoOverride
    } else {
        StyleSettingSource::Shared
    }
}

fn inspect_instance(revision: &Revision, id: Uuid) -> Result<StyleInstance> {
    let graph = &revision.graph;
    let group = graph.style(id)?;
    let operations = graph
        .operations
        .iter()
        .enumerate()
        .filter(|(_, op)| belongs(op, id))
        .map(|(index, op)| StyleOperation {
            index,
            operation: op.clone(),
            effective_strength: if op.enabled {
                graph.operation_strength(op)
            } else {
                0.0
            },
            parameter_source: source(op.preset.as_ref().is_some_and(|b| b.overridden)),
        })
        .collect();
    let removed_slots = graph
        .preset_removals
        .iter()
        .filter(|binding| binding.preset_id == id)
        .map(|binding| binding.slot_id)
        .collect();
    Ok(StyleInstance {
        photo_id: revision.photo_id,
        revision_id: revision.id,
        strength: group.strength(),
        strength_source: source(group.strength_override.is_some()),
        enabled: group.enabled(),
        enabled_source: source(group.enabled_override.is_some()),
        group: group.clone(),
        operations,
        removed_slots,
    })
}

fn selected(db: &Connection, targets: &[PresetTarget]) -> Result<Vec<Photo>> {
    if !(1..=200).contains(&targets.len()) {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            "select 1–200 photos",
        ));
    }
    let mut seen = HashSet::with_capacity(targets.len());
    targets
        .iter()
        .map(|target| {
            let photo = photo_in(db, &target.photo)?;
            if !seen.insert(photo.id) {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "style targets contain the same photo twice",
                ));
            }
            check_expected(&photo, target.expect_revision)?;
            Ok(photo)
        })
        .collect()
}

impl Project {
    pub fn style_list(&self) -> Result<Vec<StyleDefinition>> {
        let mut sql = self.db.prepare(
            "SELECT s.record FROM style_defaults s JOIN
             (SELECT id, MAX(generation) AS latest FROM style_defaults GROUP BY id) USING(id)
             WHERE s.generation = latest ORDER BY s.id",
        )?;
        sql.query_map([], |row| row.get::<_, String>(0))?
            .map(|raw| {
                let defaults: StyleDefaults = serde_json::from_str(&raw?)?;
                let preset = self.preset(defaults.id, None)?;
                Ok(StyleDefinition { preset, defaults })
            })
            .collect()
    }

    pub fn style_history(&self, id: Uuid) -> Result<Vec<StyleDefaults>> {
        let mut sql = self
            .db
            .prepare("SELECT record FROM style_defaults WHERE id = ?1 ORDER BY generation DESC")?;
        let history = sql
            .query_map([id.to_string()], |row| row.get::<_, String>(0))?
            .map(|raw| serde_json::from_str(&raw?).map_err(Into::into))
            .collect::<Result<Vec<_>>>()?;
        if history.is_empty() {
            return Err(missing(id));
        }
        Ok(history)
    }

    pub fn style_inspect(
        &self,
        id: Uuid,
        target: Option<(&str, &Selection)>,
    ) -> Result<StyleInspection> {
        let tx = self.db.unchecked_transaction()?;
        let defaults = defaults_in(&tx, id)?.ok_or_else(|| missing(id))?;
        let instance = target
            .map(|(photo, selection)| inspect_instance(&self.revision(photo, selection)?, id))
            .transpose()?;
        let preset = preset_in(&tx, id, instance.as_ref().map(|value| value.group.edition))?;
        Ok(StyleInspection {
            definition: StyleDefinition { preset, defaults },
            instance,
        })
    }

    pub fn style_capture(
        &self,
        name: String,
        target: &PresetTarget,
        slots: &[StyleCaptureSlot],
        request: Option<&str>,
    ) -> Result<StyleInspection> {
        let key = signature("styles create", &(&name, target, slots))?;
        self.mutation(request, &key, |tx| {
            let photo = photo_in(tx, &target.photo)?;
            check_expected(&photo, target.expect_revision)?;
            let mut revision = revision_in(tx, photo.id, photo.current_revision)?;
            let mut selected: HashMap<_, _> = slots
                .iter()
                .map(|slot| (slot.operation, &slot.semantic))
                .collect();
            if selected.len() != slots.len() || !(1..=128).contains(&slots.len()) {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "name 1–128 distinct operations to capture",
                ));
            }
            let id = Uuid::new_v4();
            let mut items = Vec::with_capacity(slots.len());
            for op in &mut revision.graph.operations {
                let Some(semantic) = selected.remove(&op.id) else {
                    continue;
                };
                validate_adjustment(&op.adjustment)?;
                if op.preset.is_some() {
                    return Err(Error::new(
                        ErrorCode::InvalidArgument,
                        "use styles apply with the existing preset to group preset-owned operations",
                    ));
                }
                let (adjustment, masked) = match &op.adjustment {
                    Adjustment::Retouch { .. } => {
                        return Err(Error::new(
                            ErrorCode::Unsupported,
                            "author retouch settings with semantic targets in a preset, then use styles apply",
                        ));
                    }
                    Adjustment::Localized { version, parameters, .. }
                    | Adjustment::Photographic {
                        version,
                        parameters,
                        mask: Some(_),
                    } => (
                        Adjustment::Photographic {
                            version: *version,
                            parameters: parameters.clone(),
                            mask: None,
                        },
                        true,
                    ),
                    _ => (op.adjustment.clone(), false),
                };
                if !masked && semantic.is_some() {
                    return Err(Error::new(
                        ErrorCode::InvalidArgument,
                        "a capture binding needs a source operation with a mask",
                    ));
                }
                let category = PresetCategory::of(&adjustment)?;
                op.preset = Some(PresetBinding {
                    preset_id: id,
                    slot_id: op.id,
                    edition: 1,
                    category,
                    overridden: false,
                    local_mask_override: masked,
                });
                items.push(PresetItem {
                    slot_id: op.id,
                    adjustment,
                    semantic: semantic.clone(),
                    local_only: masked && semantic.is_none(),
                    enabled: op.enabled,
                    strength: op.strength,
                });
            }
            if !selected.is_empty() {
                return Err(Error::new(
                    ErrorCode::NotFound,
                    "one or more capture operations were not found",
                ));
            }
            let preset = Preset {
                version: 1,
                id,
                edition: 1,
                name,
                items,
                reshapes: vec![],
            };
            store(tx, &preset)?;
            let defaults = StyleDefaults::initial(id);
            defaults.store(tx)?;
            revision.graph.attach_style(&preset, defaults.clone());
            let now = commit_revision(tx, revision)?;
            Ok(StyleInspection {
                definition: StyleDefinition { preset, defaults },
                instance: Some(inspect_instance(&now, id)?),
            })
        })
    }

    pub fn style_set(
        &self,
        id: Uuid,
        targets: &[PresetTarget],
        change: &StyleChange,
        expect_generation: Option<u32>,
        request: Option<&str>,
    ) -> Result<StyleUpdate> {
        let shared = targets.is_empty();
        change.validate(shared)?;
        let key = signature("styles set", &(id, targets, change, expect_generation))?;
        self.mutation(request, &key, |tx| {
            let mut defaults = defaults_in(tx, id)?.ok_or_else(|| missing(id))?;
            if expect_generation.is_some_and(|expected| expected != defaults.generation) {
                return Err(Error::new(
                    ErrorCode::RevisionConflict,
                    format!("style {id} is at generation {}", defaults.generation),
                ));
            }
            let photos = if shared {
                let mut query = tx.prepare(&format!(
                    "SELECT {} FROM photos p WHERE EXISTS (
                      SELECT 1 FROM revisions r, json_each(r.graph, '$.styles') s
                      WHERE r.id = p.current AND json_extract(s.value, '$.shared.id') = ?1)
                     ORDER BY p.rowid",
                    crate::project::PHOTO_COLUMNS
                ))?;
                query
                    .query_map([id.to_string()], row_photo)?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            } else {
                selected(tx, targets)?
            };
            if shared {
                let strength = change.strength.unwrap_or(defaults.strength);
                let enabled = change.enabled.unwrap_or(defaults.enabled);
                if (strength, enabled) != (defaults.strength, defaults.enabled) {
                    defaults.strength = strength;
                    defaults.enabled = enabled;
                    defaults.generation = defaults.generation.checked_add(1).ok_or_else(|| {
                        Error::new(
                            ErrorCode::InvalidProject,
                            "style generation counter overflow",
                        )
                    })?;
                    defaults.store(tx)?;
                }
            }
            let mut revisions = Vec::with_capacity(photos.len());
            for photo in photos {
                let mut revision = revision_in(tx, photo.id, photo.current_revision)?;
                let group = revision.graph.style_mut(id)?;
                let before = group.clone();
                if shared {
                    group.shared = defaults.clone();
                } else {
                    group.strength_override = if change.reset_strength {
                        None
                    } else {
                        change.strength.or(group.strength_override)
                    };
                    group.enabled_override = if change.reset_enabled {
                        None
                    } else {
                        change.enabled.or(group.enabled_override)
                    };
                }
                if *group != before {
                    if group.factor() != before.factor() {
                        self.checked_stages(&photo, &revision)?;
                    }
                    revision = commit_revision(tx, revision)?;
                }
                revisions.push(StyleRevision {
                    photo_id: photo.id,
                    revision_id: revision.id,
                });
            }
            Ok(StyleUpdate {
                defaults,
                revisions,
            })
        })
    }

    pub fn style_remove(
        &self,
        id: Uuid,
        targets: &[PresetTarget],
        request: Option<&str>,
    ) -> Result<Vec<Revision>> {
        let key = signature("styles remove", &(id, targets))?;
        self.mutation(request, &key, |tx| {
            defaults_in(tx, id)?.ok_or_else(|| missing(id))?;
            selected(tx, targets)?
                .into_iter()
                .map(|photo| {
                    let mut revision = revision_in(tx, photo.id, photo.current_revision)?;
                    if revision.graph.style(id).is_err() {
                        return Ok(revision);
                    }
                    revision.graph.styles.retain(|group| group.shared.id != id);
                    revision.graph.operations.retain(|op| !belongs(op, id));
                    revision
                        .graph
                        .preset_removals
                        .retain(|binding| binding.preset_id != id);
                    self.checked_stages(&photo, &revision)?;
                    commit_revision(tx, revision)
                })
                .collect()
        })
    }

    pub fn style_apply(
        &mut self,
        id: Uuid,
        edition: Option<u32>,
        input: &crate::SemanticPresetSync,
        request: Option<&str>,
    ) -> Result<Vec<crate::SemanticSyncResult>> {
        self.synchronize_preset(id, edition, input, None, true, request)
    }
}
