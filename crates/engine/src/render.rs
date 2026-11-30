use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
};

use font8x8::UnicodeFonts;
use image::{
    ExtendedColorType, ImageDecoder, ImageEncoder, ImageFormat, ImageReader,
    codecs::{jpeg::JpegEncoder, png::PngEncoder},
};
use rayon::prelude::*;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use tempfile::NamedTempFile;
use uuid::Uuid;

use crate::{
    color::{self, Pixel, Raster, linear_to_srgb},
    model::{Geometry, Stage, stages},
    project::{
        hash_file, hash_path, now, path_text, receipt, revision_in, save_receipt, signature,
        sync_dir, validate_page,
    },
    *,
};

pub fn doctor() -> Diagnostics {
    Diagnostics {
        platform: format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
        sqlite: rusqlite::version().into(),
        little_cms: lcms2::version().to_string(),
        render_threads: rayon::current_num_threads(),
    }
}

fn error(code: ErrorCode, text: impl Into<String>) -> Error {
    Error::new(code, text)
}

fn check_size(width: u32, height: u32) -> Result<()> {
    if width == 0
        || height == 0
        || width > MAX_DIMENSION
        || height > MAX_DIMENSION
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return Err(error(
            ErrorCode::InvalidArgument,
            format!("image must fit {MAX_DIMENSION} pixels per side and {MAX_PIXELS} total pixels"),
        ));
    }
    Ok(())
}

fn cache_digest(stage: &Stage, bytes: &[u8]) -> blake3::Hash {
    let mut hash = blake3::Hasher::new();
    hash.update(stage.key.as_bytes());
    hash.update(bytes);
    hash.finalize()
}

fn cached(directory: &Path, stage: &Stage) -> Option<Raster> {
    let mut file = File::open(directory.join(&stage.key)).ok()?;
    let Geometry { width, height, .. } = stage.geometry;
    let count = width as usize * height as usize;
    if file.metadata().ok()?.len() != (32 + count * std::mem::size_of::<Pixel>()) as u64 {
        return None;
    }
    let mut digest = [0_u8; 32];
    file.read_exact(&mut digest).ok()?;
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(count).ok()?;
    pixels.resize(count, [0.0; 4]);
    let bytes = bytemuck::cast_slice_mut(&mut pixels);
    file.read_exact(bytes).ok()?;
    if cache_digest(stage, bytes).as_bytes() != &digest {
        return None;
    }
    Some(Raster {
        width,
        height,
        pixels,
    })
}

fn cache_stage(directory: &Path, stage: &Stage, raster: &Raster) {
    // Caches are disposable. An unavailable or interrupted cache write cannot block a correct render.
    let write = || -> io::Result<()> {
        fs::create_dir_all(directory)?;
        let mut staged = NamedTempFile::new_in(directory)?;
        let bytes = bytemuck::cast_slice(&raster.pixels);
        staged.write_all(cache_digest(stage, bytes).as_bytes())?;
        staged.write_all(bytes)?;
        staged.persist(directory.join(&stage.key))?;
        Ok(())
    };
    let _ = write();
}

fn region(raster: &Raster, roi: PixelRegion) -> Raster {
    let mut pixels = Vec::with_capacity(roi.width as usize * roi.height as usize);
    for y in roi.y..roi.y + roi.height {
        let start = y as usize * raster.width as usize + roi.x as usize;
        pixels.extend_from_slice(&raster.pixels[start..start + roi.width as usize]);
    }
    Raster {
        width: roi.width,
        height: roi.height,
        pixels,
    }
}

fn window(raster: Raster, bounds: Rect, rect: Rect, width: u32, height: u32) -> Raster {
    if bounds == rect && raster.width == width && raster.height == height {
        return raster;
    }
    let left = (rect.x - bounds.x) * f64::from(raster.width) / bounds.width;
    let top = (rect.y - bounds.y) * f64::from(raster.height) / bounds.height;
    let step_x = rect.width / f64::from(width) * f64::from(raster.width) / bounds.width;
    let step_y = rect.height / f64::from(height) * f64::from(raster.height) / bounds.height;
    if step_x == 1.0 && step_y == 1.0 && left.fract() == 0.0 && top.fract() == 0.0 {
        return region(
            &raster,
            PixelRegion {
                x: left as u32,
                y: top as u32,
                width,
                height,
            },
        );
    }
    let x_samples: Vec<_> = (0..width)
        .map(|x| sample(left, step_x, x, raster.width))
        .collect();
    let mut pixels = vec![[0.0; 4]; width as usize * height as usize];
    pixels
        .par_chunks_mut(width as usize)
        .enumerate()
        .for_each(|(y, row)| {
            let (y0, y1, dy) = sample(top, step_y, y as u32, raster.height);
            let offset0 = y0 * raster.width as usize;
            let offset1 = y1 * raster.width as usize;
            for (pixel, &(x0, x1, dx)) in row.iter_mut().zip(&x_samples) {
                let p00 = raster.pixels[offset0 + x0];
                let p10 = raster.pixels[offset0 + x1];
                let p01 = raster.pixels[offset1 + x0];
                let p11 = raster.pixels[offset1 + x1];
                for c in 0..4 {
                    let a = p00[c] * (1.0 - dx) + p10[c] * dx;
                    let b = p01[c] * (1.0 - dx) + p11[c] * dx;
                    pixel[c] = a * (1.0 - dy) + b * dy;
                }
            }
        });
    Raster {
        width,
        height,
        pixels,
    }
}

fn sample(offset: f64, step: f64, pixel: u32, size: u32) -> (usize, usize, f32) {
    let value = (offset + (f64::from(pixel) + 0.5) * step - 0.5).clamp(0.0, f64::from(size - 1));
    let index = value as usize;
    (
        index,
        (index + 1).min(size as usize - 1),
        value.fract() as f32,
    )
}

fn resize(raster: Raster, max_edge: u32) -> Raster {
    let edge = raster.width.max(raster.height);
    if edge <= max_edge {
        return raster;
    }
    let shape = Rect::image(raster.width, raster.height);
    let scale = f64::from(max_edge) / f64::from(edge);
    let width = (shape.width * scale).round().max(1.0) as u32;
    let height = (shape.height * scale).round().max(1.0) as u32;
    window(raster, shape, shape, width, height)
}

fn canvas(width: u32, height: u32) -> Result<Raster> {
    check_size(width, height)?;
    Ok(Raster {
        width,
        height,
        pixels: vec![[0.025, 0.025, 0.025, 1.0]; width as usize * height as usize],
    })
}

fn blit(canvas: &mut Raster, raster: &Raster, x: u32, y: u32) {
    for (i, row) in raster
        .pixels
        .chunks_exact(raster.width as usize)
        .enumerate()
    {
        let start = (i + y as usize) * canvas.width as usize + x as usize;
        canvas.pixels[start..start + row.len()].copy_from_slice(row);
    }
}

fn label(canvas: &mut Raster, label: &str, x: u32, y: u32) {
    for (n, ch) in label.chars().enumerate() {
        if let Some(glyph) = font8x8::BASIC_FONTS.get(ch) {
            for (row, bits) in glyph.into_iter().enumerate() {
                for col in 0..8 {
                    if bits & (1 << col) != 0 {
                        let index =
                            (y as usize + row) * canvas.width as usize + x as usize + n * 8 + col;
                        canvas.pixels[index] = [0.94, 0.94, 0.94, 1.0];
                    }
                }
            }
        }
    }
}

fn encode(
    raster: &Raster,
    format: OutputFormat,
    quality: u8,
    icc: &[u8],
    file: &mut File,
) -> Result<()> {
    if raster
        .pixels
        .par_iter()
        .any(|p| p.iter().any(|value| !value.is_finite()))
    {
        return Err(error(
            ErrorCode::InvalidImage,
            "render contains a non-finite sample",
        ));
    }
    let mut writer = BufWriter::new(file);
    match format {
        OutputFormat::Png => {
            let samples: Vec<[u16; 4]> = raster
                .pixels
                .par_iter()
                .map(|&[r, g, b, a]| {
                    let a = a.clamp(0.0, 1.0);
                    let sample = |v| {
                        if a > 0.0 {
                            (linear_to_srgb(v / a) * 65535.0).round() as u16
                        } else {
                            0
                        }
                    };
                    [
                        sample(r),
                        sample(g),
                        sample(b),
                        (a * 65535.0).round() as u16,
                    ]
                })
                .collect();
            let mut encoder = PngEncoder::new(&mut writer);
            encoder
                .set_icc_profile(icc.to_vec())
                .map_err(image::ImageError::Unsupported)?;
            encoder.write_image(
                bytemuck::cast_slice(&samples),
                raster.width,
                raster.height,
                ExtendedColorType::Rgba16,
            )?;
        }
        OutputFormat::Jpeg => {
            // Premultiplied input composites directly over linear black.
            let samples: Vec<[u8; 3]> = raster
                .pixels
                .par_iter()
                .map(|&[r, g, b, _]| [r, g, b].map(|v| (linear_to_srgb(v) * 255.0).round() as u8))
                .collect();
            let mut encoder = JpegEncoder::new_with_quality(&mut writer, quality);
            encoder
                .set_icc_profile(icc.to_vec())
                .map_err(image::ImageError::Unsupported)?;
            encoder.write_image(
                bytemuck::cast_slice(&samples),
                raster.width,
                raster.height,
                ExtendedColorType::Rgb8,
            )?;
        }
    }
    writer.flush()?;
    Ok(())
}

fn job_in(db: &Connection, id: Uuid) -> Result<Job> {
    let record: String = db
        .query_row(
            "SELECT record FROM jobs WHERE id = ?1",
            [id.to_string()],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| error(ErrorCode::NotFound, format!("job {id} was not found")))?;
    Ok(serde_json::from_str(&record)?)
}

fn store_job(db: &Connection, job: &Job) -> Result<()> {
    db.execute(
        "UPDATE jobs SET record = ?1 WHERE id = ?2",
        params![serde_json::to_string(job)?, job.id.to_string()],
    )?;
    Ok(())
}

fn staging(job: &Job) -> PathBuf {
    job.plan
        .path
        .with_file_name(format!(".openretouch-{}-{}.part", job.id, job.attempt))
}

fn failed_job(job: &Job) -> Error {
    let failure = job.error.clone().unwrap_or_else(|| {
        error(
            ErrorCode::JobConflict,
            format!(
                "job {} is {:?}; use jobs retry if interrupted",
                job.id, job.status
            ),
        )
    });
    with_job(failure, job.id)
}

fn with_job(mut failure: Error, id: Uuid) -> Error {
    failure.job_id = Some(id);
    failure
}

fn verify_artifact(job: &Job) -> Result<()> {
    let artifact = job.artifact.as_ref().ok_or_else(|| {
        error(
            ErrorCode::Internal,
            "succeeded job is missing artifact metadata",
        )
    })?;
    if hash_path(&artifact.path).ok().as_ref() != Some(&artifact.blake3) {
        return Err(error(
            ErrorCode::SourceModified,
            format!(
                "job {} output {} is missing or changed",
                job.id,
                artifact.path.display()
            ),
        ));
    }
    Ok(())
}

fn replay_job(job: Job) -> Result<Job> {
    if !matches!(job.status, JobStatus::Succeeded) {
        return Err(failed_job(&job));
    }
    verify_artifact(&job)?;
    Ok(job)
}

impl Project {
    fn target(&self, photo: &str, selection: &Selection) -> Result<RenderTarget> {
        let revision = self.revision(photo, selection)?;
        Ok(RenderTarget {
            photo_id: revision.photo_id,
            revision_id: revision.id,
        })
    }

    fn render_target(
        &self,
        target: &RenderTarget,
        roi: Option<PixelRegion>,
        max_edge: Option<u32>,
    ) -> Result<(Raster, Mapping)> {
        let photo = self.photo(&target.photo_id.to_string())?;
        let revision = revision_in(&self.db, photo.id, target.revision_id)?;
        let stages = stages(&photo, &revision.graph)?;
        let final_stage = &stages[stages.len() - 1];
        let Geometry {
            window: source_window,
            width,
            height,
        } = final_stage.geometry;
        let artifact = Rect::image(width, height);
        if roi.is_some_and(|roi| !Rect::from(roi).fits(artifact)) {
            return Err(error(
                ErrorCode::InvalidArgument,
                "ROI must fit the native revision pixel grid",
            ));
        }
        let mut mapping = Mapping {
            coordinate_system: CoordinateSystem::SourceOriented,
            photo_id: photo.id,
            revision_id: revision.id,
            artifact,
            source: source_window,
            transform_id: final_stage.transform_id.clone(),
        };
        let mut source = self.open_verified_source(&photo)?;
        let cache = self.root.join("cache-v1");
        let checkpoint = stages
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, stage)| cached(&cache, stage).map(|raster| (i, raster)));
        let (offset, mut raster) = match checkpoint {
            Some(checkpoint) => checkpoint,
            None => {
                let (_, raster) = color::decode(&mut source)?;
                if hash_file(&mut source)? != photo.asset_hash {
                    return Err(error(
                        ErrorCode::SourceModified,
                        "source changed during rendering",
                    ));
                }
                cache_stage(&cache, &stages[0], &raster);
                (0, raster)
            }
        };
        for (index, op) in revision.graph.operations.iter().enumerate().skip(offset) {
            let previous = &stages[index];
            let next = &stages[index + 1];
            if previous.key == next.key {
                continue;
            }
            match op.adjustment {
                Adjustment::Exposure { ev } => {
                    let factor = (ev * op.strength).exp2() as f32;
                    raster.pixels.par_iter_mut().for_each(|pixel| {
                        pixel[..3].iter_mut().for_each(|channel| *channel *= factor);
                    });
                }
                Adjustment::Crop { .. } => {
                    raster = window(
                        raster,
                        previous.geometry.window,
                        next.geometry.window,
                        next.geometry.width,
                        next.geometry.height,
                    );
                }
            }
            cache_stage(&cache, next, &raster);
        }
        if let Some(roi) = roi {
            mapping.source = mapping.source_region(roi.into())?;
            raster = region(&raster, roi);
        }
        if let Some(edge) = max_edge {
            raster = resize(raster, edge);
        }
        mapping.artifact = Rect::image(raster.width, raster.height);
        Ok((raster, mapping))
    }

    fn raster(&self, kind: &RenderKind) -> Result<(Raster, Vec<Mapping>)> {
        match kind {
            RenderKind::Single {
                target,
                roi,
                max_edge,
            } => {
                let (raster, mapping) = self.render_target(target, *roi, *max_edge)?;
                Ok((raster, vec![mapping]))
            }
            RenderKind::Compare {
                before,
                after,
                max_edge,
            } => {
                let (before, bmap) = self.render_target(before, None, Some(*max_edge))?;
                let (after, mut amap) = self.render_target(after, None, Some(*max_edge))?;
                let mut result = canvas(
                    before.width + 4 + after.width,
                    before.height.max(after.height),
                )?;
                blit(&mut result, &before, 0, 0);
                blit(&mut result, &after, before.width + 4, 0);
                amap.artifact.x = f64::from(before.width + 4);
                Ok((result, vec![bmap, amap]))
            }
            RenderKind::Contact {
                targets,
                columns,
                cell,
            } => {
                let row_height = cell + 20;
                let mut result = canvas(
                    cell * columns,
                    (targets.len() as u32).div_ceil(*columns) * row_height,
                )?;
                let mut mappings = Vec::with_capacity(targets.len());
                for (index, target) in targets.iter().enumerate() {
                    let (thumb, mut mapping) = self.render_target(target, None, Some(*cell - 8))?;
                    let x = index as u32 % columns * cell;
                    let y = index as u32 / columns * row_height;
                    let left = x + (cell - thumb.width) / 2;
                    let top = y + (cell - thumb.height) / 2;
                    blit(&mut result, &thumb, left, top);
                    let photo = self.photo(&target.photo_id.to_string())?;
                    label(&mut result, &photo.short_id, x + 6, y + cell + 5);
                    mapping.artifact.x = f64::from(left);
                    mapping.artifact.y = f64::from(top);
                    mappings.push(mapping);
                }
                Ok((result, mappings))
            }
        }
    }

    fn plan(&self, request: &RenderRequest) -> Result<RenderPlan> {
        let check_edge = |edge: u32| check_size(edge, 1);
        let kind = match &request.input {
            RenderInput::Single {
                photo,
                selection,
                roi,
                max_edge,
            } => {
                if let Some(edge) = max_edge {
                    check_edge(*edge)?;
                }
                if roi.is_some() && max_edge.is_some() {
                    return Err(error(
                        ErrorCode::InvalidArgument,
                        "ROI is native resolution; omit max edge",
                    ));
                }
                RenderKind::Single {
                    target: self.target(photo, selection)?,
                    roi: *roi,
                    max_edge: *max_edge,
                }
            }
            RenderInput::Compare {
                photo,
                before,
                after,
                max_edge,
            } => {
                check_edge(*max_edge)?;
                RenderKind::Compare {
                    before: self.target(photo, before)?,
                    after: self.target(photo, after)?,
                    max_edge: *max_edge,
                }
            }
            RenderInput::Contact {
                photos,
                selection,
                columns,
                cell,
            } => {
                if !(1..=200).contains(&photos.len())
                    || !(1..=20).contains(columns)
                    || !(128..=1024).contains(cell)
                {
                    return Err(error(
                        ErrorCode::InvalidArgument,
                        "contact sheet requires 1–200 photos, 1–20 columns and cell edge 128–1024 pixels",
                    ));
                }
                RenderKind::Contact {
                    targets: photos
                        .iter()
                        .map(|photo| self.target(photo, selection))
                        .collect::<Result<_>>()?,
                    columns: *columns,
                    cell: *cell,
                }
            }
        };
        Ok(RenderPlan {
            kind,
            path: request.path.clone(),
            format: request.format,
            quality: request.quality,
        })
    }

    pub fn render(&mut self, mut request: RenderRequest, request_id: Option<&str>) -> Result<Job> {
        let absolute = std::path::absolute(&request.path)?;
        let name = absolute
            .file_name()
            .ok_or_else(|| error(ErrorCode::InvalidArgument, "output needs a file name"))?;
        request.path = absolute
            .parent()
            .expect("absolute path with file name has a parent")
            .canonicalize()?
            .join(name);
        path_text(&request.path)?;
        if request.path.starts_with(&self.root) {
            return Err(error(
                ErrorCode::InvalidArgument,
                "output must be outside the project directory",
            ));
        }
        if !(1..=100).contains(&request.quality) {
            return Err(error(
                ErrorCode::InvalidArgument,
                "JPEG quality must be 1–100",
            ));
        }
        let key = signature("render", &request)?;
        // Read the receipt and pin a consistent set of revisions without holding a write lock.
        let read = self.db.unchecked_transaction()?;
        if let Some(id) = receipt(&read, request_id, &key)? {
            let job = job_in(&read, id)?;
            drop(read);
            return replay_job(job);
        }
        let plan = self.plan(&request)?;
        drop(read);
        let id = Uuid::new_v4();
        let _lock = self.lifecycle_lock(id)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(id) = receipt(&tx, request_id, &key)? {
            let job = job_in(&tx, id)?;
            drop(tx);
            return replay_job(job);
        }
        let job = Job {
            id,
            status: JobStatus::Running,
            plan,
            attempt: 1,
            created_at: now(),
            updated_at: now(),
            artifact: None,
            error: None,
        };
        tx.execute(
            "INSERT INTO jobs(id, record) VALUES (?1,?2)",
            params![id.to_string(), serde_json::to_string(&job)?],
        )?;
        save_receipt(&tx, request_id, &key, &id)?;
        tx.commit()?;
        self.run_job(job).map_err(|e| with_job(e, id))
    }

    pub fn job(&self, id: Uuid) -> Result<Job> {
        job_in(&self.db, id)
    }

    pub fn jobs(&self, offset: u32, limit: u32) -> Result<Page<Job>> {
        validate_page(offset, limit)?;
        let tx = self.db.unchecked_transaction()?;
        let total =
            tx.query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get::<_, i64>(0))? as u64;
        let mut query =
            tx.prepare("SELECT record FROM jobs ORDER BY seq DESC LIMIT ?1 OFFSET ?2")?;
        let records = query.query_map(params![limit, offset], |row| row.get::<_, String>(0))?;
        let items = records
            .map(|record| Ok(serde_json::from_str(&record?)?))
            .collect::<Result<_>>()?;
        Ok(Page {
            items,
            total,
            offset,
            limit,
        })
    }

    pub fn cancel_job(&mut self, id: Uuid, request_id: Option<&str>) -> Result<Job> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let key = signature("jobs cancel", &id)?;
        if let Some(saved) = receipt(&tx, request_id, &key)? {
            return Ok(saved);
        }
        let mut job = job_in(&tx, id)?;
        match job.status {
            JobStatus::Running => {
                job.updated_at = now();
                job.status = JobStatus::Canceled;
                job.error = Some(error(ErrorCode::Canceled, format!("job {id} was canceled")));
                store_job(&tx, &job)?;
            }
            JobStatus::Canceled => {}
            _ => {
                return Err(error(
                    ErrorCode::JobConflict,
                    "only running jobs can be canceled; a prepared output can be recovered with jobs retry",
                ));
            }
        }
        save_receipt(&tx, request_id, &key, &job)?;
        tx.commit()?;
        Ok(job)
    }

    pub fn retry_job(&mut self, id: Uuid, request_id: Option<&str>) -> Result<Job> {
        let _lock = self.lifecycle_lock(id)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut job = job_in(&tx, id)?;
        let key = signature("jobs retry", &id)?;
        if let Some(attempt) = receipt::<u32>(&tx, request_id, &key)? {
            if attempt != job.attempt {
                return Err(error(
                    ErrorCode::JobConflict,
                    "the requested attempt has been superseded",
                ));
            }
            drop(tx);
            return replay_job(job);
        }
        if matches!(job.status, JobStatus::Succeeded) {
            verify_artifact(&job)?;
        } else if !matches!(job.status, JobStatus::Prepared)
            || (job.plan.path.symlink_metadata().is_err()
                && job.artifact.as_ref().is_none_or(|artifact| {
                    hash_path(&staging(&job)).ok().as_ref() != Some(&artifact.blake3)
                }))
        {
            let attempt = job
                .attempt
                .checked_add(1)
                .ok_or_else(|| error(ErrorCode::Internal, "job attempt counter overflow"))?;
            let abandoned = staging(&job);
            // Finish removing the old stage before recording the replacement attempt.
            match fs::remove_file(&abandoned) {
                Ok(()) => sync_dir(abandoned.parent().expect("staging path is absolute"))?,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(with_job(
                        error(
                            ErrorCode::Io,
                            format!(
                                "could not remove abandoned render output {}: {e}",
                                abandoned.display()
                            ),
                        ),
                        id,
                    ));
                }
            }
            job.status = JobStatus::Running;
            job.updated_at = now();
            job.artifact = None;
            job.error = None;
            job.attempt = attempt;
            store_job(&tx, &job)?;
        }
        save_receipt(&tx, request_id, &key, &job.attempt)?;
        tx.commit()?;
        match job.status {
            JobStatus::Succeeded => Ok(job),
            JobStatus::Prepared => self.publish(job).map_err(|e| with_job(e, id)),
            _ => self.run_job(job).map_err(|e| with_job(e, id)),
        }
    }

    fn run_job(&mut self, job: Job) -> Result<Job> {
        let result = self.prepare_output(&job);
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut current = job_in(&tx, job.id)?;
        if matches!(current.status, JobStatus::Canceled) {
            if result.is_ok() {
                let _ = fs::remove_file(staging(&job));
            }
            return Err(failed_job(&current));
        }
        current.updated_at = now();
        match result {
            Ok(artifact) => {
                current.status = JobStatus::Prepared;
                current.artifact = Some(artifact);
            }
            Err(error) => {
                current.status = JobStatus::Failed;
                current.error = Some(error);
            }
        }
        store_job(&tx, &current)?;
        tx.commit()?;
        if matches!(current.status, JobStatus::Failed) {
            return Err(failed_job(&current));
        }
        self.publish(current)
    }

    fn prepare_output(&self, job: &Job) -> Result<Artifact> {
        let dest = &job.plan.path;
        if dest.symlink_metadata().is_ok() {
            return Err(output_collision(dest));
        }
        let (raster, mut mappings) = self.raster(&job.plan.kind)?;
        mappings
            .iter_mut()
            .for_each(Mapping::set_artifact_transform_id);
        let (width, height) = (raster.width, raster.height);
        let path = staging(job);
        let mut file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)?;
        let result = (|| {
            let icc = color::srgb_profile()?;
            encode(&raster, job.plan.format, job.plan.quality, &icc, &mut file)?;
            drop(raster);
            let reader =
                ImageReader::new(BufReader::new(File::open(&path)?)).with_guessed_format()?;
            let (expected_format, expected_color, bits_per_sample, color_interpretation) =
                match job.plan.format {
                    OutputFormat::Png => (
                        ImageFormat::Png,
                        image::ColorType::Rgba16,
                        16,
                        "embedded sRGB ICC; straight alpha",
                    ),
                    OutputFormat::Jpeg => (
                        ImageFormat::Jpeg,
                        image::ColorType::Rgb8,
                        8,
                        "embedded sRGB ICC; composited over black",
                    ),
                };
            let actual_format = reader.format();
            let mut decoder = reader.into_decoder()?;
            if actual_format != Some(expected_format)
                || decoder.dimensions() != (width, height)
                || decoder.color_type() != expected_color
                || decoder.icc_profile()?.as_deref() != Some(icc.as_slice())
            {
                return Err(error(
                    ErrorCode::InvalidImage,
                    "encoded output failed format, dimensions, sample depth or ICC validation",
                ));
            }
            file.sync_all()?;
            sync_dir(path.parent().expect("staging path is absolute"))?;
            let blake3 = hash_file(&mut file)?;
            Ok(Artifact {
                path: dest.clone(),
                width,
                height,
                format: job.plan.format,
                bits_per_sample,
                color_interpretation: color_interpretation.into(),
                mappings,
                blake3,
            })
        })();
        if result.is_err() {
            let _ = fs::remove_file(path);
        }
        result
    }

    fn publish(&mut self, mut job: Job) -> Result<Job> {
        let stage = staging(&job);
        let artifact = job.artifact.as_ref().ok_or_else(|| {
            error(
                ErrorCode::Internal,
                "prepared job is missing artifact metadata",
            )
        })?;
        let dest = &job.plan.path;
        if hash_path(&stage).ok().as_ref() != Some(&artifact.blake3) {
            return Err(error(
                ErrorCode::SourceModified,
                format!("prepared output for job {} is missing or changed", job.id),
            ));
        }
        if let Err(e) = fs::hard_link(&stage, dest) {
            if e.kind() != io::ErrorKind::AlreadyExists {
                return Err(e.into());
            }
            if !same_file(&stage, dest)? {
                job.status = JobStatus::Failed;
                job.updated_at = now();
                job.artifact = None;
                job.error = Some(output_collision(dest));
                store_job(&self.db, &job)?;
                let _ = fs::remove_file(stage);
                return Err(failed_job(&job));
            }
        }
        sync_dir(dest.parent().expect("output path is absolute"))?;
        verify_artifact(&job)?;
        job.status = JobStatus::Succeeded;
        job.updated_at = now();
        store_job(&self.db, &job)?;
        let _ = fs::remove_file(stage);
        Ok(job)
    }
}

fn output_collision(path: &Path) -> Error {
    error(
        ErrorCode::OutputCollision,
        format!("output {} already exists", path.display()),
    )
}

#[cfg(unix)]
fn same_file(a: &Path, b: &Path) -> Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let a = fs::symlink_metadata(a)?;
    let b = fs::symlink_metadata(b)?;
    Ok(a.is_file() && b.is_file() && a.dev() == b.dev() && a.ino() == b.ino())
}

#[cfg(not(unix))]
fn same_file(_a: &Path, _b: &Path) -> Result<bool> {
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::hash_path;
    use tempfile::TempDir;

    fn fixture() -> (TempDir, Project, Photo) {
        let dir = tempfile::tempdir().unwrap();
        let project_path = dir.path().join("test.orp");
        let source = dir.path().join("source.png");
        image::RgbImage::from_pixel(12, 8, image::Rgb([96, 79, 110]))
            .save(&source)
            .unwrap();
        Project::create(&project_path, None).unwrap();
        let mut project = Project::open(&project_path).unwrap();
        let photo = project
            .import(&[source], ImportMode::Copy, None)
            .unwrap()
            .remove(0);
        (dir, project, photo)
    }

    fn target(photo: &Photo, revision_id: Uuid) -> RenderTarget {
        RenderTarget {
            photo_id: photo.id,
            revision_id,
        }
    }

    fn exposure(ev: f64) -> Edit {
        Edit::Add {
            adjustment: Adjustment::Exposure { ev },
            strength: 1.0,
            index: None,
        }
    }

    fn store_running(project: &Project, photo: &Photo, path: PathBuf) -> Job {
        let job = Job {
            id: Uuid::new_v4(),
            status: JobStatus::Running,
            attempt: 1,
            created_at: now(),
            updated_at: now(),
            artifact: None,
            error: None,
            plan: RenderPlan {
                path,
                format: OutputFormat::Png,
                quality: 90,
                kind: RenderKind::Single {
                    target: target(photo, photo.initial_revision),
                    roi: None,
                    max_edge: None,
                },
            },
        };
        project
            .db
            .execute(
                "INSERT INTO jobs(id, record) VALUES (?1,?2)",
                params![job.id.to_string(), serde_json::to_string(&job).unwrap()],
            )
            .unwrap();
        job
    }

    #[test]
    fn retries_abandoned_staging_and_recovers_already_linked_output() {
        let (dir, project, photo) = fixture();
        let abandoned = store_running(&project, &photo, dir.path().join("run-again.png"));
        fs::write(staging(&abandoned), b"partial").unwrap();
        let mut pending = store_running(&project, &photo, dir.path().join("linked.png"));
        pending.artifact = Some(project.prepare_output(&pending).unwrap());
        pending.status = JobStatus::Prepared;
        store_job(&project.db, &pending).unwrap();
        fs::hard_link(staging(&pending), &pending.plan.path).unwrap();
        let root = project.root.clone();
        drop(project);
        let mut reopened = Project::open(&root).unwrap();
        let active_worker = reopened.lifecycle_lock(abandoned.id).unwrap();
        assert_eq!(
            reopened.retry_job(abandoned.id, None).unwrap_err().code,
            ErrorCode::JobConflict
        );
        assert_eq!(fs::read(staging(&abandoned)).unwrap(), b"partial");
        drop(active_worker);
        assert_eq!(
            reopened
                .retry_job(abandoned.id, Some("retry"))
                .unwrap()
                .attempt,
            2
        );
        assert_eq!(
            reopened
                .retry_job(abandoned.id, Some("retry"))
                .unwrap()
                .attempt,
            2
        );
        assert!(abandoned.plan.path.exists());
        assert!(!staging(&abandoned).exists());
        let recovered = reopened.retry_job(pending.id, None).unwrap();
        assert!(matches!(recovered.status, JobStatus::Succeeded));
        assert_eq!(recovered.attempt, 1);
        assert_eq!(
            hash_path(&pending.plan.path).unwrap(),
            recovered.artifact.unwrap().blake3
        );
        assert!(!staging(&pending).exists());
    }

    #[test]
    fn cancel_receipt_can_be_replayed_without_canceling_a_new_attempt() {
        let (dir, mut project, photo) = fixture();
        let job = store_running(&project, &photo, dir.path().join("retry-cancel.png"));
        assert!(matches!(
            project.cancel_job(job.id, Some("cancel")).unwrap().status,
            JobStatus::Canceled
        ));
        assert_eq!(
            project.run_job(job.clone()).unwrap_err().code,
            ErrorCode::Canceled
        );
        assert!(!job.plan.path.exists());
        assert!(matches!(
            project.retry_job(job.id, None).unwrap().status,
            JobStatus::Succeeded
        ));
        assert!(matches!(
            project.cancel_job(job.id, Some("cancel")).unwrap().status,
            JobStatus::Canceled
        ));
        assert!(matches!(
            project.job(job.id).unwrap().status,
            JobStatus::Succeeded
        ));
    }

    #[test]
    fn changed_operation_preserves_prefix_cache_and_rebuilds_corrupt_entries() {
        let (_dir, mut project, photo) = fixture();
        let id = &photo.short_id;
        let first = project.edit(id, exposure(0.25), None, None).unwrap();
        let initial = project.edit(id, exposure(0.5), None, None).unwrap();
        let old_stages = stages(&photo, &initial.graph).unwrap();
        project
            .render_target(&target(&photo, initial.id), None, None)
            .unwrap();
        let cache = project.root.join("cache-v1");
        assert!(
            old_stages
                .iter()
                .all(|stage| cached(&cache, stage).is_some())
        );
        let revised = project
            .edit(
                id,
                Edit::Update {
                    id: initial.graph.operations[1].id,
                    adjustment: Some(Adjustment::Exposure { ev: 1.0 }),
                    enabled: None,
                    strength: None,
                },
                Some(initial.id),
                None,
            )
            .unwrap();
        let new_stages = stages(&photo, &revised.graph).unwrap();
        assert_eq!(old_stages[1].key, new_stages[1].key);
        assert_ne!(old_stages[2].key, new_stages[2].key);
        assert!(cached(&cache, &new_stages[2]).is_none());
        let before = project
            .render_target(&target(&photo, first.id), None, None)
            .unwrap()
            .0;
        let rendered = project
            .render_target(&target(&photo, revised.id), None, None)
            .unwrap()
            .0;
        assert_eq!(rendered.pixels[0][0], 2.0 * before.pixels[0][0]);
        fs::copy(
            cache.join(&old_stages[2].key),
            cache.join(&new_stages[2].key),
        )
        .unwrap();
        assert!(cached(&cache, &new_stages[2]).is_none());
        assert_eq!(
            project
                .render_target(&target(&photo, revised.id), None, None)
                .unwrap()
                .0
                .pixels,
            rendered.pixels
        );
        assert!(cached(&cache, &new_stages[2]).is_some());
    }

    #[test]
    fn invalid_crop_order_rolls_back_without_losing_revision() {
        let (_dir, mut project, photo) = fixture();
        let add_crop = |width| Edit::Add {
            adjustment: Adjustment::Crop {
                rect: Rect {
                    x: 1.0,
                    y: 1.0,
                    width,
                    height: 5.0,
                },
            },
            strength: 1.0,
            index: None,
        };
        let start = project
            .edit(&photo.short_id, add_crop(10.0), None, None)
            .unwrap();
        let current = project
            .edit(&photo.short_id, add_crop(5.0), Some(start.id), None)
            .unwrap();
        let invalid = project
            .edit(
                &photo.short_id,
                Edit::Move {
                    id: current.graph.operations[1].id,
                    index: 0,
                },
                Some(current.id),
                None,
            )
            .unwrap_err();
        assert_eq!(invalid.code, ErrorCode::InvalidGraph);
        assert_eq!(
            project.photo(&photo.short_id).unwrap().current_revision,
            current.id
        );
        assert_eq!(project.history(&photo.short_id, 0, 10).unwrap().total, 3);
    }
}
