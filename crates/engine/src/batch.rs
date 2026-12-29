use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::Instant,
};

use rusqlite::{Connection, OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Adjustment, CollectionSelection, Error, ErrorCode, ExportOptions, ExportPreset, JobStatus,
    MissingRegionPolicy, OutputFormat, Page, Photo, Preset, PresetCategory, PresetRegionDependency,
    PresetSync, PresetTarget, Project, RenderInput, RenderRequest, Result, Revision, Selection,
    SemanticPresetSync, SemanticSyncIssue, SemanticSyncResult,
    collection::collection_in,
    preset::{FrozenPresetDependencies, role_snapshot},
    project::{check_expected, now, photo_in, receipt, revision_in, signature, validate_page},
    render::BatchRaster,
};

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BatchRecipe {
    pub preset: Uuid,
    pub edition: Option<u32>,
    #[serde(default)]
    pub sync: PresetSync,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reshape_mappings: Vec<crate::RecipeReshapeMapping>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BatchDelivery {
    pub preset: Uuid,
    pub directory: PathBuf,
    #[schemars(description = "File name excluding the extension. Use {id}, {short_id} or {stem}.")]
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overrides: Vec<BatchDeliveryOverride>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BatchDeliveryOverride {
    pub photo: String,
    #[schemars(
        description = "Replaces the preset's complete options for this photo and delivery."
    )]
    pub options: Option<ExportOptions>,
    #[schemars(range(min = 1, max = 100))]
    pub quality: Option<u8>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BatchRequest {
    #[serde(default)]
    pub selection: CollectionSelection,
    pub recipe: Option<BatchRecipe>,
    #[serde(default)]
    pub deliveries: Vec<BatchDelivery>,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchAction {
    Create,
    Update,
    Reuse,
    Remove,
    PreserveOverride,
    Resolve,
    Blocked,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct BatchOperation {
    pub slot: Uuid,
    pub operation: Option<Uuid>,
    pub action: BatchAction,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub regions: Vec<PresetRegionDependency>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reshape: Option<BatchReshape>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct BatchReshape {
    pub area: crate::RecipeReshapeArea,
    pub mapping: Option<crate::RecipeReshapeMapping>,
    pub dependencies: Option<crate::ReshapeDependencies>,
    pub error: Option<Error>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct BatchOutput {
    pub preset: Uuid,
    pub path: PathBuf,
    pub collision: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_watermarks: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_watermarks: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrides: Option<BatchDeliveryOverride>,
}

#[derive(
    Clone, Copy, Debug, Deserialize, Eq, JsonSchema, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum BatchStatus {
    Pending,
    Running,
    Completed,
    PartiallyCompleted,
    Failed,
    NeedsReview,
    Blocked,
    Cancelled,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct BatchPhoto {
    pub photo: Uuid,
    pub short_id: String,
    pub input_revision: Uuid,
    pub source_blake3: String,
    pub operations: Vec<BatchOperation>,
    pub outputs: Vec<BatchOutput>,
    pub estimated_decode_bytes: u64,
    pub status: BatchStatus,
    pub result_revision: Option<Uuid>,
    pub applied_operations: Vec<Uuid>,
    pub issues: Vec<SemanticSyncIssue>,
    pub export_jobs: Vec<Option<Uuid>>,
    pub output_errors: Vec<Option<Error>>,
    pub error: Option<Error>,
    pub elapsed_ms: Option<u64>,
}

impl BatchPhoto {
    pub fn completed_outputs(&self) -> usize {
        self.export_jobs
            .iter()
            .zip(&self.output_errors)
            .filter(|(job, error)| job.is_some() && error.is_none())
            .count()
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct Batch {
    pub id: Uuid,
    pub status: BatchStatus,
    pub created_at: i64,
    pub updated_at: i64,
    pub recipe: Option<Preset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<crate::StyleDefaults>,
    pub sync: PresetSync,
    pub export_presets: Vec<ExportPreset>,
    pub photos: Vec<BatchPhoto>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct BatchSummary {
    pub id: Uuid,
    pub status: BatchStatus,
    pub updated_at: i64,
    pub photos: usize,
    pub completed: usize,
}

fn batch_header(db: &Connection, id: Uuid) -> Result<Batch> {
    let record: String = db
        .query_row(
            "SELECT record FROM batches WHERE id=?1",
            [id.to_string()],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| Error::new(ErrorCode::NotFound, format!("batch {id} was not found")))?;
    Ok(serde_json::from_str(&record)?)
}

fn photo_records(db: &Connection, id: Uuid, offset: u32, limit: u32) -> Result<Vec<BatchPhoto>> {
    let mut query = db.prepare(
        "SELECT record FROM batch_photos WHERE batch_id=?1 ORDER BY position LIMIT ?2 OFFSET ?3",
    )?;
    query
        .query_map(params![id.to_string(), limit, offset], |row| {
            row.get::<_, String>(0)
        })?
        .map(|row| Ok(serde_json::from_str(&row?)?))
        .collect()
}

fn batch_in(db: &Connection, id: Uuid) -> Result<Batch> {
    let mut batch = batch_header(db, id)?;
    batch.photos = photo_records(db, id, 0, 10_000)?;
    Ok(batch)
}

fn header_json(batch: &mut Batch) -> Result<String> {
    let photos = std::mem::take(&mut batch.photos);
    let record = serde_json::to_string(batch);
    batch.photos = photos;
    Ok(record?)
}

fn store(db: &Connection, batch: &mut Batch) -> Result<()> {
    batch.updated_at = now();
    db.execute(
        "UPDATE batches SET record=?2 WHERE id=?1",
        params![batch.id.to_string(), header_json(batch)?],
    )?;
    Ok(())
}

fn store_photo(db: &Connection, batch: Uuid, position: usize, photo: &BatchPhoto) -> Result<()> {
    db.execute(
        "UPDATE batch_photos SET record=?3,completed=?4 WHERE batch_id=?1 AND position=?2",
        params![
            batch.to_string(),
            position as i64,
            serde_json::to_string(photo)?,
            photo.status == BatchStatus::Completed
        ],
    )?;
    Ok(())
}

fn cancelled(db: &Connection, batch: Uuid) -> Result<bool> {
    Ok(db.query_row(
        "SELECT cancel_requested FROM batches WHERE id=?1",
        [batch.to_string()],
        |row| row.get(0),
    )?)
}

fn operations(
    db: &Connection,
    photo: &Photo,
    revision: &Revision,
    preset: &Preset,
    sync: &PresetSync,
    mappings: &crate::preset_shape::ReshapeMappings<'_>,
) -> Result<Vec<BatchOperation>> {
    let belongs = |binding: &crate::PresetBinding| binding.preset_id == preset.id;
    let mut report = vec![];
    for item in &preset.items {
        let category = PresetCategory::of(&item.adjustment)?;
        if !sync.selects(item.slot_id, category) {
            continue;
        }
        let state = sync.slot_state(&revision.graph, preset.id, item.slot_id, item.local_only);
        let existing = state.index.map(|index| &revision.graph.operations[index]);
        let mut regions = vec![];
        let action = if state.preserve_operation {
            BatchAction::PreserveOverride
        } else if let Some(op) = existing
            && state.preserve_mask
        {
            if *op == item.operation_with_saved_mask(op, preset, category)? {
                BatchAction::Reuse
            } else {
                BatchAction::Update
            }
        } else if item.local_only {
            BatchAction::Blocked
        } else if let Some(binding) = &item.semantic {
            regions = binding
                .regions()
                .chain(item.semantic_references())
                .map(|region| role_snapshot(db, photo.id, region))
                .collect::<Result<_>>()?;
            if regions
                .iter()
                .any(|r| r.subject.is_none() || r.verified.is_none() && !binding.accept_proposals)
            {
                BatchAction::Blocked
            } else {
                BatchAction::Resolve
            }
        } else if let Some(op) = existing {
            if *op == item.operation(op.id, preset, category) {
                BatchAction::Reuse
            } else {
                BatchAction::Update
            }
        } else {
            BatchAction::Create
        };
        report.push(BatchOperation {
            slot: item.slot_id,
            operation: existing.map(|op| op.id),
            action,
            regions,
            reshape: None,
        });
    }
    for slot in &preset.reshapes {
        if !sync.selects(slot.slot_id, PresetCategory::Retouch) {
            continue;
        }
        let state = sync.slot_state(&revision.graph, preset.id, slot.slot_id, false);
        let mut reshape = BatchReshape {
            area: slot.area,
            mapping: None,
            dependencies: None,
            error: None,
        };
        let action = if state.preserve_operation {
            BatchAction::PreserveOverride
        } else if let Some(mapping) = mappings.get(&(photo.id, slot.slot_id)).copied() {
            reshape.mapping = Some(mapping.clone());
            match mapping.dependencies(db, photo) {
                Ok(dependencies) => {
                    reshape.dependencies = Some(dependencies);
                    BatchAction::Resolve
                }
                Err(error) => {
                    reshape.error = Some(error);
                    BatchAction::Blocked
                }
            }
        } else {
            reshape.error = Some(crate::preset_shape::missing_mapping());
            BatchAction::Blocked
        };
        report.push(BatchOperation {
            slot: slot.slot_id,
            operation: state.index.map(|index| revision.graph.operations[index].id),
            action,
            regions: vec![],
            reshape: Some(reshape),
        });
    }
    for op in &revision.graph.operations {
        if let Some(binding) = &op.preset
            && belongs(binding)
            && sync.selects(binding.slot_id, binding.category)
            && !preset.has_slot(binding.slot_id)
        {
            let action = if binding.overridden && !sync.reset_overrides {
                BatchAction::PreserveOverride
            } else {
                BatchAction::Remove
            };
            report.push(BatchOperation {
                slot: binding.slot_id,
                operation: Some(op.id),
                action,
                regions: vec![],
                reshape: None,
            });
        }
    }
    Ok(report)
}

fn delivery_name(template: &str, photo: &Photo, format: OutputFormat) -> Result<String> {
    let stem = Path::new(&photo.name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&photo.short_id);
    let safe_stem: String = stem
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let id = photo.id.to_string();
    let mut name = String::new();
    let mut tail = template;
    while let Some((literal, rest)) = tail.split_once('{') {
        name.push_str(literal);
        let (key, next) = rest
            .split_once('}')
            .ok_or_else(|| Error::argument("unclosed output name token"))?;
        name.push_str(match key {
            "id" => &id,
            "short_id" => &photo.short_id,
            "stem" => &safe_stem,
            _ => {
                return Err(Error::argument(format!(
                    "unknown output name token {{{key}}}"
                )));
            }
        });
        tail = next;
    }
    name.push_str(tail);
    if name.is_empty()
        || name.starts_with('.')
        || name.len() > 230
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err(Error::argument(
            "output names must use ASCII letters, digits, _, - or . and cannot start with a dot",
        ));
    }
    let ext = match format {
        OutputFormat::Png => "png",
        OutputFormat::Jpeg => "jpg",
        OutputFormat::Tiff => "tiff",
    };
    Ok(format!("{name}.{ext}"))
}

impl Project {
    fn prepare_batch(&self, id: Uuid, input: &BatchRequest) -> Result<Batch> {
        if input.recipe.is_none() && input.deliveries.is_empty() || input.deliveries.len() > 16 {
            return Err(Error::argument(
                "provide a recipe and/or up to 16 export deliveries",
            ));
        }
        let recipe = input
            .recipe
            .as_ref()
            .map(|request| self.preset(request.preset, request.edition))
            .transpose()?;
        let style = match &recipe {
            Some(preset) => crate::style::defaults_in(&self.db, preset.id)?,
            None => None,
        };
        let sync = input
            .recipe
            .as_ref()
            .map(|r| r.sync.clone())
            .unwrap_or_default();
        let mappings = recipe
            .as_ref()
            .zip(input.recipe.as_ref())
            .map(|(preset, recipe)| {
                crate::preset_shape::index_mappings(preset, &recipe.reshape_mappings)
            })
            .transpose()?
            .unwrap_or_default();
        let mut export_presets = Vec::new();
        let mut deliveries = Vec::new();
        for delivery in &input.deliveries {
            let directory = delivery.directory.canonicalize()?;
            if directory.starts_with(&self.root) || !directory.is_dir() {
                return Err(Error::argument(
                    "batch output directory must be an existing directory outside the project",
                ));
            }
            let preset = self.export_preset(delivery.preset)?;
            if !export_presets
                .iter()
                .any(|saved: &ExportPreset| saved.id == preset.id)
            {
                export_presets.push(preset.clone());
            }
            let mut overrides = HashMap::new();
            for item in &delivery.overrides {
                let photo = photo_in(&self.db, &item.photo)?.id;
                if item.options.is_none() && item.quality.is_none()
                    || item
                        .quality
                        .is_some_and(|quality| !(1..=100).contains(&quality))
                    || overrides.insert(photo, item.clone()).is_some()
                {
                    return Err(Error::argument(
                        "provide options or quality 1–100 once per photo and delivery",
                    ));
                }
                if let Some(options) = &item.options {
                    options.validate(preset.format)?;
                    options.profile.icc()?;
                }
            }
            deliveries.push((delivery, directory, preset, overrides));
        }
        let mut photos = Vec::new();
        let mut seen = HashMap::<(PathBuf, String), (usize, usize)>::new();
        let mut collisions = HashSet::new();
        loop {
            let page = collection_in(&self.db, &input.selection, photos.len() as u32, 200)?;
            if page.total == 0 || page.total > 10_000 {
                return Err(Error::argument(
                    "a batch requires 1–10000 selected photographs",
                ));
            }
            for photo in page.items {
                let revision = revision_in(&self.db, photo.id, photo.current_revision)?;
                let operations = recipe
                    .as_ref()
                    .map(|recipe| operations(&self.db, &photo, &revision, recipe, &sync, &mappings))
                    .transpose()?
                    .unwrap_or_default();
                let mut outputs = Vec::new();
                for (delivery, directory, preset, overrides) in &deliveries {
                    let name = delivery_name(&delivery.name, &photo, preset.format)?;
                    let path = directory.join(&name);
                    let here = (photos.len(), outputs.len());
                    let other = seen.insert((directory.clone(), name.to_ascii_lowercase()), here);
                    if let Some(other) = other {
                        collisions.insert(other);
                        collisions.insert(here);
                    }
                    let override_settings = overrides.get(&photo.id).cloned();
                    let options = override_settings
                        .as_ref()
                        .and_then(|settings| settings.options.as_ref())
                        .unwrap_or(&preset.options);
                    let mut required_watermarks = Vec::new();
                    let mut missing_watermarks = Vec::new();
                    for mark in &options.watermarks {
                        if !required_watermarks.contains(&mark.asset) {
                            required_watermarks.push(mark.asset.clone());
                            let path = self
                                .root
                                .join(crate::watermark::relative_path(&mark.asset)?);
                            if !path.symlink_metadata().is_ok_and(|entry| entry.is_file()) {
                                missing_watermarks.push(mark.asset.clone());
                            }
                        }
                    }
                    outputs.push(BatchOutput {
                        preset: delivery.preset,
                        collision: path.symlink_metadata().is_ok(),
                        path,
                        required_watermarks,
                        missing_watermarks,
                        overrides: override_settings,
                    });
                }
                let export_jobs = vec![None; outputs.len()];
                let output_errors = vec![None; outputs.len()];
                photos.push(BatchPhoto {
                    photo: photo.id,
                    short_id: photo.short_id,
                    input_revision: revision.id,
                    source_blake3: photo.asset_hash,
                    operations,
                    outputs,
                    estimated_decode_bytes: u64::from(photo.source.width)
                        * u64::from(photo.source.height)
                        * 54,
                    status: BatchStatus::Pending,
                    result_revision: None,
                    applied_operations: Vec::new(),
                    issues: Vec::new(),
                    export_jobs,
                    output_errors,
                    error: None,
                    elapsed_ms: None,
                });
            }
            if photos.len() as u64 >= page.total {
                break;
            }
        }
        let selected: HashSet<_> = photos.iter().map(|photo| photo.photo).collect();
        if deliveries
            .iter()
            .any(|(_, _, _, overrides)| overrides.keys().any(|photo| !selected.contains(photo)))
        {
            return Err(Error::argument(
                "delivery override refers to a photo outside the selection",
            ));
        }
        if mappings.keys().any(|(photo, _)| !selected.contains(photo)) {
            return Err(Error::argument(
                "reshape mapping names a photo outside the selection",
            ));
        }
        for (photo, output) in collisions {
            photos[photo].outputs[output].collision = true;
        }
        let created_at = now();
        Ok(Batch {
            id,
            status: BatchStatus::Pending,
            created_at,
            updated_at: created_at,
            recipe,
            style,
            sync,
            export_presets,
            photos,
        })
    }

    pub fn plan_batch(
        &mut self,
        input: &BatchRequest,
        dry_run: bool,
        request: Option<&str>,
    ) -> Result<Batch> {
        let key = signature("batch plan", input)?;
        if !dry_run && let Some(id) = receipt(&self.db, request, &key)? {
            return self.batch(id);
        }
        let read = self.db.unchecked_transaction()?;
        let mut batch = self.prepare_batch(Uuid::new_v4(), input)?;
        drop(read);
        if dry_run {
            return Ok(batch);
        }
        let id = self.mutation(request, &key, |tx| {
            let id = batch.id.to_string();
            tx.execute(
                "INSERT INTO batches (id,record) VALUES (?1,?2)",
                params![id, header_json(&mut batch)?],
            )?;
            let mut insert = tx
                .prepare("INSERT INTO batch_photos (batch_id,position,record) VALUES (?1,?2,?3)")?;
            for (position, photo) in batch.photos.iter().enumerate() {
                insert.execute(params![id, position as i64, serde_json::to_string(photo)?])?;
            }
            Ok(batch.id)
        })?;
        self.batch(id)
    }

    pub fn batch(&self, id: Uuid) -> Result<Batch> {
        let read = self.db.unchecked_transaction()?;
        batch_in(&read, id)
    }

    pub fn batch_photos(&self, id: Uuid, offset: u32, limit: u32) -> Result<Page<BatchPhoto>> {
        validate_page(offset, limit)?;
        let read = self.db.unchecked_transaction()?;
        batch_header(&read, id)?;
        let total: i64 = read.query_row(
            "SELECT count(*) FROM batch_photos WHERE batch_id=?1",
            [id.to_string()],
            |row| row.get(0),
        )?;
        let items = photo_records(&read, id, offset, limit)?;
        Ok(Page {
            items,
            total: total as u64,
            limit,
            offset,
        })
    }

    pub fn batches(&self, offset: u32, limit: u32) -> Result<Page<BatchSummary>> {
        validate_page(offset, limit)?;
        let read = self.db.unchecked_transaction()?;
        let total: i64 = read.query_row("SELECT count(*) FROM batches", [], |r| r.get(0))?;
        let mut query = read.prepare(
            "SELECT record, (SELECT count(*) FROM batch_photos WHERE batch_id=batches.id),
             (SELECT coalesce(sum(completed),0) FROM batch_photos WHERE batch_id=batches.id)
             FROM batches ORDER BY seq DESC LIMIT ?1 OFFSET ?2",
        )?;
        let items = query
            .query_map(params![limit, offset], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })?
            .map(|row| {
                let (record, photos, completed) = row?;
                let batch: Batch = serde_json::from_str(&record)?;
                Ok(BatchSummary {
                    id: batch.id,
                    status: batch.status,
                    updated_at: batch.updated_at,
                    photos: photos as usize,
                    completed: completed as usize,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Page {
            items,
            offset,
            limit,
            total: total as u64,
        })
    }

    pub fn cancel_batch(&mut self, id: Uuid) -> Result<Batch> {
        let tx = self.write_transaction()?;
        let mut batch = batch_in(&tx, id)?;
        if matches!(batch.status, BatchStatus::Running | BatchStatus::Pending) {
            tx.execute(
                "UPDATE batches SET cancel_requested=1 WHERE id=?1",
                [id.to_string()],
            )?;
            batch.status = BatchStatus::Cancelled;
            store(&tx, &mut batch)?;
        }
        self.commit(tx)?;
        Ok(batch)
    }

    pub fn run_batch(&mut self, id: Uuid, only: Option<Uuid>, resume: bool) -> Result<Batch> {
        let _worker = self.lifecycle_lock(id)?;
        let tx = self.write_transaction()?;
        let mut batch = batch_in(&tx, id)?;
        if let Some(photo) = only
            && !batch.photos.iter().any(|item| item.photo == photo)
        {
            return Err(Error::not_found("photo is outside this batch"));
        }
        if batch.status == BatchStatus::Cancelled && !resume {
            return Err(Error::new(
                ErrorCode::JobConflict,
                "use batch resume after cancellation",
            ));
        }
        tx.execute(
            "UPDATE batches SET cancel_requested=0 WHERE id=?1",
            [id.to_string()],
        )?;
        batch.status = BatchStatus::Running;
        store(&tx, &mut batch)?;
        self.commit(tx)?;
        let mut target_paths = HashMap::new();
        for item in &batch.photos {
            for output in &item.outputs {
                *target_paths
                    .entry(output.path.to_string_lossy().to_ascii_lowercase())
                    .or_insert(0u32) += 1;
            }
        }
        for index in 0..batch.photos.len() {
            self.refresh()?;
            if cancelled(&self.db, id)? {
                break;
            }
            if only.is_some_and(|photo| photo != batch.photos[index].photo) {
                continue;
            }
            batch.photos[index].status = BatchStatus::Running;
            let tx = self.write_transaction()?;
            store_photo(&tx, id, index, &batch.photos[index])?;
            self.commit(tx)?;
            let mut item = batch.photos[index].clone();
            let started = Instant::now();
            item.error = None;
            self.progress.batch = Some((id, index + 1, batch.photos.len()));
            let outcome = self.run_batch_photo(id, &batch, &mut item, &target_paths);
            self.progress.batch = None;
            if let Err(error) = outcome {
                item.status = match error.code {
                    ErrorCode::RevisionConflict
                    | ErrorCode::SourceModified
                    | ErrorCode::OutputCollision
                    | ErrorCode::Unsupported => BatchStatus::Blocked,
                    ErrorCode::StaleRetouch
                    | ErrorCode::RetouchNeedsReview
                    | ErrorCode::StaleMask
                    | ErrorCode::MaskNeedsReview => BatchStatus::NeedsReview,
                    _ => BatchStatus::Failed,
                };
                item.error = Some(error);
            }
            item.elapsed_ms = Some(started.elapsed().as_millis().try_into().unwrap_or(u64::MAX));
            let tx = self.write_transaction()?;
            store_photo(&tx, id, index, &item)?;
            self.commit(tx)?;
            if let Some(report) = self.progress.photo_observer {
                report(index + 1, batch.photos.len(), &item);
            }
            batch.photos[index] = item;
        }
        let tx = self.write_transaction()?;
        batch.status = if cancelled(&tx, id)? {
            BatchStatus::Cancelled
        } else if batch
            .photos
            .iter()
            .all(|p| p.status == BatchStatus::Completed)
        {
            BatchStatus::Completed
        } else if batch.photos.iter().any(|p| {
            matches!(
                p.status,
                BatchStatus::Completed | BatchStatus::PartiallyCompleted
            )
        }) {
            BatchStatus::PartiallyCompleted
        } else if batch
            .photos
            .iter()
            .all(|p| p.status == BatchStatus::Pending)
        {
            BatchStatus::Pending
        } else if batch
            .photos
            .iter()
            .all(|p| p.status == BatchStatus::Blocked)
        {
            BatchStatus::Blocked
        } else if batch
            .photos
            .iter()
            .any(|p| p.status == BatchStatus::NeedsReview)
        {
            BatchStatus::NeedsReview
        } else {
            BatchStatus::Failed
        };
        store(&tx, &mut batch)?;
        self.commit(tx)?;
        Ok(batch)
    }

    fn run_batch_photo(
        &mut self,
        id: Uuid,
        batch: &Batch,
        item: &mut BatchPhoto,
        paths: &HashMap<String, u32>,
    ) -> Result<()> {
        let photo = self.photo(&item.photo.to_string())?;
        if photo.asset_hash != item.source_blake3 {
            return Err(Error::source_modified(
                "original identity differs from the batch plan",
            ));
        }
        self.open_verified_source(&photo)?;
        let recipe_request = format!("batch-{id}-recipe-{}", photo.id);
        let (revision, needs_validation) = if let Some(preset) = &batch.recipe {
            let edition = Some(preset.edition);
            let reshapes: Vec<_> = item
                .operations
                .iter()
                .filter_map(|operation| {
                    let reshape = operation.reshape.as_ref()?;
                    Some((reshape.mapping.clone()?, reshape.dependencies.clone()))
                })
                .collect();
            let requested = SemanticPresetSync {
                targets: vec![PresetTarget {
                    photo: photo.id.to_string(),
                    expect_revision: Some(item.input_revision),
                }],
                sync: batch.sync.clone(),
                missing: MissingRegionPolicy::Skip,
                reshape_mappings: reshapes
                    .iter()
                    .map(|(mapping, _)| mapping.clone())
                    .collect(),
            };
            let key = signature("presets synchronize", &(preset.id, edition, &requested))?;
            let (mut outcomes, needs_validation): (Vec<SemanticSyncResult>, _) =
                if let Some(outcomes) = receipt(&self.db, Some(&recipe_request), &key)? {
                    (outcomes, true)
                } else {
                    check_expected(&photo, Some(item.input_revision))?;
                    if self.preset(preset.id, edition)? != *preset {
                        return Err(Error::new(
                            ErrorCode::RevisionConflict,
                            "batch preset changed after planning",
                        ));
                    }
                    let dependencies: Vec<_> = item
                        .operations
                        .iter()
                        .flat_map(|op| op.regions.clone())
                        .collect();
                    let outcomes = self.preset_synchronize_guarded(
                        preset.id,
                        edition,
                        &requested,
                        Some(FrozenPresetDependencies {
                            regions: &dependencies,
                            reshapes: &reshapes,
                            style: batch.style.as_ref(),
                        }),
                        Some(&recipe_request),
                    )?;
                    (outcomes, false)
                };
            let result = outcomes
                .pop()
                .ok_or_else(|| Error::new(ErrorCode::Internal, "missing recipe result"))?;
            let current = self.photo(&item.photo.to_string())?;
            check_expected(&current, Some(result.revision.id))?;
            item.issues = result.issues;
            item.applied_operations = result
                .revision
                .graph
                .operations
                .iter()
                .filter(|op| {
                    op.preset.as_ref().is_some_and(|binding| {
                        binding.preset_id == preset.id
                            && binding.edition == preset.edition
                            && !binding.overridden
                            && batch.sync.selects(binding.slot_id, binding.category)
                            && !item
                                .issues
                                .iter()
                                .any(|issue| issue.slot_id == binding.slot_id)
                    })
                })
                .map(|op| op.id)
                .collect();
            (
                revision_in(&self.db, item.photo, result.revision.id)?,
                needs_validation,
            )
        } else {
            check_expected(&photo, Some(item.input_revision))?;
            (
                revision_in(&self.db, item.photo, item.input_revision)?,
                true,
            )
        };
        item.result_revision = Some(revision.id);
        if needs_validation {
            self.validate_batch_revision(&photo, &revision)?;
        }
        let mut upstream = BatchRaster::default();
        let reuse = item.outputs.len() > 1;
        for index in 0..item.outputs.len() {
            self.refresh()?;
            if cancelled(&self.db, id)? {
                item.status = BatchStatus::PartiallyCompleted;
                return Ok(());
            }
            let output = &item.outputs[index];
            let result = if paths
                .get(&output.path.to_string_lossy().to_ascii_lowercase())
                .copied()
                .unwrap_or(0)
                > 1
            {
                Err(Error::new(
                    ErrorCode::OutputCollision,
                    "multiple planned outputs use the same path",
                ))
            } else {
                let preset = batch
                    .export_presets
                    .iter()
                    .find(|preset| preset.id == output.preset)
                    .ok_or_else(|| Error::invalid_project("batch is missing its export preset"))?;
                self.run_batch_output(
                    id,
                    &photo,
                    revision.id,
                    index,
                    (output, preset),
                    reuse.then_some(&mut upstream),
                )
            };
            match result {
                Ok(job) => {
                    item.export_jobs[index] = Some(job);
                    item.output_errors[index] = None;
                }
                Err(error) => {
                    item.output_errors[index] = Some(error);
                }
            }
        }
        let output_failed = item.output_errors.iter().any(Option::is_some);
        item.status = if !output_failed && item.issues.is_empty() {
            BatchStatus::Completed
        } else if batch.recipe.is_some() && revision.id != item.input_revision
            || item.completed_outputs() > 0
        {
            BatchStatus::PartiallyCompleted
        } else if !item.issues.is_empty() {
            BatchStatus::NeedsReview
        } else {
            BatchStatus::Blocked
        };
        Ok(())
    }

    pub(crate) fn validate_batch_revision(&self, photo: &Photo, revision: &Revision) -> Result<()> {
        if let Some(development) = photo.development(revision.graph.raw_develop.as_ref()) {
            self.open_development(photo, development)?;
        }
        crate::selection::validate_local_refs(&self.db, photo, revision)?;
        self.checked_stages(photo, revision)?;
        for op in revision
            .graph
            .operations
            .iter()
            .filter(|op| op.enabled && revision.graph.operation_strength(op) > 0.0)
        {
            if let Adjustment::Retouch {
                masks: Some(masks), ..
            }
            | Adjustment::Localized { masks, .. } = &op.adjustment
            {
                for mask in masks.ids() {
                    crate::selection::load(self, &crate::selection::mask_in(&self.db, mask)?)?;
                }
            }
        }
        Ok(())
    }

    fn run_batch_output(
        &mut self,
        batch: Uuid,
        photo: &Photo,
        revision: Uuid,
        index: usize,
        (output, preset): (&BatchOutput, &ExportPreset),
        reuse: Option<&mut BatchRaster>,
    ) -> Result<Uuid> {
        if self.export_preset(preset.id)? != *preset {
            return Err(Error::new(
                ErrorCode::RevisionConflict,
                "export preset changed after planning",
            ));
        }
        let request = RenderRequest {
            input: RenderInput::Single {
                photo: photo.id.to_string(),
                selection: Selection::Revision(revision),
                roi: None,
                max_edge: None,
            },
            path: output.path.clone(),
            format: preset.format,
            quality: output
                .overrides
                .as_ref()
                .and_then(|settings| settings.quality)
                .unwrap_or(preset.quality),
            options: output
                .overrides
                .as_ref()
                .and_then(|settings| settings.options.clone())
                .unwrap_or_else(|| preset.options.clone()),
        };
        let parent = request.path.parent().expect("canonical planned directory");
        if parent.canonicalize()? != parent {
            return Err(Error::new(
                ErrorCode::RevisionConflict,
                "output directory now resolves to a different location",
            ));
        }
        let request_id = output_request(batch, photo.id, index);
        let key = signature("render", &request)?;
        if let Some(job) = receipt(&self.db, Some(&request_id), &key)? {
            let record = self.job(job)?;
            if matches!(record.status, JobStatus::Succeeded) {
                self.verified_artifact(job)?;
            } else {
                self.retry_with_batch_raster(job, None, reuse)?;
            }
            Ok(job)
        } else {
            self.render_with_batch_raster(request, Some(&request_id), reuse)
                .map(|job| job.id)
        }
    }
}

pub(crate) fn output_request(batch: Uuid, photo: Uuid, index: usize) -> String {
    format!("batch-{batch}-out-{photo}-{index}")
}
