mod proposal;

use schemars::JsonSchema;

pub use proposal::{ContourConflict, ContourEdge, ContourProposalRequest, ContourProposals};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Laterality, LocalMask, Operation, Photo, Point, Project, Result, Revision, Selection, Subject,
    model::stages,
    project::{check_expected, receipt, signature},
};

use super::{
    Area,
    brush::distance,
    in_frame, invalid,
    reshape::{
        BodySide, pose_anchor, prior_warp_areas, push_stroke, qualify_reshape, reshape_radius,
    },
    review,
};

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LegSegment {
    Thigh,
    LowerLeg,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReshapeRegion {
    Face,
    Waist,
    Leg { side: BodySide, segment: LegSegment },
    UpperArm { side: BodySide },
    Forearm { side: BodySide },
    Shoulder { side: BodySide },
    Hip { side: BodySide },
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "unit", rename_all = "snake_case", deny_unknown_fields)]
pub enum WidthTarget {
    Pixels { change: f32 },
    Percent { change: f32 },
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContourReshape {
    pub subject: Uuid,
    pub region: ReshapeRegion,
    /// Verified points on the visible outer edge in source pixels.
    #[schemars(length(min = 1, max = 5))]
    pub contour: Vec<Point>,
    /// Positive moves inward, negative moves outward. Omit for a width target.
    #[serde(default, skip_serializing_if = "is_zero")]
    #[schemars(range(min = -40.0, max = 40.0))]
    pub inward_pixels: f32,
    /// A signed width delta across two opposing points at the same cross section.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width_target: Option<WidthTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0.25, max = 256.0))]
    pub maximum_displacement: Option<f32>,
    #[schemars(range(min = 8.0, max = 512.0))]
    pub radius: f32,
    /// The reviewed area where surrounding visible pixels can transition.
    pub masks: LocalMask,
}

fn is_zero(value: &f32) -> bool {
    *value == 0.0
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContourGeometry {
    pub subject: Uuid,
    pub analysis: Uuid,
    pub region: ReshapeRegion,
    pub axis: [Point; 2],
    pub anchors: Vec<Point>,
    pub contour: Vec<Point>,
    pub requested_inward_pixels: f32,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ContourMeasurement {
    pub subject: Uuid,
    pub region: ReshapeRegion,
    pub requested_inward_pixels: f32,
    pub mean_inward_pixels: f64,
    pub minimum_inward_pixels: f64,
    pub maximum_inward_pixels: f64,
    pub maximum_anchor_motion_pixels: f64,
    pub before: Vec<Point>,
    pub after: Vec<Point>,
    pub anchors: Vec<Point>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<WidthMeasurement>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct WidthMeasurement {
    pub before_pixels: f64,
    pub after_pixels: f64,
    pub requested_change_pixels: f64,
    pub achieved_change_pixels: f64,
    pub requested_change_percent: f64,
    pub achieved_change_percent: f64,
}

#[derive(Clone, Copy)]
struct Axis {
    origin: Point,
    along: [f64; 2],
    normal: [f64; 2],
    length: f64,
}

impl Axis {
    fn new([origin, end]: [Point; 2]) -> Result<Self> {
        let length = distance(origin, end);
        if !length.is_finite() || length < 1.0 {
            return Err(review("reshape requires two distinct, visible axis points"));
        }
        let along = [(end.x - origin.x) / length, (end.y - origin.y) / length];
        Ok(Self {
            origin,
            along,
            normal: [-along[1], along[0]],
            length,
        })
    }

    fn point(self, along: f64, across: f64) -> Point {
        Point {
            x: self.origin.x + along * self.length * self.along[0] + across * self.normal[0],
            y: self.origin.y + along * self.length * self.along[1] + across * self.normal[1],
        }
    }

    fn local_width(self, points: &[Point]) -> Option<f64> {
        let [first, second] = points else { return None };
        let (a, x) = self.project(*first);
        let (b, y) = self.project(*second);
        (x * y < 0.0 && ((a - b) * self.length).abs() <= 3.0_f64.max(0.03 * self.length))
            .then_some((x - y).abs())
    }

    fn project(self, p: Point) -> (f64, f64) {
        let (dx, dy) = (p.x - self.origin.x, p.y - self.origin.y);
        (
            (dx * self.along[0] + dy * self.along[1]) / self.length,
            dx * self.normal[0] + dy * self.normal[1],
        )
    }
}

fn midpoint(a: Point, b: Point) -> Point {
    Point {
        x: (a.x + b.x) * 0.5,
        y: (a.y + b.y) * 0.5,
    }
}

impl ContourGeometry {
    pub(super) fn validate(&self) -> Result<()> {
        if !(1..=5).contains(&self.contour.len())
            || !(2..=64).contains(&self.anchors.len())
            || !(0.5..=40.0).contains(&self.requested_inward_pixels.abs())
            || self
                .axis
                .iter()
                .chain(&self.contour)
                .chain(&self.anchors)
                .any(|p| !p.x.is_finite() || !p.y.is_finite())
            || Axis::new(self.axis).is_err()
        {
            return Err(invalid("invalid measured contour geometry"));
        }
        Ok(())
    }

    pub(super) fn measure(
        &self,
        forward: impl Fn(Point) -> Result<Point>,
    ) -> Result<ContourMeasurement> {
        let axis = Axis::new(self.axis)?;
        let maximum_anchor_motion_pixels = self
            .anchors
            .iter()
            .chain(&self.axis)
            .map(|&p| forward(p).map(|q| distance(p, q)))
            .try_fold(0.0_f64, |maximum, motion| {
                motion.map(|motion| maximum.max(motion))
            })?;
        if maximum_anchor_motion_pixels > 0.15 {
            return Err(review(
                "the deformation moves a protected anatomical anchor",
            ));
        }
        let after = self
            .contour
            .iter()
            .copied()
            .map(forward)
            .collect::<Result<Vec<_>>>()?;
        let change: Vec<_> = self
            .contour
            .iter()
            .zip(&after)
            .map(|(&a, &b)| axis.project(a).1.abs() - axis.project(b).1.abs())
            .collect();
        let width = axis.local_width(&self.contour).map(|before_pixels| {
            let after_pixels = (axis.project(after[0]).1 - axis.project(after[1]).1).abs();
            let requested_change_pixels = -2.0 * f64::from(self.requested_inward_pixels);
            let achieved_change_pixels = after_pixels - before_pixels;
            WidthMeasurement {
                before_pixels,
                after_pixels,
                requested_change_pixels,
                achieved_change_pixels,
                requested_change_percent: 100.0 * requested_change_pixels / before_pixels,
                achieved_change_percent: 100.0 * achieved_change_pixels / before_pixels,
            }
        });
        Ok(ContourMeasurement {
            subject: self.subject,
            region: self.region,
            requested_inward_pixels: self.requested_inward_pixels,
            mean_inward_pixels: change.iter().sum::<f64>() / change.len() as f64,
            minimum_inward_pixels: change.iter().copied().fold(f64::INFINITY, f64::min),
            maximum_inward_pixels: change.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            maximum_anchor_motion_pixels,
            before: self.contour.clone(),
            after,
            anchors: self.anchors.clone(),
            width,
        })
    }
}

struct Anatomy {
    axis: [Point; 2],
    anchors: Vec<Point>,
    width: f64,
    outline: Vec<Point>,
    nearby_limbs: Vec<[Point; 2]>,
    side_sign: Option<f64>,
}

impl Anatomy {
    fn from_subject(
        subject: &Subject,
        laterality: Laterality,
        region: ReshapeRegion,
        size: (u32, u32),
    ) -> Result<Self> {
        let pose = |i| pose_anchor(subject, i).filter(|&p| in_frame(p, size.0, size.1));
        let required = |i| {
            pose(i)
                .ok_or_else(|| review("shape requires visible, confidently located pose landmarks"))
        };
        match region {
            ReshapeRegion::Face => {
                let face = |i| {
                    subject
                        .face_landmarks
                        .get(i)
                        .map(|p: &crate::Landmark| Point {
                            x: f64::from(p.x),
                            y: f64::from(p.y),
                        })
                        .filter(|&p| in_frame(p, size.0, size.1))
                        .ok_or_else(|| {
                            review("face reshaping requires a visible, complete face mesh")
                        })
                };
                let eyes = midpoint(face(33)?, face(263)?);
                let chin = face(152)?;
                let axis = Axis::new([eyes, chin])?;
                let (_, left) = axis.project(face(234)?);
                let (_, right) = axis.project(face(454)?);
                let (_, nose) = axis.project(face(1)?);
                let width = (right - left).abs();
                let balance = left.abs().min(right.abs()) / left.abs().max(right.abs());
                if left * right >= 0.0
                    || balance < 0.48
                    || nose.abs() > width * 0.16
                    || !(0.55..=1.55).contains(&(width / axis.length))
                {
                    return Err(review(
                        "profile or strongly turned faces require a verified frontal contour",
                    ));
                }
                let anchors = [
                    33, 133, 159, 145, 263, 362, 386, 374, 70, 107, 336, 300, 1, 4, 2, 61, 291, 13,
                    14, 152,
                ]
                .into_iter()
                .map(face)
                .collect::<Result<_>>()?;
                let outline = [
                    132, 58, 172, 136, 150, 176, 148, 377, 400, 378, 379, 397, 288, 361,
                ]
                .into_iter()
                .map(face)
                .collect::<Result<_>>()?;
                Ok(Self {
                    axis: [eyes, chin],
                    anchors,
                    width,
                    outline,
                    nearby_limbs: vec![],
                    side_sign: None,
                })
            }
            ReshapeRegion::Waist | ReshapeRegion::Shoulder { .. } | ReshapeRegion::Hip { .. } => {
                let (a, b, c, d) = (required(11)?, required(12)?, required(23)?, required(24)?);
                let axis = [midpoint(a, b), midpoint(c, d)];
                let frame = Axis::new(axis)?;
                let span = |l, r| (frame.project(l).1 - frame.project(r).1).abs();
                let (shoulders, hips) = (span(a, b), span(c, d));
                if shoulders.min(hips) < 0.25 * frame.length
                    || shoulders.min(hips) < 0.35 * shoulders.max(hips)
                    || (frame.project(a).1 - frame.project(b).1)
                        * (frame.project(c).1 - frame.project(d).1)
                        <= 0.0
                {
                    return Err(review(
                        "waist requires a distinguishable torso and hip axis",
                    ));
                }
                let side_sign = match region {
                    ReshapeRegion::Hip { side } | ReshapeRegion::Shoulder { side } => {
                        let n = side_index(side, laterality)?;
                        let joint = if matches!(region, ReshapeRegion::Hip { .. }) {
                            [c, d][n]
                        } else {
                            [a, b][n]
                        };
                        Some(frame.project(joint).1.signum())
                    }
                    _ => None,
                };
                let nearby_limbs = [[13, 15], [14, 16]]
                    .into_iter()
                    .filter_map(|[i, j]| Some([pose(i)?, pose(j)?]))
                    .collect();
                Ok(Self {
                    axis,
                    anchors: vec![a, b, c, d],
                    width: shoulders.max(hips),
                    outline: vec![],
                    nearby_limbs,
                    side_sign,
                })
            }
            ReshapeRegion::Leg { side, segment } => {
                let n = side_index(side, laterality)?;
                let [start, end] = match segment {
                    LegSegment::Thigh => [23, 25],
                    LegSegment::LowerLeg => [25, 27],
                };
                let axis = [required(start + n)?, required(end + n)?];
                let length = Axis::new(axis)?.length;
                let other = n ^ 1;
                let nearby_limbs = [[23, 25], [25, 27]]
                    .into_iter()
                    .filter_map(|[i, j]| Some([pose(i + other)?, pose(j + other)?]))
                    .collect();
                let mut anchors = axis.to_vec();
                anchors.extend(
                    [23, 25, 27]
                        .into_iter()
                        .flat_map(|i| [pose(i + n), pose(i + other)])
                        .flatten(),
                );
                Ok(Self {
                    axis,
                    anchors,
                    width: length,
                    outline: vec![],
                    nearby_limbs,
                    side_sign: None,
                })
            }
            ReshapeRegion::UpperArm { side } | ReshapeRegion::Forearm { side } => {
                let n = side_index(side, laterality)?;
                let [start, end] = if matches!(region, ReshapeRegion::UpperArm { .. }) {
                    [11, 13]
                } else {
                    [13, 15]
                };
                let axis = [required(start + n)?, required(end + n)?];
                let width = Axis::new(axis)?.length;
                let other = n ^ 1;
                let nearby_limbs = [[11, 13], [13, 15]]
                    .into_iter()
                    .filter_map(|[a, b]| Some([pose(a + other)?, pose(b + other)?]))
                    .collect();
                let mut anchors = axis.to_vec();
                anchors.extend(
                    [11, 13, 15, 17, 19, 21]
                        .into_iter()
                        .filter_map(|i| pose(i + n)),
                );
                Ok(Self {
                    axis,
                    anchors,
                    width,
                    outline: vec![],
                    nearby_limbs,
                    side_sign: None,
                })
            }
        }
    }

    fn qualifies(&self, region: ReshapeRegion, point: Point, frame: Axis) -> bool {
        let (length, offset) = frame.project(point);
        if self.side_sign.is_some_and(|side| side * offset <= 0.0) {
            return false;
        }
        let offset = offset.abs() / self.width;
        match region {
            ReshapeRegion::Face => {
                (0.35..=0.96).contains(&length)
                    && (0.13..=0.64).contains(&offset)
                    && self
                        .outline
                        .windows(2)
                        .filter(|pair| distance(pair[0], pair[1]) < self.width * 0.30)
                        .any(|pair| {
                            segment_distance(point, [pair[0], pair[1]]) <= self.width * 0.07
                        })
            }
            ReshapeRegion::Waist => {
                (0.49..=0.95).contains(&length) && (0.24..=0.85).contains(&offset)
            }
            ReshapeRegion::Shoulder { .. } => {
                (-0.10..=0.23).contains(&length) && (0.40..=0.85).contains(&offset)
            }
            ReshapeRegion::Hip { .. } => {
                (0.74..=1.20).contains(&length) && (0.30..=0.85).contains(&offset)
            }
            ReshapeRegion::UpperArm { .. } | ReshapeRegion::Forearm { .. } => {
                (0.18..=0.82).contains(&length) && (0.035..=0.32).contains(&offset)
            }
            ReshapeRegion::Leg { segment, .. } => {
                (0.18..=0.82).contains(&length)
                    && (0.035..=match segment {
                        LegSegment::Thigh => 0.40,
                        LegSegment::LowerLeg => 0.30,
                    })
                        .contains(&offset)
            }
        }
    }
}

fn side_index(side: BodySide, laterality: Laterality) -> Result<usize> {
    if laterality == Laterality::Unknown {
        return Err(review("reshape requires confirmed anatomical laterality"));
    }
    Ok(usize::from(side == BodySide::Right) ^ usize::from(laterality == Laterality::Swap))
}

pub(super) fn segment_distance(point: Point, [a, b]: [Point; 2]) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let fraction = (((point.x - a.x) * dx + (point.y - a.y) * dy) / (dx * dx + dy * dy).max(1e-9))
        .clamp(0.0, 1.0);
    distance(
        point,
        Point {
            x: a.x + fraction * dx,
            y: a.y + fraction * dy,
        },
    )
}

impl Project {
    pub fn reshape_contour(
        &mut self,
        id: &str,
        input: ContourReshape,
        expected: Option<Uuid>,
        request: Option<&str>,
    ) -> Result<Revision> {
        let key = signature("retouch reshape", &(id, &input, expected))?;
        if let Some(saved) = receipt(&self.db, request, &key)? {
            return Ok(saved);
        }
        let photo = self.photo(id)?;
        check_expected(&photo, expected)?;
        let revision = self.revision(id, &Selection::Revision(photo.current_revision))?;
        let subject = input.subject;
        let (operation, laterality) = self.qualify_contour(&photo, &revision, input)?;
        self.commit_qualified_reshape(revision, operation, subject, laterality, &key, request)
    }

    pub(crate) fn qualify_contour(
        &self,
        photo: &Photo,
        revision: &Revision,
        input: ContourReshape,
    ) -> Result<(Operation, Laterality)> {
        if !(1..=5).contains(&input.contour.len())
            || !(8.0..=512.0).contains(&input.radius)
            || input
                .maximum_displacement
                .is_some_and(|limit| !(0.25..=256.0).contains(&limit))
            || (input.width_target.is_some() && input.inward_pixels != 0.0)
        {
            return Err(invalid(
                "reshape needs 1–5 contour points, an 8–512 px radius, and either a contour shift or a width target",
            ));
        }
        let inspection = self.inspect_subject(&photo.id.to_string(), input.subject)?;
        let (analysis, index) = crate::vision::subject_in(&self.db, photo.id, input.subject)?;
        let subject = &analysis.subjects[index];
        if stages(photo, &revision.graph)?[0].key != analysis.input.stage_key
            || matches!(
                subject.state,
                crate::RegionState::NotVisible | crate::RegionState::Ambiguous
            )
        {
            return Err(review(
                "reshape requires a current, identifiable subject on the developed source",
            ));
        }
        let size = (photo.source.width, photo.source.height);
        let anatomy = Anatomy::from_subject(subject, inspection.laterality, input.region, size)?;
        let frame = Axis::new(anatomy.axis)?;
        let inward_pixels = if let Some(target) = input.width_target {
            let width = frame.local_width(&input.contour).ok_or_else(|| {
                review("width targets need two opposing contour points at the same cross section")
            })?;
            let change = match target {
                WidthTarget::Pixels { change } => f64::from(change),
                WidthTarget::Percent { change } => width * f64::from(change) / 100.0,
            };
            (-0.5 * change) as f32
        } else {
            input.inward_pixels
        };
        let amount = f64::from(inward_pixels);
        if !(0.5..=40.0).contains(&inward_pixels.abs()) || inward_pixels.abs() > 0.18 * input.radius
        {
            return Err(invalid(
                "reshape requires 0.5–40 px movement per side and at most 18% of radius",
            ));
        }
        if amount.abs() > anatomy.width * 0.055 {
            return Err(review(
                "requested contour movement is too large for the landmark span; reduce the inward distance",
            ));
        }
        let prior: Vec<_> = prior_warp_areas(revision, size).collect();
        let mut strokes = Vec::new();
        for (i, &point) in input.contour.iter().enumerate() {
            let radius = reshape_radius(&input.contour, i, input.radius, inward_pixels)?;
            if !in_frame(point, size.0, size.1) || !anatomy.qualifies(input.region, point, frame) {
                return Err(review(
                    "point is outside the qualified anatomical contour; check the selected region and the native image",
                ));
            }
            let (_, across) = frame.project(point);
            let vector = frame.normal.map(|v| (-across.signum() * amount * v) as f32);
            let center = Point {
                x: point.x + f64::from(vector[0]),
                y: point.y + f64::from(vector[1]),
            };
            if anatomy
                .nearby_limbs
                .iter()
                .any(|&segment| segment_distance(center, segment) <= f64::from(radius) + 4.0)
            {
                return Err(review(
                    "reshape influence intersects another limb; choose a visible, separate contour",
                ));
            }
            let support = Area::bounds(
                std::iter::once(center),
                f64::from(radius) + amount.abs() + 4.0,
                size,
            )
            .ok_or_else(|| review("reshape influence is outside the source"))?;
            if prior.iter().any(|area| {
                support.intersection(*area).is_some()
                    || anatomy
                        .anchors
                        .iter()
                        .chain(&anatomy.axis)
                        .any(|p| area.index(p.x.floor() as u32, p.y.floor() as u32).is_some())
            }) {
                return Err(review(
                    "an earlier liquify edit intersects the contour or its landmark anchors; review the already edited geometry",
                ));
            }
            if analysis.subjects.iter().any(|other| {
                other.id != input.subject
                    && other
                        .bounds
                        .is_none_or(|bounds| support.intersection(bounds.into()).is_some())
            }) {
                return Err(review(
                    "reshape influence overlaps another subject's possible coverage",
                ));
            }
            strokes.push(push_stroke(center, vector, radius));
        }
        let geometry = ContourGeometry {
            subject: input.subject,
            analysis: analysis.id,
            region: input.region,
            axis: anatomy.axis,
            anchors: anatomy.anchors,
            contour: input.contour,
            requested_inward_pixels: inward_pixels,
        };
        let operation = qualify_reshape(
            self,
            photo,
            revision,
            strokes,
            super::reshape::AnatomyGeometry::Contour(geometry),
            input.masks,
            input.maximum_displacement,
        )?;
        Ok((operation, inspection.laterality))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DetectionSource, EvidenceGrid, Landmark, RegionState, SubjectPrompt};

    fn landmark(x: f32, y: f32) -> Landmark {
        Landmark {
            x,
            y,
            z: 0.0,
            visibility: Some(1.0),
            presence: Some(1.0),
        }
    }

    fn frontal_subject() -> Subject {
        let mut face_landmarks = vec![landmark(60.0, 60.0); 468];
        for (i, x, y) in [
            (33, 40.0, 40.0),
            (263, 80.0, 40.0),
            (152, 60.0, 110.0),
            (234, 25.0, 65.0),
            (454, 95.0, 65.0),
            (172, 32.0, 78.0),
            (136, 36.0, 82.0),
            (397, 88.0, 78.0),
            (379, 84.0, 82.0),
        ] {
            face_landmarks[i] = landmark(x, y);
        }
        let mut pose_landmarks = vec![landmark(60.0, 60.0); 33];
        for (i, x, y) in [
            (11, 95.0, 44.0),
            (12, 25.0, 44.0),
            (23, 78.0, 144.0),
            (24, 42.0, 144.0),
            (25, 84.0, 224.0),
            (26, 36.0, 224.0),
            (27, 82.0, 300.0),
            (28, 34.0, 300.0),
        ] {
            pose_landmarks[i] = landmark(x, y);
        }
        Subject {
            id: Uuid::new_v4(),
            bounds: None,
            prompt: SubjectPrompt {
                bounds: None,
                positive: vec![],
                negative: vec![],
            },
            detection: DetectionSource::Pose,
            predicted_iou: 1.0,
            decoder_ms: 0,
            mask_logits: EvidenceGrid {
                blake3: String::new(),
                width: 1,
                height: 1,
                channels: 1,
            },
            face_landmarks,
            pose_landmarks,
            overlaps: vec![],
            state: RegionState::NeedsReview,
        }
    }

    #[test]
    fn mapped_recipe_qualifies_and_reuses_a_face_slot_and_rejects_missing_or_foreign_mappings() {
        use crate::{
            AnalysisTiming, ExecutionProvider, ImportMode, MaskStage, MissingRegionPolicy, Preset,
            PresetSync, PresetTarget, Project, RecipeReshapeArea, RecipeReshapeMapping,
            RecipeReshapeSlot, Rect, ResolveSelection, SelectionDefinition, SemanticPresetSync,
            VisionAnalysis, VisionConfig, VisionInstallation, model::base_stage,
        };
        use rusqlite::params;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("face.orp");
        Project::create(&root, None).unwrap();
        let mut project = Project::open(&root).unwrap();
        let image = dir.path().join("face.png");
        image::RgbImage::from_fn(240, 640, |x, y| {
            image::Rgb([100 + (x % 100) as u8, 100 + (y % 100) as u8, 130])
        })
        .save(&image)
        .unwrap();
        let photo = project
            .import(std::slice::from_ref(&image), ImportMode::Copy, None)
            .unwrap()
            .remove(0);
        let other = project
            .import(&[image], ImportMode::Copy, None)
            .unwrap()
            .remove(0);
        let stage = base_stage(&photo, None);
        let mut subject = frontal_subject();
        for point in subject
            .face_landmarks
            .iter_mut()
            .chain(&mut subject.pose_landmarks)
        {
            point.x *= 2.0;
            point.y *= 2.0;
        }
        let logits = (0..256 * 256)
            .flat_map(|i| {
                let x = (f64::from(i % 256) + 0.5) * 240.0 / 256.0;
                let margin = ((x - 66.0).min(174.0 - x)).clamp(-8.0, 8.0) as f32;
                margin.to_le_bytes()
            })
            .collect::<Vec<_>>();
        let blake3 = blake3::hash(&logits).to_string();
        let evidence = root.join("vision-v1");
        std::fs::create_dir_all(&evidence).unwrap();
        std::fs::write(evidence.join(&blake3), logits).unwrap();
        subject.mask_logits = EvidenceGrid {
            blake3,
            width: 256,
            height: 256,
            channels: 1,
        };
        let subject_id = subject.id;
        let analysis = VisionAnalysis {
            version: 1,
            id: Uuid::new_v4(),
            photo_id: photo.id,
            source_blake3: photo.asset_hash.clone(),
            width: 240,
            height: 640,
            input: MaskStage {
                revision_id: photo.initial_revision,
                stage: 0,
                stage_key: stage.key,
                transform_id: stage.transform_id,
            },
            installation: VisionInstallation {
                id: Uuid::new_v4(),
                config: VisionConfig {
                    worker: Default::default(),
                    models: Default::default(),
                    litert: Default::default(),
                    onnx: Default::default(),
                    mediapipe: Default::default(),
                    provider: ExecutionProvider::Cpu,
                },
                worker_sha256: String::new(),
                models: vec![],
                runtimes: vec![],
            },
            inference_image: [240, 640],
            timing: AnalysisTiming {
                prepare_ms: 0,
                worker_ms: 0,
                peak_worker_rss_bytes: 0,
                landmark_ms: 0,
                semantic_ms: 0,
                sam_ms: 0,
                sam_encoder_ms: None,
            },
            models_used: vec![],
            semantic_margins: subject.mask_logits.clone(),
            subjects: vec![subject],
            unassigned_faces: vec![],
            unassigned_poses: vec![],
            warnings: vec![],
        };
        project
            .db
            .execute(
                "INSERT INTO vision_analyses VALUES (?1,?2,?1,?3)",
                params![
                    analysis.id.to_string(),
                    photo.id.to_string(),
                    serde_json::to_string(&analysis).unwrap()
                ],
            )
            .unwrap();
        project
            .db
            .execute(
                "INSERT INTO vision_subjects VALUES (?1,?2,?3)",
                params![
                    subject_id.to_string(),
                    photo.id.to_string(),
                    analysis.id.to_string()
                ],
            )
            .unwrap();

        #[cfg(any(target_vendor = "apple", target_os = "linux"))]
        let mut project = {
            drop(project);
            let options = crate::CleanupOptions {
                categories: std::collections::BTreeSet::from([crate::StorageCategory::Orphans]),
                ..Default::default()
            };
            let plan = Project::plan_cleanup(&root, &options).unwrap();
            assert_eq!(
                plan.storage.categories[&crate::StorageCategory::SemanticAnalysis]
                    .usage
                    .files,
                1
            );
            assert_eq!(plan.storage.eligible.files, 0);
            let result =
                Project::clean_storage(&root, &options, plan.plan_id.as_deref().unwrap()).unwrap();
            assert!(result.integrity.is_some());
            Project::open(&root).unwrap()
        };

        let proposals = project
            .propose_contour(
                &photo.short_id,
                &Selection::Current,
                ContourProposalRequest {
                    subject: subject_id,
                    region: ReshapeRegion::Face,
                    radius: 14.0,
                },
            )
            .unwrap();
        assert_eq!(proposals.revision, photo.initial_revision);
        assert!(!proposals.segments.is_empty());
        assert!(
            proposals
                .segments
                .iter()
                .flatten()
                .all(|edge| edge.inward_direction[0].abs() > 0.99)
        );
        assert_eq!(
            project.photo(&photo.short_id).unwrap().current_revision,
            photo.initial_revision
        );

        let mask = project
            .resolve_mask(
                &photo.short_id,
                ResolveSelection {
                    name: None,
                    definition: SelectionDefinition::Rectangle {
                        rect: Rect {
                            x: 38.0,
                            y: 135.0,
                            width: 55.0,
                            height: 52.0,
                        },
                    },
                    revision: Selection::Original,
                    stage: None,
                    amend: None,
                    expect_revision: None,
                },
                None,
            )
            .unwrap()
            .mask
            .id;
        let area = RecipeReshapeArea::Contour {
            region: ReshapeRegion::Face,
        };
        let slot = Uuid::new_v4();
        let preset = Preset {
            version: 1,
            id: Uuid::new_v4(),
            edition: 1,
            name: "Test mapped face".into(),
            items: vec![],
            reshapes: vec![RecipeReshapeSlot {
                slot_id: slot,
                area,
            }],
        };
        project.preset_import(preset.clone(), None, None).unwrap();
        let mapping = RecipeReshapeMapping {
            photo: photo.id,
            slot,
            subject: subject_id,
            contour: vec![Point { x: 66.0, y: 160.0 }],
            inward_pixels: 1.0,
            radius: 12.0,
            masks: LocalMask {
                target: mask,
                exclusions: vec![],
                protections: vec![],
                use_frozen: false,
                accept_review: false,
            },
        };
        let mut request = SemanticPresetSync {
            targets: vec![
                PresetTarget {
                    photo: photo.short_id.clone(),
                    expect_revision: None,
                },
                PresetTarget {
                    photo: other.short_id.clone(),
                    expect_revision: None,
                },
            ],
            sync: PresetSync::default(),
            missing: MissingRegionPolicy::Skip,
            reshape_mappings: vec![mapping.clone()],
        };
        let first = project
            .preset_synchronize(preset.id, None, &request, None)
            .unwrap();
        assert!(first[0].issues.is_empty(), "{:#?}", first[0].issues);
        assert_eq!(first[0].revision.graph.operations.len(), 1);
        assert_eq!(first[1].issues[0].reshape_area, Some(area));
        assert_eq!(first[1].revision.id, other.initial_revision);
        let op = first[0].revision.graph.operations[0].id;
        let measurement = project
            .retouch_report(&photo.short_id, &Selection::Current, op)
            .unwrap();
        assert!(measurement.warp.unwrap().anatomy.is_some());
        request.reshape_mappings.push(RecipeReshapeMapping {
            photo: other.id,
            ..mapping
        });
        let repeat = project
            .preset_synchronize(preset.id, None, &request, None)
            .unwrap();
        assert_eq!(repeat[0].revision.id, first[0].revision.id);
        assert_eq!(repeat[0].revision.graph.operations[0].id, op);
        assert_eq!(repeat[1].revision.id, other.initial_revision);
        assert_eq!(repeat[1].issues[0].code, crate::ErrorCode::NotFound);
        request.reshape_mappings[0].inward_pixels = 1.4;
        request.missing = MissingRegionPolicy::Reject;
        assert!(
            project
                .preset_synchronize(preset.id, None, &request, None)
                .is_err()
        );
        assert_eq!(
            project.photo(&photo.short_id).unwrap().current_revision,
            first[0].revision.id
        );
        request.missing = MissingRegionPolicy::Skip;
        let updated = project
            .preset_synchronize(preset.id, None, &request, None)
            .unwrap();
        assert_ne!(updated[0].revision.id, first[0].revision.id);
        assert_eq!(updated[0].revision.graph.operations[0].id, op);
        let first_mapping = request.reshape_mappings[0].clone();
        request.reshape_mappings.clear();
        let missing = project
            .preset_synchronize(preset.id, None, &request, None)
            .unwrap();
        assert_eq!(missing[0].revision.id, updated[0].revision.id);
        assert!(missing[0].revision.graph.operations[0].enabled);

        let other_mask = project
            .resolve_mask(
                &photo.short_id,
                ResolveSelection {
                    name: None,
                    definition: SelectionDefinition::Rectangle {
                        rect: Rect {
                            x: 147.0,
                            y: 135.0,
                            width: 55.0,
                            height: 52.0,
                        },
                    },
                    revision: Selection::Original,
                    stage: None,
                    amend: None,
                    expect_revision: None,
                },
                None,
            )
            .unwrap()
            .mask
            .id;
        let second_slot = Uuid::new_v4();
        let mut edition = preset.clone();
        edition.edition = 2;
        edition.reshapes.push(RecipeReshapeSlot {
            slot_id: second_slot,
            area,
        });
        project
            .preset_import(edition.clone(), Some(1), None)
            .unwrap();
        request.targets.truncate(1);
        request.reshape_mappings = vec![
            first_mapping.clone(),
            RecipeReshapeMapping {
                slot: second_slot,
                contour: vec![Point { x: 174.0, y: 160.0 }],
                masks: LocalMask {
                    target: other_mask,
                    use_frozen: true,
                    ..first_mapping.masks
                },
                ..first_mapping
            },
        ];
        let both = project
            .preset_synchronize(preset.id, None, &request, None)
            .unwrap();
        assert!(both[0].issues.is_empty(), "{:#?}", both[0].issues);
        let ops: Vec<_> = both[0]
            .revision
            .graph
            .operations
            .iter()
            .map(|op| op.id)
            .collect();
        assert_eq!(ops.len(), 2);

        // Reordering the recipe definition leaves existing operation positions intact.
        edition.edition = 3;
        edition.reshapes.reverse();
        project.preset_import(edition, Some(2), None).unwrap();
        request.reshape_mappings[0].inward_pixels = 1.2;
        request.reshape_mappings[1].inward_pixels = 1.6;
        let revised = project
            .preset_synchronize(preset.id, None, &request, None)
            .unwrap();
        assert!(revised[0].issues.is_empty(), "{:#?}", revised[0].issues);
        assert_ne!(revised[0].revision.id, both[0].revision.id);
        let revised_ops: Vec<_> = revised[0]
            .revision
            .graph
            .operations
            .iter()
            .map(|op| op.id)
            .collect();
        assert_eq!(revised_ops, ops);
        for op in ops {
            assert!(
                project
                    .retouch_report(&photo.short_id, &Selection::Current, op)
                    .unwrap()
                    .warp
                    .unwrap()
                    .anatomy
                    .is_some()
            );
        }

        request.reshape_mappings.truncate(1);
        request.reshape_mappings[0].inward_pixels = 1.5;
        let error = project
            .preset_synchronize(preset.id, None, &request, None)
            .unwrap_err();
        assert_eq!(error.code, crate::ErrorCode::StaleRetouch);
        assert_eq!(
            project.photo(&photo.short_id).unwrap().current_revision,
            revised[0].revision.id
        );

        let accepted = &revised[0].revision;
        let target = project
            .resolve_mask(
                &photo.short_id,
                ResolveSelection {
                    name: None,
                    revision: Selection::Revision(accepted.id),
                    stage: Some(2),
                    definition: SelectionDefinition::Rectangle {
                        rect: Rect {
                            x: 173.0,
                            y: 159.0,
                            width: 1.0,
                            height: 3.0,
                        },
                    },
                    amend: None,
                    expect_revision: None,
                },
                None,
            )
            .unwrap()
            .mask
            .id;
        let exposure: crate::ExposureRepair = serde_json::from_value(serde_json::json!({
            "reshape": accepted.graph.operations[1].id,
            "strokes": [{"id": Uuid::new_v4(), "brush": {"radius": 1.5},
                         "path": [{"x": 173.5, "y": 160.5}]}],
            "masks": {"target": target}
        }))
        .unwrap();
        let repaired = project
            .repair_reshape_exposure(
                &photo.short_id,
                exposure.clone(),
                Some(accepted.id),
                Some("exposure-repair"),
            )
            .unwrap();
        assert_eq!(repaired.graph.operations[..2], accepted.graph.operations);
        assert_eq!(repaired.graph.operations.len(), 3);
        let info = project
            .retouch_report(
                &photo.short_id,
                &Selection::Current,
                repaired.graph.operations[2].id,
            )
            .unwrap();
        assert!(info.repair_quality.is_some());
        assert!(info.changed_pixels > 0);
        assert!(info.repair_issues.is_empty());
        assert_eq!(
            project
                .repair_reshape_exposure(
                    &photo.short_id,
                    exposure,
                    Some(accepted.id),
                    Some("exposure-repair"),
                )
                .unwrap()
                .id,
            repaired.id
        );
    }

    #[test]
    fn face_and_waist_qualify_visible_outer_edges_and_reject_ambiguous_axes() {
        let mut subject = frontal_subject();
        let size = (120, 320);
        let face = Anatomy::from_subject(&subject, Laterality::Unknown, ReshapeRegion::Face, size)
            .unwrap();
        let waist =
            Anatomy::from_subject(&subject, Laterality::Unknown, ReshapeRegion::Waist, size)
                .unwrap();
        assert!(face.qualifies(
            ReshapeRegion::Face,
            Point { x: 33.0, y: 80.0 },
            Axis::new(face.axis).unwrap()
        ));
        assert!(!face.qualifies(
            ReshapeRegion::Face,
            Point { x: 60.0, y: 62.0 },
            Axis::new(face.axis).unwrap()
        ));
        assert!(waist.qualifies(
            ReshapeRegion::Waist,
            Point { x: 87.0, y: 114.0 },
            Axis::new(waist.axis).unwrap()
        ));
        assert!(!waist.qualifies(
            ReshapeRegion::Waist,
            Point { x: 87.0, y: 53.0 },
            Axis::new(waist.axis).unwrap()
        ));
        subject.face_landmarks[454].x = 63.0;
        subject.pose_landmarks[24].x = 76.0;
        assert!(
            Anatomy::from_subject(&subject, Laterality::Unknown, ReshapeRegion::Face, size)
                .is_err()
        );
        assert!(
            Anatomy::from_subject(&subject, Laterality::Unknown, ReshapeRegion::Waist, size)
                .is_err()
        );
    }

    #[test]
    fn leg_requires_confirmed_side_and_visible_joints() {
        let mut subject = frontal_subject();
        let size = (120, 320);
        let region = ReshapeRegion::Leg {
            side: BodySide::Left,
            segment: LegSegment::LowerLeg,
        };
        assert!(Anatomy::from_subject(&subject, Laterality::Unknown, region, size).is_err());
        let model = Anatomy::from_subject(&subject, Laterality::Model, region, size).unwrap();
        let swapped = Anatomy::from_subject(&subject, Laterality::Swap, region, size).unwrap();
        assert_eq!(model.axis[1], Point { x: 82.0, y: 300.0 });
        assert_eq!(swapped.axis[1], Point { x: 34.0, y: 300.0 });
        subject.pose_landmarks[27].visibility = Some(0.4);
        assert!(Anatomy::from_subject(&subject, Laterality::Model, region, size).is_err());
    }

    #[test]
    fn contour_measurement_uses_the_inverse_field_and_pins_landmarks() {
        use crate::retouch::warp_refine::forward;
        let geometry = ContourGeometry {
            subject: Uuid::new_v4(),
            analysis: Uuid::new_v4(),
            region: ReshapeRegion::Waist,
            axis: [Point { x: 50.0, y: 10.0 }, Point { x: 50.0, y: 90.0 }],
            anchors: vec![Point { x: 30.0, y: 10.0 }, Point { x: 70.0, y: 90.0 }],
            contour: vec![Point { x: 30.0, y: 55.0 }, Point { x: 70.0, y: 55.0 }],
            requested_inward_pixels: 3.0,
        };
        let measured = geometry
            .measure(|p| {
                Ok(forward(p, &|q| {
                    let dx = if q.y != 55.0 {
                        0.0
                    } else if q.x < 50.0 {
                        -3.0
                    } else {
                        3.0
                    };
                    [dx, 0.0]
                })
                .unwrap())
            })
            .unwrap();
        assert_eq!(measured.maximum_anchor_motion_pixels, 0.0);
        assert!((measured.mean_inward_pixels - 3.0).abs() < 1e-6);
        let width = measured.width.unwrap();
        assert_eq!(width.before_pixels, 40.0);
        assert!((width.after_pixels - 34.0).abs() < 1e-6);
        assert!((width.achieved_change_percent + 15.0).abs() < 1e-6);
        assert_eq!(width.requested_change_pixels, -6.0);
        assert!(
            geometry
                .measure(|p| Ok(forward(p, &|_| [1.0, 0.0]).unwrap()))
                .is_err()
        );
    }
}
