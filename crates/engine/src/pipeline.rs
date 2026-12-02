use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::Path,
};

use font8x8::UnicodeFonts;
use rayon::prelude::*;
use tempfile::NamedTempFile;
use uuid::Uuid;

use crate::{
    color::{self, Pixel, Raster},
    model::{Geometry, Stage, stages},
    project::revision_in,
    *,
};

fn error(code: ErrorCode, message: impl Into<String>) -> Error {
    Error::new(code, message)
}

pub(crate) fn check_size(width: u32, height: u32) -> Result<()> {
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

fn cache_hasher(stage: &Stage) -> blake3::Hasher {
    let mut hash = blake3::Hasher::new();
    hash.update(stage.key.as_bytes());
    hash
}

fn open_cache(directory: &Path, stage: &Stage) -> Option<(File, blake3::Hash)> {
    let mut file = File::open(directory.join(&stage.key)).ok()?;
    let Geometry { width, height, .. } = stage.geometry;
    let pixels = u64::from(width) * u64::from(height);
    let bytes = blake3::OUT_LEN as u64 + pixels * std::mem::size_of::<Pixel>() as u64;
    if file.metadata().ok()?.len() != bytes {
        return None;
    }
    let mut digest = [0; blake3::OUT_LEN];
    file.read_exact(&mut digest).ok()?;
    Some((file, blake3::Hash::from_bytes(digest)))
}

pub(crate) fn cached(directory: &Path, stage: &Stage) -> Option<Raster> {
    let (mut file, digest) = open_cache(directory, stage)?;
    let Geometry { width, height, .. } = stage.geometry;
    let count = width as usize * height as usize;
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(count).ok()?;
    pixels.resize(count, [0.0; 4]);
    let bytes = bytemuck::cast_slice_mut(&mut pixels);
    file.read_exact(bytes).ok()?;
    if cache_hasher(stage).update(bytes).finalize() != digest {
        return None;
    }
    Some(Raster {
        width,
        height,
        pixels,
    })
}

fn cached_region(directory: &Path, stage: &Stage, roi: PixelRegion) -> Option<Raster> {
    let (mut file, digest) = open_cache(directory, stage)?;
    let pixel_size = std::mem::size_of::<Pixel>();
    let row_bytes = stage.geometry.width as usize * pixel_size;
    let mut hash = cache_hasher(stage);
    let rows_per_chunk = (1024 * 1024 / row_bytes).max(1);
    let mut buffer = vec![0; row_bytes * rows_per_chunk];
    let mut pixels = vec![[0.0; 4]; roi.width as usize * roi.height as usize];
    let result: &mut [u8] = bytemuck::cast_slice_mut(&mut pixels);
    let left = roi.x as usize * pixel_size;
    let roi_stride = roi.width as usize * pixel_size;
    let height = stage.geometry.height as usize;
    for start in (0..height).step_by(rows_per_chunk) {
        let count = rows_per_chunk.min(height - start);
        let chunk = &mut buffer[..count * row_bytes];
        file.read_exact(chunk).ok()?;
        hash.update(chunk);
        let from = start.max(roi.y as usize);
        let to = (start + count).min((roi.y + roi.height) as usize);
        for y in from..to {
            let src = (y - start) * row_bytes + left;
            let dst = (y - roi.y as usize) * roi_stride;
            result[dst..dst + roi_stride].copy_from_slice(&chunk[src..src + roi_stride]);
        }
    }
    if hash.finalize() != digest {
        return None;
    }
    Some(Raster {
        width: roi.width,
        height: roi.height,
        pixels,
    })
}

fn cache_stage(directory: &Path, stage: &Stage, raster: &Raster) {
    // Caches are disposable. An unavailable or interrupted cache write cannot block a correct render.
    let write = || -> io::Result<()> {
        let budget = match resource::cache_limit() {
            Ok(Some(0)) | Err(_) => return Ok(()),
            Ok(budget) => budget,
        };
        fs::create_dir_all(directory)?;
        let bytes = bytemuck::cast_slice(&raster.pixels);
        let _lock = if let Some(budget) = budget {
            let lock = OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(directory.join("budget.lock"))?;
            lock.lock()?;
            let mut used = (bytes.len() + blake3::OUT_LEN) as u64;
            for entry in fs::read_dir(directory)? {
                let metadata = entry?.path().symlink_metadata()?;
                if metadata.is_file() {
                    used = used.saturating_add(metadata.len());
                }
            }
            if used > budget {
                return Ok(());
            }
            Some(lock)
        } else {
            None
        };
        let mut staged = NamedTempFile::new_in(directory)?;
        let digest = cache_hasher(stage).update(bytes).finalize();
        staged.write_all(digest.as_bytes())?;
        staged.write_all(bytes)?;
        staged.persist(directory.join(&stage.key))?;
        Ok(())
    };
    let _ = write();
}

pub(crate) fn region(raster: &Raster, roi: PixelRegion) -> Raster {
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

pub(crate) fn resize(raster: Raster, max_edge: u32) -> Result<Raster> {
    let edge = raster.width.max(raster.height);
    if edge <= max_edge {
        return Ok(raster);
    }
    let shape = Rect::image(raster.width, raster.height);
    let scale = f64::from(max_edge) / f64::from(edge);
    let width = (shape.width * scale).round().max(1.0) as u32;
    let height = (shape.height * scale).round().max(1.0) as u32;
    let incoming = u64::from(raster.width) * u64::from(raster.height);
    let outgoing = u64::from(width) * u64::from(height);
    crate::resource::check_bytes(16 * (incoming + outgoing))?;
    Ok(window(raster, shape, shape, width, height))
}

pub(crate) fn canvas(width: u32, height: u32) -> Result<Raster> {
    check_size(width, height)?;
    crate::resource::check_pixels(width, height, 16)?;
    Ok(Raster {
        width,
        height,
        pixels: vec![[0.025, 0.025, 0.025, 1.0]; width as usize * height as usize],
    })
}

pub(crate) fn blit(canvas: &mut Raster, raster: &Raster, x: u32, y: u32) {
    for (i, row) in raster
        .pixels
        .chunks_exact(raster.width as usize)
        .enumerate()
    {
        let start = (i + y as usize) * canvas.width as usize + x as usize;
        canvas.pixels[start..start + row.len()].copy_from_slice(row);
    }
}

pub(crate) fn label(canvas: &mut Raster, label: &str, x: u32, y: u32) {
    for (n, ch) in label.chars().enumerate() {
        if let Some(glyph) = font8x8::BASIC_FONTS.get(ch) {
            for (row, bits) in glyph.into_iter().enumerate() {
                for col in 0..8 {
                    if bits & (1 << col) != 0 {
                        let px = x as usize + n * 8 + col;
                        let py = y as usize + row;
                        if px < canvas.width as usize && py < canvas.height as usize {
                            canvas.pixels[py * canvas.width as usize + px] =
                                [0.94, 0.94, 0.94, 1.0];
                        }
                    }
                }
            }
        }
    }
}

pub(crate) fn crop_mapping(
    mapping: &mut Mapping,
    geometry: Geometry,
    roi: PixelRegion,
) -> Result<()> {
    if !Rect::from(roi).fits(mapping.artifact) {
        return Err(error(
            ErrorCode::InvalidArgument,
            "ROI must fit the native revision pixel grid",
        ));
    }
    if let Some(lens) = &mut mapping.lens {
        lens.unit_to_corrected = geometry
            .pixels_to_source()?
            .multiply(Homography::rect(roi.into()));
    } else if let Some(map) = geometry.source_transform {
        let transform = map.multiply(Homography::rect(roi.into()));
        mapping.artifact_unit_to_source = Some(transform);
        mapping.source = transform.bounds(1.0, 1.0)?;
    } else {
        mapping.source = mapping.source_region(roi.into())?;
    }
    mapping.artifact = Rect::image(roi.width, roi.height);
    Ok(())
}

fn apply_photographic(
    raster: &mut Raster,
    version: u32,
    parameters: &Photographic,
    strength: f64,
    weights: Option<&[f32]>,
) -> Result<()> {
    if matches!(parameters, Photographic::Detail { .. }) {
        resource::check_pixels(
            raster.width,
            raster.height,
            if weights.is_some() { 36 } else { 32 },
        )?;
    }
    adjustment::apply(raster, version, parameters, strength as f32, weights);
    Ok(())
}

pub(crate) fn photographic_mask_weights(
    mask: &Mask,
    raster: &Raster,
    geometry: Geometry,
) -> Result<Vec<f32>> {
    let transform = geometry.pixels_to_source()?;
    mask.weights(
        raster,
        Rect::image(geometry.source_size.0, geometry.source_size.1),
        |point| {
            let point = transform.map(point)?;
            geometry.lens.map_or(Ok(point), |lens| lens.distort(point))
        },
    )
}

fn mask_pixel(pixel: &mut Pixel, weight: f32, transparent: bool) {
    let tint = [0.049, 0.71, 0.66];
    if transparent {
        *pixel = [tint[0] * weight, tint[1] * weight, tint[2] * weight, weight];
    } else if weight > 0.0 {
        let blend = weight * 0.48;
        let alpha = pixel[3];
        for (channel, color) in pixel[..3].iter_mut().zip(tint) {
            *channel += (color * alpha - *channel) * blend;
        }
    }
}

struct RenderPass<'a> {
    start: usize,
    end: usize,
    operation: &'a Operation,
    warp: Option<Homography>,
}

fn render_passes<'a>(operations: &'a [Operation], stages: &[Stage]) -> Vec<RenderPass<'a>> {
    let mut passes = Vec::new();
    let mut start = 0;
    while let Some(operation) = operations.get(start) {
        let mut end = start + 1;
        let mut warp = stages[end].step;
        if stages[start].key == stages[end].key {
            start = end;
            continue;
        }
        // Plan the fused transform once. An intermediate stage inside this pass
        // is a different raster, even if a historical render cached that prefix.
        if let Adjustment::Geometry { parameters, .. } = &operation.adjustment
            && parameters.can_fuse()
        {
            while let Some(candidate) = operations.get(end) {
                let next = &stages[end + 1];
                if stages[end].key == next.key {
                    end += 1;
                    continue;
                }
                let Adjustment::Geometry {
                    parameters: following,
                    ..
                } = &candidate.adjustment
                else {
                    break;
                };
                if !following.can_fuse() || following.resample != parameters.resample {
                    break;
                }
                let (Some(before), Some(after)) = (warp, next.step) else {
                    break;
                };
                let combined = before.multiply(after);
                if combined
                    .bounds(next.geometry.width.into(), next.geometry.height.into())
                    .is_err()
                {
                    break;
                }
                warp = Some(combined);
                end += 1;
            }
        }
        passes.push(RenderPass {
            start,
            end,
            operation,
            warp,
        });
        start = end;
    }
    passes
}

impl Project {
    pub(crate) fn target(&self, photo: &str, selection: &Selection) -> Result<RenderTarget> {
        let revision = self.revision(photo, selection)?;
        Ok(RenderTarget {
            photo_id: revision.photo_id,
            revision_id: revision.id,
            bypass_operation: None,
        })
    }

    pub(crate) fn render_target(
        &self,
        target: &RenderTarget,
        roi: Option<PixelRegion>,
        max_edge: Option<u32>,
    ) -> Result<(Raster, Mapping)> {
        let photo = self.photo(&target.photo_id.to_string())?;
        let mut revision = revision_in(&self.db, photo.id, target.revision_id)?;
        if let Some(id) = target.bypass_operation {
            revision
                .graph
                .operations
                .iter_mut()
                .find(|op| op.id == id)
                .ok_or_else(|| error(ErrorCode::NotFound, format!("operation {id} was not found")))?
                .enabled = false;
        }
        self.render_revision(&photo, &revision, target.bypass_operation, roi, max_edge)
    }

    pub(crate) fn render_prefix_scaled(
        &self,
        photo: &Photo,
        mut revision: Revision,
        stage: usize,
        max_edge: Option<u32>,
    ) -> Result<(Raster, Mapping)> {
        revision.graph.operations.truncate(stage);
        self.render_revision(photo, &revision, None, None, max_edge)
    }

    pub(crate) fn render_prefix_region(
        &self,
        photo: &Photo,
        mut revision: Revision,
        stage: usize,
        roi: PixelRegion,
    ) -> Result<Raster> {
        revision.graph.operations.truncate(stage);
        self.render_revision(photo, &revision, None, Some(roi), None)
            .map(|(raster, _)| raster)
    }

    pub(crate) fn check_operation_dependencies(
        &self,
        photo: &Photo,
        op: &Operation,
        prefix: &[Stage],
    ) -> Result<()> {
        if let Adjustment::Localized { masks, .. } = &op.adjustment {
            crate::selection::check_local(&self.db, photo, masks, prefix)?;
        }
        crate::retouch::check_dependencies(self, photo, op, prefix)?;
        crate::external::patch::check_dependencies(self, photo, op, prefix)
    }

    pub(crate) fn checked_stages(&self, photo: &Photo, revision: &Revision) -> Result<Vec<Stage>> {
        let stages = stages(photo, &revision.graph)?;
        for (index, op) in revision.graph.operations.iter().enumerate() {
            if stages[index].key != stages[index + 1].key {
                self.check_operation_dependencies(photo, op, &stages[..=index])?;
            }
        }
        Ok(stages)
    }

    pub(crate) fn render_revision(
        &self,
        photo: &Photo,
        revision: &Revision,
        bypass: Option<Uuid>,
        roi: Option<PixelRegion>,
        max_edge: Option<u32>,
    ) -> Result<(Raster, Mapping)> {
        let stages = self.checked_stages(photo, revision)?;
        let final_stage = &stages[stages.len() - 1];
        let lens = final_stage
            .geometry
            .lens_mapping(final_stage.geometry.unit_to_source());
        let Geometry {
            window: source_window,
            width,
            height,
            source_transform,
            ..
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
            source: if lens.is_some() {
                Rect::image(photo.source.width, photo.source.height)
            } else {
                source_window
            },
            lens,
            transform_id: final_stage.transform_id.clone(),
            bypass_operation: bypass,
            artifact_unit_to_source: source_transform
                .filter(|_| lens.is_none())
                .map(|map| map.multiply(Homography::rect(artifact))),
        };
        let mut source = self.open_verified_source(photo)?;
        let cache = self.root.join("cache-v1");
        if let Some(roi) = roi {
            crate::resource::check_pixels(roi.width, roi.height, 20)?;
            crop_mapping(&mut mapping, final_stage.geometry, roi)?;
            if let Some(raster) = cached_region(&cache, final_stage, roi) {
                mapping.artifact = Rect::image(raster.width, raster.height);
                return Ok((raster, mapping));
            }
        }
        crate::resource::check_pixels(width, height, 16)?;
        let passes = render_passes(&revision.graph.operations, &stages);
        let checkpoint = passes
            .iter()
            .map(|pass| pass.end)
            .enumerate()
            .rev()
            .map(|(i, end)| (i + 1, end))
            .chain(std::iter::once((0, 0)))
            .find_map(|(offset, end)| {
                let stage = &stages[end];
                resource::check_pixels(stage.geometry.width, stage.geometry.height, 16).ok()?;
                cached(&cache, stage).map(|raster| (offset, raster))
            });
        let (offset, mut raster) = match checkpoint {
            Some(checkpoint) => checkpoint,
            None => {
                let has_detail = revision.graph.operations.iter().any(|op| {
                    op.enabled && revision.graph.operation_strength(op) > 0.0 && matches!(&op.adjustment,
                        Adjustment::Photographic { parameters: Photographic::Detail { amount, .. }, .. } | Adjustment::Localized { parameters: Photographic::Detail { amount, .. }, .. }
                            if *amount > 0.0)
                });
                // Include the decoder, working raster and allocator headroom on the cold path.
                let bytes_per_pixel = if has_detail { 70 } else { 54 };
                resource::check_pixels(photo.source.width, photo.source.height, bytes_per_pixel)?;
                let development = photo.development(revision.graph.raw_develop.as_ref());
                let raster = self.read_photo_source(photo, &mut source, development, |file| {
                    Ok(color::decode(file)?.1)
                })?;
                cache_stage(&cache, &stages[0], &raster);
                (0, raster)
            }
        };
        for pass in &passes[offset..] {
            let previous = &stages[pass.start];
            let next = &stages[pass.end];
            let op = pass.operation;
            let strength = revision.graph.operation_strength(op);
            match &op.adjustment {
                Adjustment::LensProfile { .. } => {
                    let map = next
                        .geometry
                        .lens
                        .expect("active lens correction has a map");
                    raster = geometry::warp_with(
                        raster,
                        next.geometry.width,
                        next.geometry.height,
                        Resample::Bilinear,
                        |point| map.distort(point),
                    )?;
                }
                Adjustment::Geometry { parameters, .. } => {
                    raster = geometry::warp(
                        raster,
                        pass.warp.expect("planned geometry has a transform"),
                        next.geometry.width,
                        next.geometry.height,
                        parameters.resample,
                    )?;
                }
                Adjustment::Photographic {
                    version,
                    parameters,
                    mask,
                } => {
                    let weights = mask
                        .as_ref()
                        .map(|mask| photographic_mask_weights(mask, &raster, previous.geometry))
                        .transpose()?;
                    apply_photographic(
                        &mut raster,
                        *version,
                        parameters,
                        strength,
                        weights.as_deref(),
                    )?;
                }
                Adjustment::Localized {
                    version,
                    parameters,
                    masks,
                } => {
                    let weights =
                        crate::selection::sample_local(self, &raster, previous.geometry, masks)?;
                    apply_photographic(
                        &mut raster,
                        *version,
                        parameters,
                        strength,
                        Some(&weights),
                    )?;
                }
                Adjustment::Retouch { .. } => {
                    crate::retouch::apply(self, photo, &mut raster, op, strength)?;
                }
                Adjustment::ExternalPatch { .. } => {
                    crate::external::patch::apply(self, &mut raster, previous, op)?;
                }
                Adjustment::Exposure { ev } => {
                    adjustment::apply_exposure(&mut raster, *ev, strength, None);
                }
                Adjustment::Crop { .. } => {
                    let incoming = u64::from(raster.width) * u64::from(raster.height);
                    let outgoing = u64::from(next.geometry.width) * u64::from(next.geometry.height);
                    crate::resource::check_bytes(16 * (incoming + outgoing))?;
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
            crate::resource::check_bytes(
                16 * (u64::from(width) * u64::from(height)
                    + u64::from(roi.width) * u64::from(roi.height)),
            )?;
            raster = region(&raster, roi);
        }
        if let Some(edge) = max_edge {
            raster = resize(raster, edge)?;
        }
        mapping.artifact = Rect::image(raster.width, raster.height);
        Ok((raster, mapping))
    }

    fn mask_evidence(
        &self,
        id: Uuid,
        roi: Option<PixelRegion>,
        max_edge: Option<u32>,
        transparent: bool,
        boundary: bool,
    ) -> Result<(Raster, Mapping)> {
        let mask = crate::selection::mask_in(&self.db, id)?;
        let photo = self.photo(&mask.photo_id.to_string())?;
        crate::selection::check_photo(&mask, &photo)?;
        let mut revision = revision_in(&self.db, photo.id, mask.anchor.revision_id)?;
        revision.graph.operations.truncate(mask.anchor.stage);
        let area = roi.unwrap_or(PixelRegion {
            x: 0,
            y: 0,
            width: mask.width,
            height: mask.height,
        });
        if !Rect::from(area).fits(Rect::image(mask.width, mask.height)) {
            return Err(error(
                ErrorCode::InvalidArgument,
                "mask ROI must fit the source-oriented grid",
            ));
        }
        let (mut raster, mapping) = if transparent {
            (
                canvas(area.width, area.height)?,
                crate::selection::mask_mapping(&mask, area),
            )
        } else {
            self.render_revision(&photo, &revision, None, roi, max_edge)?
        };
        resource::check_bytes(
            4 * u64::from(mask.width) * u64::from(mask.height) + 32 * raster.pixels.len() as u64,
        )?;
        let weights = crate::selection::load(self, &mask)?;
        if max_edge.is_some() {
            let scale_x = mapping.source.width / f64::from(raster.width);
            let scale_y = mapping.source.height / f64::from(raster.height);
            raster
                .pixels
                .par_chunks_mut(raster.width as usize)
                .enumerate()
                .for_each(|(row, dst)| {
                    for (column, pixel) in dst.iter_mut().enumerate() {
                        let point = Point {
                            x: mapping.source.x + (column as f64 + 0.5) * scale_x,
                            y: mapping.source.y + (row as f64 + 0.5) * scale_y,
                        };
                        mask_pixel(
                            pixel,
                            crate::selection::sample(&weights, mask.width, mask.height, point),
                            false,
                        );
                    }
                });
        } else {
            raster
                .pixels
                .par_chunks_mut(area.width as usize)
                .enumerate()
                .for_each(|(row, dst)| {
                    let start = (row + area.y as usize) * mask.width as usize + area.x as usize;
                    for (column, pixel) in dst.iter_mut().enumerate() {
                        let i = start + column;
                        let weight = if boundary {
                            let (soft, edge) =
                                crate::selection::boundary_signal(&weights, i, mask.width as usize);
                            if edge {
                                1.0
                            } else if soft {
                                0.65
                            } else {
                                0.0
                            }
                        } else {
                            weights[i]
                        };
                        mask_pixel(pixel, weight, transparent);
                    }
                });
        }
        Ok((raster, mapping))
    }

    fn mask_contact(
        &self,
        masks: &[Uuid],
        columns: u32,
        cell: u32,
    ) -> Result<(Raster, Vec<Mapping>)> {
        let row_height = cell + 20;
        let mut result = canvas(
            cell * columns,
            (masks.len() as u32).div_ceil(columns) * row_height,
        )?;
        let mut mappings = Vec::with_capacity(masks.len());
        for (index, &id) in masks.iter().enumerate() {
            let (thumb, mut mapping) =
                self.mask_evidence(id, None, Some(cell - 8), false, false)?;
            let x = index as u32 % columns * cell;
            let y = index as u32 / columns * row_height;
            let left = x + (cell - thumb.width) / 2;
            let top = y + (cell - thumb.height) / 2;
            blit(&mut result, &thumb, left, top);
            label(
                &mut result,
                &id.simple().to_string()[..8],
                x + 6,
                y + cell + 5,
            );
            mapping.artifact.x = f64::from(left);
            mapping.artifact.y = f64::from(top);
            mappings.push(mapping);
        }
        Ok((result, mappings))
    }

    fn effective_evidence(
        &self,
        target: &RenderTarget,
        operation: Uuid,
        roi: Option<PixelRegion>,
        transparent: bool,
    ) -> Result<(Raster, Vec<Mapping>)> {
        let photo = self.photo(&target.photo_id.to_string())?;
        let mut revision = revision_in(&self.db, photo.id, target.revision_id)?;
        let index = revision
            .graph
            .operations
            .iter()
            .position(|op| op.id == operation)
            .ok_or_else(|| error(ErrorCode::NotFound, "localized operation was not found"))?;
        let op = revision.graph.operations[index].clone();
        let effective_strength = revision.graph.operation_strength(&op);
        let Adjustment::Localized {
            masks, parameters, ..
        } = &op.adjustment
        else {
            return Err(error(
                ErrorCode::InvalidArgument,
                "effective mask requires a localized operation",
            ));
        };
        revision.graph.operations.truncate(index);
        let stages = stages(&photo, &revision.graph)?;
        let input = &stages[index];
        let (mut raster, mut mapping) =
            self.render_revision(&photo, &revision, None, None, None)?;
        let strength = if op.enabled && !parameters.neutral() {
            effective_strength as f32
        } else {
            0.0
        };
        if strength == 0.0 {
            raster
                .pixels
                .par_iter_mut()
                .for_each(|pixel| mask_pixel(pixel, 0.0, transparent));
        } else {
            crate::selection::check_local(&self.db, &photo, masks, &stages)?;
            let weights = crate::selection::sample_local(self, &raster, input.geometry, masks)?;
            raster
                .pixels
                .par_iter_mut()
                .zip(weights)
                .for_each(|(pixel, w)| mask_pixel(pixel, w * strength, transparent));
        }
        if let Some(roi) = roi {
            crop_mapping(&mut mapping, input.geometry, roi)?;
            resource::check_bytes(
                16 * (raster.pixels.len() as u64 + u64::from(roi.width) * u64::from(roi.height)),
            )?;
            raster = region(&raster, roi);
        }
        Ok((raster, vec![mapping]))
    }

    fn subject_evidence(
        &self,
        id: Uuid,
        roi: Option<PixelRegion>,
        max_edge: Option<u32>,
        semantic: bool,
    ) -> Result<(Raster, Vec<Mapping>)> {
        let analysis = crate::vision::analysis_in(&self.db, id)?;
        let photo = self.photo(&analysis.photo_id.to_string())?;
        let mut revision = revision_in(&self.db, photo.id, analysis.input.revision_id)?;
        revision.graph.operations.truncate(analysis.input.stage);
        let (mut raster, mapping) = self.render_revision(&photo, &revision, None, roi, max_edge)?;
        if semantic {
            crate::vision::draw_semantics(self, &analysis, &mut raster, &mapping)?;
        } else {
            crate::vision::draw_subjects(self, &analysis, &mut raster, &mapping)?;
        }
        Ok((raster, vec![mapping]))
    }

    pub(crate) fn raster(&self, kind: &RenderKind) -> Result<(Raster, Vec<Mapping>)> {
        match kind {
            RenderKind::Single {
                target,
                roi,
                max_edge,
            } => {
                let (raster, mapping) = self.render_target(target, *roi, *max_edge)?;
                Ok((raster, vec![mapping]))
            }
            RenderKind::Clipping { target, max_edge } => {
                let (mut raster, mut mapping) = self.render_target(target, None, None)?;
                raster.pixels.par_iter_mut().for_each(|pixel| {
                    let [r, g, b, a] = *pixel;
                    if a == 0.0 {
                        return;
                    }
                    let (shadow, highlight) = sampling::clipping([r / a, g / a, b / a]);
                    if shadow {
                        *pixel = [0.0433 * a, 0.0114 * a, 0.8956 * a, a];
                    } else if highlight {
                        *pixel = [0.6274 * a, 0.0691 * a, 0.0164 * a, a];
                    }
                });
                raster = resize(raster, *max_edge)?;
                mapping.artifact = Rect::image(raster.width, raster.height);
                Ok((raster, vec![mapping]))
            }
            RenderKind::Compare {
                before,
                after,
                max_edge,
                roi,
            } => {
                if let Some(roi) = roi {
                    resource::check_pixels(
                        roi.width.saturating_mul(2).saturating_add(4),
                        roi.height,
                        32,
                    )?;
                }
                let edge = roi.is_none().then_some(*max_edge);
                let (before, bmap) = self.render_target(before, *roi, edge)?;
                let (after, mut amap) = self.render_target(after, *roi, edge)?;
                if roi.is_some() && bmap.transform_id != amap.transform_id {
                    return Err(error(
                        ErrorCode::InvalidArgument,
                        "native comparison requires aligned revision grids",
                    ));
                }
                let mut result = canvas(
                    before.width + 4 + after.width,
                    before.height.max(after.height),
                )?;
                blit(&mut result, &before, 0, 0);
                blit(&mut result, &after, before.width + 4, 0);
                amap.artifact.x = f64::from(before.width + 4);
                Ok((result, vec![bmap, amap]))
            }
            RenderKind::FlyawayEvidence {
                target,
                candidates,
                roi,
                ..
            } => self.flyaway_evidence(target, candidates, *roi),
            RenderKind::BlemishEvidence {
                target, spots, roi, ..
            } => self.blemish_evidence(target, spots, *roi),
            RenderKind::RetouchEvidence {
                target,
                operation,
                view,
                roi,
            } => self.retouch_evidence(target, *operation, *view, *roi),
            RenderKind::MaskEvidence {
                mask,
                roi,
                transparent,
                boundary,
            } => {
                let (raster, mapping) =
                    self.mask_evidence(*mask, *roi, None, *transparent, *boundary)?;
                Ok((raster, vec![mapping]))
            }
            RenderKind::MaskContact {
                masks,
                columns,
                cell,
            } => self.mask_contact(masks, *columns, *cell),
            RenderKind::EffectiveMask {
                target,
                operation,
                roi,
                transparent,
            } => self.effective_evidence(target, *operation, *roi, *transparent),
            RenderKind::SubjectEvidence {
                analysis,
                roi,
                max_edge,
                semantic,
            } => self.subject_evidence(*analysis, *roi, *max_edge, *semantic),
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
            RenderKind::StyleComparison {
                style,
                targets,
                strengths,
                roi,
                cell,
            } => self.style_comparison(*style, targets, strengths, *roi, *cell),
        }
    }

    fn style_comparison(
        &self,
        style: Uuid,
        targets: &[RenderTarget],
        strengths: &[f64],
        roi: Option<PixelRegion>,
        cell: u32,
    ) -> Result<(Raster, Vec<Mapping>)> {
        let (width, height) = roi.map_or((cell, cell), |roi| {
            ((roi.width + 8).max(72), roi.height + 8)
        });
        let row_height = height + 20;
        let mut result = canvas(
            width * strengths.len() as u32,
            row_height * targets.len() as u32,
        )?;
        let mut mappings = Vec::with_capacity(targets.len() * strengths.len());
        for (row, target) in targets.iter().enumerate() {
            let photo = self.photo(&target.photo_id.to_string())?;
            let mut revision = revision_in(&self.db, photo.id, target.revision_id)?;
            for (column, &strength) in strengths.iter().enumerate() {
                let group = revision.graph.style_mut(style)?;
                group.strength_override = Some(strength);
                group.enabled_override = Some(true);
                let (panel, mut mapping) = self.render_revision(
                    &photo,
                    &revision,
                    None,
                    roi,
                    roi.is_none().then_some(cell - 8),
                )?;
                let x = column as u32 * width;
                let y = row as u32 * row_height;
                let left = x + (width - panel.width) / 2;
                let top = y + (height - panel.height) / 2;
                blit(&mut result, &panel, left, top);
                let percent = format!("{:.3}", strength * 100.0);
                let percent = percent.trim_end_matches('0').trim_end_matches('.');
                let caption_y = if targets.len() == 1 {
                    y + height + 5
                } else {
                    label(&mut result, &photo.short_id, x + 4, y + height + 2);
                    y + height + 11
                };
                label(&mut result, &format!("{percent}%"), x + 4, caption_y);
                mapping.artifact.x = f64::from(left);
                mapping.artifact.y = f64::from(top);
                mappings.push(mapping);
            }
        }
        Ok((result, mappings))
    }
}
