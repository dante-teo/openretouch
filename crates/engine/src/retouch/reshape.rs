use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Adjustment, Edit, Error, ErrorCode, Laterality, LocalMask, Point, Project, Result, Revision,
    Selection,
    model::stages,
    project::{check_expected, commit_revision, photo_in, receipt, revision_in, signature},
};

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

    pub(super) fn measure(&self, field: impl Fn(Point) -> [f32; 2]) -> Result<ArmMeasurement> {
        let forward = |source: Point| -> Point {
            let mut guess = source;
            for _ in 0..24 {
                let [dx, dy] = field(guess);
                let next = Point {
                    x: source.x - f64::from(dx),
                    y: source.y - f64::from(dy),
                };
                if distance(next, guess) < 0.0001 {
                    return next;
                }
                guess = Point {
                    x: (guess.x + next.x) * 0.5,
                    y: (guess.y + next.y) * 0.5,
                };
            }
            guess
        };
        let mut joint = 0.0_f64;
        for point in [self.shoulder, self.elbow] {
            joint = joint.max(distance(point, forward(point)));
        }
        if joint > 0.15 {
            return Err(review("upper arm field conflicts with a joint anchor"));
        }
        let (_, normal, _) = self.axes();
        let across =
            |p: Point| (p.x - self.shoulder.x) * normal[0] + (p.y - self.shoulder.y) * normal[1];
        let after: Vec<_> = self.contour.iter().map(|&point| forward(point)).collect();
        let residual = self.contour.iter().zip(&after).any(|(before, after)| {
            let [dx, dy] = field(*after);
            distance(
                *before,
                Point {
                    x: after.x + f64::from(dx),
                    y: after.y + f64::from(dy),
                },
            ) > 0.02
        });
        if residual {
            return Err(review(
                "cannot resolve forward contour positions from the accepted field",
            ));
        }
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
        let inspection = self.inspect_subject(id, input.subject)?;
        let (analysis, _) = crate::vision::subject_in(&self.db, photo.id, input.subject)?;
        let prefix = stages(&photo, &revision.graph)?;
        if inspection.laterality == Laterality::Unknown || prefix[0].key != analysis.input.stage_key
        {
            return Err(review(
                "upper arm requires a current subject analysis and confirmed laterality",
            ));
        }
        if revision.graph.operations.iter().any(|op| {
            op.enabled
                && op.strength > 0.0
                && matches!(
                    op.adjustment,
                    Adjustment::Retouch {
                        parameters: Retouch::Liquify { .. },
                        ..
                    }
                )
        }) {
            return Err(review(
                "an earlier nonlinear edit changed anatomy; review and edit the original liquify field",
            ));
        }
        let side = usize::from(input.side == BodySide::Right)
            ^ usize::from(inspection.laterality == Laterality::Swap);
        let joint = |index| -> Result<Point> {
            inspection
                .subject
                .pose_landmarks
                .get(index)
                .filter(|landmark: &&crate::Landmark| {
                    landmark.visibility.unwrap_or(0.0) >= 0.70
                        && landmark.presence.unwrap_or(0.0) >= 0.70
                })
                .map(|p| Point {
                    x: f64::from(p.x),
                    y: f64::from(p.y),
                })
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
        let radius = f64::from(input.radius);
        let amount = f64::from(input.inward_pixels);
        if !(8.0..=512.0).contains(&input.radius) || amount > radius * 0.18 {
            return Err(invalid(
                "upper arm requires an 8–512 px radius and an inward shift at most 18% of the radius",
            ));
        }
        let mut strokes = Vec::new();
        for (i, &point) in geometry.contour.iter().enumerate() {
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
                && (length * 0.035..=length * 0.32).contains(&across.abs())
                && [geometry.shoulder, geometry.elbow]
                    .into_iter()
                    .all(|joint| distance(center, joint) > radius + 2.0)
                && geometry.contour[..i]
                    .iter()
                    .all(|&other| distance(point, other) > radius * 0.75);
            if !admissible {
                return Err(review(
                    "upper-arm contour is ambiguous, too close to a joint or overlaps another authored sample",
                ));
            }
            let support =
                Area::bounds(std::iter::once(center), radius + amount + 4.0, size).unwrap();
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
            strokes.push(LiquifyStroke {
                mode: LiquifyMode::Push,
                vector: Some(vector),
                falloff: 1.5,
                stroke: Stroke {
                    id: Uuid::new_v4(),
                    enabled: true,
                    strength: 1.0,
                    brush: Brush {
                        radius: input.radius,
                        hardness: 0.3,
                        opacity: 1.0,
                        flow: 1.0,
                        spacing: 0.25,
                    },
                    path: vec![BrushPoint {
                        point: center,
                        pressure: 1.0,
                    }],
                },
            });
        }
        let adjustment = Adjustment::Retouch {
            version: 1,
            parameters: Retouch::Liquify {
                strokes,
                max_displacement: input.inward_pixels * 1.7,
                anatomy: Some(geometry),
            },
            masks: Some(input.masks),
            group: None,
        };
        let mut prepared = revision.clone();
        prepared.graph.edit(
            &photo,
            revision.id,
            Edit::Add {
                adjustment,
                strength: 1.0,
                index: None,
            },
        )?;
        let op = prepared.graph.operations.last().unwrap();
        super::check_dependencies(self, &photo, op, &prefix)?;
        let (raster, _) = self.render_prefix_scaled(
            &photo,
            revision.clone(),
            revision.graph.operations.len(),
            None,
        )?;
        let (_, _, warp) = make_patch(self, &photo, &raster, op)?;
        let result = warp
            .and_then(|w| w.anatomy)
            .ok_or_else(|| review("upper-arm contour has no accepted deformation"))?;
        let request_px = f64::from(result.requested_inward_pixels);
        if result.minimum_inward_pixels < 0.70 * request_px
            || result.maximum_inward_pixels > 1.4 * request_px
        {
            return Err(review(format!(
                "requested {request_px:.2} px inward, measured {:.2}–{:.2} px; review transition mask and contour",
                result.minimum_inward_pixels, result.maximum_inward_pixels
            )));
        }
        self.mutation(request, &key, |tx| {
            let current = photo_in(tx, &photo.id.to_string())?;
            check_expected(&current, Some(revision.id))?;
            if crate::vision::subject_laterality(tx, input.subject)? != inspection.laterality {
                return Err(Error::new(
                    ErrorCode::RevisionConflict,
                    "subject laterality changed during reshape",
                ));
            }
            let mut saved = revision_in(tx, photo.id, revision.id)?;
            saved.graph = prepared.graph;
            commit_revision(tx, saved)
        })
    }
}
