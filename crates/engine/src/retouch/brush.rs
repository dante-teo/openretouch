use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Point, Result};

use super::{Area, invalid, one, smooth, yes};

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BrushPoint {
    #[serde(flatten)]
    pub point: Point,
    #[serde(default = "one")]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub pressure: f32,
    #[schemars(
        description = "Optional local radius in source pixels, bounded by the brush radius."
    )]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0.5, max = 8.0))]
    pub radius: Option<f32>,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Brush {
    #[schemars(range(min = 0.5, max = 2048.0))]
    pub radius: f32,
    #[serde(default)]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub hardness: f32,
    #[serde(default = "one")]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub opacity: f32,
    #[serde(default = "one")]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub flow: f32,
    #[serde(default = "spacing")]
    #[schemars(range(min = 0.05, max = 1.0))]
    pub spacing: f32,
}

fn spacing() -> f32 {
    0.25
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Stroke {
    pub id: Uuid,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default = "one")]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub strength: f32,
    pub brush: Brush,
    #[schemars(length(min = 1, max = 4096))]
    pub path: Vec<BrushPoint>,
}

pub(super) fn distance(a: Point, b: Point) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

impl Stroke {
    pub(super) fn validate(&self) -> Result<()> {
        let b = self.brush;
        if self.id.is_nil()
            || !(1..=4096).contains(&self.path.len())
            || !(0.5..=2048.0).contains(&b.radius)
            || !(0.05..=1.0).contains(&b.spacing)
            || [b.hardness, b.opacity, b.flow, self.strength]
                .into_iter()
                .any(|v| !(0.0..=1.0).contains(&v))
            || self.path.iter().any(|p| {
                !p.point.x.is_finite()
                    || !p.point.y.is_finite()
                    || !(0.0..=1.0).contains(&p.pressure)
                    || p.radius
                        .is_some_and(|radius| !(0.5..=b.radius.min(8.0)).contains(&radius))
            })
        {
            return Err(invalid(
                "invalid stroke ID, brush parameters or source path",
            ));
        }
        let spacing = self.step();
        let length: f64 = self
            .path
            .windows(2)
            .map(|pair| distance(pair[0].point, pair[1].point))
            .sum();
        if length / spacing > 16_382.0 {
            return Err(invalid(
                "stroke expands to more than 16384 brush dabs; split the path",
            ));
        }
        Ok(())
    }

    pub(super) fn work_estimate(&self) -> f64 {
        let length: f64 = self
            .path
            .windows(2)
            .map(|pair| distance(pair[0].point, pair[1].point))
            .sum();
        let span = 2.0 * f64::from(self.brush.radius) + 2.0;
        (2.0 + length / self.step()) * span * span
    }

    fn step(&self) -> f64 {
        let radius = self
            .path
            .iter()
            .filter_map(|p| p.radius)
            .fold(self.brush.radius, f32::min);
        f64::from(radius * self.brush.spacing).max(0.25)
    }

    pub(super) fn active(&self) -> bool {
        self.enabled && self.strength > 0.0 && self.brush.opacity > 0.0 && self.brush.flow > 0.0
    }

    pub(super) fn area(&self, size: (u32, u32)) -> Option<Area> {
        Area::bounds(
            self.path.iter().map(|p| p.point),
            f64::from(self.brush.radius) + 0.5,
            size,
        )
    }

    pub(super) fn dabs(&self) -> Vec<BrushPoint> {
        let mut points = vec![self.path[0]];
        let spacing = self.step();
        let mut until_next = spacing;
        for segment in self.path.windows(2) {
            let (from, to) = (segment[0], segment[1]);
            let length = distance(from.point, to.point);
            while until_next <= length {
                let t = until_next / length;
                points.push(BrushPoint {
                    point: Point {
                        x: from.point.x + (to.point.x - from.point.x) * t,
                        y: from.point.y + (to.point.y - from.point.y) * t,
                    },
                    pressure: from.pressure + (to.pressure - from.pressure) * t as f32,
                    radius: if from.radius.is_some() || to.radius.is_some() {
                        let start = from.radius.unwrap_or(self.brush.radius);
                        let end = to.radius.unwrap_or(self.brush.radius);
                        Some(start + (end - start) * t as f32)
                    } else {
                        None
                    },
                });
                until_next += spacing;
            }
            until_next -= length;
        }
        let end = self.path[self.path.len() - 1];
        if distance(points[points.len() - 1].point, end.point) > 1e-8 {
            points.push(end);
        }
        points
    }

    pub(super) fn dab_weight(&self, dab: BrushPoint, p: Point) -> f32 {
        let radius = dab.radius.unwrap_or(self.brush.radius);
        let outer = radius + 0.5;
        let inner = (radius * self.brush.hardness - 0.5).max(0.0);
        let t = (outer - distance(dab.point, p) as f32) / (outer - inner);
        let edge = if self.brush.hardness == 1.0 {
            t.clamp(0.0, 1.0)
        } else {
            smooth(t)
        };
        edge * dab.pressure * self.brush.flow
    }

    pub(super) fn rasterize(&self, area: Area, size: (u32, u32)) -> Vec<f32> {
        self.rasterize_with(area, size, |dab, point| self.dab_weight(dab, point))
    }

    pub(super) fn rasterize_with(
        &self,
        area: Area,
        size: (u32, u32),
        weight: impl Fn(BrushPoint, Point) -> f32,
    ) -> Vec<f32> {
        let mut ink = vec![0.0; area.len()];
        for dab in self.dabs() {
            let dab_area = Area::bounds(
                std::iter::once(dab.point),
                f64::from(dab.radius.unwrap_or(self.brush.radius)) + 0.5,
                size,
            );
            if let Some(part) = dab_area.and_then(|dab| dab.intersection(area)) {
                for i in 0..part.len() {
                    let (x, y) = part.xy(i);
                    let index = area.index(x, y).expect("intersection lies in brush area");
                    let w = weight(dab, part.point(i));
                    ink[index] += (1.0 - ink[index]) * w;
                }
            }
        }
        let opacity = self.brush.opacity * self.strength;
        ink.iter_mut().for_each(|w| *w *= opacity);
        ink
    }
}
