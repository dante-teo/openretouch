mod sheets;
pub use sheets::ExportReviewSheet;

use std::{
    borrow::Cow,
    collections::HashSet,
    fs::{self, File},
    io::{BufReader, Read},
    path::{Path, PathBuf},
};

use rusqlite::OptionalExtension;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Adjustment, Artifact, Error, ErrorCode, ExportOptions, Homography, Job, Mapping,
    PatchApplication, Photo, PixelRegion, Point, Project, Rect, RenderKind, Resample, Result,
    Revision, Selection, color, delivery, geometry, inspection,
    model::{Stage, stages},
    project, resource,
};

#[derive(Default)]
pub struct ExportReviewOptions {
    pub output: Option<PathBuf>,
    pub baseline: Option<PathBuf>,
    pub reuse_regions: Option<PathBuf>,
    pub operations: Vec<Uuid>,
    pub regions: Vec<PixelRegion>,
    pub sheet_limit: u8,
}

#[derive(Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReviewGrid {
    pub photo_id: Uuid,
    pub source_blake3: String,
    pub transform_id: String,
    pub deformation_key: Option<String>,
    pub width: u32,
    pub height: u32,
}

impl ReviewGrid {
    pub(crate) fn new(
        photo: &Photo,
        stage: &Stage,
        mapping: &Mapping,
        (width, height): (u32, u32),
    ) -> Self {
        let mut grid = mapping.clone();
        grid.set_artifact_transform_id();
        Self {
            photo_id: photo.id,
            source_blake3: photo.asset_hash.clone(),
            transform_id: grid.transform_id,
            deformation_key: stage.deformation_key.clone(),
            width,
            height,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ReviewLocation {
    pub region: PixelRegion,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Exact focus pixel [x, y] on the export grid, even at a clipped edge."
    )]
    pub focus: Option<[u32; 2]>,
    pub operation_id: Option<Uuid>,
    #[serde(default)]
    pub note: String,
}

impl ReviewLocation {
    fn focus(&self) -> [u32; 2] {
        let r = self.region;
        self.focus
            .unwrap_or_else(|| [r.x + r.width / 2, r.y + r.height / 2])
    }

    fn valid(&self, bounds: Rect) -> bool {
        let r = self.region;
        Rect::from(r).fits(bounds)
            && self.note.len() <= 4096
            && self.focus.is_none_or(|[x, y]| {
                (r.x..r.x + r.width).contains(&x) && (r.y..r.y + r.height).contains(&y)
            })
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ReviewLocations {
    pub grid: ReviewGrid,
    pub locations: Vec<ReviewLocation>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ReviewCandidate {
    pub id: Uuid,
    pub label: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ExportReviewPatch {
    pub operation_id: Uuid,
    pub input_stage: usize,
    pub candidate: Uuid,
    pub label: Option<String>,
    pub replacement: String,
    pub definition: PatchApplication,
    pub input: Option<String>,
    pub mask: Option<String>,
    pub placement: Option<PixelRegion>,
    pub export_to_input: Option<Homography>,
    pub input_to_export: Option<Homography>,
    pub alternatives: Vec<ReviewCandidate>,
    pub warning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sources: Option<crate::SourceReport>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ExportReview {
    pub viewer: PathBuf,
    pub manifest: PathBuf,
    pub job_id: Uuid,
    pub revision_id: Uuid,
    pub artifact: Artifact,
    pub quality: u8,
    pub options: ExportOptions,
    pub baseline: Option<Artifact>,
    pub final_image: String,
    pub rendered_revision: String,
    pub previous_export: Option<String>,
    pub patches: Vec<ExportReviewPatch>,
    pub sheets: Vec<ExportReviewSheet>,
    pub start_at_location: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<ReviewCoverage>,
    #[serde(flatten)]
    pub inspection: ReviewLocations,
}

struct Delivery {
    job: Job,
    artifact: Artifact,
    grid: ReviewGrid,
    photo: Photo,
    revision: Revision,
    stages: Vec<Stage>,
}

fn output_path(path: &Path) -> Result<PathBuf> {
    let path = std::path::absolute(path)?;
    let name = path
        .file_name()
        .ok_or_else(|| Error::argument("provide an export file or job ID"))?;
    Ok(path.parent().unwrap().canonicalize()?.join(name))
}

impl Project {
    fn export_job(&self, path: &Path) -> Result<Job> {
        if let Some(id) = path.to_str().and_then(|s| Uuid::parse_str(s).ok()) {
            return self.job(id);
        }
        let path = output_path(path)?;
        let record: Option<String> = self
            .db
            .query_row(
                "SELECT record FROM jobs WHERE json_extract(record, '$.plan.path') = ?1
             AND json_extract(record, '$.status') = 'succeeded' ORDER BY seq DESC LIMIT 1",
                [path.to_string_lossy().as_ref()],
                |row| row.get(0),
            )
            .optional()?;
        let record = record.ok_or_else(|| {
            Error::new(
                ErrorCode::NotFound,
                "no completed export for this path in the project",
            )
        })?;
        Ok(serde_json::from_str(&record)?)
    }

    fn review_delivery(&self, path: &Path) -> Result<Delivery> {
        let job = self.export_job(path)?;
        let artifact = self.verified_artifact(job.id)?;
        job.plan.options.validate(job.plan.format)?;
        crate::pipeline::check_size(artifact.width, artifact.height)?;
        let RenderKind::Single {
            target,
            roi: None,
            max_edge: None,
        } = &job.plan.kind
        else {
            return Err(Error::argument(
                "review requires a full single-photo export",
            ));
        };
        let [mapping] = artifact.mappings.as_slice() else {
            return Err(Error::argument("expected one export panel"));
        };
        if target.bypass_operation.is_some()
            || mapping.bypass_operation.is_some()
            || mapping.photo_id != target.photo_id
            || mapping.revision_id != target.revision_id
            || artifact.path != job.plan.path
            || !mapping
                .artifact
                .fits(Rect::image(artifact.width, artifact.height))
        {
            return Err(Error::argument(
                "the export grid does not identify a complete revision",
            ));
        }
        let photo = self.photo(&target.photo_id.to_string())?;
        let revision = self.revision(
            &photo.id.to_string(),
            &Selection::Revision(target.revision_id),
        )?;
        let stages = stages(&photo, &revision.graph)?;
        let grid = ReviewGrid::new(
            &photo,
            stages.last().unwrap(),
            mapping,
            (artifact.width, artifact.height),
        );
        Ok(Delivery {
            job,
            artifact,
            grid,
            photo,
            revision,
            stages,
        })
    }

    fn export_reference(&self, export: &Delivery, directory: &Path) -> Result<Mapping> {
        let (mut revision, mut mapping) =
            self.render_revision(&export.photo, &export.revision, None, None, None)?;
        let options = &export.job.plan.options;
        if options.needs_resize() {
            revision = delivery::ResizePlan::new(revision.width, revision.height, options)?
                .render(self, Cow::Owned(revision), &mut mapping, None)?
                .into_owned();
        }
        if ReviewGrid::new(
            &export.photo,
            export.stages.last().unwrap(),
            &mapping,
            (revision.width, revision.height),
        ) != export.grid
        {
            return Err(Error::argument(
                "cannot reproduce the export coordinate mapping",
            ));
        }
        inspection::publish(self, directory, "revision", &revision, Some(8))?;
        Ok(mapping)
    }

    fn review_patch_definition(
        &self,
        export: &Delivery,
        index: usize,
        directory: &Path,
    ) -> Result<ExportReviewPatch> {
        let op = &export.revision.graph.operations[index];
        let Adjustment::ExternalPatch { parameters: patch } = &op.adjustment else {
            unreachable!()
        };
        let prepared = self.external_preparation(patch.preparation)?;
        let primary = prepared
            .candidates
            .iter()
            .find(|c| c.id == patch.candidate)
            .ok_or_else(|| Error::new(ErrorCode::NotFound, "missing patch candidate"))?;
        let placement = patch.placement.unwrap_or(primary.placement);
        let replacement = PatchApplication {
            preparation: patch.preparation,
            candidate: patch.candidate,
            placement: patch.placement,
            expected_revision: export.revision.id,
            index: Some(index),
            replace: Some(op.id),
            allow_stale: false,
            masks: patch.masks.clone(),
            blend: patch.blend.clone(),
            strength: op.strength,
        };
        let review = ExportReviewPatch {
            operation_id: op.id,
            input_stage: index,
            candidate: patch.candidate,
            label: primary.label.clone(),
            replacement: format!("replace-{}.json", op.id),
            definition: replacement,
            input: None,
            mask: None,
            placement: None,
            export_to_input: None,
            input_to_export: None,
            alternatives: prepared
                .candidates
                .iter()
                .filter(|c| {
                    c.id != primary.id
                        && c.placement == placement
                        && c.decision != crate::CandidateDecision::Rejected
                })
                .map(|c| ReviewCandidate {
                    id: c.id,
                    label: c.label.clone(),
                })
                .collect(),
            warning: None,
            sources: None,
        };
        fs::write(
            directory.join(&review.replacement),
            serde_json::to_vec_pretty(&review.definition)?,
        )?;
        Ok(review)
    }

    fn project_patch(
        &self,
        export: &Delivery,
        directory: &Path,
        mapping: &Mapping,
        review: &mut ExportReviewPatch,
        order: usize,
        track: &mut Locations,
    ) -> Result<()> {
        let index = review.input_stage;
        let op = &export.revision.graph.operations[index];
        let stage = &export.stages[index];
        if stage.deformation_key != export.grid.deformation_key
            || stage.geometry.lens != export.stages.last().unwrap().geometry.lens
        {
            review.warning = Some("A later warp or lens correction prevents a reliable mask overlay. Use external evidence on the operation grid.".into());
        } else if !op.enabled || export.revision.graph.operation_strength(op) == 0. {
            review.warning = Some("This patch is disabled or has zero strength.".into());
        } else {
            let map = export_to_stage(mapping, stage)?;
            let (input, area, mask, sources) =
                self.export_patch_input(&export.photo, &export.revision, index, &export.stages)?;
            review.sources = sources;
            let (width, height) = (export.grid.width, export.grid.height);
            let panel = mapping.artifact;
            let name = format!("input-{}", op.id);
            resource::with_retained_bytes(mask.len() as u64, || {
                let mut input = geometry::warp(input, map, width, height, Resample::Bilinear)?;
                if panel != Rect::image(width, height) {
                    for (i, pixel) in input.pixels.iter_mut().enumerate() {
                        if !in_panel(panel, i as u32 % width, i as u32 / width) {
                            *pixel = [0.; 4];
                        }
                    }
                }
                inspection::publish(self, directory, &name, &input, Some(8))
            })?;
            review.input = Some(format!("{name}.png"));
            review.placement = Some(area);
            review.export_to_input = Some(map);
            review.input_to_export = Some(map.inverse()?);
            resource::check_bytes(mask.len() as u64 + 4 * u64::from(width) * u64::from(height))?;
            let projected = image::RgbImage::from_fn(width, height, |x, y| {
                if in_panel(panel, x, y)
                    && let Ok(point) = map.map(Point {
                        x: x as f64 + 0.5,
                        y: y as f64 + 0.5,
                    })
                    && point.x >= area.x as f64
                    && point.y >= area.y as f64
                    && point.x < (area.x + area.width) as f64
                    && point.y < (area.y + area.height) as f64
                {
                    return mask[(point.x as u32 - area.x, point.y as u32 - area.y)];
                }
                image::Rgb([0; 3])
            });
            let mask_name = format!("mask-{}.png", op.id);
            projected.save(directory.join(&mask_name))?;
            review.mask = Some(mask_name);
            if !track.add_boundaries(order, op.id, &projected) {
                review.warning = Some("No visible patch coverage on this export grid.".into());
            }
        }
        Ok(())
    }

    pub fn review_export(&self, path: &Path, options: ExportReviewOptions) -> Result<ExportReview> {
        if options.sheet_limit > 24 {
            return Err(Error::argument(
                "select at most 24 native comparison sheets",
            ));
        }
        let export = self.review_delivery(path)?;
        let baseline = options
            .baseline
            .as_deref()
            .map(|path| self.review_delivery(path))
            .transpose()?;
        if baseline
            .as_ref()
            .is_some_and(|prior| prior.grid != export.grid)
        {
            return Err(Error::argument(
                "baseline must share the photo, export dimensions, framing and deformation",
            ));
        }
        let indices = export.patch_indices(&options.operations)?;
        let single = (indices.len() == 1).then(|| export.revision.graph.operations[indices[0]].id);
        let mut track = Locations::new(&export.grid, &options, single, indices.len() > 1)?;
        let start_at_location = !track.locations.is_empty() || baseline.is_some();
        let output = options
            .output
            .clone()
            .unwrap_or_else(|| export.artifact.path.with_extension("review"));
        let package = inspection::Package::new(self, &output)?;
        let directory = package.directory();
        publish_delivery(self, directory, &export.artifact, "final")?;
        if let Some(prior) = &baseline {
            publish_delivery(self, directory, &prior.artifact, "previous")?;
        }
        let mapping = self.export_reference(&export, directory)?;
        let mut reviews = Vec::new();
        for (order, index) in indices.into_iter().enumerate() {
            let mut patch = self.review_patch_definition(&export, index, directory)?;
            self.project_patch(&export, directory, &mapping, &mut patch, order, &mut track)?;
            reviews.push(patch);
        }
        let mut review = ExportReview {
            viewer: package.path.join("index.html"),
            manifest: package.path.join("manifest.json"),
            job_id: export.job.id,
            revision_id: export.revision.id,
            artifact: export.artifact,
            options: export.job.plan.options,
            quality: export.job.plan.quality,
            previous_export: baseline.as_ref().map(|_| "previous.png".into()),
            baseline: baseline.map(|b| b.artifact),
            final_image: "final.png".into(),
            rendered_revision: "revision.png".into(),
            patches: reviews,
            sheets: vec![],
            coverage: track.coverage,
            start_at_location,
            inspection: ReviewLocations {
                grid: export.grid,
                locations: track.locations,
            },
        };
        review.sheets = sheets::write(directory, &review, options.sheet_limit)?;
        package.finish(&review)?;
        Ok(review)
    }
}

impl Delivery {
    fn patch_indices(&self, selected: &[Uuid]) -> Result<Vec<usize>> {
        let ops = &self.revision.graph.operations;
        let patches: Vec<_> = ops
            .iter()
            .enumerate()
            .filter(|(_, op)| {
                matches!(op.adjustment, Adjustment::ExternalPatch { .. })
                    && (if selected.is_empty() {
                        op.enabled && self.revision.graph.operation_strength(op) > 0.
                    } else {
                        selected.contains(&op.id)
                    })
            })
            .map(|(index, _)| index)
            .collect();
        if selected
            .iter()
            .any(|id| !patches.iter().any(|&i| ops[i].id == *id))
        {
            return Err(Error::argument(
                "select external patch IDs on the exported revision",
            ));
        }
        if patches.len() > 24 {
            return Err(Error::argument("select up to 24 patches with --operation"));
        }
        Ok(patches)
    }
}

const MAX_LOCATIONS: usize = 65_536;

#[derive(Debug, Serialize, JsonSchema)]
pub struct ReviewCoverage {
    pub tile_size: u32,
    pub columns: u32,
    #[schemars(
        description = "Row-major bitsets. Bit i denotes effective coverage by patch i somewhere in the tile."
    )]
    pub tiles: Vec<u32>,
}

impl ReviewCoverage {
    fn new(grid: &ReviewGrid) -> Self {
        let tile_size = 16;
        let columns = grid.width.div_ceil(tile_size);
        let rows = grid.height.div_ceil(tile_size);
        Self {
            tile_size,
            columns,
            tiles: vec![0; (columns * rows) as usize],
        }
    }

    fn mark(&mut self, order: usize, x: u32, y: u32) {
        self.tiles[(y / self.tile_size * self.columns + x / self.tile_size) as usize] |= 1 << order;
    }
}

struct Locations {
    locations: Vec<ReviewLocation>,
    coverage: Option<ReviewCoverage>,
    unassigned: Vec<usize>,
    seen: HashSet<(Option<Uuid>, [u32; 2])>,
}

impl Locations {
    fn new(
        grid: &ReviewGrid,
        options: &ExportReviewOptions,
        single: Option<Uuid>,
        multiple: bool,
    ) -> Result<Self> {
        let mut locations = match options.reuse_regions.as_deref() {
            Some(path) => {
                let saved: ReviewLocations = serde_json::from_reader(BufReader::new(
                    File::open(path)?.take(16 * 1024 * 1024),
                ))
                .map_err(|e| Error::argument(format!("invalid review locations: {e}")))?;
                if saved.grid != *grid {
                    return Err(Error::argument(
                        "saved locations require the same photo and export grid",
                    ));
                }
                saved.locations
            }
            None => vec![],
        };
        locations.extend(
            options
                .regions
                .iter()
                .copied()
                .map(|region| ReviewLocation {
                    region,
                    focus: None,
                    operation_id: single,
                    note: String::new(),
                }),
        );
        let bounds = Rect::image(grid.width, grid.height);
        if locations.len() > MAX_LOCATIONS || locations.iter().any(|l| !l.valid(bounds)) {
            return Err(Error::argument(
                "use up to 65536 valid export regions, focus points inside each region and notes up to 4096 bytes",
            ));
        }
        let seen: HashSet<_> = locations
            .iter()
            .map(|l| (l.operation_id, l.focus()))
            .collect();
        let unassigned = locations
            .iter()
            .enumerate()
            .filter_map(|(i, l)| l.operation_id.is_none().then_some(i))
            .collect();
        Ok(Self {
            locations,
            coverage: multiple.then(|| ReviewCoverage::new(grid)),
            unassigned,
            seen,
        })
    }

    fn add_boundaries(&mut self, order: usize, id: Uuid, projected: &image::RgbImage) -> bool {
        for &i in &self.unassigned {
            let location = &mut self.locations[i];
            let [x, y] = location.focus();
            let [_, green, blue] = projected[(x, y)].0;
            if green > 0 || blue > 0 {
                location.operation_id = Some(id);
                self.seen.insert((Some(id), [x, y]));
            }
        }
        let edges = boundary_regions(projected, |x, y| {
            if let Some(coverage) = &mut self.coverage {
                coverage.mark(order, x, y);
            }
        });
        let visible = !edges.is_empty();
        for (region, focus) in edges {
            if self.locations.len() == MAX_LOCATIONS {
                break;
            }
            if self.seen.insert((Some(id), focus)) {
                self.locations.push(ReviewLocation {
                    region,
                    focus: Some(focus),
                    operation_id: Some(id),
                    note: String::new(),
                });
            }
        }
        visible
    }
}

fn publish_delivery(
    project: &Project,
    directory: &Path,
    artifact: &Artifact,
    name: &str,
) -> Result<()> {
    let mut file = File::open(&artifact.path)?;
    let (_, raster) = color::decode(&mut file)?;
    if (raster.width, raster.height) != (artifact.width, artifact.height)
        || project::hash_file(&mut file)? != artifact.blake3
    {
        return Err(Error::source_modified(
            "the exported image changed during review",
        ));
    }
    inspection::publish(project, directory, name, &raster, Some(8))?;
    Ok(())
}

fn export_to_stage(mapping: &Mapping, stage: &Stage) -> Result<Homography> {
    let source = mapping
        .lens
        .map(|lens| lens.unit_to_corrected)
        .or(mapping.artifact_unit_to_source)
        .unwrap_or_else(|| Homography::rect(mapping.source));
    Ok(stage
        .geometry
        .pixels_to_source()?
        .inverse()?
        .multiply(source)
        .multiply(Homography::rect(mapping.artifact).inverse()?))
}

fn in_panel(panel: Rect, x: u32, y: u32) -> bool {
    (panel.x..panel.x + panel.width).contains(&(x as f64))
        && (panel.y..panel.y + panel.height).contains(&(y as f64))
}

fn boundary_regions(
    mask: &image::RgbImage,
    mut mark: impl FnMut(u32, u32),
) -> Vec<(PixelRegion, [u32; 2])> {
    const STEP: u32 = 256;
    let (width, height) = mask.dimensions();
    let columns = width.div_ceil(STEP);
    let mut cells = vec![None; (columns * height.div_ceil(STEP)) as usize];
    let level = |x, y| {
        let [red, green, blue] = mask[(x, y)].0;
        let weight = green.max(blue);
        if weight == 0 {
            0
        } else {
            1 + u8::from(weight >= 128) + 2 * u8::from(red > 0) + 4 * u8::from(blue > 0)
        }
    };
    for y in 0..height {
        for x in 0..width {
            let value = level(x, y);
            if value == 0 {
                continue;
            }
            mark(x, y);
            let cell = &mut cells[((y / STEP) * columns + x / STEP) as usize];
            if cell.is_some() {
                continue;
            }
            if x == 0
                || y == 0
                || x + 1 == width
                || y + 1 == height
                || value != level(x - 1, y)
                || value != level(x + 1, y)
                || value != level(x, y - 1)
                || value != level(x, y + 1)
            {
                *cell = Some((x, y));
            }
        }
    }
    let mut points: Vec<_> = cells.into_iter().flatten().collect();
    let mut output = Vec::new();
    let mut last = (0, 0);
    while let Some((i, _)) = points
        .iter()
        .enumerate()
        .min_by_key(|(_, (x, y))| x.abs_diff(last.0).pow(2) + y.abs_diff(last.1).pow(2))
    {
        let (x, y) = points.swap_remove(i);
        last = (x, y);
        let w = width.min(STEP * 2);
        let h = height.min(STEP * 2);
        let region = PixelRegion {
            x: x.saturating_sub(w / 2).min(width - w),
            y: y.saturating_sub(h / 2).min(height - h),
            width: w,
            height: h,
        };
        output.push((region, [x, y]));
    }
    output
}

#[test]
fn edge_navigation_preserves_focus_in_clipped_windows_and_inside_a_hole() {
    let mut mask = image::RgbImage::from_pixel(800, 800, image::Rgb([0, 255, 0]));
    mask[(385, 389)] = image::Rgb([255, 0, 0]);
    let edges = boundary_regions(&mask, |_, _| {});
    assert_eq!(edges[0].1, [0, 0]);
    assert_eq!(edges[1].1, [256, 0]);
    assert_eq!(edges[0].0, edges[1].0);
    assert!(edges.iter().any(|(_, p)| *p == [385, 388]));
    assert!(edges.iter().any(|(_, p)| p[0] == 799));
}

#[test]
fn overlapping_patches_use_exact_focus_for_sheets_and_nearby_coverage_for_clicks() {
    let grid = ReviewGrid {
        photo_id: Uuid::nil(),
        source_blake3: String::new(),
        transform_id: String::new(),
        deformation_key: None,
        width: 36,
        height: 12,
    };
    let options = ExportReviewOptions {
        regions: vec![PixelRegion {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        }],
        ..Default::default()
    };
    let mut track = Locations::new(&grid, &options, None, true).unwrap();
    let one = Uuid::from_u128(1);
    let two = Uuid::from_u128(2);
    let mut first = image::RgbImage::new(36, 12);
    first[(4, 4)] = image::Rgb([0, 255, 0]);
    first[(23, 4)] = image::Rgb([0, 0, 255]);
    track.add_boundaries(0, one, &first);
    let mut second = image::RgbImage::new(36, 12);
    second[(3, 4)] = image::Rgb([255, 255, 0]);
    second[(4, 4)] = image::Rgb([255, 0, 0]);
    second[(35, 0)] = image::Rgb([0, 255, 0]);
    track.add_boundaries(1, two, &second);
    assert_eq!(track.locations[0].operation_id, Some(one));
    assert_eq!(track.coverage.unwrap().tiles, [3, 1, 2]);
}
