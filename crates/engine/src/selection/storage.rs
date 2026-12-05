use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Write},
    path::Path,
};

use flate2::{Compression, bufread::ZlibDecoder, write::ZlibEncoder};
use image::{ImageEncoder, codecs::png::PngEncoder};
use rayon::prelude::*;
use rusqlite::{Connection, OptionalExtension, params};
use tempfile::NamedTempFile;

use super::{
    evaluate::{Grid, brush_stroke, evaluate, needs_raster},
    *,
};
use crate::{
    Adjustment, Mapping, Photo, Project, Revision,
    color::Raster,
    model::{Geometry, Stage, stages},
    project::{check_expected, hash_path, photo_in, receipt, signature, sync_dir},
    resource,
};

fn count(width: u32, height: u32) -> Result<usize> {
    resource::check_pixels(width, height, 8)?;
    mask_count(width, height)
}

fn mask_count(width: u32, height: u32) -> Result<usize> {
    let count = u64::from(width) * u64::from(height);
    if count == 0 || count > u64::from(u32::MAX) || count > usize::MAX as u64 / 4 {
        return Err(argument("unsupported mask dimensions"));
    }
    Ok(count as usize)
}

const MAGIC: &[u8; 8] = b"ORMASK01";

fn mask_hasher(width: u32, height: u32) -> blake3::Hasher {
    let mut hash = blake3::Hasher::new();
    hash.update(MAGIC);
    hash.update(&width.to_le_bytes());
    hash.update(&height.to_le_bytes());
    hash
}

fn hash_mask(bytes: &[u8], width: u32, height: u32) -> String {
    mask_hasher(width, height)
        .update(bytes)
        .finalize()
        .to_string()
}

struct FingerprintedWriter<'a> {
    file: &'a mut File,
    hash: Option<blake3::Hasher>,
}

impl Write for FingerprintedWriter<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let written = self.file.write(data)?;
        if let Some(hash) = &mut self.hash {
            hash.update(&data[..written]);
        }
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

fn save(
    project: &Project,
    values: &[f32],
    width: u32,
    height: u32,
    fingerprint: bool,
) -> Result<(String, Option<blake3::Hash>)> {
    if values.len() != count(width, height)? || values.par_iter().any(|v| !(0.0..=1.0).contains(v))
    {
        return Err(Error::new(
            ErrorCode::Internal,
            "invalid evaluated mask dimensions or coverage",
        ));
    }
    #[cfg(target_endian = "little")]
    let bytes = bytemuck::cast_slice(values);
    #[cfg(target_endian = "big")]
    let encoded: Vec<_> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
    #[cfg(target_endian = "big")]
    let bytes = &encoded;
    let digest = hash_mask(bytes, width, height);
    let directory = project.root.join("masks-v1");
    fs::create_dir_all(&directory)?;
    sync_dir(&project.root)?;
    let dest = directory.join(&digest);
    let mut compressed = None;
    if !dest.exists() {
        let mut temp = crate::storage::staging_file(&directory)?;
        let mut writer = FingerprintedWriter {
            file: temp.as_file_mut(),
            hash: fingerprint.then(blake3::Hasher::new),
        };
        writer.write_all(MAGIC)?;
        let mut encoder = ZlibEncoder::new(writer, Compression::fast());
        encoder.write_all(bytes)?;
        let hash = encoder.finish()?.hash.map(|hash| hash.finalize());
        temp.as_file().sync_all()?;
        match temp.persist_noclobber(&dest) {
            Ok(_) => {
                sync_dir(&directory)?;
                compressed = hash;
            }
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.error.into()),
        }
    } else {
        // Verify preexisting content before reusing the digest.
        drop(load_bytes(project, &digest, width, height)?);
    }
    Ok((digest, compressed))
}

fn read_mask(
    project: &Project,
    digest: &str,
    width: u32,
    height: u32,
    buffer: &mut [u8],
    mut consume: impl FnMut(&[u8]) -> bool,
) -> Result<()> {
    let invalid = || {
        Error::new(
            ErrorCode::InvalidProject,
            format!("missing, corrupt or invalid mask asset {digest}"),
        )
    };
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return Err(invalid());
    }
    let mut file = BufReader::new(
        File::open(project.root.join("masks-v1").join(digest)).map_err(|_| invalid())?,
    );
    let mut magic = [0; 8];
    file.read_exact(&mut magic).map_err(|_| invalid())?;
    if &magic != MAGIC {
        return Err(invalid());
    }
    let mut decoded = ZlibDecoder::new(file);
    let mut remaining = mask_count(width, height)? * size_of::<f32>();
    let mut hash = mask_hasher(width, height);
    while remaining != 0 {
        project.check_render_cancellation()?;
        let size = remaining.min(buffer.len());
        let chunk = &mut buffer[..size];
        decoded.read_exact(chunk).map_err(|_| invalid())?;
        if !consume(chunk) {
            return Err(invalid());
        }
        hash.update(chunk);
        remaining -= size;
    }
    if decoded.read(&mut [0]).map_err(|_| invalid())? != 0
        || hash.finalize().to_hex().as_str() != digest
    {
        return Err(invalid());
    }
    Ok(())
}

fn load_bytes(project: &Project, digest: &str, width: u32, height: u32) -> Result<Vec<f32>> {
    let mut values = Vec::new();
    values
        .try_reserve_exact(count(width, height)?)
        .map_err(|_| {
            Error::new(
                ErrorCode::Unsupported,
                "could not allocate decoded mask samples",
            )
        })?;
    let mut buffer = [0.0_f32; 16 * 1024];
    read_mask(
        project,
        digest,
        width,
        height,
        bytemuck::cast_slice_mut(&mut buffer),
        |chunk| {
            let start = values.len();
            #[cfg(target_endian = "little")]
            values.extend_from_slice(bytemuck::cast_slice(chunk));
            #[cfg(target_endian = "big")]
            values.extend(
                chunk
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|&sample| f32::from_le_bytes(sample)),
            );
            values[start..].iter().all(|v| (0.0..=1.0).contains(v))
        },
    )?;
    Ok(values)
}

pub(crate) fn mask_in(db: &Connection, id: Uuid) -> Result<ResolvedMask> {
    let record: String = db
        .query_row(
            "SELECT record FROM resolved_masks WHERE id = ?1",
            [id.to_string()],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| Error::new(ErrorCode::NotFound, format!("mask {id} was not found")))?;
    Ok(serde_json::from_str(&record)?)
}

pub(crate) fn recipe_in(db: &Connection, recipe: SelectionVersion) -> Result<SelectionRecipe> {
    let record: String = db
        .query_row(
            "SELECT record FROM selection_recipes WHERE id = ?1 AND version = ?2",
            params![recipe.id.to_string(), recipe.version],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| {
            Error::new(
                ErrorCode::NotFound,
                format!(
                    "selection {} version {} was not found",
                    recipe.id, recipe.version
                ),
            )
        })?;
    Ok(serde_json::from_str(&record)?)
}

pub(crate) fn check_photo(mask: &ResolvedMask, photo: &Photo) -> Result<()> {
    if mask.photo_id != photo.id
        || mask.source_blake3 != photo.asset_hash
        || (mask.width, mask.height) != (photo.source.width, photo.source.height)
        || mask.coordinate_system != CoordinateSystem::SourceOriented
    {
        return Err(argument(format!(
            "mask {} belongs to a different source photo",
            mask.id
        )));
    }
    Ok(())
}

pub(crate) fn load(project: &Project, mask: &ResolvedMask) -> Result<Vec<f32>> {
    load_bytes(project, &mask.asset_blake3, mask.width, mask.height)
}

pub(crate) struct MaskSnapshot {
    asset: String,
    width: u32,
    height: u32,
    values: Vec<f32>,
}

impl MaskSnapshot {
    pub(crate) fn bytes(&self) -> u64 {
        self.values.capacity() as u64 * 4
    }
}

fn with_samples<T>(
    project: &Project,
    mask: &ResolvedMask,
    work: impl FnOnce(&[f32]) -> T,
) -> Result<T> {
    if project.render_execution.get().is_none() {
        return Ok(work(&load(project, mask)?));
    }
    {
        let saved = project.render_mask.borrow();
        if let Some(snapshot) = saved.as_ref()
            && snapshot.asset == mask.asset_blake3
            && (snapshot.width, snapshot.height) == (mask.width, mask.height)
        {
            return Ok(work(&snapshot.values));
        }
    }
    // Hold at most one mask and drop it before a miss allocates another.
    project.render_mask.take();
    let values = crate::render_profile::measure("decode_mask", || load(project, mask))?;
    let result = work(&values);
    if values.capacity() as u64 * 4 <= 128 * 1024 * 1024 {
        project.render_mask.replace(Some(MaskSnapshot {
            asset: mask.asset_blake3.clone(),
            width: mask.width,
            height: mask.height,
            values,
        }));
    }
    Ok(result)
}

pub(crate) fn verify_asset(project: &Project, mask: &ResolvedMask) -> Result<()> {
    // A warm review needs the asset's integrity without retaining another full-size mask.
    let mut buffer = [0; 64 * 1024];
    read_mask(
        project,
        &mask.asset_blake3,
        mask.width,
        mask.height,
        &mut buffer,
        |chunk| {
            chunk
                .as_chunks::<4>()
                .0
                .iter()
                .all(|sample| (0.0..=1.0).contains(&f32::from_le_bytes(*sample)))
        },
    )
}

fn changed(mask: &ResolvedMask, prefix: &[Stage]) -> Vec<MaskStage> {
    mask.color_dependencies
        .iter()
        .filter(|dep| {
            !prefix
                .iter()
                .any(|stage| stage.key == dep.stage_key && stage.transform_id == dep.transform_id)
        })
        .cloned()
        .collect()
}

pub(crate) fn validate_local_refs(
    db: &Connection,
    photo: &Photo,
    revision: &Revision,
) -> Result<()> {
    for op in &revision.graph.operations {
        let masks = match &op.adjustment {
            Adjustment::Localized { masks, .. } => Some(masks),
            Adjustment::Retouch {
                parameters, masks, ..
            } => {
                crate::retouch::validate_refs(db, photo, parameters)?;
                masks.as_ref()
            }
            Adjustment::ExternalPatch { parameters, .. } => {
                parameters.validate_refs(db, photo)?;
                None
            }
            _ => None,
        };
        if let Some(masks) = masks {
            for id in masks.ids() {
                check_photo(&mask_in(db, id)?, photo)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn check_local(
    db: &Connection,
    photo: &Photo,
    local: &LocalMask,
    prefix: &[Stage],
) -> Result<()> {
    for id in local.ids() {
        let record = mask_in(db, id)?;
        check_photo(&record, photo)?;
        if !local.accept_review && record.status == MaskStatus::NeedsReview {
            return Err(Error::new(
                ErrorCode::MaskNeedsReview,
                format!("mask {id} needs review before use"),
            ));
        }
        if !local.use_frozen && !changed(&record, prefix).is_empty() {
            return Err(Error::new(
                ErrorCode::StaleMask,
                format!(
                    "mask {id} depends on a stage absent from the adjustment input; resolve it again or explicitly use its frozen coverage"
                ),
            ));
        }
    }
    Ok(())
}

pub(crate) fn sample(values: &[f32], width: u32, height: u32, p: Point) -> f32 {
    if !(0.0..f64::from(width)).contains(&p.x) || !(0.0..f64::from(height)).contains(&p.y) {
        return 0.0;
    }
    let x = (p.x - 0.5).clamp(0.0, f64::from(width - 1));
    let y = (p.y - 0.5).clamp(0.0, f64::from(height - 1));
    let (x0, y0) = (x as usize, y as usize);
    let (x1, y1) = (
        (x0 + 1).min(width as usize - 1),
        (y0 + 1).min(height as usize - 1),
    );
    let at = |x, y| values[y * width as usize + x];
    let blend = |a: f32, b: f32, t: f64| a + (b - a) * t as f32;
    blend(
        blend(at(x0, y0), at(x1, y0), x.fract()),
        blend(at(x0, y1), at(x1, y1), x.fract()),
        y.fract(),
    )
}

pub(crate) fn sample_local(
    project: &Project,
    raster: &Raster,
    geometry: Geometry,
    local: &LocalMask,
) -> Result<Vec<f32>> {
    sample_local_at(project, raster, geometry, local, (0, 0))
}

pub(crate) fn sample_local_at(
    project: &Project,
    raster: &Raster,
    geometry: Geometry,
    local: &LocalMask,
    (x, y): (u32, u32),
) -> Result<Vec<f32>> {
    sample_local_region(
        project,
        geometry,
        local,
        PixelRegion {
            x,
            y,
            width: raster.width,
            height: raster.height,
        },
    )
}

pub(crate) fn sample_local_region(
    project: &Project,
    geometry: Geometry,
    local: &LocalMask,
    area: PixelRegion,
) -> Result<Vec<f32>> {
    let target = mask_in(&project.db, local.target)?;
    let count = area.width as usize * area.height as usize;
    project.check_render_bytes(
        36 * count as u64 + 4 * u64::from(target.width) * u64::from(target.height),
    )?;
    let transform = geometry.pixels_to_source()?;
    let at = |data: &[f32], mask: &ResolvedMask, i: usize| {
        let p = Point {
            x: (i % area.width as usize + area.x as usize) as f64 + 0.5,
            y: (i / area.width as usize + area.y as usize) as f64 + 0.5,
        };
        transform
            .map(p)
            .and_then(|p| geometry.lens.map_or(Ok(p), |lens| lens.distort(p)))
            .map_or(0.0, |p| sample(data, mask.width, mask.height, p))
    };

    let mut out: Vec<_> = with_samples(project, &target, |data| {
        (0..count)
            .into_par_iter()
            .map(|i| at(data, &target, i))
            .collect()
    })?;
    if local.exclusions.is_empty() && local.protections.is_empty() {
        return Ok(out);
    }
    let mut blocked = vec![0.0_f32; out.len()];
    let accumulate = |blocked: &mut [f32], id, map: &(dyn Fn(f32) -> f32 + Sync)| -> Result<()> {
        project.check_render_cancellation()?;
        let mask = mask_in(&project.db, id)?;
        project.check_render_bytes(
            36 * count as u64 + 4 * u64::from(mask.width) * u64::from(mask.height),
        )?;
        with_samples(project, &mask, |data| {
            blocked
                .par_iter_mut()
                .enumerate()
                .for_each(|(i, v)| *v = v.max(map(at(data, &mask, i))));
        })
    };
    for &id in &local.exclusions {
        accumulate(&mut blocked, id, &|v| v)?;
    }
    if !local.exclusions.is_empty() {
        out.par_iter_mut()
            .zip(blocked.par_iter_mut())
            .for_each(|(v, b)| {
                *v = (*v - *b).max(0.0);
                *b = 0.0;
            });
    }
    for rule in &local.protections {
        accumulate(&mut blocked, rule.mask, &|c| match rule.mode {
            ProtectionMode::Hard => f32::from(c >= 0.5),
            ProtectionMode::Soft => c * rule.strength,
        })?;
    }
    if !local.protections.is_empty() {
        out.par_iter_mut()
            .zip(blocked)
            .for_each(|(v, b)| *v *= 1.0 - b);
    }
    Ok(out)
}

pub(crate) fn statistics(values: &[f32], width: u32) -> (Option<PixelRegion>, u64, f64) {
    let (left, top, right, bottom, nonzero, sum) =
        values.chunks_exact(width as usize).enumerate().fold(
            (usize::MAX, usize::MAX, 0, 0, 0_u64, 0.0_f64),
            |mut a, (y, row)| {
                for (x, &v) in row.iter().enumerate() {
                    if v > 0.0 {
                        a.0 = a.0.min(x);
                        a.1 = a.1.min(y);
                        a.2 = a.2.max(x + 1);
                        a.3 = a.3.max(y + 1);
                        a.4 += 1;
                        a.5 += f64::from(v);
                    }
                }
                a
            },
        );
    let bounds = (nonzero > 0).then(|| PixelRegion {
        x: left as u32,
        y: top as u32,
        width: (right - left) as u32,
        height: (bottom - top) as u32,
    });
    (bounds, nonzero, sum / values.len() as f64)
}

// Fractional coverage is an inspection hint, independent of model confidence.
pub(crate) fn boundary_signal(values: &[f32], i: usize, width: usize) -> (bool, bool) {
    let weight = values[i];
    let selected = weight >= 0.5;
    let edge = (i % width + 1 < width && (values[i + 1] >= 0.5) != selected)
        || values
            .get(i + width)
            .is_some_and(|&v| (v >= 0.5) != selected);
    ((0.1..=0.9).contains(&weight), edge)
}

fn stage_anchor(revision: Uuid, index: usize, stage: &Stage) -> MaskStage {
    MaskStage {
        revision_id: revision,
        stage: index,
        stage_key: stage.key.clone(),
        transform_id: stage.transform_id.clone(),
    }
}

pub(crate) fn mask_mapping(mask: &ResolvedMask, area: PixelRegion) -> Mapping {
    Mapping {
        coordinate_system: CoordinateSystem::SourceOriented,
        photo_id: mask.photo_id,
        revision_id: mask.anchor.revision_id,
        artifact: Rect::image(area.width, area.height),
        source: area.into(),
        lens: None,
        transform_id: mask.anchor.transform_id.clone(),
        bypass_operation: None,
        artifact_unit_to_source: None,
    }
}

fn lock_coverage(locks: &mut Option<Vec<bool>>, coverage: Vec<f32>) {
    locks
        .get_or_insert_with(|| vec![false; coverage.len()])
        .par_iter_mut()
        .zip(coverage)
        .for_each(|(locked, value)| *locked |= value > 0.0);
}

// Follow only the mask being edited. A preservation mask is a constraint on
// one refinement, so its own history does not become part of the edited mask.
fn manual_locks(
    project: &Project,
    id: Uuid,
    photo: &Photo,
    grid: &Grid,
) -> Result<Option<Vec<bool>>> {
    let mut pending = vec![(id, false)];
    let mut visited = HashSet::new();
    let mut locks = None;
    while let Some((id, combined)) = pending.pop() {
        if !visited.insert((id, combined)) {
            continue;
        }
        let mask = mask_in(&project.db, id)?;
        check_photo(&mask, photo)?;
        let recipe = recipe_in(&project.db, mask.recipe)?;
        match recipe.definition {
            SelectionDefinition::Patch { input, roi, .. } => {
                let roi = grid.checked_roi(roi)?;
                let locked = locks.get_or_insert_with(|| vec![false; grid.len()]);
                for row in locked
                    .chunks_exact_mut(grid.width)
                    .skip(roi.y as usize)
                    .take(roi.height as usize)
                {
                    row[roi.x as usize..(roi.x + roi.width) as usize].fill(true);
                }
                if let Some(input) = input {
                    pending.push((input, combined));
                }
            }
            SelectionDefinition::Brush {
                base: Some(base),
                points,
                settings,
                ..
            } => {
                if settings.opacity > 0.0 {
                    let stroke = brush_stroke(grid, &points, settings)?;
                    lock_coverage(&mut locks, stroke);
                }
                pending.push((base, combined));
            }
            SelectionDefinition::Refine { input, .. } => pending.push((input, combined)),
            SelectionDefinition::Combine {
                inputs, preserve, ..
            } => {
                for id in preserve {
                    let correction = mask_in(&project.db, id)?;
                    check_photo(&correction, photo)?;
                    lock_coverage(&mut locks, load(project, &correction)?);
                }
                pending.extend(inputs.into_iter().map(|id| (id, true)));
            }
            SelectionDefinition::SubjectRegion { .. } if !mask.dependencies.is_empty() => {
                if !combined {
                    return Ok(Some(vec![true; grid.len()]));
                }
                // A verified input contributes its footprint to a composite.
                // Its empty pixels must leave other inputs free to be refined.
                lock_coverage(&mut locks, load(project, &mask)?);
            }
            _ => {}
        }
    }
    Ok(locks)
}

pub(crate) fn named_mask_in(
    db: &Connection,
    photo: Uuid,
    name: &str,
) -> Result<Option<ResolvedMask>> {
    let mut statement = db.prepare(
        "SELECT m.record FROM resolved_masks m
         WHERE m.photo_id=?1 AND json_extract(m.record,'$.name')=?2
         AND NOT EXISTS (
             SELECT 1 FROM selection_recipes r WHERE r.id=m.recipe_id AND r.version>m.recipe_version
         ) LIMIT 2",
    )?;
    let mut rows = statement.query(params![photo.to_string(), name])?;
    let first = rows
        .next()?
        .map(|row| row.get::<_, String>(0))
        .transpose()?;
    if rows.next()?.is_some() {
        return Err(argument(format!(
            "selection name {name:?} is ambiguous; use an explicit mask UUID"
        )));
    }
    first
        .map(|value| serde_json::from_str(&value).map_err(Error::from))
        .transpose()
}

pub(crate) fn store_selection(
    db: &Connection,
    selection: &MaskInspection,
    amend: Option<SelectionVersion>,
) -> Result<()> {
    let MaskInspection { recipe, mask, .. } = selection;
    let id = recipe.id.to_string();
    let photo = recipe.photo_id.to_string();
    if let Some(previous) = amend {
        let parent = recipe_in(db, previous)?;
        if parent.photo_id != recipe.photo_id {
            return Err(argument("selection belongs to a different photo"));
        }
        let latest: u32 = db.query_row(
            "SELECT MAX(version) FROM selection_recipes WHERE id=?1",
            [&id],
            |row| row.get(0),
        )?;
        if latest != previous.version {
            return Err(Error::new(
                ErrorCode::RevisionConflict,
                "selection recipe already has a newer version",
            ));
        }
    }
    if let Some(name) = mask.name.as_deref()
        && let Some(existing) = named_mask_in(db, recipe.photo_id, name)?
        && existing.recipe.id != recipe.id
    {
        return Err(Error::new(
            ErrorCode::AlreadyExists,
            format!(
                "selection name {name:?} is already assigned to mask {}; use that mask or choose a different name",
                existing.id
            ),
        ));
    }
    db.execute(
        "INSERT INTO selection_recipes(id,version,photo_id,record) VALUES (?1,?2,?3,?4)",
        params![id, recipe.version, photo, serde_json::to_string(recipe)?],
    )?;
    db.execute(
        "INSERT INTO resolved_masks(id,photo_id,recipe_id,recipe_version,record) VALUES (?1,?2,?3,?4,?5)",
        params![mask.id.to_string(), photo, id, recipe.version, serde_json::to_string(mask)?],
    )?;
    Ok(())
}

impl Project {
    pub fn resolve_mask(
        &mut self,
        photo_id: &str,
        command: ResolveSelection,
        request: Option<&str>,
    ) -> Result<MaskInspection> {
        self.resolve_mask_with_dependency(photo_id, command, request, false)
    }

    pub(crate) fn resolve_mask_with_dependency(
        &mut self,
        photo_id: &str,
        command: ResolveSelection,
        request: Option<&str>,
        allow_dependency: bool,
    ) -> Result<MaskInspection> {
        let key = signature("masks resolve", &(photo_id, &command))?;
        if let Some(existing) = receipt(&self.db, request, &key)? {
            return Ok(existing);
        }
        let photo = self.photo(photo_id)?;
        check_expected(&photo, command.expect_revision)?;
        let revision = match command.revision {
            Selection::Revision(id) if allow_dependency => {
                crate::project::revision_in(&self.db, photo.id, id)?
            }
            _ => self.revision(photo_id, &command.revision)?,
        };
        let amend = command.amend;
        let result = self.prepare_selection(&photo, &revision, command)?;
        self.mutation(request, &key, |tx| {
            let latest = photo_in(tx, photo_id)?;
            check_expected(&latest, Some(photo.current_revision))?;
            store_selection(tx, &result, amend)?;
            Ok(result)
        })
    }

    pub(crate) fn prepare_selection(
        &self,
        photo: &Photo,
        revision: &Revision,
        command: ResolveSelection,
    ) -> Result<MaskInspection> {
        self.prepare_selection_asset(photo, revision, command, false)
            .map(|(selection, _)| selection)
    }

    pub(crate) fn prepare_selection_asset(
        &self,
        photo: &Photo,
        revision: &Revision,
        command: ResolveSelection,
        fingerprint: bool,
    ) -> Result<(MaskInspection, Option<blake3::Hash>)> {
        let name = match (command.name, command.amend) {
            (Some(name), _) => {
                if name.trim().is_empty()
                    || name.trim() != name
                    || name.len() > 80
                    || name.chars().any(char::is_control)
                {
                    return Err(argument(
                        "selection name must be 1 to 80 bytes, without surrounding whitespace or control characters",
                    ));
                }
                Some(name)
            }
            (None, Some(previous)) => {
                let record: String = self.db.query_row(
                    "SELECT record FROM resolved_masks WHERE recipe_id=?1 AND recipe_version=?2",
                    params![previous.id.to_string(), previous.version],
                    |row| row.get(0),
                ).optional()?.ok_or_else(|| Error::new(ErrorCode::NotFound, format!(
                    "selection {} version {} was not found", previous.id, previous.version
                )))?;
                serde_json::from_str::<ResolvedMask>(&record)?.name
            }
            (None, None) => None,
        };
        let stages = stages(photo, &revision.graph)?;
        let read_pixels = needs_raster(&command.definition);
        let index = command.stage.unwrap_or(0);
        let stage = stages
            .get(index)
            .ok_or_else(|| argument("selection stage index is out of range"))?;
        let changed_grid = stage.transform_id != stages[0].transform_id;
        if changed_grid && !crate::retouch::native(stage.geometry) {
            return Err(argument(
                "mask selection inputs use the full source-oriented grid; choose a stage before cropping or warping",
            ));
        }
        if changed_grid
            && matches!(
                command.definition,
                SelectionDefinition::SubjectRegion { .. } | SelectionDefinition::SceneRegion { .. }
            )
        {
            return Err(argument(
                "model regions use the analysis input grid; draw a mask on the current nonlinear stage instead",
            ));
        }
        let anchor = stage_anchor(revision.id, index, stage);
        let (width, height) = (photo.source.width, photo.source.height);
        count(width, height)?;
        let grid = Grid::new(width, height);
        let is_boundary = matches!(
            command.definition,
            SelectionDefinition::Refine {
                refinement: Refinement::Boundary { .. },
                ..
            }
        );
        resource::check_pixels(
            width,
            height,
            if is_boundary {
                32
            } else if read_pixels {
                56
            } else {
                24
            },
        )?;
        let locks = if let SelectionDefinition::Refine {
            input,
            replace_manual: false,
            ..
        } = command.definition
        {
            manual_locks(self, input, photo, &grid)?
        } else {
            None
        };
        let raster = if let SelectionDefinition::Refine {
            refinement:
                Refinement::Boundary {
                    profile,
                    radius,
                    roi: Some(roi),
                    ..
                },
            ..
        } = command.definition
        {
            let guide = super::boundary::guide_area(&grid, profile, radius, roi)?;
            Some(self.render_prefix_region(photo, revision.clone(), index, guide)?)
        } else if read_pixels {
            Some(
                self.render_prefix_scaled(photo, revision.clone(), index, None)?
                    .0,
            )
        } else {
            self.open_verified_source(photo)?;
            None
        };
        let mut model_analysis = Vec::new();
        let mut dependencies = Vec::new();
        let mut color_dependencies = Vec::new();
        let mut semantic_dependencies = Vec::new();
        let mut review = false;
        if read_pixels {
            color_dependencies.push(anchor.clone());
        }
        let semantic = match command.definition {
            SelectionDefinition::SubjectRegion {
                subject,
                region,
                accept_proposal,
            } => Some(crate::vision::resolve_region(
                self,
                photo,
                subject,
                region,
                accept_proposal,
            )?),
            SelectionDefinition::SceneRegion {
                analysis,
                region,
                accept_proposal,
            } => Some(crate::vision::resolve_scene(
                self,
                photo,
                analysis,
                region,
                accept_proposal,
            )?),
            _ => None,
        };
        let values = if let Some(resolved) = semantic {
            model_analysis.push(resolved.analysis);
            review = resolved.review;
            if let Some(manual) = resolved.verified {
                dependencies.push(manual.id);
                color_dependencies.extend(manual.color_dependencies);
                semantic_dependencies.extend(manual.semantic_dependencies);
                for id in manual.model_analysis {
                    if !model_analysis.contains(&id) {
                        model_analysis.push(id);
                    }
                }
            } else {
                semantic_dependencies.push(resolved.input);
            }
            resolved.values
        } else {
            let load_input = |id| {
                let record = mask_in(&self.db, id)?;
                check_photo(&record, photo)?;
                if record.anchor.transform_id != stage.transform_id
                    && (changed_grid || record.anchor.transform_id != stages[0].transform_id)
                {
                    return Err(Error::new(
                        ErrorCode::StaleMask,
                        format!(
                            "mask {id} belongs to a different nonlinear stage; resolve a mask on the chosen stage"
                        ),
                    ));
                }
                if !dependencies.contains(&id) {
                    dependencies.push(id);
                }
                for dep in &record.color_dependencies {
                    if !color_dependencies.contains(dep) {
                        color_dependencies.push(dep.clone());
                    }
                }
                for dep in &record.semantic_dependencies {
                    if !semantic_dependencies.contains(dep) {
                        semantic_dependencies.push(dep.clone());
                    }
                }
                for id in &record.model_analysis {
                    if !model_analysis.contains(id) {
                        model_analysis.push(*id);
                    }
                }
                if color_dependencies.len() + semantic_dependencies.len() > 128
                    || model_analysis.len() > 128
                {
                    return Err(argument(
                        "mask has too many inherited analysis or stage dependencies",
                    ));
                }
                review |= record.status == MaskStatus::NeedsReview;
                load(self, &record)
            };
            evaluate(
                &command.definition,
                &grid,
                raster.as_ref(),
                locks.as_deref(),
                load_input,
            )?
        };
        let stale_dependencies = color_dependencies
            .iter()
            .chain(&semantic_dependencies)
            .filter(|dep| {
                !stages[..=index]
                    .iter()
                    .any(|s| s.key == dep.stage_key && s.transform_id == dep.transform_id)
            })
            .cloned()
            .collect();
        let (bounds, nonzero_pixels, mean_coverage) = statistics(&values, width);
        let (asset_blake3, compressed) = save(self, &values, width, height, fingerprint)?;
        let (id, version) = match command.amend {
            Some(previous) => (
                previous.id,
                previous
                    .version
                    .checked_add(1)
                    .ok_or_else(|| argument("selection version overflow"))?,
            ),
            None => (Uuid::new_v4(), 1),
        };
        let recipe = SelectionRecipe {
            id,
            version,
            photo_id: photo.id,
            definition: command.definition,
        };
        let mask = ResolvedMask {
            id: Uuid::new_v4(),
            name,
            recipe: SelectionVersion { id, version },
            photo_id: photo.id,
            source_blake3: photo.asset_hash.clone(),
            anchor,
            color_dependencies,
            semantic_dependencies,
            dependencies,
            model_analysis,
            coordinate_system: CoordinateSystem::SourceOriented,
            width,
            height,
            bounds,
            nonzero_pixels,
            mean_coverage,
            asset_blake3,
            status: if nonzero_pixels == 0 {
                MaskStatus::Empty
            } else if review {
                MaskStatus::NeedsReview
            } else {
                MaskStatus::Ready
            },
        };
        Ok((
            MaskInspection {
                mask,
                recipe,
                stale_dependencies,
            },
            compressed,
        ))
    }

    pub fn masks(&self, photo_id: &str) -> Result<Vec<ResolvedMask>> {
        let photo = self.photo(photo_id)?;
        let mut statement = self
            .db
            .prepare("SELECT record FROM resolved_masks WHERE photo_id=?1 ORDER BY rowid")?;
        statement
            .query_map([photo.id.to_string()], |row| row.get::<_, String>(0))?
            .map(|record| Ok(serde_json::from_str(&record?)?))
            .collect()
    }

    pub fn inspect_mask(&self, id: Uuid, selection: &Selection) -> Result<MaskInspection> {
        let mask = mask_in(&self.db, id)?;
        let photo = self.photo(&mask.photo_id.to_string())?;
        check_photo(&mask, &photo)?;
        let revision = self.revision(&photo.id.to_string(), selection)?;
        let recipe = recipe_in(&self.db, mask.recipe)?;
        let stale_dependencies = changed(&mask, &stages(&photo, &revision.graph)?);
        Ok(MaskInspection {
            mask,
            recipe,
            stale_dependencies,
        })
    }

    pub fn mask_boundary(&self, id: Uuid, roi: Option<PixelRegion>) -> Result<MaskBoundary> {
        let mask = mask_in(&self.db, id)?;
        let grid = Grid::new(mask.width, mask.height);
        let area = grid.checked_roi(roi.unwrap_or(PixelRegion {
            x: 0,
            y: 0,
            width: mask.width,
            height: mask.height,
        }))?;
        resource::check_pixels(mask.width, mask.height, 12)?;
        let values = load(self, &mask)?;
        let mut tiles = Vec::new();
        let mut transition_pixels = 0;
        let mut edge_pixels = 0;
        let (mut left, mut top, mut right, mut bottom) = (mask.width, mask.height, 0, 0);
        for y in (area.y..area.y + area.height).step_by(128) {
            for x in (area.x..area.x + area.width).step_by(128) {
                let width = 128.min(area.x + area.width - x);
                let height = 128.min(area.y + area.height - y);
                let mut tile = MaskBoundaryTile {
                    roi: PixelRegion {
                        x,
                        y,
                        width,
                        height,
                    },
                    transition_pixels: 0,
                    edge_pixels: 0,
                };
                for py in y..y + height {
                    for px in x..x + width {
                        let (soft, edge) = boundary_signal(
                            &values,
                            py as usize * grid.width + px as usize,
                            grid.width,
                        );
                        tile.transition_pixels += u64::from(soft);
                        tile.edge_pixels += u64::from(edge);
                        if soft || edge {
                            left = left.min(px);
                            top = top.min(py);
                            right = right.max(px + 1);
                            bottom = bottom.max(py + 1);
                        }
                    }
                }
                if tile.transition_pixels + tile.edge_pixels > 0 {
                    transition_pixels += tile.transition_pixels;
                    edge_pixels += tile.edge_pixels;
                    tiles.push(tile);
                }
            }
        }
        Ok(MaskBoundary {
            mask: id,
            status: mask.status,
            mapping: mask_mapping(&mask, area),
            bounds: (transition_pixels + edge_pixels > 0).then(|| PixelRegion {
                x: left,
                y: top,
                width: right - left,
                height: bottom - top,
            }),
            transition_pixels,
            edge_pixels,
            tiles,
        })
    }

    pub fn export_mask(
        &self,
        id: Uuid,
        path: &Path,
        roi: Option<PixelRegion>,
    ) -> Result<MaskExport> {
        let mask = mask_in(&self.db, id)?;
        let area = roi.unwrap_or(PixelRegion {
            x: 0,
            y: 0,
            width: mask.width,
            height: mask.height,
        });
        if !Rect::from(area).fits(Rect::image(mask.width, mask.height)) {
            return Err(argument("mask export ROI must fit the source grid"));
        }
        let absolute = std::path::absolute(path)?;
        let name = absolute
            .file_name()
            .ok_or_else(|| argument("mask export needs a file name"))?;
        let parent = absolute
            .parent()
            .expect("absolute path parent")
            .canonicalize()?;
        if parent.starts_with(&self.root) {
            return Err(argument("write mask exports outside the project"));
        }
        let path = parent.join(name);
        resource::check_pixels(mask.width, mask.height, 12)?;
        let data = load(self, &mask)?;
        let pixels: Vec<u16> = (area.y..area.y + area.height)
            .flat_map(|y| {
                let start = y as usize * mask.width as usize + area.x as usize;
                data[start..start + area.width as usize]
                    .iter()
                    .map(|v| (v * 65535.0).round() as u16)
            })
            .collect();
        let mut temp = NamedTempFile::new_in(&parent)?;
        {
            let mut writer = BufWriter::new(temp.as_file_mut());
            PngEncoder::new(&mut writer).write_image(
                bytemuck::cast_slice(&pixels),
                area.width,
                area.height,
                image::ExtendedColorType::L16,
            )?;
            writer.flush()?;
        }
        temp.as_file().sync_all()?;
        let blake3 = hash_path(temp.path())?;
        match temp.persist_noclobber(&path) {
            Ok(_) => {}
            Err(e)
                if e.error.kind() == io::ErrorKind::AlreadyExists
                    && hash_path(&path).ok().as_ref() == Some(&blake3) => {}
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {
                return Err(Error::new(
                    ErrorCode::OutputCollision,
                    "mask output already exists",
                ));
            }
            Err(e) => return Err(e.error.into()),
        }
        sync_dir(&parent)?;
        Ok(MaskExport {
            path,
            blake3,
            bit_depth: 16,
            mapping: mask_mapping(&mask, area),
            mask,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ImportMode;
    use serde_json::json;

    #[test]
    fn verified_region_only_locks_its_footprint_after_combining() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.png");
        image::RgbImage::new(16, 8).save(&source).unwrap();
        let root = dir.path().join("test.json");
        Project::create(&root, None).unwrap();
        let mut project = Project::open(&root).unwrap();
        let photo = project
            .import(&[source], ImportMode::Copy, None)
            .unwrap()
            .remove(0);
        let resolve = |project: &mut Project, definition| {
            let request = serde_json::from_value(json!({"definition": definition})).unwrap();
            project
                .resolve_mask(&photo.short_id, request, None)
                .unwrap()
        };

        let bound = resolve(
            &mut project,
            json!({
                "type":"rectangle", "rect":{"x":2.0,"y":2.0,"width":2.0,"height":3.0}
            }),
        );
        let body = resolve(
            &mut project,
            json!({
                "type":"rectangle", "rect":{"x":9.0,"y":2.0,"width":4.0,"height":3.0}
            }),
        );
        // Seed the snapshot produced by resolving an already bound subject region.
        // Its coverage comes from the immutable mask recorded as its dependency.
        let mut verified = resolve(&mut project, json!(bound.recipe.definition));
        verified.recipe.definition = SelectionDefinition::SubjectRegion {
            subject: Uuid::new_v4(),
            region: crate::Region::Lips,
            accept_proposal: false,
        };
        verified.mask.dependencies.push(bound.mask.id);
        project
            .db
            .execute(
                "UPDATE selection_recipes SET record = ?1 WHERE id = ?2 AND version = ?3",
                params![
                    serde_json::to_string(&verified.recipe).unwrap(),
                    verified.recipe.id.to_string(),
                    verified.recipe.version
                ],
            )
            .unwrap();
        project
            .db
            .execute(
                "UPDATE resolved_masks SET record = ?1 WHERE id = ?2",
                params![
                    serde_json::to_string(&verified.mask).unwrap(),
                    verified.mask.id.to_string()
                ],
            )
            .unwrap();

        let feather = |project: &mut Project, input| {
            resolve(
                project,
                json!({
                    "type":"refine","input":input,"refinement":{"type":"feather","radius":1}
                }),
            )
            .mask
        };
        let direct = feather(&mut project, verified.mask.id);
        assert_eq!(direct.asset_blake3, verified.mask.asset_blake3);

        let combined = resolve(
            &mut project,
            json!({
                "type":"combine","operator":"union","inputs":[verified.mask.id,body.mask.id]
            }),
        )
        .mask;
        let refined = feather(&mut project, combined.id);
        let values = load(&project, &refined).unwrap();
        let value = |x: usize, y: usize| values[y * 16 + x];
        assert_eq!(value(2, 2), 1.0);
        let unverified_edge = value(9, 2);
        assert!(unverified_edge > 0.0 && unverified_edge < 1.0);
    }
}
