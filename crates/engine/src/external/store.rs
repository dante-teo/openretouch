use std::{
    fs::{self, File},
    io::{Read, Write},
    path::Path,
};

use image::{ExtendedColorType, ImageDecoder, ImageEncoder};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    Adjustment, Edit, ExportOptions, OutputFormat, Photo, Project, ProtectionMode, Rect, Result,
    Revision,
    color::{self, Raster},
    export::{self, Metadata},
    model::{Stage, stages},
    pipeline,
    project::{self, check_expected, receipt, revision_in, signature},
    resource, selection,
};

use super::*;

pub(super) fn preparation_in(db: &Connection, id: Uuid) -> Result<ExternalPreparation> {
    let value: String = db
        .query_row(
            "SELECT record FROM external_preparations WHERE id=?1",
            [id.to_string()],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| Error::new(ErrorCode::NotFound, "external preparation was not found"))?;
    Ok(serde_json::from_str(&value)?)
}

fn save(db: &Connection, preparation: &ExternalPreparation) -> Result<()> {
    db.execute(
        "UPDATE external_preparations SET record=?2 WHERE id=?1",
        params![
            preparation.id.to_string(),
            serde_json::to_string(preparation)?
        ],
    )?;
    Ok(())
}

pub(crate) fn validate_assets(project: &Project, db: &Connection) -> Result<()> {
    let mut query = db.prepare("SELECT record FROM external_preparations")?;
    for record in query.query_map([], |row| row.get::<_, String>(0))? {
        let prepared: ExternalPreparation = serde_json::from_str(&record?)?;
        let manifest = &prepared.manifest;
        let manifest_file = project
            .root
            .join(relative(prepared.id))
            .join("manifest.json");
        let saved: ExternalManifest = serde_json::from_reader(std::io::BufReader::new(File::open(
            manifest_file,
        )?))
        .map_err(|_| {
            Error::new(
                ErrorCode::SourceModified,
                "external input manifest is invalid",
            )
        })?;
        if serde_json::to_vec(&saved)? != serde_json::to_vec(manifest)? {
            return Err(Error::new(
                ErrorCode::SourceModified,
                "external input manifest differs from the project record",
            ));
        }
        let revision = revision_in(db, manifest.photo_id, manifest.source_revision)?;
        if manifest.stage > revision.graph.operations.len() {
            return Err(Error::new(
                ErrorCode::InvalidProject,
                "external preparation stage is absent from its pinned revision",
            ));
        }
        for asset in prepared.assets() {
            verify(project, prepared.id, asset)?;
        }
    }
    Ok(())
}

fn relative(id: Uuid) -> PathBuf {
    Path::new("external").join(id.to_string())
}

fn directory(project: &Project, id: Uuid) -> PathBuf {
    project.root.join(relative(id))
}

fn publish(file: tempfile::NamedTempFile, project: &Project, id: Uuid, name: &str) -> Result<()> {
    let dir = directory(project, id);
    file.as_file().sync_all()?;
    file.persist_noclobber(dir.join(name))
        .map_err(|error| error.error)?;
    project::sync_dir(&dir)
}

fn observation(id: Uuid, name: &str, size: (u32, u32), file: &mut File) -> Result<ExternalAsset> {
    Ok(ExternalAsset {
        path: relative(id).join(name),
        blake3: project::hash_file(file)?,
        width: size.0,
        height: size.1,
        bytes: file.metadata()?.len(),
    })
}

fn write_asset(
    project: &Project,
    id: Uuid,
    name: &str,
    size: (u32, u32),
    data: &[u8],
) -> Result<ExternalAsset> {
    let mut file = tempfile::NamedTempFile::new_in(directory(project, id))?;
    file.write_all(data)?;
    let result = observation(id, name, size, file.as_file_mut())?;
    publish(file, project, id, name)?;
    Ok(result)
}

fn open_asset(project: &Project, id: Uuid, asset: &ExternalAsset) -> Result<File> {
    let relative = relative(id);
    if asset.path.components().count() != 3 || !asset.path.starts_with(&relative) {
        return Err(Error::new(
            ErrorCode::InvalidProject,
            "invalid external asset reference",
        ));
    }
    let path = project
        .root
        .join(&asset.path)
        .canonicalize()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                Error::new(
                    ErrorCode::SourceModified,
                    "required external patch asset is missing",
                )
            } else {
                error.into()
            }
        })?;
    if !path.starts_with(project.root.join(relative)) {
        return Err(Error::new(
            ErrorCode::InvalidProject,
            "external asset points outside its preparation directory",
        ));
    }
    let file = File::open(path)?;
    if file.metadata()?.len() != asset.bytes {
        return Err(Error::new(
            ErrorCode::SourceModified,
            "external patch asset has changed size",
        ));
    }
    Ok(file)
}

pub(super) fn verify(project: &Project, id: Uuid, asset: &ExternalAsset) -> Result<()> {
    let mut file = open_asset(project, id, asset)?;
    if project::hash_file(&mut file)? != asset.blake3 {
        return Err(Error::new(
            ErrorCode::SourceModified,
            "external patch asset checksum differs",
        ));
    }
    Ok(())
}

pub(super) fn mask_samples(project: &Project, id: Uuid, asset: &ExternalAsset) -> Result<Vec<f32>> {
    pipeline::check_size(asset.width, asset.height)?;
    let mut file = open_asset(project, id, asset)?;
    if project::hash_file(&mut file)? != asset.blake3 {
        return Err(Error::new(
            ErrorCode::SourceModified,
            "external mask checksum differs",
        ));
    }
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(0))?;
    let decoder = image::codecs::png::PngDecoder::new(std::io::BufReader::new(file))?;
    if decoder.dimensions() != (asset.width, asset.height)
        || decoder.color_type() != image::ColorType::L16
    {
        return Err(Error::new(
            ErrorCode::InvalidProject,
            "external mask grid or format is invalid",
        ));
    }
    let mut samples = vec![0_u16; asset.width as usize * asset.height as usize];
    decoder.read_image(bytemuck::cast_slice_mut(&mut samples))?;
    Ok(samples
        .into_iter()
        .map(|v| f32::from(v) / 65535.0)
        .collect())
}

fn raster_file(project: &Project, id: Uuid, name: &str, raster: &Raster) -> Result<ExternalAsset> {
    let mut file = tempfile::NamedTempFile::new_in(directory(project, id))?;
    if cfg!(target_endian = "little") {
        file.write_all(bytemuck::cast_slice(&raster.pixels))?;
    } else {
        let mut writer = std::io::BufWriter::new(file.as_file_mut());
        for channel in raster.pixels.iter().flatten() {
            writer.write_all(&channel.to_le_bytes())?;
        }
        writer.flush()?;
    }
    let result = observation(id, name, (raster.width, raster.height), file.as_file_mut())?;
    publish(file, project, id, name)?;
    Ok(result)
}

pub(super) fn pixels(project: &Project, id: Uuid, record: &ExternalAsset) -> Result<Raster> {
    pipeline::check_size(record.width, record.height)?;
    resource::check_pixels(record.width, record.height, 16)?;
    if record.bytes != u64::from(record.width) * u64::from(record.height) * 16 {
        return Err(Error::new(
            ErrorCode::InvalidProject,
            "external raster size does not match its grid",
        ));
    }
    let mut file = open_asset(project, id, record)?;
    let mut pixels: Vec<color::Pixel> =
        vec![[0.0; 4]; record.width as usize * record.height as usize];
    let data: &mut [u8] = bytemuck::cast_slice_mut(&mut pixels);
    file.read_exact(data)?;
    if blake3::hash(data).to_string() != record.blake3 {
        return Err(Error::new(
            ErrorCode::SourceModified,
            "external patch asset checksum differs",
        ));
    }
    if cfg!(target_endian = "big") {
        for v in pixels.iter_mut().flatten() {
            *v = f32::from_bits(v.to_bits().swap_bytes());
        }
    }
    Ok(Raster {
        width: record.width,
        height: record.height,
        pixels,
    })
}

fn encode(
    project: &Project,
    id: Uuid,
    name: &str,
    raster: &Raster,
    format: OutputFormat,
    options: &ExportOptions,
    metadata: &Metadata,
) -> Result<ExternalAsset> {
    let mut file = tempfile::NamedTempFile::new_in(directory(project, id))?;
    export::encode(
        raster,
        format,
        95,
        options,
        metadata,
        &options.profile.icc()?,
        file.as_file_mut(),
    )?;
    let result = observation(id, name, (raster.width, raster.height), file.as_file_mut())?;
    publish(file, project, id, name)?;
    Ok(result)
}

pub(super) fn png(
    project: &Project,
    id: Uuid,
    name: &str,
    raster: &Raster,
) -> Result<ExternalAsset> {
    let output = ExportOptions {
        bits: Some(8),
        ..Default::default()
    };
    encode(
        project,
        id,
        name,
        raster,
        OutputFormat::Png,
        &output,
        &Metadata::default(),
    )
}

fn crop_for(
    request: &ExternalRequest,
    width: u32,
    height: u32,
    weights: &[f32],
) -> Result<PixelRegion> {
    let full = PixelRegion {
        x: 0,
        y: 0,
        width,
        height,
    };
    let bounds = if let Some(crop) = request.crop {
        if !Rect::from(crop).fits(Rect::from(full)) {
            return Err(invalid(
                "crop must have positive dimensions and fit the selected stage",
            ));
        }
        crop
    } else if request.masks.is_some() {
        selection::statistics(weights, width).0.ok_or_else(|| {
            invalid("the effective target is empty after exclusions and protection")
        })?
    } else {
        full
    };
    let x = bounds.x.saturating_sub(request.padding);
    let y = bounds.y.saturating_sub(request.padding);
    Ok(PixelRegion {
        x,
        y,
        width: (bounds.x + bounds.width)
            .saturating_add(request.padding)
            .min(width)
            - x,
        height: (bounds.y + bounds.height)
            .saturating_add(request.padding)
            .min(height)
            - y,
    })
}

fn grayscale(
    project: &Project,
    id: Uuid,
    name: &str,
    values: &[f32],
    width: u32,
    area: PixelRegion,
) -> Result<ExternalAsset> {
    let samples: Vec<u16> = super::patch::portion(values, width, area)
        .into_iter()
        .map(|value| (value.clamp(0.0, 1.0) * 65535.0).round() as u16)
        .collect();
    let mut data = Vec::new();
    image::codecs::png::PngEncoder::new(&mut data).write_image(
        bytemuck::cast_slice(&samples),
        area.width,
        area.height,
        ExtendedColorType::L16,
    )?;
    write_asset(project, id, name, (area.width, area.height), &data)
}

fn prepare_assets(
    project: &Project,
    id: Uuid,
    request: &ExternalRequest,
    photo: &Photo,
    revision: Revision,
    stage: &Stage,
    stage_index: usize,
) -> Result<ExternalPreparation> {
    let (full, mut mapping) = project.render_prefix_scaled(photo, revision, stage_index, None)?;
    let weights = super::patch::mask_weights(project, &full, stage, request.masks.as_ref())?;
    let crop = crop_for(request, full.width, full.height, &weights)?;
    let native = pipeline::region(&full, crop);
    let pinned_input = raster_file(project, id, "pinned.rgba32f", &native)?;
    let (format, extension) = match request.format {
        ExternalFormat::Png => (OutputFormat::Png, "png"),
        ExternalFormat::Tiff => (OutputFormat::Tiff, "tiff"),
    };
    let metadata = if request.output.metadata == crate::MetadataPolicy::Strip {
        Metadata::default()
    } else {
        Metadata::from_file(
            &mut project.open_verified_source(photo)?,
            &request.output.metadata,
        )?
    };
    let image = encode(
        project,
        id,
        &format!("input.{extension}"),
        &native,
        format,
        &request.output,
        &metadata,
    )?;
    let effective_mask = grayscale(
        project,
        id,
        "effective-mask.png",
        &weights,
        full.width,
        crop,
    )?;
    let mut masks = Vec::new();
    if let Some(mask) = &request.masks {
        let roles = std::iter::once((mask.target, ExternalMaskRole::Target))
            .chain(
                mask.exclusions
                    .iter()
                    .map(|id| (*id, ExternalMaskRole::Exclusion)),
            )
            .chain(mask.protections.iter().map(|rule| {
                (
                    rule.mask,
                    match rule.mode {
                        ProtectionMode::Hard => ExternalMaskRole::HardProtection,
                        ProtectionMode::Soft => ExternalMaskRole::SoftProtection,
                    },
                )
            }));
        for (index, (mask_id, role)) in roles.enumerate() {
            let coverage = super::patch::single_mask(project, &full, stage, mask_id)?;
            let asset = grayscale(
                project,
                id,
                &format!("mask-{index}.png"),
                &coverage,
                full.width,
                crop,
            )?;
            masks.push(ExternalMaskAsset {
                mask_id,
                role,
                asset,
            });
        }
    }
    pipeline::crop_mapping(&mut mapping, stage.geometry, crop)?;
    let stage_size = (full.width, full.height);
    drop(full);
    drop(weights);
    drop(native);
    let mut references = Vec::new();
    for (index, path) in request.references.iter().enumerate() {
        let mut file = File::open(path)?;
        let raster = color::decode(&mut file)?.1;
        let metadata = if request.output.metadata == crate::MetadataPolicy::Strip {
            Metadata::default()
        } else {
            Metadata::from_file(&mut file, &request.output.metadata)?
        };
        references.push(encode(
            project,
            id,
            &format!("reference-{index}.{extension}"),
            &raster,
            format,
            &request.output,
            &metadata,
        )?);
    }
    let manifest = ExternalManifest {
        version: 1,
        photo_id: photo.id,
        source_blake3: photo.asset_hash.clone(),
        source_revision: mapping.revision_id,
        stage: stage_index,
        stage_key: stage.key.clone(),
        stage_size,
        integer_grid_origin: super::patch::integer_grid_origin(stage),
        deformation_key: stage.deformation_key.clone(),
        crop,
        padding: request.padding,
        mapping,
        image,
        effective_mask,
        masks,
        references,
        format: request.format,
        profile: request.output.profile.info()?,
        bit_depth: request.output.bits(format)?,
        manifest_path: relative(id).join("manifest.json"),
    };
    let mut file = tempfile::NamedTempFile::new_in(directory(project, id))?;
    serde_json::to_writer_pretty(file.as_file_mut(), &manifest)?;
    publish(file, project, id, "manifest.json")?;
    Ok(ExternalPreparation {
        id,
        manifest,
        pinned_input,
        masks: request.masks.clone(),
        candidates: vec![],
    })
}

impl Project {
    pub fn prepare_external(
        &mut self,
        request: ExternalRequest,
        request_id: Option<&str>,
    ) -> Result<ExternalPreparation> {
        let key = signature("external-prepare", &request)?;
        if let Some(saved) = receipt(&self.db, request_id, &key)? {
            return Ok(saved);
        }
        if request.references.len() > 32 {
            return Err(invalid(
                "one preparation supports up to 32 reference images",
            ));
        }
        let photo = self.photo(&request.photo)?;
        let revision = self.revision(&request.photo, &request.revision)?;
        let prefix = stages(&photo, &revision.graph)?;
        let index = request.stage.unwrap_or(prefix.len() - 1);
        let stage = prefix
            .get(index)
            .ok_or_else(|| invalid("processing stage is out of range"))?;
        if let Some(mask) = &request.masks {
            mask.validate()?;
            selection::check_local(&self.db, &photo, mask, &prefix[..=index])?;
        }
        let id = Uuid::new_v4();
        let dir = directory(self, id);
        fs::create_dir_all(&dir)?;
        let result = (|| {
            let prepared = prepare_assets(self, id, &request, &photo, revision, stage, index)?;
            project::sync_dir(dir.parent().unwrap())?;
            project::sync_dir(&self.root)?;
            self.mutation(request_id, &key, |tx| {
                tx.execute(
                    "INSERT INTO external_preparations(id, photo_id, record) VALUES (?1, ?2, ?3)",
                    params![
                        id.to_string(),
                        photo.id.to_string(),
                        serde_json::to_string(&prepared)?
                    ],
                )?;
                Ok(prepared)
            })
        })();
        if result.as_ref().map_or(true, |saved| saved.id != id)
            && matches!(preparation_in(&self.db, id), Err(e) if e.code == ErrorCode::NotFound)
        {
            let _ = fs::remove_dir_all(dir);
        }
        result
    }

    pub fn external_preparation(&self, id: Uuid) -> Result<ExternalPreparation> {
        preparation_in(&self.db, id)
    }

    pub fn external_preparations(&self) -> Result<Vec<ExternalPreparation>> {
        let mut statement = self
            .db
            .prepare("SELECT record FROM external_preparations ORDER BY rowid")?;
        statement
            .query_map([], |row| row.get::<_, String>(0))?
            .map(|record| Ok(serde_json::from_str(&record?)?))
            .collect()
    }

    pub fn import_external(
        &mut self,
        request: ImportExternal,
        request_id: Option<&str>,
    ) -> Result<ExternalCandidate> {
        let key = signature("external-import", &request)?;
        if let Some(saved) = receipt(&self.db, request_id, &key)? {
            return Ok(saved);
        }
        let preparation = preparation_in(&self.db, request.preparation)?;
        let mut file = File::open(&request.path)?;
        let source_blake3 = project::hash_file(&mut file)?;
        let (source, raster) = color::decode(&mut file)?;
        if project::hash_file(&mut file)? != source_blake3 {
            return Err(Error::new(
                ErrorCode::SourceModified,
                "external input changed during import",
            ));
        }
        let image = PixelRegion {
            x: 0,
            y: 0,
            width: raster.width,
            height: raster.height,
        };
        let content = request.content.unwrap_or(image);
        if !Rect::from(content).fits(Rect::from(image)) {
            return Err(invalid(
                "candidate content must have positive dimensions and fit its oriented image",
            ));
        }
        let placement = request.placement.unwrap_or(preparation.manifest.crop);
        if !Rect::from(placement).fits(Rect::from(preparation.manifest.crop)) {
            return Err(invalid(
                "candidate placement must fit the prepared crop; prepare a wider crop for other placements",
            ));
        }
        let id = Uuid::new_v4();
        let asset = raster_file(
            self,
            preparation.id,
            &format!("candidate-{id}.rgba32f"),
            &raster,
        )?;
        let candidate = ExternalCandidate {
            id,
            label: request.label,
            asset,
            source_blake3,
            source,
            content,
            placement,
            decision: CandidateDecision::Pending,
        };
        let result = self.mutation(request_id, &key, |tx| {
            let mut preparation = preparation_in(tx, request.preparation)?;
            preparation.candidates.push(candidate.clone());
            save(tx, &preparation)?;
            Ok(candidate.clone())
        });
        if result.as_ref().map_or(true, |saved| saved.id != id)
            && preparation_in(&self.db, preparation.id)
                .is_ok_and(|prep| prep.candidates.iter().all(|c| c.id != id))
        {
            let _ = fs::remove_file(self.root.join(&candidate.asset.path));
        }
        result
    }

    pub fn decide_external(
        &mut self,
        id: Uuid,
        candidate_id: Uuid,
        decision: CandidateDecision,
        request: Option<&str>,
    ) -> Result<ExternalCandidate> {
        let key = signature("external-decision", &(id, candidate_id, decision))?;
        self.mutation(request, &key, |tx| {
            let mut prepared = preparation_in(tx, id)?;
            let candidate = candidate_mut(&mut prepared, candidate_id)?;
            candidate.decision = decision;
            let saved = candidate.clone();
            save(tx, &prepared)?;
            Ok(saved)
        })
    }

    pub(super) fn add_external_patch(
        &mut self,
        application: PatchApplication,
        request_id: Option<&str>,
    ) -> Result<Revision> {
        let key = signature("external-apply", &application)?;
        if let Some(revision) = receipt(&self.db, request_id, &key)? {
            return Ok(revision);
        }
        let prepared = preparation_in(&self.db, application.preparation)?;
        verify(
            self,
            prepared.id,
            &candidate(&prepared, application.candidate)?.asset,
        )?;
        verify(self, prepared.id, &prepared.pinned_input)?;
        let photo_id = prepared.manifest.photo_id;
        self.mutation(request_id, &key, |tx| {
            let photo = project::photo_in(tx, &photo_id.to_string())?;
            check_expected(&photo, Some(application.expected_revision))?;
            let mut revision = revision_in(tx, photo_id, photo.current_revision)?;
            let mut prepared = preparation_in(tx, application.preparation)?;
            let version = application.version.unwrap_or_else(|| {
                if application.blend.alignment.is_some() || application.blend.compositing.is_some()
                {
                    2
                } else {
                    1
                }
            });
            let parameters = ExternalPatch {
                preparation: prepared.id,
                candidate: application.candidate,
                placement: application.placement,
                blend: application.blend,
                masks: application.masks.or_else(|| prepared.masks.clone()),
            };
            let input = match application.replace {
                Some(id) => revision
                    .graph
                    .operations
                    .iter()
                    .position(|op| {
                        op.id == id && matches!(op.adjustment, Adjustment::ExternalPatch { .. })
                    })
                    .filter(|index| {
                        application
                            .index
                            .is_none_or(|requested| requested == *index)
                    })
                    .ok_or_else(|| {
                        invalid("replacement must identify a matching external patch operation")
                    })?,
                None => application.index.unwrap_or(revision.graph.operations.len()),
            };
            let prefix = stages(&photo, &revision.graph)?;
            let stage = prefix
                .get(input)
                .ok_or_else(|| invalid("patch insertion index is out of range"))?;
            let selected = candidate(&prepared, parameters.candidate)?;
            super::patch::check_placement(&prepared, selected.placement, &parameters, stage)?;
            if stage.key != prepared.manifest.stage_key && !application.allow_stale {
                return Err(Error::new(
                    ErrorCode::RetouchNeedsReview,
                    "patch input changed; inspect the placement and set allow_stale to apply",
                ));
            }
            if let Some(masks) = &parameters.masks {
                selection::check_local(tx, &photo, masks, &prefix[..=input])?;
            }
            for restoration in parameters.restorations() {
                selection::check_local(tx, &photo, &restoration.masks, &prefix[..=input])?;
            }
            let adjustment = Adjustment::ExternalPatch {
                version,
                parameters,
            };
            let edit = match application.replace {
                Some(id) => Edit::Update {
                    id,
                    adjustment: Some(adjustment),
                    strength: Some(application.strength),
                    enabled: None,
                },
                None => Edit::Add {
                    adjustment,
                    strength: application.strength,
                    index: Some(input),
                },
            };
            revision.graph.edit(&photo, revision.id, edit)?;
            selection::validate_local_refs(tx, &photo, &revision)?;
            candidate_mut(&mut prepared, application.candidate)?.decision =
                CandidateDecision::Accepted;
            save(tx, &prepared)?;
            project::commit_revision(tx, revision)
        })
    }
}

pub(super) fn candidate(preparation: &ExternalPreparation, id: Uuid) -> Result<&ExternalCandidate> {
    preparation
        .candidates
        .iter()
        .find(|candidate| candidate.id == id)
        .ok_or_else(|| Error::new(ErrorCode::NotFound, "external candidate was not found"))
}

fn candidate_mut(
    preparation: &mut ExternalPreparation,
    id: Uuid,
) -> Result<&mut ExternalCandidate> {
    preparation
        .candidates
        .iter_mut()
        .find(|candidate| candidate.id == id)
        .ok_or_else(|| Error::new(ErrorCode::NotFound, "external candidate was not found"))
}
