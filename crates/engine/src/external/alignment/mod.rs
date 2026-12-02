mod evidence;
mod fit;
mod search;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Mapping, PixelRegion, Point, Project, Rect, Result, color::Raster, pipeline, resource,
};

use super::{
    ExternalAsset, ExternalMaskRole, ExternalPreparation, PatchTransform, invalid,
    patch::{candidate_content, luminance, portion},
    store, transform,
};

type XY = [f64; 2];

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AlignmentModel {
    Original,
    Translation,
    Similarity,
    AxisScale,
    Affine,
}

impl AlignmentModel {
    fn minimum(self) -> usize {
        match self {
            Self::Original => 0,
            Self::Translation => 1,
            Self::Similarity => 2,
            Self::AxisScale | Self::Affine => 3,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum AlignmentMode {
    #[default]
    Automatic,
    Manual {
        model: AlignmentModel,
        points: Vec<PatchControlPoint>,
    },
    Original,
    Inspect {
        transform: PatchTransform,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PatchControlPoint {
    /// Relative to the imported candidate's content rectangle, in oriented pixels.
    pub candidate: XY,
    /// Relative to the requested placement, in pinned-stage pixels.
    pub reference: XY,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalAlignmentRequest {
    pub preparation: Uuid,
    pub candidate: Uuid,
    pub placement: Option<PixelRegion>,
    #[serde(default)]
    pub mode: AlignmentMode,
    /// Crop-local pinned-stage rectangles. Intersect the prepared context mask.
    #[serde(default)]
    pub stable_regions: Vec<PixelRegion>,
    #[serde(default)]
    pub evidence: bool,
    #[serde(default = "half")]
    pub overlay_opacity: f32,
}

fn half() -> f32 {
    0.5
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AlignmentStatus {
    Qualified,
    LocalInconsistency,
    InsufficientContext,
    Ambiguous,
    UserSpecified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AlignmentRegionStatus {
    Consistent,
    Displaced,
    Unresolved,
    Excluded,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct AlignmentRegion {
    /// Placement-local bounds. Use the report's mapping for source coordinates.
    pub region: PixelRegion,
    pub source_center: Option<Point>,
    pub status: AlignmentRegionStatus,
    pub attempted: usize,
    pub matched: usize,
    pub median_residual_pixels: Option<f64>,
    pub median_offset_pixels: Option<XY>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct PatchCorrespondence {
    pub candidate: XY,
    pub reference: XY,
    pub source: Option<Point>,
    pub projected: XY,
    pub residual_pixels: f64,
    pub correlation: Option<f32>,
    pub inlier: bool,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct AlignmentProposal {
    pub model: Option<AlignmentModel>,
    pub transform: PatchTransform,
    pub inliers: usize,
    pub occupied_cells: usize,
    pub inlier_span: [f64; 2],
    pub rms_residual_pixels: Option<f64>,
    pub estimated_overlap: f64,
    pub correspondences: Vec<PatchCorrespondence>,
    pub regions: Vec<AlignmentRegion>,
    pub evidence: Option<AlignmentEvidence>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct AlignmentEvidence {
    pub artifact: ExternalAsset,
    pub panels: Vec<String>,
    pub panel_mappings: Vec<Mapping>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct ExternalAlignment {
    pub algorithm_version: u32,
    pub preparation: Uuid,
    pub candidate: Uuid,
    pub photo_id: Uuid,
    pub source_revision: Uuid,
    pub stage: usize,
    pub stage_key: String,
    pub placement: PixelRegion,
    pub content: PixelRegion,
    pub candidate_source: crate::SourceInfo,
    pub candidate_asset: ExternalAsset,
    pub mapping: Mapping,
    pub source_mapping_limitation: Option<String>,
    pub status: AlignmentStatus,
    pub reliable_proposal: Option<usize>,
    pub nominal_transform: PatchTransform,
    pub reference_image: ExternalAsset,
    pub proposals: Vec<AlignmentProposal>,
    pub limitations: Vec<String>,
}

#[derive(Clone, Copy)]
struct Pair {
    candidate: XY,
    reference: XY,
    score: Option<f32>,
}

fn distance([x, y]: XY, [u, v]: XY) -> f64 {
    (x - u).hypot(y - v)
}

fn point([x, y]: XY) -> Point {
    Point { x, y }
}

fn inside([x, y]: XY, r: PixelRegion) -> bool {
    x >= f64::from(r.x)
        && y >= f64::from(r.y)
        && x < f64::from(r.x) + f64::from(r.width)
        && y < f64::from(r.y) + f64::from(r.height)
}

fn local_rect(raster: &Raster) -> PixelRegion {
    PixelRegion {
        x: 0,
        y: 0,
        width: raster.width,
        height: raster.height,
    }
}

fn center(region: PixelRegion) -> XY {
    [
        f64::from(region.x) + f64::from(region.width) / 2.0,
        f64::from(region.y) + f64::from(region.height) / 2.0,
    ]
}

fn stable_context(
    project: &Project,
    prep: &ExternalPreparation,
    area: PixelRegion,
    regions: &[PixelRegion],
) -> Result<Vec<f32>> {
    let mut context = vec![1.0_f32; area.width as usize * area.height as usize];
    for role in [true, false] {
        for mask in prep
            .manifest
            .masks
            .iter()
            .filter(|m| matches!(m.role, ExternalMaskRole::Target) == role)
        {
            let samples = store::mask_samples(project, prep.id, &mask.asset)?;
            for (stable, mask) in context
                .iter_mut()
                .zip(portion(&samples, mask.asset.width, area))
            {
                if role {
                    *stable *= 1.0 - mask;
                } else {
                    *stable = stable.max(mask);
                }
            }
        }
    }
    if !regions.is_empty() {
        for (i, stable) in context.iter_mut().enumerate() {
            let x = i % area.width as usize + area.x as usize;
            let y = i / area.width as usize + area.y as usize;
            if !regions
                .iter()
                .any(|&r| inside([x as f64 + 0.5, y as f64 + 0.5], r))
            {
                *stable = 0.0;
            }
        }
    }
    Ok(context)
}

struct Registration<'a> {
    reference: &'a Raster,
    candidate: &'a Raster,
    stable: &'a [f32],
    nominal: PatchTransform,
    mapping: Option<&'a Mapping>,
    source_mapping_valid: bool,
    maximum_grid: usize,
}

impl Registration<'_> {
    fn grids(&self, max: usize) -> (search::Grid, search::Grid, PatchTransform) {
        let w = self.reference.width as usize;
        let h = self.reference.height as usize;
        let dim = |n: usize| (n * max / w.max(h).max(max)).max(1);
        let (width, height) = (dim(w), dim(h));
        let scale = PatchTransform::scale(width as f64 / w as f64, height as f64 / h as f64);
        (
            search::Grid::sample(self.reference, Some(self.stable), width, height),
            search::Grid::sample(self.candidate, None, width, height),
            scale,
        )
    }

    fn automatic(&self) -> (Vec<(AlignmentModel, PatchTransform)>, bool) {
        let (reference, candidate, scale) = self.grids(192);
        let features = reference.features(true);
        let radius =
            ((reference.width.max(reference.height) as f64 * 0.18).ceil() as i32).clamp(5, 34);
        let matches = search::matches(
            &reference,
            &candidate,
            &features,
            PatchTransform::IDENTITY,
            radius,
            true,
        );
        let size = [reference.width as f64, reference.height as f64];
        let ambiguous = matches.ambiguous >= 8 && matches.ambiguous > matches.pairs.len();
        let mut fits: Vec<_> = fit::consensus(&matches.pairs, 1.15, size)
            .into_iter()
            .take_while(|fit| fit.inliers >= 7)
            .map(|fit| (fit.model, scale.then(fit.matrix).then(scale.inverse())))
            .collect();
        if fits.is_empty() {
            return (fits, ambiguous);
        }
        for limit in [384, self.maximum_grid] {
            let (reference, candidate, scale) = self.grids(limit);
            let features = reference.features(false);
            let threshold = (1.35 * scale.matrix[0][0].max(scale.matrix[1][1])).max(0.54);
            fits.retain_mut(|(model, matrix)| {
                let prediction = scale.inverse().then(*matrix).then(scale);
                let pairs =
                    search::matches(&reference, &candidate, &features, prediction, 5, false);
                let Some(fit) = fit::refine(&pairs.pairs, prediction, threshold) else {
                    return false;
                };
                *model = fit.model;
                *matrix = scale.then(fit.matrix).then(scale.inverse());
                true
            });
        }
        fits.dedup_by(|(_, a), (_, b)| {
            fit::separation(
                *a,
                *b,
                f64::from(self.reference.width),
                f64::from(self.reference.height),
            ) < 2.0
        });
        (
            fits.into_iter()
                .take(3)
                .map(|(model, m)| (model, self.nominal.then(m)))
                .collect(),
            ambiguous,
        )
    }

    fn inspect(&self, transform: PatchTransform) -> (Vec<Pair>, Vec<XY>) {
        let (reference, candidate, scale) = self.grids(self.maximum_grid);
        let prediction = scale
            .inverse()
            .then(self.nominal.inverse())
            .then(transform)
            .then(scale);
        let inverse = prediction.inverse();
        let features: Vec<_> = reference
            .features(false)
            .into_iter()
            .filter(|&p| {
                let [x, y] = inverse.map(p);
                x >= 6.0
                    && y >= 6.0
                    && x < candidate.width as f64 - 6.0
                    && y < candidate.height as f64 - 6.0
            })
            .collect();
        let matches = search::matches(&reference, &candidate, &features, prediction, 8, false);
        let to_reference = scale.inverse();
        let to_content = to_reference.then(self.nominal.inverse());
        (
            matches
                .pairs
                .into_iter()
                .map(|p| Pair {
                    candidate: to_content.map(p.candidate),
                    reference: to_reference.map(p.reference),
                    score: p.score,
                })
                .collect(),
            features.into_iter().map(|p| to_reference.map(p)).collect(),
        )
    }

    fn proposal(
        &self,
        transform: PatchTransform,
        model: Option<AlignmentModel>,
        points: &[Pair],
        features: &[XY],
    ) -> AlignmentProposal {
        let threshold = self.threshold();
        let bounds = local_rect(self.reference);
        let mut squares = 0.0;
        let mut minimum = [f64::INFINITY; 2];
        let mut maximum = [f64::NEG_INFINITY; 2];
        let mut cells = [false; 16];
        let correspondences: Vec<_> = points
            .iter()
            .map(|p| {
                let projected = transform.map(p.candidate);
                let residual = distance(projected, p.reference);
                if residual <= threshold {
                    squares += residual * residual;
                    cells[cell(p.reference, bounds, 4)] = true;
                    for dim in 0..2 {
                        minimum[dim] = minimum[dim].min(p.reference[dim]);
                        maximum[dim] = maximum[dim].max(p.reference[dim]);
                    }
                }
                PatchCorrespondence {
                    candidate: p.candidate,
                    reference: p.reference,
                    projected,
                    source: self.source_point(p.reference),
                    residual_pixels: residual,
                    correlation: p.score,
                    inlier: residual <= threshold,
                }
            })
            .collect();
        let inliers = correspondences.iter().filter(|p| p.inlier).count();
        let regions = self.regions(&correspondences, features);
        let inverse = transform.inverse();
        let content = local_rect(self.candidate);
        let estimated_overlap = (0..4096)
            .filter(|i| {
                let p = [(i % 64) as f64 + 0.5, (i / 64) as f64 + 0.5];
                let [x, y] = inverse.map([
                    p[0] * f64::from(bounds.width) / 64.0,
                    p[1] * f64::from(bounds.height) / 64.0,
                ]);
                inside([x, y], content)
                    && self.candidate.pixels
                        [y as usize * self.candidate.width as usize + x as usize][3]
                        > 0.5
            })
            .count() as f64
            / 4096.0;
        AlignmentProposal {
            model,
            transform,
            inliers,
            occupied_cells: cells.into_iter().filter(|&v| v).count(),
            inlier_span: if inliers == 0 {
                [0.0; 2]
            } else {
                [
                    (maximum[0] - minimum[0]) / f64::from(bounds.width),
                    (maximum[1] - minimum[1]) / f64::from(bounds.height),
                ]
            },
            rms_residual_pixels: (inliers != 0).then(|| (squares / inliers as f64).sqrt()),
            estimated_overlap,
            correspondences,
            regions,
            evidence: None,
        }
    }

    fn source_point(&self, coordinates: XY) -> Option<Point> {
        if !self.source_mapping_valid {
            return None;
        }
        self.mapping?.map(point(coordinates), true).ok()
    }

    fn threshold(&self) -> f64 {
        1.55_f64.max(
            f64::from(self.reference.width.max(self.reference.height)) / self.maximum_grid as f64,
        )
    }

    fn regions(&self, points: &[PatchCorrespondence], attempted: &[XY]) -> Vec<AlignmentRegion> {
        let bounds = local_rect(self.reference);
        let grid = 6;
        (0..grid * grid)
            .filter_map(|index| {
                let x = (index % grid) as u32 * bounds.width / grid as u32;
                let y = (index / grid) as u32 * bounds.height / grid as u32;
                let width = (index % grid + 1) as u32 * bounds.width / grid as u32 - x;
                let height = (index / grid + 1) as u32 * bounds.height / grid as u32 - y;
                if width == 0 || height == 0 {
                    return None;
                }
                let region = PixelRegion {
                    x,
                    y,
                    width,
                    height,
                };
                let count = attempted
                    .iter()
                    .filter(|&&p| cell(p, bounds, grid) == index)
                    .count();
                let selected: Vec<_> = points
                    .iter()
                    .filter(|p| cell(p.reference, bounds, grid) == index)
                    .collect();
                let median = |field: fn(&PatchCorrespondence) -> f64| {
                    let mut values: Vec<_> = selected.iter().map(|p| field(p)).collect();
                    let middle = values.len() / 2;
                    (!values.is_empty())
                        .then(|| *values.select_nth_unstable_by(middle, f64::total_cmp).1)
                };
                let residual = median(|p| p.residual_pixels);
                let offset = median(|p| p.projected[0] - p.reference[0])
                    .zip(median(|p| p.projected[1] - p.reference[1]))
                    .map(|(x, y)| [x, y]);
                let any_context = (y..y + height).any(|v| {
                    let start = (v * bounds.width + x) as usize;
                    self.stable[start..start + width as usize]
                        .iter()
                        .any(|&w| w >= 0.5)
                });
                let status = if !any_context {
                    AlignmentRegionStatus::Excluded
                } else if selected.len() < 2 {
                    AlignmentRegionStatus::Unresolved
                } else if offset.is_some_and(|[x, y]| x.hypot(y) > self.threshold() * 1.2)
                    && residual.is_some_and(|r| r > self.threshold() * 1.2)
                {
                    AlignmentRegionStatus::Displaced
                } else if selected.len() * 3 < count
                    || residual.is_some_and(|r| r > self.threshold() * 1.2)
                {
                    AlignmentRegionStatus::Unresolved
                } else {
                    AlignmentRegionStatus::Consistent
                };
                Some(AlignmentRegion {
                    region,
                    source_center: self.source_point(center(region)),
                    status,
                    attempted: count,
                    matched: selected.len(),
                    median_residual_pixels: residual,
                    median_offset_pixels: offset,
                })
            })
            .collect()
    }
}

fn cell([x, y]: XY, bounds: PixelRegion, grid: usize) -> usize {
    let idx = |p, len| ((p * grid as f64 / f64::from(len)) as usize).min(grid - 1);
    idx(y, bounds.height) * grid + idx(x, bounds.width)
}

fn enough(proposal: &AlignmentProposal) -> bool {
    proposal.inliers >= 8
        && proposal.occupied_cells >= 3
        && proposal.inlier_span[0] >= 0.24
        && proposal.inlier_span[1] >= 0.24
        && proposal.estimated_overlap >= 0.56
        && proposal.inliers * 2 >= proposal.correspondences.len()
}

pub(super) fn review_regions(
    reference: &Raster,
    aligned: &Raster,
    stable: &[f32],
    support: &[f32],
) -> Vec<AlignmentRegion> {
    let reg = Registration {
        reference,
        candidate: aligned,
        stable,
        nominal: PatchTransform::IDENTITY,
        mapping: None,
        source_mapping_valid: false,
        maximum_grid: 384,
    };
    let (points, attempted) = reg.inspect(PatchTransform::IDENTITY);
    let proposal = reg.proposal(PatchTransform::IDENTITY, None, &points, &attempted);
    proposal
        .regions
        .into_iter()
        .filter(|tile| {
            let r = tile.region;
            tile.attempted >= 4
                && (r.y..r.y + r.height).any(|y| {
                    let i = (y * reference.width + r.x) as usize;
                    support[i..i + r.width as usize].iter().any(|&w| w >= 0.25)
                })
        })
        .collect()
}

impl Project {
    pub fn align_external(&self, request: ExternalAlignmentRequest) -> Result<ExternalAlignment> {
        let prep = self.external_preparation(request.preparation)?;
        let candidate = store::candidate(&prep, request.candidate)?;
        let crop = prep.manifest.crop;
        let placement = request.placement.unwrap_or(candidate.placement);
        let native_area = PixelRegion { x: 0, y: 0, ..crop };
        if !Rect::from(placement).fits(Rect::from(crop))
            || !(0.0..=1.0).contains(&request.overlay_opacity)
            || request.stable_regions.len() > 64
            || request
                .stable_regions
                .iter()
                .any(|&r| !Rect::from(r).fits(Rect::from(native_area)))
        {
            return Err(invalid(
                "invalid alignment placement, stable regions or overlay opacity",
            ));
        }
        let area = PixelRegion {
            x: placement.x - crop.x,
            y: placement.y - crop.y,
            ..placement
        };
        resource::check_bytes(
            32 * u64::from(crop.width) * u64::from(crop.height)
                + 32 * u64::from(candidate.asset.width) * u64::from(candidate.asset.height)
                + (if request.evidence { 164 } else { 20 })
                    * u64::from(area.width)
                    * u64::from(area.height)
                + 24_000_000,
        )?;
        let pinned = store::pixels(self, prep.id, &prep.pinned_input)?;
        let reference = if area == native_area {
            pinned
        } else {
            pipeline::region(&pinned, area)
        };
        let external = candidate_content(self, &prep, candidate)?;
        let stable = stable_context(self, &prep, area, &request.stable_regions)?;
        let mut mapping = prep.manifest.mapping.clone();
        let photo = self.photo(&prep.manifest.photo_id.to_string())?;
        let revision =
            crate::project::revision_in(&self.db, photo.id, prep.manifest.source_revision)?;
        let stages = crate::model::stages(&photo, &revision.graph)?;
        let geometry = stages[prep.manifest.stage].geometry;
        if placement != crop {
            mapping.artifact = Rect::image(geometry.width, geometry.height);
            if geometry.lens.is_none() {
                mapping.source = geometry.window;
            }
            pipeline::crop_mapping(&mut mapping, geometry, placement)?;
        }
        let nominal = transform::nominal(
            (external.width, external.height),
            placement.width,
            placement.height,
        );
        let reg = Registration {
            reference: &reference,
            candidate: &external,
            stable: &stable,
            nominal,
            mapping: Some(&mapping),
            source_mapping_valid: prep.manifest.deformation_key.is_none(),
            maximum_grid: 768,
        };
        let automatic = matches!(request.mode, AlignmentMode::Automatic);
        let mut repetitive = false;
        let mut proposals = match &request.mode {
            AlignmentMode::Manual { model, points } => {
                if points.len() > 512
                    || *model == AlignmentModel::Original
                    || points.len() < model.minimum()
                    || points.iter().any(|p| {
                        !inside(p.candidate, local_rect(&external))
                            || !inside(p.reference, local_rect(&reference))
                    })
                {
                    return Err(invalid("invalid manual control points or model"));
                }
                let points: Vec<_> = points
                    .iter()
                    .map(|p| Pair {
                        candidate: nominal.map(p.candidate),
                        reference: p.reference,
                        score: None,
                    })
                    .collect();
                let fitted = fit::fit(*model, &points)
                    .ok_or_else(|| invalid("manual control points are degenerate"))?;
                let transform = nominal.then(fitted);
                transform.validate()?;
                let points: Vec<_> = points
                    .into_iter()
                    .map(|p| Pair {
                        candidate: nominal.inverse().map(p.candidate),
                        ..p
                    })
                    .collect();
                let (mut observed, features) = reg.inspect(transform);
                observed.extend_from_slice(&points);
                vec![reg.proposal(transform, Some(*model), &observed, &features)]
            }
            mode => {
                let options = match *mode {
                    AlignmentMode::Automatic => {
                        let (options, ambiguous) = reg.automatic();
                        repetitive = ambiguous;
                        options
                    }
                    AlignmentMode::Original => vec![(AlignmentModel::Original, nominal)],
                    AlignmentMode::Inspect { transform } => {
                        transform.validate()?;
                        let (points, features) = reg.inspect(transform);
                        let mut proposal = reg.proposal(transform, None, &points, &features);
                        if request.evidence {
                            proposal.evidence = Some(evidence::render(
                                self,
                                prep.id,
                                &reg,
                                &proposal,
                                request.overlay_opacity,
                            )?);
                        }
                        return Ok(report(
                            &prep,
                            candidate,
                            placement,
                            mapping,
                            AlignmentStatus::UserSpecified,
                            vec![proposal],
                        ));
                    }
                    AlignmentMode::Manual { .. } => unreachable!(),
                };
                options
                    .into_iter()
                    .map(|(model, matrix)| {
                        let (points, features) = reg.inspect(matrix);
                        reg.proposal(matrix, Some(model), &points, &features)
                    })
                    .collect::<Vec<_>>()
            }
        };
        if automatic {
            proposals.sort_by(|a, b| enough(b).cmp(&enough(a)).then(b.inliers.cmp(&a.inliers)));
            // Always offer original placement as a comparison when there is no qualified fit.
            if proposals.is_empty() {
                let (points, features) = reg.inspect(nominal);
                proposals.push(reg.proposal(
                    nominal,
                    Some(AlignmentModel::Original),
                    &points,
                    &features,
                ));
            }
        }
        let best = &proposals[0];
        let distinct = |other: &AlignmentProposal| {
            // Compare outputs in native pixels, independent of the returned raster dimensions.
            fit::separation(
                best.transform,
                other.transform,
                f64::from(external.width),
                f64::from(external.height),
            ) > 3.0
        };
        let status = if !automatic {
            AlignmentStatus::UserSpecified
        } else if !enough(best) {
            if repetitive {
                AlignmentStatus::Ambiguous
            } else {
                AlignmentStatus::InsufficientContext
            }
        } else if proposals
            .iter()
            .skip(1)
            .any(|p| enough(p) && distinct(p) && p.inliers * 5 >= best.inliers * 4)
        {
            AlignmentStatus::Ambiguous
        } else if best.regions.iter().any(|tile| {
            tile.status == AlignmentRegionStatus::Displaced
                || (tile.status == AlignmentRegionStatus::Unresolved
                    && tile.attempted >= 8
                    && tile.matched == 0
                    && tile.region.x > 0
                    && tile.region.y > 0
                    && tile.region.x + tile.region.width < reference.width
                    && tile.region.y + tile.region.height < reference.height)
        }) {
            AlignmentStatus::LocalInconsistency
        } else {
            AlignmentStatus::Qualified
        };
        if request.evidence {
            for proposal in &mut proposals {
                proposal.evidence = Some(evidence::render(
                    self,
                    prep.id,
                    &reg,
                    proposal,
                    request.overlay_opacity,
                )?);
            }
        }
        Ok(report(
            &prep, candidate, placement, mapping, status, proposals,
        ))
    }
}

fn report(
    prep: &ExternalPreparation,
    candidate: &super::ExternalCandidate,
    placement: PixelRegion,
    mapping: Mapping,
    status: AlignmentStatus,
    proposals: Vec<AlignmentProposal>,
) -> ExternalAlignment {
    let mut limitations = vec![
        "Automatic fits are limited to moderate changes around the nominal placement. Matrix inputs use oriented content-local coordinates and outputs use placement-local coordinates.".into(),
        "Displaced stable texture supports a geometric discrepancy. Unresolved texture can also reflect a content change, occlusion, repetition or too little detail.".into(),
    ];
    if prep.masks.is_none() {
        limitations.push("No prepared modification mask was supplied. All opaque context is eligible, including edits that still correlate with the reference.".into());
    }
    match status {
        AlignmentStatus::InsufficientContext => limitations.push("No automatic fit met the inlier, spatial coverage and overlap requirements. An original-placement panel is evidence only.".into()),
        AlignmentStatus::Ambiguous => limitations.push("Repetitive features or distinct fits have competing correspondence evidence. Select additional stable context or use control points.".into()),
        AlignmentStatus::LocalInconsistency => limitations.push("The fit describes global placement with unresolved or displaced local structure. Inspect and restrict the mask before applying.".into()),
        _ => {}
    }
    ExternalAlignment {
        algorithm_version: 1,
        preparation: prep.id,
        candidate: candidate.id,
        photo_id: prep.manifest.photo_id,
        source_revision: prep.manifest.source_revision,
        stage: prep.manifest.stage,
        stage_key: prep.manifest.stage_key.clone(),
        placement,
        content: candidate.content,
        candidate_source: candidate.source.clone(),
        candidate_asset: candidate.asset.clone(),
        mapping,
        source_mapping_limitation: prep.manifest.deformation_key.as_ref().map(|_| {
            "The pinned stage follows a nonlinear warp without a verified source inverse. Use placement-local coordinates.".into()
        }),
        status,
        reliable_proposal: (status == AlignmentStatus::Qualified).then_some(0),
        nominal_transform: PatchTransform::scale(
            f64::from(placement.width) / f64::from(candidate.content.width),
            f64::from(placement.height) / f64::from(candidate.content.height),
        ),
        reference_image: prep.manifest.image.clone(),
        proposals,
        limitations,
    }
}
