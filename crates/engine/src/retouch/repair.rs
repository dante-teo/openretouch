use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Point, Result, adjustment::oklab, color::Raster};

use super::{
    Area, Coverage, DonorCandidate, Patch,
    brush::{Stroke, distance},
    in_frame, invalid, mix, one, pixel, review, rgb, sample, usable, with_rgb, yes,
};

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum DonorSource {
    Input,
    Original,
    Revision { photo_id: Uuid, revision_id: Uuid },
    Reference { id: Uuid },
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Donor {
    Point {
        point: Point,
        #[serde(default = "yes")]
        aligned: bool,
        #[serde(default)]
        rotation_degrees: f32,
        #[serde(default = "one")]
        scale: f32,
    },
    Auto {
        #[schemars(range(min = 4, max = 512))]
        search_radius: u32,
    },
}

impl Donor {
    pub(super) fn validate(&self) -> Result<()> {
        match self {
            Self::Point {
                point,
                rotation_degrees,
                scale,
                ..
            } if point.x.is_finite()
                && point.y.is_finite()
                && (-360.0..=360.0).contains(rotation_degrees)
                && (0.25..=4.0).contains(scale) =>
            {
                Ok(())
            }
            Self::Auto { search_radius } if (4..=512).contains(search_radius) => Ok(()),
            _ => Err(invalid(
                "invalid donor coordinates, scale, rotation or search radius",
            )),
        }
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RepairStroke {
    pub stroke: Stroke,
    pub donor: Donor,
}

#[derive(Clone, Copy)]
struct Transform {
    point: Point,
    origin: Point,
    aligned: bool,
    cos: f64,
    sin: f64,
}

impl Transform {
    fn at(self, dest: Point, dab: Point) -> Point {
        let at = if self.aligned { self.origin } else { dab };
        let x = dest.x - at.x;
        let y = dest.y - at.y;
        Point {
            x: self.point.x + self.cos * x - self.sin * y,
            y: self.point.y + self.sin * x + self.cos * y,
        }
    }
}

fn ring(center: Point, radius: f64) -> impl Iterator<Item = Point> {
    (0..24).map(move |i| {
        let (sin, cos) = (f64::from(i) * std::f64::consts::TAU / 24.0).sin_cos();
        Point {
            x: center.x + radius * cos,
            y: center.y + radius * sin,
        }
    })
}

fn median(values: &mut [f32]) -> f32 {
    let i = values.len() / 2;
    *values.select_nth_unstable_by(i, f32::total_cmp).1
}

fn boundary_offset(
    input: &Raster,
    donor: &Raster,
    transform: Transform,
    dab: Point,
    radius: f64,
    area: Area,
    ink: &[f32],
) -> Result<[f32; 3]> {
    let mut differences = [
        Vec::with_capacity(48),
        Vec::with_capacity(48),
        Vec::with_capacity(48),
    ];
    for dest in ring(dab, radius + 1.25).chain(ring(dab, radius * 1.6 + 1.5)) {
        let from = transform.at(dest, dab);
        if !usable(from, donor) || !usable(dest, input) {
            continue;
        }
        let covered = area
            .index(dest.x as u32, dest.y as u32)
            .is_some_and(|i| ink[i] > 0.05);
        if covered {
            continue;
        }
        let a = sample(input, dest);
        let b = sample(donor, from);
        if a[3] < 0.95 || b[3] < 0.95 {
            continue;
        }
        for (channel, (dst, src)) in differences.iter_mut().zip(rgb(a).into_iter().zip(rgb(b))) {
            channel.push(dst - src);
        }
    }
    if differences[0].len() < 10 {
        return Err(review(
            "healing has too little visible boundary; shorten the stroke or use an explicit clone",
        ));
    }
    Ok(differences.map(|mut channel| median(&mut channel)))
}

fn compatible_patch(weights: &Coverage, size: (u32, u32), center: Point, radius: f64) -> bool {
    let bounds = 1.7 * radius + 3.5;
    let Some(area) = Area::bounds(std::iter::once(center), bounds, size) else {
        return false;
    };
    center.x - bounds >= 0.5
        && center.y - bounds >= 0.5
        && center.x + bounds <= f64::from(size.0) - 0.5
        && center.y + bounds <= f64::from(size.1) - 0.5
        && (0..area.len()).all(|i| {
            let (x, y) = area.xy(i);
            weights.at(x, y) >= 0.995
        })
}

fn signature(input: &Raster, center: Point, radius: f64) -> Option<([f32; 3], f32)> {
    let mut total = [0.0; 3];
    let mut sequence = Vec::with_capacity(24);
    for p in ring(center, radius + 1.5) {
        if !usable(p, input) {
            return None;
        }
        let px = sample(input, p);
        if px[3] < 0.95 {
            return None;
        }
        let lab = oklab(rgb(px));
        for i in 0..3 {
            total[i] += lab[i] / 24.0;
        }
        sequence.push(lab[0]);
    }
    let gradient = sequence
        .iter()
        .zip(sequence.iter().cycle().skip(1))
        .map(|(a, b)| (a - b).abs())
        .sum::<f32>()
        / 24.0;
    Some((total, gradient))
}

fn automatic(
    input: &Raster,
    weights: &Coverage,
    stroke: &Stroke,
    search_radius: u32,
    unavailable: &[Area],
    prior_donors: &[DonorCandidate],
) -> Result<Vec<DonorCandidate>> {
    if stroke.path.len() != 1 || stroke.brush.radius > 48.0 {
        return Err(review(
            "automatic healing supports spots up to a 48-pixel radius; choose an explicit donor for paths or larger repairs",
        ));
    }
    let size = (input.width, input.height);
    let origin = stroke.path[0].point;
    let radius = f64::from(stroke.brush.radius);
    let (target, gradient) = signature(input, origin, radius)
        .ok_or_else(|| review("no complete boundary for automatic healing"))?;
    let range = f64::from(search_radius);
    let stride = (radius * 0.5).max(range / 24.0).max(1.0);
    let n = (range / stride).floor() as i32;
    let mut candidates = Vec::new();
    for dy in -n..=n {
        for dx in -n..=n {
            let offset = f64::from(dx).hypot(f64::from(dy)) * stride;
            if !(radius * 3.2 + 4.0..=range).contains(&offset) {
                continue;
            }
            let point = Point {
                x: origin.x + f64::from(dx) * stride,
                y: origin.y + f64::from(dy) * stride,
            };
            if !in_frame(point, size.0, size.1)
                || weights.at(point.x as u32, point.y as u32) < 0.995
            {
                continue;
            }
            let Some((lab, texture)) = signature(input, point, radius) else {
                continue;
            };
            let [l, a, b] = std::array::from_fn(|i| lab[i] - target[i]);
            let repetition = prior_donors
                .iter()
                .any(|donor| distance(donor.point, point) < radius * 2.0);
            let score = l.abs()
                + 1.8 * a.hypot(b)
                + 2.0 * (texture - gradient).abs()
                + 0.015 * (offset / range) as f32
                + if repetition { 0.035 } else { 0.0 };
            candidates.push(DonorCandidate {
                stroke_id: stroke.id,
                point,
                score,
                measurements: None,
                rejection: None,
                selected: None,
            });
        }
    }
    candidates.sort_by(|a, b| a.score.total_cmp(&b.score));
    let candidates = candidates
        .into_iter()
        .take(64)
        .filter(|candidate| {
            let bounds = Area::bounds(std::iter::once(candidate.point), 1.7 * radius + 3.5, size);
            bounds.is_some_and(|b| {
                !unavailable
                    .iter()
                    .any(|area| b.intersection(*area).is_some())
            }) && compatible_patch(weights, size, candidate.point, radius)
        })
        .take(5)
        .collect::<Vec<_>>();
    if candidates.first().is_none_or(|c| c.score > 0.14) {
        return Err(review(format!(
            "no reliable automatic donor in the verified region; candidates: {}",
            serde_json::to_string(&candidates)?
        )));
    }
    Ok(candidates)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply(
    input: &Raster,
    donor: &Raster,
    patch: &mut Patch,
    coverage: &Coverage,
    strokes: &[RepairStroke],
    mut repaired: Vec<Area>,
    strength: f32,
    heal: bool,
) -> Result<Vec<DonorCandidate>> {
    let size = (input.width, input.height);
    let mut options = Vec::new();
    let mut used = Vec::new();
    for entry in strokes.iter().filter(|s| s.stroke.active()) {
        let stroke = &entry.stroke;
        let Some(area) = stroke.area(size).and_then(|a| a.intersection(patch.area)) else {
            continue;
        };
        let ink = stroke.rasterize(area, size);
        if !(0..area.len()).any(|i| {
            let (x, y) = area.xy(i);
            coverage.at(x, y) * ink[i] > 0.0
        }) {
            continue;
        }
        let (point, aligned, radians, scale) = match entry.donor {
            Donor::Point {
                point,
                aligned,
                rotation_degrees,
                scale,
            } => (
                point,
                aligned,
                f64::from(rotation_degrees).to_radians(),
                f64::from(scale),
            ),
            Donor::Auto { search_radius } => {
                let candidates =
                    automatic(input, coverage, stroke, search_radius, &repaired, &used)?;
                let choice = candidates[0].clone();
                let point = choice.point;
                used.push(choice);
                options.extend(candidates);
                (point, true, 0.0, 1.0)
            }
        };
        let transform = Transform {
            point,
            aligned,
            origin: stroke.path[0].point,
            cos: radians.cos() * scale,
            sin: radians.sin() * scale,
        };
        let opacity = strength * stroke.strength * stroke.brush.opacity;
        // Accumulate dab colors separately so reducing stroke opacity scales a single composite.
        let mut colors = vec![[0.0; 4]; area.len()];
        let mut deposited = vec![0.0; area.len()];
        for dab in stroke.dabs() {
            let radius = f64::from(stroke.brush.radius);
            let Some(part) = Area::bounds(std::iter::once(dab.point), radius + 0.5, size)
                .and_then(|a| a.intersection(area))
            else {
                continue;
            };
            let affected = |i| {
                let (x, y) = part.xy(i);
                coverage.at(x, y) * stroke.dab_weight(dab, part.point(i))
            };
            if !(0..part.len()).any(|i| affected(i) > 0.0) {
                continue;
            }
            let correction = if heal {
                boundary_offset(input, donor, transform, dab.point, radius, area, &ink)?
            } else {
                [0.0; 3]
            };
            for i in 0..part.len() {
                let w = stroke.dab_weight(dab, part.point(i));
                if w == 0.0 {
                    continue;
                }
                let (x, y) = part.xy(i);
                if coverage.at(x, y) == 0.0 {
                    continue;
                }
                let j = area.index(x, y).unwrap();
                let from = transform.at(part.point(i), dab.point);
                if !usable(from, donor) {
                    return Err(review(format!(
                        "stroke {} donor footprint extends beyond its source",
                        stroke.id
                    )));
                }
                let src = sample(donor, from);
                let src = if heal {
                    if src[3] < 0.95 {
                        return Err(review("healing donor intersects transparency"));
                    }
                    let base = rgb(src);
                    with_rgb(
                        std::array::from_fn(|c| base[c] + correction[c]),
                        pixel(input, x, y)[3],
                    )
                } else {
                    src
                };
                colors[j] = mix(colors[j], src, w);
                deposited[j] += (1.0 - deposited[j]) * w;
            }
        }
        for i in 0..area.len() {
            if deposited[i] == 0.0 {
                continue;
            }
            let (x, y) = area.xy(i);
            let j = patch.area.index(x, y).unwrap();
            let original = patch.pixels[j];
            let color = colors[i].map(|v| v / deposited[i]);
            let w = deposited[i] * opacity * coverage.at(x, y);
            patch.pixels[j] = mix(original, color, w);
            patch.mark(j, w);
        }
        repaired.push(area);
    }
    Ok(options)
}
