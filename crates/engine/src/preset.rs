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
    Adjustment, Error, ErrorCode, Graph, HarmonizationReference, HarmonizationSource, LocalMask,
    Operation, Photo, Photographic, Project, Protection, ProtectionMode, Region, ResolveSelection,
    Result, Retouch, Revision, Selection, SelectionDefinition, SkinCorrection, SkinReference,
    SpatialAnchor,
    model::stages,
    project::{
        check_expected, commit_revision, photo_in, receipt, revision_in, signature, sync_dir,
    },
    selection::{check_local, mask_in},
    vision::{region_binding, subject_role, validate_role},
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
    Retouch,
    Composition,
}

impl PresetCategory {
    pub(crate) fn of(adjustment: &Adjustment) -> Result<Self> {
        let category = match adjustment {
            Adjustment::Exposure { .. } => Self::Tone,
            Adjustment::Geometry { parameters, .. } if parameters.rectify_quad.is_none() => {
                Self::Composition
            }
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
            Adjustment::Retouch {
                parameters,
                masks: None,
                ..
            } if portable_retouch(parameters) => Self::Retouch,
            _ => {
                return Err(Error::new(
                    ErrorCode::Unsupported,
                    "presets support photographic adjustments, composition without rectification points, and portable semantic skin or frequency operations",
                ));
            }
        };
        Ok(category)
    }
}

fn portable_retouch(value: &Retouch) -> bool {
    if let Some(settings) = value.texture() {
        return settings.recovery_source.is_none();
    }
    match value {
        Retouch::Skin {
            correction: SkinCorrection::ChromaMatch { reference, .. },
        } => matches!(reference, SkinReference::Oklab { .. }),
        Retouch::Skin {
            correction: SkinCorrection::HarmonizeV2 { settings },
        } => settings.references.iter().all(|reference| {
            matches!(
                reference.source,
                HarmonizationSource::Target
                    | HarmonizationSource::Semantic { .. }
                    | HarmonizationSource::Oklab { .. }
            )
        }),
        Retouch::Skin { .. } | Retouch::Frequency { .. } => true,
        Retouch::Dodge { strokes, .. } | Retouch::Burn { strokes, .. } => strokes.is_empty(),
        _ => false,
    }
}

fn scale_retouch(value: &mut Retouch, scale: f32) {
    if let Retouch::FrequencyV2 { settings }
    | Retouch::Skin {
        correction: SkinCorrection::RefineTextureV2 { settings },
    } = value
    {
        settings.scale_preset(scale);
        return;
    }
    if let Retouch::Skin {
        correction: SkinCorrection::HarmonizeV2 { settings },
    } = value
    {
        settings.scale = (settings.scale as f32 * scale).round().clamp(8.0, 1024.0) as u32;
        settings.transition = (settings.transition as f32 * scale)
            .round()
            .clamp(0.0, 128.0) as u32;
        return;
    }
    let radius = match value {
        Retouch::Frequency { settings } => &mut settings.radius,
        Retouch::Skin {
            correction:
                SkinCorrection::ToneEven { radius, .. }
                | SkinCorrection::TextureRecover { radius, .. }
                | SkinCorrection::Smooth { radius, .. },
        } => radius,
        _ => return,
    };
    *radius = (*radius as f32 * scale).round().clamp(1.0, 64.0) as u32;
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PresetItem {
    pub slot_id: Uuid,
    pub adjustment: Adjustment,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic: Option<SemanticBinding>,
    /// A captured mask is photo-specific. Retain its existing override or supply a semantic binding in a new edition.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_only: bool,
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
    #[serde(default)]
    #[schemars(length(max = 128))]
    pub items: Vec<PresetItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = 128))]
    pub reshapes: Vec<crate::RecipeReshapeSlot>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct PresetBinding {
    pub preset_id: Uuid,
    pub slot_id: Uuid,
    pub edition: u32,
    pub category: PresetCategory,
    pub overridden: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_mask_override: bool,
}

impl PresetBinding {
    pub(crate) fn matches_slot(&self, preset: Uuid, slot: Uuid) -> bool {
        self.preset_id == preset && self.slot_id == slot
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PresetTarget {
    pub photo: String,
    pub expect_revision: Option<Uuid>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SemanticRegion {
    pub role: String,
    pub region: Region,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SemanticBinding {
    pub target: SemanticRegion,
    #[serde(default)]
    pub exclusions: Vec<SemanticRegion>,
    #[serde(default)]
    pub protections: Vec<SemanticProtection>,
    #[serde(default)]
    pub accept_proposals: bool,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SemanticProtection {
    pub region: SemanticRegion,
    pub mode: ProtectionMode,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub strength: f32,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingRegionPolicy {
    Skip,
    Reject,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SemanticPresetSync {
    pub targets: Vec<PresetTarget>,
    #[serde(default)]
    pub sync: PresetSync,
    pub missing: MissingRegionPolicy,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reshape_mappings: Vec<crate::RecipeReshapeMapping>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct SemanticSyncResult {
    pub revision: Revision,
    pub issues: Vec<SemanticSyncIssue>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct SemanticSyncIssue {
    pub slot_id: Uuid,
    pub code: ErrorCode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region_state: Option<crate::RegionState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<SemanticRegion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reshape_area: Option<crate::RecipeReshapeArea>,
    pub message: String,
}

impl SemanticBinding {
    pub(crate) fn regions(&self) -> impl Iterator<Item = &SemanticRegion> {
        std::iter::once(&self.target)
            .chain(&self.exclusions)
            .chain(self.protections.iter().map(|protection| &protection.region))
    }

    fn validate(&self) -> Result<()> {
        if self.exclusions.len() + self.protections.len() > 32
            || self.protections.iter().any(|p| {
                !(0.0..=1.0).contains(&p.strength)
                    || p.mode == ProtectionMode::Hard && p.strength != 1.0
            })
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "invalid semantic exclusions or protection strengths",
            ));
        }
        for region in self.regions() {
            validate_role(&region.role)?;
            if matches!(region.region, Region::Foreground | Region::Background)
                && !self.accept_proposals
            {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "scene regions require accept_proposals and use the role's analysis",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PresetSync {
    pub categories: Vec<PresetCategory>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub slots: Vec<Uuid>,
    pub reset_overrides: bool,
}

pub(crate) struct PresetSlotState {
    pub index: Option<usize>,
    pub preserve_operation: bool,
    pub preserve_mask: bool,
}

impl Graph {
    pub(crate) fn preset_slot_index(&self, preset: Uuid, slot: Uuid) -> Option<usize> {
        self.operations.iter().position(|op| {
            op.preset
                .as_ref()
                .is_some_and(|binding| binding.matches_slot(preset, slot))
        })
    }
}

impl PresetSync {
    pub(crate) fn selects(&self, slot: Uuid, category: PresetCategory) -> bool {
        (self.categories.is_empty() || self.categories.contains(&category))
            && (self.slots.is_empty() || self.slots.contains(&slot))
    }

    pub(crate) fn slot_state(
        &self,
        graph: &Graph,
        preset: Uuid,
        slot: Uuid,
        local_only: bool,
    ) -> PresetSlotState {
        let index = graph.preset_slot_index(preset, slot);
        let existing = index.map(|index| &graph.operations[index]);
        let binding = existing.and_then(|op| op.preset.as_ref());
        let preserve_operation = !self.reset_overrides
            && (binding.is_some_and(|binding| binding.overridden)
                || graph
                    .preset_removals
                    .iter()
                    .any(|binding| binding.matches_slot(preset, slot)));
        PresetSlotState {
            index,
            preserve_operation,
            preserve_mask: existing.is_some_and(|op| self.preserves_mask(op, local_only)),
        }
    }

    fn preserves_mask(&self, op: &Operation, local_only: bool) -> bool {
        (local_only || !self.reset_overrides)
            && op
                .preset
                .as_ref()
                .is_some_and(|binding| binding.local_mask_override)
            && matches!(
                op.adjustment,
                Adjustment::Localized { .. } | Adjustment::Photographic { mask: Some(_), .. }
            )
    }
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
            || !(1..=128).contains(&(self.items.len() + self.reshapes.len()))
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "preset needs an ID, positive edition, valid name, and 1–128 items",
            ));
        }
        let mut slots = HashSet::with_capacity(self.items.len());
        for item in &self.items {
            let category = PresetCategory::of(&item.adjustment)?;
            if item.local_only
                && (item.semantic.is_some()
                    || !matches!(item.adjustment, Adjustment::Photographic { .. }))
            {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "a local-only slot requires a photographic operator without a portable binding",
                ));
            }
            if item.slot_id.is_nil() || !slots.insert(item.slot_id) {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "preset slots must have distinct, non-empty UUIDs",
                ));
            }
            if let Adjustment::Retouch { .. } = &item.adjustment {
                if item.semantic.is_none() {
                    return Err(Error::new(
                        ErrorCode::InvalidArgument,
                        "a retouch preset item requires a semantic binding",
                    ));
                }
                // A preset carries the region description. A photo mask is bound at synchronization.
                let mut sample = item.adjustment.clone();
                if let Adjustment::Retouch { masks, .. } = &mut sample {
                    *masks = Some(LocalMask {
                        target: Uuid::nil(),
                        exclusions: vec![],
                        protections: vec![],
                        use_frozen: false,
                        accept_review: false,
                    });
                }
                sample.validate_parameters(item.strength)?;
            } else {
                item.adjustment.validate_parameters(item.strength)?;
            }
            if category == PresetCategory::Composition
                && (item.semantic.is_some() || ![0.0, 1.0].contains(&item.strength))
            {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "composition uses strength 0 or 1 and cannot use a semantic mask",
                ));
            }
            if let Some(semantic) = &item.semantic {
                semantic.validate()?;
            }
        }
        for shape in &self.reshapes {
            if shape.slot_id.is_nil() || !slots.insert(shape.slot_id) {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "preset slots must have distinct, non-empty UUIDs",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn has_slot(&self, slot: Uuid) -> bool {
        self.items.iter().any(|item| item.slot_id == slot)
            || self.reshapes.iter().any(|item| item.slot_id == slot)
    }
}

impl PresetItem {
    pub(crate) fn semantic_references(&self) -> impl Iterator<Item = &SemanticRegion> {
        let settings = match &self.adjustment {
            Adjustment::Retouch { parameters, .. } => parameters.harmonization(),
            _ => None,
        };
        settings.into_iter().flat_map(|settings| {
            settings
                .active_references()
                .filter_map(|reference| match &reference.source {
                    HarmonizationSource::Semantic { region } => Some(region),
                    _ => None,
                })
        })
    }

    pub(crate) fn operation(
        &self,
        id: Uuid,
        preset: &Preset,
        category: PresetCategory,
    ) -> Operation {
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
                local_mask_override: false,
            }),
        }
    }

    pub(crate) fn operation_with_saved_mask(
        &self,
        existing: &Operation,
        preset: &Preset,
        category: PresetCategory,
    ) -> Result<Operation> {
        let mut operation = self.operation(existing.id, preset, category);
        let mut adjustment = existing.adjustment.clone();
        let (replacement_version, replacement) = photographic_parameters(&operation.adjustment);
        match &mut adjustment {
            Adjustment::Photographic {
                version,
                parameters,
                mask: Some(_),
            }
            | Adjustment::Localized {
                version,
                parameters,
                ..
            } => {
                *parameters = replacement;
                *version = replacement_version;
            }
            _ => {
                return Err(Error::new(
                    ErrorCode::InvalidGraph,
                    "captured style mask is missing",
                ));
            }
        }
        operation.adjustment = adjustment;
        operation
            .preset
            .as_mut()
            .expect("a preset item has a binding")
            .local_mask_override = true;
        Ok(operation)
    }
}

pub(crate) fn preset_in(db: &Connection, id: Uuid, edition: Option<u32>) -> Result<Preset> {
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
            let revision = crate::project::visible_revision_in(tx, photo.id, revision_id)?;
            let operations: HashSet<_> = operations.iter().copied().collect();
            let mut items = Vec::new();
            let mut reshapes = Vec::new();
            for op in revision.graph.operations {
                if let Adjustment::Retouch {
                    parameters:
                        Retouch::Liquify {
                            anatomy: Some(anatomy),
                            ..
                        },
                    ..
                } = &op.adjustment
                {
                    if operations.is_empty() || operations.contains(&op.id) {
                        let area = match anatomy {
                            crate::AnatomyGeometry::UpperArm(arm) => {
                                crate::RecipeReshapeArea::UpperArm { side: arm.side }
                            }
                            crate::AnatomyGeometry::Contour(shape) => {
                                crate::RecipeReshapeArea::Contour {
                                    region: shape.region,
                                }
                            }
                        };
                        reshapes.push(crate::RecipeReshapeSlot {
                            slot_id: Uuid::new_v4(),
                            area,
                        });
                    }
                    continue;
                }
                let portable = PresetCategory::of(&op.adjustment).is_ok();
                if (operations.is_empty() && portable) || operations.contains(&op.id) {
                    items.push(PresetItem {
                        slot_id: Uuid::new_v4(),
                        adjustment: op.adjustment,
                        semantic: None,
                        local_only: false,
                        enabled: op.enabled,
                        strength: op.strength,
                    });
                }
            }
            if !operations.is_empty() && operations.len() != items.len() + reshapes.len() {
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
                reshapes,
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
            if crate::style::defaults_in(tx, preset.id)?.is_some() {
                crate::style::validate_preset(&preset)?;
            }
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

    pub fn preset_remove(
        &mut self,
        id: Uuid,
        target: &PresetTarget,
        sync: &PresetSync,
        request: Option<&str>,
    ) -> Result<Revision> {
        let key = signature("presets remove", &(id, target, sync))?;
        self.mutation(request, &key, |tx| {
            preset_in(tx, id, None)?;
            let photo = photo_in(tx, &target.photo)?;
            check_expected(&photo, target.expect_revision)?;
            let mut revision = revision_in(tx, photo.id, photo.current_revision)?;
            let remove = |binding: &PresetBinding| {
                binding.preset_id == id
                    && sync.selects(binding.slot_id, binding.category)
                    && (sync.reset_overrides || !binding.overridden)
            };
            let previous = (
                revision.graph.operations.len(),
                revision.graph.preset_removals.len(),
            );
            revision
                .graph
                .operations
                .retain(|op| !op.preset.as_ref().is_some_and(remove));
            if sync.reset_overrides {
                revision
                    .graph
                    .preset_removals
                    .retain(|binding| !remove(binding));
            }
            if previous
                == (
                    revision.graph.operations.len(),
                    revision.graph.preset_removals.len(),
                )
            {
                return Ok(revision);
            }
            stages(&photo, &revision.graph)?;
            crate::selection::validate_local_refs(tx, &photo, &revision)?;
            commit_revision(tx, revision)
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
                if !preset.reshapes.is_empty() || preset.items.iter().any(|item| item.semantic.is_some()) {
                    return Err(Error::new(
                        ErrorCode::InvalidArgument,
                        "use presets synchronize for presets with subject-role bindings or mapped reshapes",
                    ));
                }
                let old_ops = revision.graph.operations.clone();
                let old_removals = revision.graph.preset_removals.clone();
                synchronize(
                    &preset,
                    &mut revision.graph,
                    sync,
                    &HashMap::new(),
                    false,
                    MissingRegionPolicy::Reject,
                )?;
                let style = crate::style::defaults_in(tx, id)?;
                let style_changed = if let Some(defaults) = style.as_ref() {
                    crate::style::validate_preset(&preset)?;
                    revision.graph.attach_style(&preset, defaults.clone())
                } else {
                    false
                };
                if style_changed
                    || revision.graph.operations != old_ops
                    || revision.graph.preset_removals != old_removals
                {
                    if style.is_some() {
                        self.checked_stages(&photo, &revision)?;
                    } else {
                        stages(&photo, &revision.graph)?;
                    }
                    revision = commit_revision(tx, revision)?;
                }
                revisions.push(revision);
            }
            Ok(revisions)
        })
    }
}

fn validate_slot_history(db: &Connection, preset: &Preset) -> Result<()> {
    let slots = |preset: &Preset| -> Result<HashMap<_, _>> {
        let mut identities = preset
            .items
            .iter()
            .map(|item| Ok((item.slot_id, (PresetCategory::of(&item.adjustment)?, None))))
            .collect::<Result<HashMap<_, _>>>()?;
        identities.extend(
            preset
                .reshapes
                .iter()
                .map(|slot| (slot.slot_id, (PresetCategory::Retouch, Some(slot.area)))),
        );
        Ok(identities)
    };
    let categories = slots(preset)?;
    let mut query = db.prepare("SELECT record FROM presets WHERE id = ?1")?;
    let records = query.query_map([preset.id.to_string()], |row| row.get::<_, String>(0))?;
    for record in records {
        let previous: Preset = serde_json::from_str(&record?)?;
        for (id, old) in slots(&previous)? {
            if categories.get(&id).is_some_and(|category| *category != old) {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "preset slot categories and reshape areas are stable; use a new slot ID for a different category or area",
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn store(db: &Connection, preset: &Preset) -> Result<()> {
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

fn synchronize(
    preset: &Preset,
    graph: &mut Graph,
    sync: &PresetSync,
    resolved: &HashMap<Uuid, ResolvedPresetItem>,
    preserve_unresolved: bool,
    missing: MissingRegionPolicy,
) -> Result<()> {
    let belongs = |binding: &PresetBinding| binding.preset_id == preset.id;
    let has_retouch = preset
        .items
        .iter()
        .any(|item| matches!(item.adjustment, Adjustment::Retouch { .. }));
    if sync.reset_overrides {
        graph.preset_removals.retain(|binding| {
            !belongs(binding) || !sync.selects(binding.slot_id, binding.category)
        });
    }
    graph.operations.retain(|op| {
        op.preset.as_ref().is_none_or(|binding| {
            !belongs(binding)
                || !sync.selects(binding.slot_id, binding.category)
                || preset.has_slot(binding.slot_id)
                || (binding.overridden && !sync.reset_overrides)
        })
    });
    for item in &preset.items {
        let category = PresetCategory::of(&item.adjustment)?;
        if !sync.selects(item.slot_id, category) {
            continue;
        }
        let state = sync.slot_state(graph, preset.id, item.slot_id, item.local_only);
        if state.preserve_operation {
            continue;
        }
        let existing = state.index.map(|index| &mut graph.operations[index]);
        let saved_mask = existing.as_ref().filter(|_| state.preserve_mask);
        let resolved_item = resolved.get(&item.slot_id);
        if item.local_only && saved_mask.is_none() && missing == MissingRegionPolicy::Reject {
            return Err(missing_local_mask(item.slot_id));
        }
        if saved_mask.is_none()
            && (item.local_only || item.semantic.is_some() && resolved_item.is_none())
        {
            if let Some(op) = existing
                && !preserve_unresolved
            {
                op.enabled = false;
            }
            continue;
        }
        let mut operation = if let Some(op) = saved_mask {
            item.operation_with_saved_mask(op, preset, category)?
        } else {
            item.operation(
                existing.as_ref().map_or_else(Uuid::new_v4, |op| op.id),
                preset,
                category,
            )
        };
        if saved_mask.is_none()
            && let Some(resolved_item) = resolved_item
        {
            match &mut operation.adjustment {
                Adjustment::Retouch {
                    parameters, masks, ..
                } => {
                    *masks = Some(resolved_item.masks.clone());
                    if let Retouch::Skin {
                        correction: SkinCorrection::HarmonizeV2 { settings },
                    } = parameters
                        && let Some(references) = &resolved_item.references
                    {
                        settings.references.clone_from(references);
                    }
                    operation.anchor = existing.as_ref().and_then(|op| op.anchor.clone());
                }
                adjustment => {
                    let (version, parameters) = photographic_parameters(adjustment);
                    *adjustment = Adjustment::Localized {
                        version,
                        parameters,
                        masks: resolved_item.masks.clone(),
                    };
                }
            }
        }
        if let Some(existing) = existing {
            *existing = operation;
        } else if has_retouch {
            let index = graph
                .operations
                .iter()
                .position(|op| {
                    matches!(
                        op.adjustment,
                        Adjustment::LensProfile { .. }
                            | Adjustment::Crop { .. }
                            | Adjustment::Geometry { .. }
                    )
                })
                .unwrap_or(graph.operations.len());
            graph.operations.insert(index, operation);
        } else {
            graph.operations.push(operation);
        }
    }
    let mut ordered = Vec::new();
    for (index, op) in graph.operations.iter().enumerate() {
        if let Some(binding) = &op.preset
            && belongs(binding)
            && sync.selects(binding.slot_id, binding.category)
            && !binding.overridden
            && let Some(position) = preset.items.iter().position(|item| {
                item.slot_id == binding.slot_id
                    && (!preserve_unresolved
                        || item.semantic.is_none()
                        || sync.preserves_mask(op, item.local_only)
                        || resolved.contains_key(&item.slot_id))
            })
        {
            ordered.push((index, position, op.clone()));
        }
    }
    let indices: Vec<_> = ordered.iter().map(|(i, _, _)| *i).collect();
    ordered.sort_by_key(|(_, position, _)| *position);
    for (index, (_, _, op)) in indices.into_iter().zip(ordered) {
        graph.operations[index] = op;
    }
    Ok(())
}

fn photographic_parameters(adjustment: &Adjustment) -> (u32, Photographic) {
    match adjustment {
        Adjustment::Photographic {
            version,
            parameters,
            ..
        } => (*version, parameters.clone()),
        Adjustment::Exposure { ev } => (1, Photographic::Exposure { ev: *ev }),
        _ => unreachable!("validated preset adjustment"),
    }
}

fn missing_local_mask(slot: Uuid) -> Error {
    Error::new(
        ErrorCode::Unsupported,
        format!(
            "slot {slot} requires its existing photo-specific mask or a portable semantic binding in the preset"
        ),
    )
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize, PartialEq)]
pub struct PresetRegionDependency {
    pub role: String,
    pub region: Region,
    pub subject: Option<Uuid>,
    pub verified: Option<Uuid>,
    pub laterality: crate::Laterality,
}

pub(crate) fn role_snapshot(
    db: &Connection,
    photo: Uuid,
    key: &SemanticRegion,
) -> Result<PresetRegionDependency> {
    let subject = subject_role(db, photo, &key.role)?;
    let (verified, laterality) = match subject {
        Some(id) => (
            region_binding(db, id, key.region)?,
            crate::vision::subject_laterality(db, id)?,
        ),
        None => (None, crate::Laterality::Unknown),
    };
    Ok(PresetRegionDependency {
        role: key.role.clone(),
        region: key.region,
        subject,
        verified,
        laterality,
    })
}

fn skip_error(e: &Error) -> bool {
    matches!(
        e.code,
        ErrorCode::NotFound
            | ErrorCode::MaskNeedsReview
            | ErrorCode::StaleMask
            | ErrorCode::Unsupported
            | ErrorCode::RetouchNeedsReview
    )
}

pub(crate) struct FrozenPresetDependencies<'a> {
    pub regions: &'a [PresetRegionDependency],
    pub reshapes: &'a [(
        crate::RecipeReshapeMapping,
        Option<crate::ReshapeDependencies>,
    )],
    pub style: Option<&'a crate::StyleDefaults>,
}

struct ResolvedPresetItem {
    masks: LocalMask,
    references: Option<Vec<HarmonizationReference>>,
}

struct PreparedTarget {
    photo: Photo,
    items: HashMap<Uuid, ResolvedPresetItem>,
    snapshots: Vec<PresetRegionDependency>,
    issues: Vec<SemanticSyncIssue>,
}

impl Project {
    fn preset_region_mask(
        &mut self,
        photo: &Photo,
        key: &SemanticRegion,
        accept_proposals: bool,
        snapshots: &mut Vec<PresetRegionDependency>,
    ) -> Result<Uuid> {
        let role = role_snapshot(&self.db, photo.id, key)?;
        snapshots.push(role.clone());
        let subject = role.subject.ok_or_else(|| {
            Error::new(
                ErrorCode::NotFound,
                format!("subject role {} is unbound in this photo", key.role),
            )
        })?;
        let result = if let Some(verified) = role.verified {
            mask_in(&self.db, verified)?;
            verified
        } else if accept_proposals {
            let (analysis, _) = crate::vision::subject_in(&self.db, photo.id, subject)?;
            let revision = self.revision(&photo.id.to_string(), &Selection::Current)?;
            let stage = crate::model::base_stage(photo, revision.graph.raw_develop.as_ref());
            if stage.key != analysis.input.stage_key {
                return Err(Error::new(
                    ErrorCode::StaleMask,
                    format!(
                        "subject role {} uses analysis from a different developed source",
                        key.role
                    ),
                ));
            }
            let definition = if matches!(key.region, Region::Foreground | Region::Background) {
                SelectionDefinition::SceneRegion {
                    analysis: analysis.id,
                    region: key.region,
                    accept_proposal: true,
                }
            } else {
                SelectionDefinition::SubjectRegion {
                    subject,
                    region: key.region,
                    accept_proposal: true,
                }
            };
            let input = ResolveSelection {
                definition,
                revision: Selection::Revision(analysis.input.revision_id),
                stage: None,
                amend: None,
                expect_revision: None,
            };
            let cached = format!(
                "preset-region-{}",
                signature("preset region resolution v1", &role)?
            );
            self.resolve_mask_with_dependency(&photo.id.to_string(), input, Some(&cached), true)?
                .mask
                .id
        } else {
            return Err(Error::new(
                ErrorCode::MaskNeedsReview,
                format!(
                    "subject role {} has no verified {:?} mask",
                    key.role, key.region
                ),
            ));
        };
        Ok(result)
    }

    fn prepare_semantic(
        &mut self,
        preset: &Preset,
        requested: &SemanticPresetSync,
    ) -> Result<Vec<PreparedTarget>> {
        let mut seen = HashSet::with_capacity(requested.targets.len());
        let mut prepared = Vec::with_capacity(requested.targets.len());
        for target in &requested.targets {
            let photo = self.photo(&target.photo)?;
            if !seen.insert(photo.id) {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "preset targets contain the same photo twice",
                ));
            }
            check_expected(&photo, target.expect_revision)?;
            let revision = revision_in(&self.db, photo.id, photo.current_revision)?;
            let mut snapshots = Vec::new();
            let mut items = HashMap::new();
            let mut issues = Vec::new();
            for item in &preset.items {
                if item.semantic.is_none() && !item.local_only {
                    continue;
                }
                let category = PresetCategory::of(&item.adjustment)?;
                if !requested.sync.selects(item.slot_id, category) {
                    continue;
                }
                let state = requested.sync.slot_state(
                    &revision.graph,
                    preset.id,
                    item.slot_id,
                    item.local_only,
                );
                if state.preserve_operation || state.preserve_mask {
                    continue;
                }
                let Some(binding) = &item.semantic else {
                    let error = missing_local_mask(item.slot_id);
                    if requested.missing == MissingRegionPolicy::Reject {
                        return Err(error);
                    }
                    issues.push(SemanticSyncIssue {
                        slot_id: item.slot_id,
                        code: error.code,
                        region_state: None,
                        region: None,
                        reshape_area: None,
                        message: error.message,
                    });
                    continue;
                };
                let mut failed_region = None;
                let result = (|| {
                    let mut resolve = |region: &SemanticRegion| {
                        let result = self.preset_region_mask(
                            &photo,
                            region,
                            binding.accept_proposals,
                            &mut snapshots,
                        );
                        if result.is_err() {
                            failed_region = Some(region.clone());
                        }
                        result
                    };
                    let masks = LocalMask {
                        target: resolve(&binding.target)?,
                        exclusions: binding
                            .exclusions
                            .iter()
                            .map(&mut resolve)
                            .collect::<Result<_>>()?,
                        protections: binding
                            .protections
                            .iter()
                            .map(|p| {
                                Ok(Protection {
                                    mask: resolve(&p.region)?,
                                    mode: p.mode,
                                    strength: p.strength,
                                })
                            })
                            .collect::<Result<_>>()?,
                        use_frozen: false,
                        accept_review: true,
                    };
                    let references = if let Adjustment::Retouch { parameters, .. } =
                        &item.adjustment
                        && let Some(settings) = parameters.harmonization()
                    {
                        let mut references = settings.references.clone();
                        for reference in references.iter_mut().filter(|r| r.weight > 0.0) {
                            if let HarmonizationSource::Semantic { region } = &reference.source {
                                reference.source = HarmonizationSource::Region {
                                    masks: LocalMask {
                                        target: resolve(region)?,
                                        exclusions: vec![],
                                        protections: vec![],
                                        use_frozen: false,
                                        accept_review: binding.accept_proposals,
                                    },
                                };
                            }
                        }
                        Some(references)
                    } else {
                        None
                    };
                    Ok(ResolvedPresetItem { masks, references })
                })();
                match result {
                    Ok(resolved_item) => {
                        items.insert(item.slot_id, resolved_item);
                    }
                    Err(e) if requested.missing == MissingRegionPolicy::Skip && skip_error(&e) => {
                        issues.push(SemanticSyncIssue {
                            slot_id: item.slot_id,
                            region: failed_region,
                            reshape_area: None,
                            code: e.code,
                            region_state: e.region_state,
                            message: e.message,
                        })
                    }
                    Err(e) => return Err(e),
                }
            }
            prepared.push(PreparedTarget {
                photo,
                items,
                snapshots,
                issues,
            });
        }
        Ok(prepared)
    }

    pub fn preset_synchronize(
        &mut self,
        id: Uuid,
        edition: Option<u32>,
        requested: &SemanticPresetSync,
        request: Option<&str>,
    ) -> Result<Vec<SemanticSyncResult>> {
        self.preset_synchronize_guarded(id, edition, requested, None, request)
    }

    pub(crate) fn preset_synchronize_guarded(
        &mut self,
        id: Uuid,
        edition: Option<u32>,
        requested: &SemanticPresetSync,
        frozen: Option<FrozenPresetDependencies<'_>>,
        request: Option<&str>,
    ) -> Result<Vec<SemanticSyncResult>> {
        self.synchronize_preset(id, edition, requested, frozen, false, request)
    }

    pub(crate) fn synchronize_preset(
        &mut self,
        id: Uuid,
        edition: Option<u32>,
        requested: &SemanticPresetSync,
        frozen: Option<FrozenPresetDependencies<'_>>,
        activate_style: bool,
        request: Option<&str>,
    ) -> Result<Vec<SemanticSyncResult>> {
        if !(1..=200).contains(&requested.targets.len()) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "semantic synchronization requires 1–200 photos",
            ));
        }
        let command = if activate_style {
            "styles apply"
        } else {
            "presets synchronize"
        };
        let key = signature(command, &(id, edition, requested))?;
        if let Some(result) = receipt(&self.db, request, &key)? {
            return Ok(result);
        }
        let verify_frozen = |db: &Connection, photo: &Photo| -> Result<()> {
            let Some(frozen) = &frozen else {
                return Ok(());
            };
            for dependency in frozen.regions {
                let key = SemanticRegion {
                    role: dependency.role.clone(),
                    region: dependency.region,
                };
                if role_snapshot(db, photo.id, &key)? != *dependency {
                    return Err(Error::new(
                        ErrorCode::RevisionConflict,
                        format!(
                            "role {} / {:?} changed after batch planning",
                            key.role, key.region
                        ),
                    ));
                }
            }
            for (mapping, pinned) in frozen.reshapes {
                if mapping.dependencies(db, photo).ok().as_ref() != pinned.as_ref() {
                    return Err(Error::new(
                        ErrorCode::RevisionConflict,
                        format!(
                            "reshape dependencies changed after planning for slot {}",
                            mapping.slot
                        ),
                    ));
                }
            }
            Ok(())
        };
        if frozen.is_some() {
            if requested.targets.len() != 1 {
                return Err(Error::new(
                    ErrorCode::Internal,
                    "frozen bindings require a single target",
                ));
            }
            verify_frozen(&self.db, &self.photo(&requested.targets[0].photo)?)?;
        }
        let preset = self.preset(id, edition)?;
        let previous_style = crate::style::defaults_in(&self.db, id)?;
        if let Some(frozen) = &frozen
            && frozen.style != previous_style.as_ref()
        {
            return Err(Error::new(
                ErrorCode::RevisionConflict,
                "style defaults changed after batch planning",
            ));
        }
        let style = previous_style
            .clone()
            .or_else(|| activate_style.then(|| crate::StyleDefaults::initial(id)));
        if style.is_some() {
            crate::style::validate_preset(&preset)?;
        }
        let first_activation = activate_style && previous_style.is_none();
        let (guard_edition, expected_edition) = if first_activation && edition.is_some() {
            let latest = self.preset(id, None)?;
            if latest.edition != preset.edition {
                crate::style::validate_preset(&latest).map_err(|mut error| {
                    error.message = format!(
                        "latest preset edition {}: {}",
                        latest.edition, error.message
                    );
                    error
                })?;
            }
            (None, latest.edition)
        } else {
            (edition, preset.edition)
        };
        let mappings = crate::preset_shape::index_mappings(&preset, &requested.reshape_mappings)?;
        let prepared = self.prepare_semantic(&preset, requested)?;
        let photos: HashSet<_> = prepared.iter().map(|target| target.photo.id).collect();
        if requested
            .reshape_mappings
            .iter()
            .any(|mapping| !photos.contains(&mapping.photo))
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "reshape mapping names a photo outside the target list",
            ));
        }
        let mut candidates = Vec::with_capacity(prepared.len());
        for mut target in prepared {
            let photo = &target.photo;
            let mut revision = revision_in(&self.db, photo.id, photo.current_revision)?;
            let old_ops = revision.graph.operations.clone();
            let old_removals = revision.graph.preset_removals.clone();
            synchronize(
                &preset,
                &mut revision.graph,
                &requested.sync,
                &target.items,
                frozen.is_some(),
                requested.missing,
            )?;
            let style_changed = style
                .as_ref()
                .is_some_and(|settings| revision.graph.attach_style(&preset, settings.clone()));
            let mut issues = std::mem::take(&mut target.issues);
            for index in 0..revision.graph.operations.len() {
                let op = revision.graph.operations[index].clone();
                let Some(binding) = &op.preset else {
                    continue;
                };
                if binding.preset_id != id
                    || binding.overridden
                    || !op.enabled
                    || !target.items.contains_key(&binding.slot_id)
                {
                    continue;
                }
                let prefix = stages(photo, &revision.graph)?;
                let slot_id = binding.slot_id;
                let prepared = match &op.adjustment {
                    Adjustment::Localized { masks, .. } => {
                        check_local(&self.db, photo, masks, &prefix[..=index])
                    }
                    Adjustment::Retouch {
                        masks: Some(masks),
                        parameters,
                        ..
                    } => crate::retouch::check_masks(&self.db, photo, masks, &prefix[..=index])
                        .and_then(|()| {
                            if let Some(settings) = parameters.harmonization() {
                                for masks in settings.reference_masks() {
                                    crate::retouch::check_masks(
                                        &self.db,
                                        photo,
                                        masks,
                                        &prefix[..=index],
                                    )?;
                                }
                            }
                            let stage = &prefix[index];
                            let record = mask_in(&self.db, masks.target)?;
                            let bounds = record.bounds.ok_or_else(|| {
                                Error::new(
                                    ErrorCode::RetouchNeedsReview,
                                    "retouch preset region is empty",
                                )
                            })?;
                            if !crate::retouch::native(stage.geometry) {
                                return Err(Error::new(
                                    ErrorCode::RetouchNeedsReview,
                                    "move this preset retouch slot before geometry",
                                ));
                            }
                            let mut settings = parameters.clone();
                            scale_retouch(
                                &mut settings,
                                (bounds.width.min(bounds.height) as f32 / 1000.0).clamp(0.25, 4.0),
                            );
                            let prior = old_ops.iter().find(|old| old.id == op.id);
                            let anchor = prior
                                .and_then(|old| match &old.adjustment {
                                    Adjustment::Retouch {
                                        parameters: old_settings,
                                        masks: old_masks,
                                        ..
                                    } if *old_settings == settings
                                        && old_masks.as_ref() == Some(masks) =>
                                    {
                                        old.anchor.clone().filter(|anchor| {
                                            anchor.transform_id == stage.transform_id
                                        })
                                    }
                                    _ => None,
                                })
                                .unwrap_or_else(|| SpatialAnchor {
                                    stage: index,
                                    source_revision: Some(revision.id),
                                    input_stage_key: Some(stage.key.clone()),
                                    transform_id: stage.transform_id.clone(),
                                    source_window: stage.geometry.window,
                                    stage_unit_to_source: None,
                                    lens: None,
                                });
                            let operation = &mut revision.graph.operations[index];
                            operation.anchor = Some(anchor);
                            if let Adjustment::Retouch { parameters, .. } =
                                &mut operation.adjustment
                            {
                                *parameters = settings;
                            }
                            Ok(())
                        }),
                    _ => continue,
                };
                if let Err(e) = prepared {
                    if requested.missing != MissingRegionPolicy::Skip || !skip_error(&e) {
                        return Err(e);
                    }
                    issues.push(SemanticSyncIssue {
                        slot_id,
                        region: preset
                            .items
                            .iter()
                            .find(|item| item.slot_id == slot_id)
                            .and_then(|item| item.semantic.as_ref().map(|b| b.target.clone())),
                        reshape_area: None,
                        code: e.code,
                        region_state: e.region_state,
                        message: e.message,
                    });
                    revision.graph.operations[index].enabled = false;
                }
            }

            let mut qualifications = vec![];
            let mut reshape_slots: Vec<_> = preset
                .reshapes
                .iter()
                .filter(|slot| {
                    requested
                        .sync
                        .selects(slot.slot_id, PresetCategory::Retouch)
                })
                .filter_map(|slot| {
                    let state = requested
                        .sync
                        .slot_state(&revision.graph, id, slot.slot_id, false);
                    (!state.preserve_operation).then_some((slot, state.index))
                })
                .collect();
            let insertion = crate::preset_shape::reshape_insertion_index(&revision.graph);
            reshape_slots.sort_by_key(|(_, index)| (index.unwrap_or(insertion), index.is_none()));
            for (slot, _) in reshape_slots {
                let mapping = mappings.get(&(photo.id, slot.slot_id)).copied();
                let qualification = mapping
                    .ok_or_else(crate::preset_shape::missing_mapping)
                    .and_then(|mapping| {
                        self.synchronize_reshape(photo, &mut revision, &preset, slot, mapping)
                            .map(|dependencies| (mapping, dependencies))
                    });
                match qualification {
                    Ok(value) => qualifications.push(value),
                    Err(error)
                        if requested.missing == MissingRegionPolicy::Skip
                            && (skip_error(&error)
                                || matches!(
                                    error.code,
                                    ErrorCode::InvalidArgument
                                        | ErrorCode::InvalidGraph
                                        | ErrorCode::InvalidProject
                                        | ErrorCode::SourceModified
                                )) =>
                    {
                        issues.push(SemanticSyncIssue {
                            slot_id: slot.slot_id,
                            region: None,
                            reshape_area: Some(slot.area),
                            code: error.code,
                            region_state: error.region_state,
                            message: error.message,
                        });
                    }
                    Err(error) => return Err(error),
                }
            }
            let changed = style_changed
                || revision.graph.operations != old_ops
                || revision.graph.preset_removals != old_removals;
            if frozen.is_some() {
                self.validate_batch_revision(photo, &revision)?;
            } else {
                if !qualifications.is_empty() || (style.is_some() && changed) {
                    self.checked_stages(photo, &revision)?;
                } else if changed {
                    stages(photo, &revision.graph)?;
                }
                if changed {
                    crate::selection::validate_local_refs(&self.db, photo, &revision)?;
                }
            }
            candidates.push((target, revision, issues, qualifications, changed));
        }

        self.mutation(request, &key, |tx| {
            if crate::style::defaults_in(tx, id)? != previous_style {
                return Err(Error::new(
                    ErrorCode::RevisionConflict,
                    "style defaults changed during semantic resolution",
                ));
            }
            if preset_in(tx, id, guard_edition)?.edition != expected_edition {
                return Err(Error::new(
                    ErrorCode::RevisionConflict,
                    "preset edition changed during semantic resolution",
                ));
            }
            if first_activation {
                style
                    .as_ref()
                    .expect("an activated style has defaults")
                    .store(tx)?;
            }
            let mut report = Vec::with_capacity(candidates.len());
            for (target, mut revision, issues, qualifications, changed) in candidates {
                let photo = photo_in(tx, &target.photo.id.to_string())?;
                check_expected(&photo, Some(target.photo.current_revision))?;
                verify_frozen(tx, &photo)?;
                for given in target.snapshots {
                    let region = SemanticRegion {
                        role: given.role.clone(),
                        region: given.region,
                    };
                    if role_snapshot(tx, photo.id, &region).as_ref().ok() != Some(&given) {
                        return Err(Error::new(
                            ErrorCode::RevisionConflict,
                            "subject binding changed during semantic resolution",
                        ));
                    }
                }
                for (mapping, given) in qualifications {
                    if mapping.dependencies(tx, &photo).as_ref().ok() != Some(&given) {
                        return Err(Error::new(
                            ErrorCode::RevisionConflict,
                            "reshape dependencies changed during qualification",
                        ));
                    }
                }
                if changed {
                    revision = commit_revision(tx, revision)?;
                }
                report.push(SemanticSyncResult { revision, issues });
            }
            Ok(report)
        })
    }
}
