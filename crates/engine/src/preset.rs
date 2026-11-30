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
    Adjustment, Error, ErrorCode, Graph, LocalMask, Operation, Photo, Photographic, Project,
    Protection, ProtectionMode, Region, ResolveSelection, Result, Retouch, Revision, Selection,
    SelectionDefinition, SkinCorrection, SkinReference, SpatialAnchor,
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
            Adjustment::Retouch {
                parameters,
                masks: None,
                ..
            } if portable_retouch(parameters) => Self::Retouch,
            _ => {
                return Err(Error::new(
                    ErrorCode::Unsupported,
                    "presets support photographic adjustments and portable semantic skin or frequency operations",
                ));
            }
        };
        Ok(category)
    }
}

fn portable_retouch(value: &Retouch) -> bool {
    match value {
        Retouch::Skin {
            correction: SkinCorrection::ChromaMatch { reference, .. },
        } => matches!(reference, SkinReference::Oklab { .. }),
        Retouch::Skin { .. } | Retouch::Frequency { .. } => true,
        Retouch::Dodge { strokes, .. } | Retouch::Burn { strokes, .. } => strokes.is_empty(),
        _ => false,
    }
}

fn scale_retouch(value: &mut Retouch, scale: f32) {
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
    pub message: String,
}

impl SemanticBinding {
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
        for region in std::iter::once(&self.target)
            .chain(&self.exclusions)
            .chain(self.protections.iter().map(|p| &p.region))
        {
            validate_role(&region.role)?;
            if matches!(region.region, Region::Foreground | Region::Background) {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "this preset binding expects a region belonging to a subject role",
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
            if let Some(semantic) = &item.semantic {
                semantic.validate()?;
            }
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
                        semantic: None,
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
                if preset.items.iter().any(|item| item.semantic.is_some()) {
                    return Err(Error::new(
                        ErrorCode::InvalidArgument,
                        "use presets synchronize for presets with subject-role bindings",
                    ));
                }
                if synchronize(&preset, &mut revision.graph, sync, &HashMap::new())? {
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

fn synchronize(
    preset: &Preset,
    graph: &mut Graph,
    sync: &PresetSync,
    masks: &HashMap<Uuid, LocalMask>,
) -> Result<bool> {
    let selected = |category| sync.categories.is_empty() || sync.categories.contains(&category);
    let belongs = |binding: &PresetBinding| binding.preset_id == preset.id;
    let has_slot = |slot_id| preset.items.iter().any(|item| item.slot_id == slot_id);
    let has_retouch = preset
        .items
        .iter()
        .any(|item| matches!(item.adjustment, Adjustment::Retouch { .. }));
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
        if existing.as_ref().is_some_and(|op| {
            op.preset
                .as_ref()
                .is_some_and(|b| b.overridden && !sync.reset_overrides)
        }) {
            continue;
        }
        if item.semantic.is_some() && !masks.contains_key(&item.slot_id) {
            if let Some(op) = existing {
                op.enabled = false;
            }
            continue;
        }
        let mut operation = item.operation(
            existing.as_ref().map_or_else(Uuid::new_v4, |op| op.id),
            preset,
            category,
        );
        if let Some(masks) = masks.get(&item.slot_id) {
            match &mut operation.adjustment {
                Adjustment::Retouch {
                    masks: adjustment_masks,
                    ..
                } => {
                    *adjustment_masks = Some(masks.clone());
                    operation.anchor = existing.as_ref().and_then(|op| op.anchor.clone());
                }
                adjustment => {
                    let parameters = match adjustment {
                        Adjustment::Photographic { parameters, .. } => parameters.clone(),
                        Adjustment::Exposure { ev } => Photographic::Exposure { ev: *ev },
                        _ => unreachable!("validated preset adjustment"),
                    };
                    *adjustment = Adjustment::Localized {
                        version: 1,
                        parameters,
                        masks: masks.clone(),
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

#[derive(Clone, Debug, Serialize, PartialEq)]
struct RoleSnapshot {
    role: String,
    region: Region,
    subject: Option<Uuid>,
    verified: Option<Uuid>,
    laterality: crate::Laterality,
}

fn role_snapshot(db: &Connection, photo: Uuid, key: &SemanticRegion) -> Result<RoleSnapshot> {
    let subject = subject_role(db, photo, &key.role)?;
    let (verified, laterality) = match subject {
        Some(id) => (
            region_binding(db, id, key.region)?,
            crate::vision::subject_laterality(db, id)?,
        ),
        None => (None, crate::Laterality::Unknown),
    };
    Ok(RoleSnapshot {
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

struct PreparedTarget {
    photo: Photo,
    masks: HashMap<Uuid, LocalMask>,
    snapshots: Vec<RoleSnapshot>,
    issues: Vec<SemanticSyncIssue>,
}

impl Project {
    fn preset_region_mask(
        &mut self,
        photo: &Photo,
        key: &SemanticRegion,
        accept_proposals: bool,
        snapshots: &mut Vec<RoleSnapshot>,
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
            let input = ResolveSelection {
                definition: SelectionDefinition::SubjectRegion {
                    subject,
                    region: key.region,
                    accept_proposal: true,
                },
                revision: Selection::Revision(analysis.input.revision_id),
                stage: None,
                amend: None,
                expect_revision: None,
            };
            let cached = format!(
                "preset-region-{}",
                signature("preset region resolution v1", &role)?
            );
            self.resolve_mask(&photo.id.to_string(), input, Some(&cached))?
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
            let mut masks = HashMap::new();
            let mut issues = Vec::new();
            for item in &preset.items {
                let Some(binding) = &item.semantic else {
                    continue;
                };
                let category = PresetCategory::of(&item.adjustment)?;
                if !requested.sync.categories.is_empty()
                    && !requested.sync.categories.contains(&category)
                {
                    continue;
                }
                let belongs = |entry: &PresetBinding| {
                    entry.preset_id == preset.id && entry.slot_id == item.slot_id
                };
                if !requested.sync.reset_overrides
                    && (revision.graph.preset_removals.iter().any(belongs)
                        || revision.graph.operations.iter().any(|op| {
                            op.preset
                                .as_ref()
                                .is_some_and(|b| b.overridden && belongs(b))
                        }))
                {
                    continue;
                }
                let result = (|| {
                    let mut resolve = |region: &SemanticRegion| {
                        self.preset_region_mask(
                            &photo,
                            region,
                            binding.accept_proposals,
                            &mut snapshots,
                        )
                    };
                    Ok(LocalMask {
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
                    })
                })();
                match result {
                    Ok(local) => {
                        masks.insert(item.slot_id, local);
                    }
                    Err(e) if requested.missing == MissingRegionPolicy::Skip && skip_error(&e) => {
                        issues.push(SemanticSyncIssue {
                            slot_id: item.slot_id,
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
                masks,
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
        if !(1..=200).contains(&requested.targets.len()) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "semantic synchronization requires 1–200 photos",
            ));
        }
        let key = signature("presets synchronize", &(id, edition, requested))?;
        if let Some(result) = receipt(&self.db, request, &key)? {
            return Ok(result);
        }
        let preset = self.preset(id, edition)?;
        let prepared = self.prepare_semantic(&preset, requested)?;
        self.mutation(request, &key, |tx| {
            if preset_in(tx, id, edition)?.edition != preset.edition {
                return Err(Error::new(
                    ErrorCode::RevisionConflict,
                    "preset edition changed during semantic resolution",
                ));
            }
            let mut report = Vec::with_capacity(prepared.len());
            for target in prepared {
                let photo = photo_in(tx, &target.photo.id.to_string())?;
                check_expected(&photo, Some(target.photo.current_revision))?;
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
                let mut revision = revision_in(tx, photo.id, photo.current_revision)?;
                let old_ops = revision.graph.operations.clone();
                let old_removals = revision.graph.preset_removals.clone();
                synchronize(&preset, &mut revision.graph, &requested.sync, &target.masks)?;
                let mut issues = target.issues;
                for index in 0..revision.graph.operations.len() {
                    let op = revision.graph.operations[index].clone();
                    let Some(binding) = &op.preset else {
                        continue;
                    };
                    if binding.preset_id != id
                        || binding.overridden
                        || !op.enabled
                        || !target.masks.contains_key(&binding.slot_id)
                    {
                        continue;
                    }
                    let prefix = stages(&photo, &revision.graph)?;
                    let slot_id = binding.slot_id;
                    let prepared = match &op.adjustment {
                        Adjustment::Localized { masks, .. } => {
                            check_local(tx, &photo, masks, &prefix[..=index])
                        }
                        Adjustment::Retouch {
                            masks: Some(masks),
                            parameters,
                            ..
                        } => crate::retouch::check_masks(tx, &photo, masks, &prefix[..=index])
                            .and_then(|()| {
                                let stage = &prefix[index];
                                let record = mask_in(tx, masks.target)?;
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
                                    (bounds.width.min(bounds.height) as f32 / 1000.0)
                                        .clamp(0.25, 4.0),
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
                            code: e.code,
                            region_state: e.region_state,
                            message: e.message,
                        });
                        revision.graph.operations[index].enabled = false;
                    }
                }
                if revision.graph.operations != old_ops
                    || revision.graph.preset_removals != old_removals
                {
                    stages(&photo, &revision.graph)?;
                    crate::selection::validate_local_refs(tx, &photo, &revision)?;
                    revision = commit_revision(tx, revision)?;
                }
                report.push(SemanticSyncResult { revision, issues });
            }
            Ok(report)
        })
    }
}
