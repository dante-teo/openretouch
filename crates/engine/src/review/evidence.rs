use image::{ImageEncoder, codecs::png::PngEncoder};

use crate::{
    color::{self, Raster},
    export::{self, Metadata},
    geometry,
    model::Geometry,
    pipeline,
    project::hash_path,
};

use super::{detection, *};

const LABEL: u32 = 18;
const PREVIEW_EDGE: u32 = 360;

fn floating_bounds(
    area: PixelRegion,
    map: impl Fn(Point) -> Result<Point>,
    nonlinear: bool,
    centers: bool,
) -> Result<Rect> {
    let mut ranges = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    let mut include = |x: f64, y: f64| -> Result<()> {
        let p = map(Point { x, y })?;
        ranges[0] = ranges[0].min(p.x);
        ranges[1] = ranges[1].min(p.y);
        ranges[2] = ranges[2].max(p.x);
        ranges[3] = ranges[3].max(p.y);
        Ok(())
    };
    if centers && nonlinear {
        for y in area.y..area.y + area.height {
            for x in area.x..area.x + area.width {
                include(f64::from(x) + 0.5, f64::from(y) + 0.5)?;
            }
        }
    } else {
        // Projective extrema lie at the corners. Sample the whole perimeter for radial mappings.
        let left = area.x;
        let right = area.x + area.width;
        let top = area.y;
        let bottom = area.y + area.height;
        if nonlinear {
            for x in left..=right {
                include(x.into(), top.into())?;
                include(x.into(), bottom.into())?;
            }
            for y in top..=bottom {
                include(left.into(), y.into())?;
                include(right.into(), y.into())?;
            }
        } else {
            for (x, y) in [(left, top), (right, top), (right, bottom), (left, bottom)] {
                include(x.into(), y.into())?;
            }
        }
    }
    Ok(Rect {
        x: ranges[0],
        y: ranges[1],
        width: ranges[2] - ranges[0],
        height: ranges[3] - ranges[1],
    })
}

fn enclosing(rect: Rect, size: (u32, u32), pad: f64) -> Option<PixelRegion> {
    let clamp = |v: f64, limit| v.clamp(0.0, f64::from(limit)) as u32;
    let x = clamp((rect.x - pad).floor(), size.0);
    let y = clamp((rect.y - pad).floor(), size.1);
    let end_x = clamp((rect.x + rect.width + pad).ceil(), size.0);
    let end_y = clamp((rect.y + rect.height + pad).ceil(), size.1);
    (end_x > x && end_y > y).then(|| PixelRegion {
        x,
        y,
        width: end_x - x,
        height: end_y - y,
    })
}

pub(super) fn source_region(stage: &Stage, area: PixelRegion) -> Result<Option<PixelRegion>> {
    if stage.deformation_key.is_some() {
        return Ok(None);
    }
    let g = stage.geometry;
    let transform = g.pixels_to_source()?;
    let bound = floating_bounds(
        area,
        |point| detection::map_point(g, transform, point),
        g.lens.is_some(),
        false,
    );
    Ok(bound
        .ok()
        .and_then(|r| enclosing(r, g.source_size, f64::from(g.lens.is_some()))))
}

fn stage_mapping(review: &OperationReview<'_>, area: PixelRegion) -> Result<Option<Mapping>> {
    let stage = review.stage();
    if stage.deformation_key.is_some() {
        return Ok(None);
    }
    let g = stage.geometry;
    let full = Rect::image(g.width, g.height);
    let mut mapping = Mapping {
        coordinate_system: CoordinateSystem::SourceOriented,
        photo_id: review.photo.id,
        revision_id: review.revision.id,
        artifact: full,
        source: if g.lens.is_some() {
            Rect::image(g.source_size.0, g.source_size.1)
        } else {
            g.window
        },
        lens: g.lens_mapping(g.unit_to_source()),
        transform_id: stage.transform_id.clone(),
        bypass_operation: None,
        artifact_unit_to_source: g
            .source_transform
            .filter(|_| g.lens.is_none())
            .map(|map| map.multiply(Homography::rect(full))),
    };
    pipeline::crop_mapping(&mut mapping, g, area)?;
    Ok(Some(mapping))
}

fn mapped_render(
    review: &OperationReview<'_>,
    revision: &Revision,
    area: PixelRegion,
    destination: Geometry,
    map: impl Fn(Point) -> Result<Point> + Sync,
    nonlinear: bool,
) -> Result<Option<(Raster, bool)>> {
    let projected = floating_bounds(area, &map, nonlinear, true)?;
    let first = map(Point {
        x: area.x.into(),
        y: area.y.into(),
    })?;
    let integer = |a: f64, b: f64| (a - b).abs() < 1e-8;
    let translated = !nonlinear
        && first.x >= 0.0
        && first.y >= 0.0
        && integer(first.x, first.x.round())
        && integer(first.y, first.y.round())
        && [(0, 1), (1, 0), (1, 1), (area.width, area.height)]
            .into_iter()
            .all(|(x, y)| {
                map(Point {
                    x: f64::from(area.x + x),
                    y: f64::from(area.y + y),
                })
                .is_ok_and(|p| {
                    integer(p.x, first.x + f64::from(x)) && integer(p.y, first.y + f64::from(y))
                })
            });
    if translated {
        let region = PixelRegion {
            x: first.x.round() as u32,
            y: first.y.round() as u32,
            ..area
        };
        if Rect::from(region).fits(Rect::image(destination.width, destination.height)) {
            return review
                .project
                .render_revision(review.photo, revision, None, Some(region), None)
                .map(|(pixels, _)| Some((pixels, false)));
        }
    }
    let Some(roi) = enclosing(projected, (destination.width, destination.height), 2.0) else {
        return Ok(None);
    };
    let (pixels, _) =
        review
            .project
            .render_revision(review.photo, revision, None, Some(roi), None)?;
    let raster = geometry::warp_with(pixels, area.width, area.height, Resample::Bilinear, |p| {
        let q = map(Point {
            x: p.x + f64::from(area.x),
            y: p.y + f64::from(area.y),
        })?;
        Ok(Point {
            x: q.x - f64::from(roi.x),
            y: q.y - f64::from(roi.y),
        })
    })?;
    Ok(Some((raster, true)))
}

fn panel_raster(area: PixelRegion, pixel: impl Fn(u32, u32) -> color::Pixel) -> Raster {
    let pixels = (area.y..area.y + area.height)
        .flat_map(|y| {
            let pixel = &pixel;
            (area.x..area.x + area.width).map(move |x| pixel(x, y))
        })
        .collect();
    Raster {
        width: area.width,
        height: area.height,
        pixels,
    }
}

fn cache_record(project: &Project, directory: &Path, key: &str) -> Result<PathBuf> {
    let key = serde_json::to_vec(&(VERSION, directory, key))?;
    Ok(project
        .root
        .join(CACHE_DIRECTORY)
        .join(format!("artifact-{}", blake3::hash(&key))))
}

fn cached_artifact(path: &Path, revision: Option<Uuid>) -> Option<ReviewArtifact> {
    let mut artifact: ReviewArtifact = read_cache(path)?;
    if hash_path(&artifact.path).ok()? != artifact.blake3 {
        return None;
    }
    if let Some(mask) = &artifact.region_mask
        && hash_path(&mask.path).ok()? != mask.blake3
    {
        return None;
    }
    if let Some(id) = revision {
        if let Some(mapping) = artifact
            .region_mask
            .as_mut()
            .and_then(|mask| mask.mapping.as_mut())
        {
            mapping.revision_id = id;
        }
        for mapping in artifact
            .panels
            .iter_mut()
            .filter_map(|p| p.mapping.as_mut())
        {
            mapping.revision_id = id;
        }
    }
    artifact.reused = true;
    Some(artifact)
}

fn publish(directory: &Path, name: &str, raster: &Raster) -> Result<(PathBuf, String)> {
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    let options = ExportOptions::default();
    let profile = options.profile.icc()?;
    export::encode(
        raster,
        OutputFormat::Png,
        90,
        &options,
        &Metadata::default(),
        &profile,
        staged.as_file_mut(),
    )?;
    persist_png(directory, name, staged)
}

fn persist_png(
    directory: &Path,
    name: &str,
    mut staged: tempfile::NamedTempFile,
) -> Result<(PathBuf, String)> {
    let hash = crate::project::hash_file(staged.as_file_mut())?;
    let mut path = directory.join(format!("{name}.png"));
    match staged.persist_noclobber(&path) {
        Ok(_) => {}
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
            if hash_path(&path).ok().as_ref() != Some(&hash) {
                path = directory.join(format!("{name}-{}.png", Uuid::new_v4()));
                error.file.persist_noclobber(&path).map_err(|e| e.error)?;
            }
        }
        Err(error) => return Err(error.error.into()),
    }
    Ok((path, hash))
}

pub(super) fn comparison(
    project: &Project,
    scope: &ReviewScope,
    item: &ReviewFinding,
    output: &ReviewOutput,
    reusable_frame: &mut Option<detection::Frame>,
) -> Result<ReviewArtifact> {
    let photo = project.photo(&item.photo_id.to_string())?;
    let revision = visible_revision_in(&project.db, photo.id, item.revision_id)?;
    let prefix = stages(&photo, &revision.graph)?;
    let review = OperationReview::new(project, &photo, &revision, &prefix, item.input_stage, scope);
    let final_stage = prefix.last().expect("stages includes the source");
    let dependency = review.dependency_key(&item.mask_ids)?;
    let original = visible_revision_in(&project.db, photo.id, photo.initial_revision)?;
    let original_stage = crate::model::base_stage(&photo, original.graph.raw_develop.as_ref());
    let key = serde_json::to_vec(&(
        VERSION,
        &item.id,
        &dependency,
        &final_stage.key,
        &original_stage.key,
        output.native,
        output.context,
        output.diagnostics,
    ))?;
    let digest = blake3::hash(&key).to_hex();
    let filename = format!("review-{}-{}", item.id, &digest[..12]);
    fs::create_dir_all(&output.directory)?;
    let directory = output.directory.canonicalize()?;
    let record = cache_record(project, &directory, &filename)?;
    let original_ready = if original_stage.key == prefix[0].key {
        Ok(())
    } else {
        photo
            .development(original.graph.raw_develop.as_ref())
            .map_or(Ok(()), |raw| {
                project.open_development(&photo, raw).map(drop)
            })
    };
    // The scan validated the source and dependencies through the reviewed operation.
    // The final panel can also depend on subsequent edits.
    let later_ready = review.verify_dependencies(
        item.input_stage + 1..revision.graph.operations.len(),
        &[],
        &mut HashSet::new(),
    );
    let mut cacheable = original_ready.is_ok() && later_ready.is_ok();
    if cacheable && let Some(artifact) = cached_artifact(&record, Some(revision.id)) {
        return Ok(artifact);
    }

    let g = review.stage().geometry;
    let area = detection::expand(
        item.operation_region,
        output.context,
        PixelRegion {
            x: 0,
            y: 0,
            width: g.width,
            height: g.height,
        },
    );
    let edge = if output.native {
        area.width.max(area.height)
    } else {
        PREVIEW_EDGE
    };
    let scale = (f64::from(edge) / f64::from(area.width.max(area.height))).min(1.0);
    let width = (f64::from(area.width) * scale).round().max(1.0) as u32;
    let height = (f64::from(area.height) * scale).round().max(1.0) as u32;
    let cell = width.max(200);
    let rows = if output.diagnostics && diagnostic_panels(item.issue) {
        3
    } else {
        2
    };
    pipeline::check_size(3 * cell, rows * (height + LABEL))?;
    crate::resource::check_bytes(
        16 * 3 * u64::from(rows) * u64::from(cell) * u64::from(height + LABEL)
            + 16 * (6 + if rows == 3 { 3 } else { 0 })
                * u64::from(area.width)
                * u64::from(area.height)
            + detection::frame_bytes_per_pixel(review.op)
                * u64::from(g.width)
                * u64::from(g.height),
    )?;
    let transform = g.pixels_to_source()?;
    let mapping = stage_mapping(&review, area)?;
    let mut limitations = Vec::<String>::new();

    let original_is_input = review.stage().key == original_stage.key;
    let original_panel = if original_is_input {
        None
    } else if mapping.is_none() {
        limitations.push(
            "Original correspondence is unavailable after a previous nonlinear retouch warp."
                .into(),
        );
        None
    } else {
        let map = |point| detection::map_point(g, transform, point);
        match original_ready.and_then(|()| {
            mapped_render(
                &review,
                &original,
                area,
                original_stage.geometry,
                map,
                g.lens.is_some(),
            )
        }) {
            Ok(Some((image, resampled))) => {
                if resampled {
                    limitations.push("Original was sampled on the operation grid to align the photo after geometric edits.".into());
                }
                Some(image)
            }
            Ok(None) => {
                limitations.push("The operation region is outside the original photo.".into());
                None
            }
            Err(error) => {
                cacheable = false;
                limitations.push(format!(
                    "Original correspondence could not be established: {}",
                    error.message
                ));
                None
            }
        }
    };
    let final_geometry = final_stage.geometry;
    let op_output = &prefix[item.input_stage + 1];
    let final_is_output = final_stage.key == op_output.key;
    let final_panel = if final_is_output {
        None
    } else if final_stage.deformation_key != op_output.deformation_key
        || g.lens != final_geometry.lens
    {
        limitations.push("Final panel unavailable because a later nonlinear warp or lens map has no shared correspondence with this operation.".into());
        None
    } else {
        let inverse = final_geometry.pixels_to_source()?.inverse()?;
        let to_final = inverse.multiply(transform);
        match later_ready.and_then(|()| {
            mapped_render(
                &review,
                &revision,
                area,
                final_geometry,
                |p| to_final.map(p),
                false,
            )
        }) {
            Ok(Some((image, resampled))) => {
                if resampled {
                    limitations.push("Final output is resampled onto the operation grid. Transparent areas can fall outside the final crop.".into());
                }
                Some(image)
            }
            Ok(None) => {
                limitations.push("The operation region falls outside the final crop.".into());
                None
            }
            Err(error) => {
                cacheable = false;
                limitations.push(format!(
                    "Final output could not be aligned: {}",
                    error.message
                ));
                None
            }
        }
    };

    let standalone;
    let frame = if original_is_input && final_is_output {
        if reusable_frame.is_none() {
            *reusable_frame = Some(detection::frame(&review, None)?);
        }
        reusable_frame.as_ref().expect("review frame is present")
    } else {
        standalone = detection::frame(&review, None)?;
        &standalone
    };
    let same_map = review.stage().deformation_key == op_output.deformation_key;
    if !same_map {
        limitations.push("The operation applied a nonlinear warp. The edited and difference panels compare pixel positions, with no source correspondence after the warp.".into());
    }
    let input = panel_raster(area, |x, y| frame.input_at(x, y));
    let mask = panel_raster(area, |x, y| {
        let weight = frame.weight_at(x, y);
        let p = Point {
            x: f64::from(x) + 0.5,
            y: f64::from(y) + 0.5,
        };
        let hard = detection::map_point(g, transform, p).is_ok_and(|p| frame.protections.hard(p));
        [if hard { 0.85 } else { weight }, weight, weight, 1.0]
    });
    let edited = panel_raster(area, |x, y| frame.output_at(x, y));
    let difference = panel_raster(area, |x, y| {
        let p = frame.input_at(x, y);
        let q = frame.output_at(x, y);
        let value = (0..3).map(|i| (p[i] - q[i]).abs()).fold(0.0, f32::max);
        let intensity = (6.0 * value).min(1.0);
        [intensity, intensity * intensity * 0.4, 0.0, 1.0]
    });
    let clone = |r: &Raster| Raster {
        width: r.width,
        height: r.height,
        pixels: r.pixels.clone(),
    };
    let original_panel = if original_is_input {
        Some(clone(&input))
    } else {
        original_panel
    };
    let final_panel = if final_is_output {
        Some(clone(&edited))
    } else {
        final_panel
    };
    let mut panels = vec![
        ("original", original_panel, true),
        ("operation input", Some(input), true),
        ("weight / red protected", Some(mask), true),
        ("operation output", Some(edited), same_map),
        ("difference (6x)", Some(difference), same_map),
        ("final revision", final_panel, same_map),
    ];
    if rows == 3 {
        panels.extend(diagnostic_evidence(item, frame, area, same_map));
    }
    let mut sheet = pipeline::canvas(3 * cell, rows * (height + LABEL))?;
    let mut metadata = Vec::new();
    for (index, (name, raster, mappable)) in panels.into_iter().enumerate() {
        let x = (index as u32 % 3) * cell;
        let y = (index as u32 / 3) * (height + LABEL);
        let left = x + (cell - width) / 2;
        let artifact_region = raster.as_ref().map(|_| PixelRegion {
            x: left,
            y: y + LABEL,
            width,
            height,
        });
        let mut panel_mapping = None;
        if let Some(raster) = raster {
            let raster = pipeline::resize(raster, edge)?;
            pipeline::blit(&mut sheet, &raster, left, y + LABEL);
            if mappable && let Some(mut entry) = mapping.clone() {
                entry.artifact = Rect {
                    x: left.into(),
                    y: (y + LABEL).into(),
                    ..Rect::image(width, height)
                };
                entry.set_artifact_transform_id();
                panel_mapping = Some(entry);
            }
        } else {
            pipeline::label(&mut sheet, "Unavailable", x + 6, y + LABEL + 2);
        }
        pipeline::label(&mut sheet, name, x + 6, y + 4);
        metadata.push(ReviewPanel {
            name: name.into(),
            artifact_region,
            mapping: panel_mapping,
        });
    }
    let region_mask = if item.repair_issue.is_some() {
        repair_mask(&review, frame, item.operation_region, &directory, &filename)?
    } else {
        None
    };
    let (path, blake3) = publish(&directory, &filename, &sheet)?;
    let artifact = ReviewArtifact {
        path,
        blake3,
        width: sheet.width,
        height: sheet.height,
        native: edge >= area.width.max(area.height),
        panels: metadata,
        limitations,
        region_mask,
        reused: false,
    };
    if cacheable {
        let _ = write_cache(&record, &artifact);
    }
    Ok(artifact)
}

fn diagnostic_panels(issue: ReviewIssue) -> bool {
    use ReviewIssue::*;
    matches!(
        issue,
        TextureLoss
            | SkinToneDiscontinuity
            | ExternalPatchMismatch
            | ExternalPatchMisalignment
            | GeometricDeformation
            | ExternalPatchSeam
            | Clipping
    )
}

fn diagnostic_evidence(
    item: &ReviewFinding,
    frame: &detection::Frame,
    area: PixelRegion,
    aligned: bool,
) -> Vec<(&'static str, Option<Raster>, bool)> {
    use ReviewIssue::*;
    let panel = |name, raster| (name, Some(raster), aligned);
    let rgb = |p: color::Pixel| [p[0], p[1], p[2]];
    let luma = |p| crate::adjustment::luminance(rgb(p));
    let intensity = |v: f32| [v.clamp(0.0, 1.0), 0.0, 0.0, 1.0];
    let texture = || {
        panel_raster(area, |x, y| {
            if x < 3 || y < 3 || x + 3 >= frame.input.width || y + 3 >= frame.input.height {
                return intensity(0.0);
            }
            let before = detection::texture_amplitude(x, y, |u, v| luma(frame.input_at(u, v)));
            let after = detection::texture_amplitude(x, y, |u, v| luma(frame.output_at(u, v)));
            intensity((before - after) * 24.0)
        })
    };
    match item.issue {
        TextureLoss => vec![panel("texture loss (24x)", texture())],
        SkinToneDiscontinuity | ExternalPatchMismatch | ExternalPatchSeam => {
            let luminance = panel_raster(area, |x, y| {
                let delta = 6.0 * (luma(frame.output_at(x, y)) - luma(frame.input_at(x, y)));
                [delta.clamp(0.0, 1.0), 0.0, (-delta).clamp(0.0, 1.0), 1.0]
            });
            let chroma = panel_raster(area, |x, y| {
                let [_, a, b] = crate::adjustment::oklab(rgb(frame.input_at(x, y)));
                let [_, c, d] = crate::adjustment::oklab(rgb(frame.output_at(x, y)));
                intensity((a - c).hypot(b - d) * 8.0)
            });
            let mut panels = vec![
                panel("luminance: red + / blue - (6x)", luminance),
                panel("OKLab ab difference (8x)", chroma),
            ];
            if item.issue != SkinToneDiscontinuity {
                panels.push(panel("texture loss (24x)", texture()));
            }
            panels
        }
        GeometricDeformation => vec![panel(
            "displacement (white = 8 px)",
            panel_raster(area, |x, y| {
                let value = frame
                    .patch_at(x, y)
                    .and_then(|(patch, index)| {
                        patch.displacement.as_ref().map(|field| {
                            let [dx, dy] = field[index];
                            (dx.hypot(dy) / 8.0).min(1.0)
                        })
                    })
                    .unwrap_or_default();
                [value, value, value, 1.0]
            }),
        )],
        ExternalPatchMisalignment => vec![panel(
            "registration residual",
            panel_raster(area, |x, y| {
                intensity(detection::alignment_evidence(frame, item, x, y))
            }),
        )],
        Clipping => vec![panel(
            "new clipping: red high / blue black",
            panel_raster(area, |x, y| {
                let (black, high) =
                    detection::new_clipping(frame.input_at(x, y), frame.output_at(x, y));
                [f32::from(high), 0.0, f32::from(black), 1.0]
            }),
        )],
        _ => vec![],
    }
}

fn repair_mask(
    review: &OperationReview<'_>,
    frame: &detection::Frame,
    area: PixelRegion,
    directory: &Path,
    name: &str,
) -> Result<Option<ReviewRegionMask>> {
    if frame
        .patch
        .as_ref()
        .and_then(|patch| patch.unresolved_repair.as_ref())
        .is_none()
    {
        return Ok(None);
    }
    let mut pixels = Vec::with_capacity((u64::from(area.width) * u64::from(area.height)) as usize);
    for y in area.y..area.y + area.height {
        for x in area.x..area.x + area.width {
            let failed = frame.patch_at(x, y).is_some_and(|(patch, i)| {
                patch
                    .unresolved_repair
                    .as_ref()
                    .is_some_and(|support| support[i])
            });
            pixels.push(if failed { u16::MAX } else { 0 });
        }
    }
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    PngEncoder::new(staged.as_file_mut()).write_image(
        bytemuck::cast_slice(&pixels),
        area.width,
        area.height,
        image::ExtendedColorType::L16,
    )?;
    let (path, blake3) = persist_png(directory, &format!("{name}-unresolved"), staged)?;
    let mapping = stage_mapping(review, area)?;
    Ok(Some(ReviewRegionMask {
        path, blake3, mapping, operation_region: area,
        description: "Native 16-bit linear mask of pixels skipped by any repair stroke in this operation, clipped to the finding region.".into(),
    }))
}

pub(super) fn contact_sheet(
    project: &Project,
    findings: &[ReviewFinding],
    directory: &Path,
) -> Result<Option<ReviewArtifact>> {
    let entries: Vec<_> = findings
        .iter()
        .filter_map(|f| f.artifact.as_ref().map(|a| (f, a)))
        .collect();
    if entries.is_empty() {
        return Ok(None);
    }
    let directory = directory.canonicalize()?;
    let key = serde_json::to_vec(
        &entries
            .iter()
            .map(|(item, artifact)| (&item.id, &artifact.blake3))
            .collect::<Vec<_>>(),
    )?;
    let digest = blake3::hash(&key).to_hex();
    let filename = format!("review-contact-{}", &digest[..20]);
    let record = cache_record(project, &directory, &filename)?;
    if let Some(artifact) = cached_artifact(&record, None) {
        return Ok(Some(artifact));
    }
    let cell = 280;
    let image_height = 150;
    let row = image_height + 42;
    let columns = (entries.len() as u32).min(4);
    let mut sheet = pipeline::canvas(
        columns * cell,
        (entries.len() as u32).div_ceil(columns) * row,
    )?;
    for (index, (item, artifact)) in entries.into_iter().enumerate() {
        let mut file = File::open(&artifact.path)?;
        crate::resource::check_pixels(artifact.width, artifact.height, 60)?;
        let (_, image) = color::decode(&mut file)?;
        let roi = artifact.panels[3]
            .artifact_region
            .expect("comparison contains an operation output");
        let thumb = pipeline::resize(pipeline::region(&image, roi), image_height)?;
        let x = index as u32 % columns * cell;
        let y = index as u32 / columns * row;
        pipeline::blit(
            &mut sheet,
            &thumb,
            x + (cell - thumb.width) / 2,
            y + (image_height - thumb.height) / 2,
        );
        pipeline::label(
            &mut sheet,
            &item.photo_short_id,
            x + 6,
            y + image_height + 2,
        );
        let issue = serde_json::to_value(item.issue)?;
        pipeline::label(
            &mut sheet,
            issue.as_str().unwrap_or_default(),
            x + 6,
            y + image_height + 14,
        );
        pipeline::label(&mut sheet, &item.id, x + 6, y + image_height + 26);
    }
    let (path, blake3) = publish(&directory, &filename, &sheet)?;
    let artifact = ReviewArtifact {
        path,
        blake3,
        width: sheet.width,
        height: sheet.height,
        native: false,
        panels: vec![],
        limitations: vec![],
        region_mask: None,
        reused: false,
    };
    let _ = write_cache(&record, &artifact);
    Ok(Some(artifact))
}

pub(super) fn trial_comparison(
    project: &Project,
    photo: &Photo,
    accepted: &Revision,
    proposed: &Revision,
    directory: &Path,
    roi: Option<PixelRegion>,
) -> Result<(ReviewArtifact, Option<ReviewArtifact>)> {
    let before = project.checked_stages(photo, accepted)?;
    let after = project.checked_stages(photo, proposed)?;
    let before_final = before.last().expect("source stage");
    let after_final = after.last().expect("source stage");
    if roi.is_some() && before_final.geometry != after_final.geometry {
        return Err(invalid(
            "native trial ROI requires matching final canvas geometry; compare full previews instead",
        ));
    }
    project.open_verified_source(photo)?;
    if let Some(raw) = photo.development(accepted.graph.raw_develop.as_ref()) {
        project.open_development(photo, raw)?;
    }
    let scope = ReviewScope::default();
    let mut verified = HashSet::new();
    for (revision, stages) in [(accepted, &before), (proposed, &after)] {
        let count = revision.graph.operations.len();
        if count > 0 {
            OperationReview::new(project, photo, revision, stages, count - 1, &scope)
                .verify_dependencies(0..count, &[], &mut verified)?;
        }
    }
    fs::create_dir_all(directory)?;
    let directory = directory.canonicalize()?;
    let render = |roi: Option<PixelRegion>| -> Result<ReviewArtifact> {
        let key = serde_json::to_vec(&(VERSION, accepted.id, proposed.id, roi))?;
        let key = blake3::hash(&key).to_hex();
        let name = format!("correction-{}", &key[..24]);
        let record = cache_record(project, &directory, &name)?;
        if let Some(artifact) = cached_artifact(&record, None) {
            return Ok(artifact);
        }
        let edge = roi.is_none().then_some(960);
        if let Some(roi) = roi {
            let width = roi.width.max(160).saturating_mul(2).saturating_add(4);
            pipeline::check_size(width, roi.height.saturating_add(LABEL))?;
            crate::resource::check_pixels(width, roi.height.saturating_add(LABEL), 40)?;
        }
        let (left, mut left_map) = project.render_revision(photo, accepted, None, roi, edge)?;
        let (right, mut right_map) = project.render_revision(photo, proposed, None, roi, edge)?;
        let left_cell = left.width.max(160);
        let right_cell = right.width.max(160);
        let right_x = left_cell + 4 + (right_cell - right.width) / 2;
        let left_x = (left_cell - left.width) / 2;
        let mut sheet = pipeline::canvas(
            left_cell + 4 + right_cell,
            LABEL + left.height.max(right.height),
        )?;
        pipeline::blit(&mut sheet, &left, left_x, LABEL);
        pipeline::blit(&mut sheet, &right, right_x, LABEL);
        pipeline::label(&mut sheet, "Accepted", 6, 4);
        pipeline::label(&mut sheet, "Proposed correction", left_cell + 10, 4);
        let panel = |name: &str, raster: &Raster, x, mut mapping: Mapping, warped| {
            let artifact_region = PixelRegion {
                x,
                y: LABEL,
                width: raster.width,
                height: raster.height,
            };
            mapping.artifact = Rect::from(artifact_region);
            mapping.set_artifact_transform_id();
            ReviewPanel {
                name: name.into(),
                artifact_region: Some(artifact_region),
                mapping: if warped { None } else { Some(mapping) },
            }
        };
        // Full previews and native crops use the same source-oriented mapping metadata.
        left_map.revision_id = accepted.id;
        right_map.revision_id = proposed.id;
        let left_warped = before_final.deformation_key.is_some();
        let right_warped = after_final.deformation_key.is_some();
        let panels = vec![
            panel("accepted", &left, left_x, left_map, left_warped),
            panel(
                "proposed correction",
                &right,
                right_x,
                right_map,
                right_warped,
            ),
        ];
        let mut limitations = vec![];
        if left_warped || right_warped {
            limitations.push("Nonlinear retouch panels show pixel positions with no verified inverse source mapping.".into());
        }
        let (path, blake3) = publish(&directory, &name, &sheet)?;
        let artifact = ReviewArtifact {
            path,
            blake3,
            width: sheet.width,
            height: sheet.height,
            native: roi.is_some(),
            panels,
            limitations,
            region_mask: None,
            reused: false,
        };
        let _ = write_cache(&record, &artifact);
        Ok(artifact)
    };
    let comparison = render(roi)?;
    let context = roi.map(|_| render(None)).transpose()?;
    Ok((comparison, context))
}
