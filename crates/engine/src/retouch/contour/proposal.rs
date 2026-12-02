use super::*;
use crate::PixelRegion;

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContourProposalRequest {
    pub subject: Uuid,
    pub region: ReshapeRegion,
    #[schemars(range(min = 8.0, max = 512.0))]
    pub radius: f32,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContourConflict {
    Attachment,
    NearbyLimb,
    OtherSubject,
    PriorDeformation,
    WeakVisibleEdge,
    UnqualifiedSilhouette,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ContourEdge {
    pub point: Point,
    pub evidence_seed: Point,
    pub inward_direction: [f64; 2],
    pub outward_direction: [f64; 2],
    pub influence: PixelRegion,
    pub native_edge_contrast_oklab: f32,
    pub native_search_offset_pixels: f64,
    pub conflicts: Vec<ContourConflict>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ContourProposals {
    pub photo: Uuid,
    pub revision: Uuid,
    pub subject: Uuid,
    pub analysis: Uuid,
    pub region: ReshapeRegion,
    pub axis: [Point; 2],
    pub anchors: Vec<Point>,
    pub segments: Vec<Vec<ContourEdge>>,
    pub suggested_protection_masks: Vec<Uuid>,
    pub silhouette_grid_step_pixels: f64,
    pub uncertainty: Vec<ContourConflict>,
}

fn silhouette_crossing(
    frame: Axis,
    along: f64,
    side: f64,
    extent: f64,
    step: f64,
    margin: &impl Fn(Point) -> f32,
    size: (u32, u32),
) -> Option<f64> {
    let mut previous = 0.0;
    let mut inside = false;
    for i in 0..=(extent / step).ceil() as u32 {
        let across = (f64::from(i) * step).min(extent);
        let point = frame.point(along, side * across);
        if !in_frame(point, size.0, size.1) {
            break;
        }
        let covered = margin(point) > 0.0;
        if inside && !covered {
            let (mut a, mut b) = (previous, across);
            for _ in 0..12 {
                let mid = (a + b) * 0.5;
                if margin(frame.point(along, side * mid)) > 0.0 {
                    a = mid;
                } else {
                    b = mid;
                }
            }
            return Some((a + b) * 0.5);
        }
        inside = covered;
        previous = across;
    }
    None
}

fn native_edge(
    input: &crate::color::Raster,
    frame: Axis,
    along: f64,
    guess: f64,
    window: u32,
) -> (Point, f64, f32) {
    let contrast = |across| {
        let mut difference = [0.0; 3];
        for tangent in [-2.0, 0.0, 2.0] {
            let sample = |step| {
                let p = frame.point(along + tangent / frame.length, across + step);
                crate::adjustment::oklab(super::super::rgb(super::super::sample(input, p)))
            };
            let (a, b) = (sample(-1.5), sample(1.5));
            for c in 0..3 {
                difference[c] += (a[c] - b[c]) / 3.0;
            }
        }
        difference.into_iter().map(|v| v * v).sum::<f32>().sqrt()
    };
    let mut best = (0, contrast(guess));
    let score = |offset: i32, contrast: f32| {
        contrast / (1.0 + offset.unsigned_abs() as f32 / window.max(1) as f32)
    };
    for offset in -(window as i32)..=window as i32 {
        let value = contrast(guess + f64::from(offset));
        if score(offset, value) > score(best.0, best.1) {
            best = (offset, value);
        }
    }
    let across = guess + f64::from(best.0);
    (frame.point(along, across), f64::from(best.0), best.1)
}

impl Project {
    pub fn propose_contour(
        &self,
        id: &str,
        selection: &Selection,
        request: ContourProposalRequest,
    ) -> Result<ContourProposals> {
        if !(8.0..=512.0).contains(&request.radius) {
            return Err(invalid(
                "contour proposal radius must be 8–512 source pixels",
            ));
        }
        let photo = self.photo(id)?;
        let revision = self.revision(id, selection)?;
        let inspection = self.inspect_subject(id, request.subject)?;
        let (analysis, index) = crate::vision::subject_in(&self.db, photo.id, request.subject)?;
        let subject = &analysis.subjects[index];
        let prefix = stages(&photo, &revision.graph)?;
        if prefix[0].key != analysis.input.stage_key
            || !super::super::native(prefix.last().unwrap().geometry)
            || matches!(
                subject.state,
                crate::RegionState::NotVisible | crate::RegionState::Ambiguous
            )
        {
            return Err(review(
                "contour proposals require current subject evidence on the native source grid",
            ));
        }
        let size = (photo.source.width, photo.source.height);
        let anatomy = Anatomy::from_subject(subject, inspection.laterality, request.region, size)?;
        let frame = Axis::new(anatomy.axis)?;
        let prior: Vec<_> = prior_warp_areas(&revision, size).collect();
        let (input, _) = self.render_prefix_scaled(&photo, revision.clone(), 0, None)?;
        let margin = crate::vision::subject_silhouette(self, subject, size)?;
        let grid_step = (f64::from(size.0) / f64::from(subject.mask_logits.width))
            .max(f64::from(size.1) / f64::from(subject.mask_logits.height));
        let window = (grid_step * 1.5).clamp(3.0, f64::from(request.radius).min(32.0)) as u32;
        let mut segments = Vec::new();
        let mut uncertainty = Vec::new();
        let across_limit = anatomy.width * 0.95;
        for side in [-1.0, 1.0] {
            if anatomy.side_sign.is_some_and(|required| side != required) {
                continue;
            }
            let mut segment = Vec::<ContourEdge>::new();
            for row in -2..=24 {
                let along = f64::from(row) / 20.0;
                let guess = if request.region == ReshapeRegion::Face {
                    // Hair can cover a cheek entirely in the person silhouette.
                    // Use the installed face mesh to seed the same native edge search.
                    anatomy
                        .outline
                        .iter()
                        .copied()
                        .filter_map(|point| {
                            let (position, across) = frame.project(point);
                            (across * side > 0.0 && (position - along).abs() <= 0.08)
                                .then_some(((position - along).abs(), across.abs()))
                        })
                        .min_by(|a, b| a.0.total_cmp(&b.0))
                        .map(|(_, across)| across)
                } else {
                    silhouette_crossing(
                        frame,
                        along,
                        side,
                        across_limit,
                        (grid_step * 0.5).clamp(1.0, 6.0),
                        &margin,
                        size,
                    )
                };
                let Some(guess) = guess.filter(|&across| {
                    anatomy.qualifies(request.region, frame.point(along, side * across), frame)
                }) else {
                    if !segment.is_empty() {
                        segments.push(std::mem::take(&mut segment));
                    }
                    continue;
                };
                let crossing = frame.point(along, side * guess);
                let (point, offset, contrast) =
                    native_edge(&input, frame, along, side * guess, window);
                let Some(influence) =
                    Area::bounds([point].into_iter(), f64::from(request.radius), size)
                else {
                    continue;
                };
                let mut conflicts = Vec::new();
                if !in_frame(point, size.0, size.1)
                    || !anatomy.qualifies(request.region, point, frame)
                {
                    conflicts.push(ContourConflict::UnqualifiedSilhouette);
                }
                if contrast < 0.018 {
                    conflicts.push(ContourConflict::WeakVisibleEdge);
                }
                if anatomy
                    .anchors
                    .iter()
                    .chain(&anatomy.axis)
                    .any(|&p| distance(p, point) <= f64::from(request.radius))
                {
                    conflicts.push(ContourConflict::Attachment);
                }
                if anatomy
                    .nearby_limbs
                    .iter()
                    .any(|&line| segment_distance(point, line) <= f64::from(request.radius) + 4.0)
                {
                    conflicts.push(ContourConflict::NearbyLimb);
                }
                if analysis.subjects.iter().any(|other| {
                    other.id != subject.id
                        && other
                            .bounds
                            .is_none_or(|bounds| influence.intersection(bounds.into()).is_some())
                }) {
                    conflicts.push(ContourConflict::OtherSubject);
                }
                if prior
                    .iter()
                    .any(|&area| influence.intersection(area).is_some())
                {
                    conflicts.push(ContourConflict::PriorDeformation);
                }
                if segment.last().is_some_and(|last| {
                    distance(last.point, point) > (0.12 * frame.length).max(12.0)
                }) {
                    segments.push(std::mem::take(&mut segment));
                }
                for conflict in &conflicts {
                    if !uncertainty.contains(conflict) {
                        uncertainty.push(*conflict);
                    }
                }
                segment.push(ContourEdge {
                    point,
                    evidence_seed: crossing,
                    inward_direction: frame.normal.map(|v| -side * v),
                    outward_direction: frame.normal.map(|v| side * v),
                    influence: influence.into(),
                    native_edge_contrast_oklab: contrast,
                    native_search_offset_pixels: offset,
                    conflicts,
                });
            }
            if !segment.is_empty() {
                segments.push(segment);
            }
        }
        if segments.is_empty() {
            uncertainty.push(ContourConflict::UnqualifiedSilhouette);
        }
        let suggested_protection_masks = inspection
            .regions
            .iter()
            .filter_map(|r| {
                use crate::Region::*;
                matches!(
                    r.region,
                    Hair | Eyes
                        | Eyelids
                        | Lips
                        | Neck
                        | Accessories
                        | SubjectLeftHand
                        | SubjectRightHand
                )
                .then_some(r.verified_mask)
                .flatten()
            })
            .collect();
        Ok(ContourProposals {
            photo: photo.id,
            revision: revision.id,
            subject: subject.id,
            analysis: analysis.id,
            region: request.region,
            axis: anatomy.axis,
            anchors: anatomy.anchors,
            segments,
            suggested_protection_masks,
            silhouette_grid_step_pixels: grid_step,
            uncertainty,
        })
    }
}
