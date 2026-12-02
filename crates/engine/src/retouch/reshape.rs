use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Adjustment, Edit, Error, ErrorCode, Laterality, LocalMask, Operation, Photo, Point, Project,
    Result, Revision, Selection, Subject,
    model::stages,
    project::{check_expected, commit_revision, photo_in, receipt, signature},
};

use super::contour::{ContourGeometry, ContourMeasurement};

use super::{
    Area, Brush, BrushPoint, LiquifyMode, LiquifyStroke, Retouch, Stroke, brush::distance,
    in_frame, invalid, make_patch, review,
};

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BodySide {
    Left,
    Right,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UpperArmReshape {
    pub subject: Uuid,
    pub side: BodySide,
    /// Points on the visible contour, verified by the operator.
    #[schemars(length(min = 1, max = 5))]
    pub contour: Vec<Point>,
    #[schemars(range(min = 0.5, max = 40.0))]
    pub inward_pixels: f32,
    #[schemars(range(min = 8.0, max = 512.0))]
    pub radius: f32,
    /// The allowed transition can include nearby visible background.
    pub masks: LocalMask,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ArmGeometry {
    pub subject: Uuid,
    pub analysis: Uuid,
    pub side: BodySide,
    pub shoulder: Point,
    pub elbow: Point,
    pub contour: Vec<Point>,
    pub requested_inward_pixels: f32,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ArmMeasurement {
    pub subject: Uuid,
    pub side: BodySide,
    pub requested_inward_pixels: f32,
    pub mean_inward_pixels: f64,
    pub minimum_inward_pixels: f64,
    pub maximum_inward_pixels: f64,
    pub maximum_joint_motion_pixels: f64,
    pub before: Vec<Point>,
    pub after: Vec<Point>,
}

/// Untagged to keep the persisted upper-arm format and report fields readable.
#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(untagged)]
pub enum AnatomyGeometry {
    UpperArm(ArmGeometry),
    Contour(ContourGeometry),
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(untagged)]
pub enum AnatomyMeasurement {
    UpperArm(ArmMeasurement),
    Contour(ContourMeasurement),
}

impl AnatomyGeometry {
    pub(crate) fn identity(&self) -> (Uuid, Uuid) {
        match self {
            Self::UpperArm(g) => (g.subject, g.analysis),
            Self::Contour(g) => (g.subject, g.analysis),
        }
    }

    pub(super) fn anchors(&self) -> Box<dyn Iterator<Item = Point> + '_> {
        match self {
            Self::UpperArm(g) => Box::new([g.shoulder, g.elbow].into_iter()),
            Self::Contour(g) => Box::new(g.anchors.iter().chain(&g.axis).copied()),
        }
    }

    pub(super) fn requested(&self) -> f32 {
        match self {
            Self::UpperArm(g) => g.requested_inward_pixels,
            Self::Contour(g) => g.requested_inward_pixels,
        }
    }

    pub(super) fn validate(&self) -> Result<()> {
        match self {
            Self::UpperArm(g) => g.validate(),
            Self::Contour(g) => g.validate(),
        }
    }

    pub(super) fn measure(
        &self,
        forward: impl Fn(Point) -> Result<Point>,
    ) -> Result<AnatomyMeasurement> {
        match self {
            Self::UpperArm(g) => g.measure(forward).map(AnatomyMeasurement::UpperArm),
            Self::Contour(g) => g.measure(forward).map(AnatomyMeasurement::Contour),
        }
    }
}

impl AnatomyMeasurement {
    pub(super) fn contours(&self) -> (&[Point], &[Point]) {
        match self {
            Self::UpperArm(m) => (&m.before, &m.after),
            Self::Contour(m) => (&m.before, &m.after),
        }
    }

    pub(super) fn unresolved(&self, geometry: &AnatomyGeometry) -> Vec<usize> {
        let (before, after) = self.contours();
        let axis = match geometry {
            AnatomyGeometry::UpperArm(g) => [g.shoulder, g.elbow],
            AnatomyGeometry::Contour(g) => g.axis,
        };
        let requested = geometry.requested();
        let [a, b] = axis;
        let length = distance(a, b);
        let offset =
            |p: Point| ((p.y - a.y) * (b.x - a.x) - (p.x - a.x) * (b.y - a.y)).abs() / length;
        let tolerance = f64::from(requested * 0.05).max(0.05);
        before
            .iter()
            .zip(after)
            .enumerate()
            .filter_map(|(i, (&a, &b))| {
                ((offset(a) - offset(b) - f64::from(requested)).abs() > tolerance).then_some(i)
            })
            .collect()
    }

    fn range(&self) -> (f64, f64) {
        match self {
            Self::UpperArm(m) => (m.minimum_inward_pixels, m.maximum_inward_pixels),
            Self::Contour(m) => (m.minimum_inward_pixels, m.maximum_inward_pixels),
        }
    }
}

pub(super) fn forward_point(source: Point, field: &impl Fn(Point) -> [f32; 2]) -> Result<Point> {
    let mut guess = source;
    for _ in 0..24 {
        let [dx, dy] = field(guess);
        let next = Point {
            x: source.x - f64::from(dx),
            y: source.y - f64::from(dy),
        };
        if distance(next, guess) < 0.0001 {
            return Ok(next);
        }
        guess = Point {
            x: (guess.x + next.x) * 0.5,
            y: (guess.y + next.y) * 0.5,
        };
    }
    let [dx, dy] = field(guess);
    let residual = distance(
        source,
        Point {
            x: guess.x + f64::from(dx),
            y: guess.y + f64::from(dy),
        },
    );
    if residual > 0.02 || !residual.is_finite() {
        return Err(review(
            "cannot resolve forward landmark positions from the accepted field",
        ));
    }
    Ok(guess)
}

pub(super) fn pose_anchor(subject: &Subject, index: usize) -> Option<Point> {
    subject
        .pose_landmarks
        .get(index)
        .filter(|p| p.visibility.unwrap_or(0.0) >= 0.70 && p.presence.unwrap_or(0.0) >= 0.70)
        .map(|p| Point {
            x: f64::from(p.x),
            y: f64::from(p.y),
        })
}

pub(super) fn push_stroke(center: Point, vector: [f32; 2], radius: f32) -> LiquifyStroke {
    LiquifyStroke {
        mode: LiquifyMode::Push,
        vector: Some(vector),
        falloff: 1.5,
        stroke: Stroke {
            id: Uuid::new_v4(),
            enabled: true,
            strength: 1.0,
            brush: Brush {
                radius,
                hardness: 0.3,
                opacity: 1.0,
                flow: 1.0,
                spacing: 0.25,
            },
            path: vec![BrushPoint {
                point: center,
                pressure: 1.0,
                radius: None,
            }],
        },
    }
}

pub(super) fn reshape_radius(
    points: &[Point],
    index: usize,
    radius: f32,
    shift: f32,
) -> Result<f32> {
    let center = points[index];
    let nearest = points
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != index)
        .map(|(_, &point)| distance(center, point) as f32)
        .fold(f32::INFINITY, f32::min);
    // Keep another target's translated position out of this brush, while
    // allowing its taper to overlap between the two contours.
    let radius = radius.min(nearest - 2.0 * shift.abs() - 1.5);
    if radius < 8.0 || shift.abs() > 0.18 * radius {
        return Err(review(
            "contour controls are too close for the requested movement; space the points or reduce the shift",
        ));
    }
    Ok(radius)
}

pub(super) fn prior_warp_areas(
    revision: &Revision,
    size: (u32, u32),
) -> impl Iterator<Item = Area> + '_ {
    revision
        .graph
        .operations
        .iter()
        .filter(|op| op.enabled && op.strength > 0.0)
        .filter_map(|op| match &op.adjustment {
            Adjustment::Retouch {
                parameters: Retouch::Liquify { strokes, .. },
                ..
            } => Some(strokes),
            _ => None,
        })
        .flatten()
        .filter(|s| s.stroke.active())
        .filter_map(move |s| s.stroke.area(size))
}

pub(super) fn qualify_reshape(
    project: &Project,
    photo: &Photo,
    revision: &Revision,
    strokes: Vec<LiquifyStroke>,
    geometry: AnatomyGeometry,
    masks: LocalMask,
    maximum: Option<f32>,
) -> Result<Operation> {
    let requested = geometry.requested();
    let adjustment = Adjustment::Retouch {
        version: 2,
        parameters: Retouch::Liquify {
            strokes,
            max_displacement: maximum.unwrap_or(1.7 * requested.abs()),
            anatomy: Some(geometry),
            constraints: None,
        },
        masks: Some(masks),
        group: None,
    };
    let mut prepared = revision.clone();
    prepared.graph.edit(
        photo,
        revision.id,
        Edit::Add {
            adjustment,
            strength: 1.0,
            index: None,
        },
    )?;
    let op = prepared.graph.operations.pop().expect("appended reshape");
    let prefix = stages(photo, &revision.graph)?;
    super::check_dependencies(project, photo, &op, &prefix)?;
    let (raster, _) = project.render_prefix_scaled(
        photo,
        revision.clone(),
        revision.graph.operations.len(),
        None,
    )?;
    let (_, _, warp) = make_patch(project, photo, &raster, &op, op.strength)?;
    let result = warp
        .and_then(|w| w.anatomy)
        .ok_or_else(|| review("contour has no accepted deformation"))?;
    let (minimum, maximum) = result.range();
    let requested = f64::from(requested);
    let ratio = [minimum / requested, maximum / requested];
    if ratio
        .into_iter()
        .any(|fraction| !(0.70..=1.4).contains(&fraction))
    {
        return Err(review(format!(
            "requested {requested:.2} px inward, measured {minimum:.2}–{maximum:.2} px; review transition mask and contour",
        )));
    }
    Ok(op)
}

impl Project {
    pub(super) fn commit_qualified_reshape(
        &mut self,
        mut revision: Revision,
        op: Operation,
        subject: Uuid,
        laterality: Laterality,
        key: &str,
        request: Option<&str>,
    ) -> Result<Revision> {
        revision.graph.operations.push(op);
        self.mutation(request, key, |tx| {
            let current = photo_in(tx, &revision.photo_id.to_string())?;
            check_expected(&current, Some(revision.id))?;
            if crate::vision::subject_laterality(tx, subject)? != laterality {
                return Err(Error::new(
                    ErrorCode::RevisionConflict,
                    "subject laterality changed during reshape",
                ));
            }
            commit_revision(tx, revision)
        })
    }
}

impl ArmGeometry {
    pub(super) fn validate(&self) -> Result<()> {
        if !(1..=5).contains(&self.contour.len())
            || !(0.5..=40.0).contains(&self.requested_inward_pixels)
            || !self
                .contour
                .iter()
                .chain([&self.shoulder, &self.elbow])
                .all(|p| p.x.is_finite() && p.y.is_finite())
            || distance(self.shoulder, self.elbow) <= 1.0
        {
            return Err(invalid("invalid upper arm geometry evidence"));
        }
        Ok(())
    }

    fn axes(&self) -> ([f64; 2], [f64; 2], f64) {
        let length = distance(self.shoulder, self.elbow);
        let x = (self.elbow.x - self.shoulder.x) / length;
        let y = (self.elbow.y - self.shoulder.y) / length;
        ([x, y], [-y, x], length)
    }

    pub(super) fn measure(
        &self,
        forward: impl Fn(Point) -> Result<Point>,
    ) -> Result<ArmMeasurement> {
        let mut joint = 0.0_f64;
        for point in [self.shoulder, self.elbow] {
            joint = joint.max(distance(point, forward(point)?));
        }
        if joint > 0.15 {
            return Err(review("upper arm field conflicts with a joint anchor"));
        }
        let (_, normal, _) = self.axes();
        let across =
            |p: Point| (p.x - self.shoulder.x) * normal[0] + (p.y - self.shoulder.y) * normal[1];
        let after = self
            .contour
            .iter()
            .copied()
            .map(forward)
            .collect::<Result<Vec<_>>>()?;
        let changes: Vec<_> = self
            .contour
            .iter()
            .zip(&after)
            .map(|(&a, &b)| across(a).abs() - across(b).abs())
            .collect();
        Ok(ArmMeasurement {
            subject: self.subject,
            side: self.side,
            requested_inward_pixels: self.requested_inward_pixels,
            mean_inward_pixels: changes.iter().sum::<f64>() / changes.len() as f64,
            minimum_inward_pixels: changes.iter().copied().fold(f64::INFINITY, f64::min),
            maximum_inward_pixels: changes.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            maximum_joint_motion_pixels: joint,
            before: self.contour.clone(),
            after,
        })
    }
}

impl Project {
    pub fn reshape_upper_arm(
        &mut self,
        id: &str,
        input: UpperArmReshape,
        expected: Option<Uuid>,
        request: Option<&str>,
    ) -> Result<Revision> {
        let key = signature("retouch upper-arm", &(id, &input, expected))?;
        if let Some(saved) = receipt(&self.db, request, &key)? {
            return Ok(saved);
        }
        let photo = self.photo(id)?;
        check_expected(&photo, expected)?;
        let revision = self.revision(id, &Selection::Revision(photo.current_revision))?;
        let subject = input.subject;
        let (operation, laterality) = self.qualify_upper_arm(&photo, &revision, input)?;
        self.commit_qualified_reshape(revision, operation, subject, laterality, &key, request)
    }

    pub(crate) fn qualify_upper_arm(
        &self,
        photo: &Photo,
        revision: &Revision,
        input: UpperArmReshape,
    ) -> Result<(Operation, Laterality)> {
        let inspection = self.inspect_subject(&photo.id.to_string(), input.subject)?;
        let (analysis, _) = crate::vision::subject_in(&self.db, photo.id, input.subject)?;
        let prefix = stages(photo, &revision.graph)?;
        if inspection.laterality == Laterality::Unknown || prefix[0].key != analysis.input.stage_key
        {
            return Err(review(
                "upper arm requires a current subject analysis and confirmed laterality",
            ));
        }
        let side = usize::from(input.side == BodySide::Right)
            ^ usize::from(inspection.laterality == Laterality::Swap);
        let joint = |index| {
            pose_anchor(&inspection.subject, index)
                .ok_or_else(|| review("upper arm requires an unobstructed shoulder and elbow"))
        };
        let geometry = ArmGeometry {
            subject: input.subject,
            analysis: inspection.analysis,
            side: input.side,
            shoulder: joint(11 + side)?,
            elbow: joint(13 + side)?,
            contour: input.contour,
            requested_inward_pixels: input.inward_pixels,
        };
        geometry.validate()?;
        let size = (photo.source.width, photo.source.height);
        let (axis, normal, length) = geometry.axes();
        let prior: Vec<_> = prior_warp_areas(revision, size).collect();
        let amount = f64::from(input.inward_pixels);
        if !(8.0..=512.0).contains(&input.radius) || amount > f64::from(input.radius) * 0.18 {
            return Err(invalid(
                "upper arm requires an 8–512 px radius and an inward shift at most 18% of the radius",
            ));
        }
        let mut strokes = Vec::new();
        for (i, &point) in geometry.contour.iter().enumerate() {
            let radius = reshape_radius(&geometry.contour, i, input.radius, input.inward_pixels)?;
            let (dx, dy) = (point.x - geometry.shoulder.x, point.y - geometry.shoulder.y);
            let along = (dx * axis[0] + dy * axis[1]) / length;
            let across = dx * normal[0] + dy * normal[1];
            let vector = normal.map(|v| (-across.signum() * amount * v) as f32);
            let center = Point {
                x: point.x + f64::from(vector[0]),
                y: point.y + f64::from(vector[1]),
            };
            let admissible = in_frame(point, size.0, size.1)
                && (0.18..=0.82).contains(&along)
                && (length * 0.035..=length * 0.32).contains(&across.abs());
            if !admissible {
                return Err(review(
                    "upper-arm point is outside the qualified contour; check shoulder, elbow and native visible edge",
                ));
            }
            let support = Area::bounds(
                std::iter::once(center),
                f64::from(radius) + amount + 4.0,
                size,
            )
            .ok_or_else(|| review("upper-arm influence is outside the source"))?;
            if prior.iter().any(|a| {
                support.intersection(*a).is_some()
                    || [geometry.shoulder, geometry.elbow]
                        .iter()
                        .any(|p| a.index(p.x.floor() as u32, p.y.floor() as u32).is_some())
            }) {
                return Err(review(
                    "an earlier liquify edit intersects this arm or its joint anchors",
                ));
            }
            if analysis.subjects.iter().any(|other| {
                other.id != input.subject
                    && other
                        .bounds
                        .is_none_or(|area| support.intersection(area.into()).is_some())
            }) {
                return Err(review(
                    "upper-arm influence overlaps another subject's possible coverage",
                ));
            }
            strokes.push(push_stroke(center, vector, radius));
        }
        let operation = qualify_reshape(
            self,
            photo,
            revision,
            strokes,
            AnatomyGeometry::UpperArm(geometry),
            input.masks,
            None,
        )?;
        Ok((operation, inspection.laterality))
    }
}
