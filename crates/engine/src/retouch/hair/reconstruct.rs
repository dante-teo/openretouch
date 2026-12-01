use super::*;
use crate::retouch::{Patch, RepairIssue, RepairIssueKind, sample, usable, with_rgb};

const HALF_DIRECTIONS: usize = 32;

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
pub struct HairQuality {
    pub sampled_pixels: u64,
    pub suspected_residual_pixels: u64,
    pub residual_bounds: Option<PixelRegion>,
    pub mean_ridge_contrast_before: f64,
    pub mean_ridge_contrast_after: f64,
    pub mean_directional_gradient_change: f64,
}

struct Context<'a> {
    input: &'a Raster,
    area: Area,
    hidden: &'a [bool],
}

impl Context<'_> {
    fn hidden(&self, p: Point) -> bool {
        let (x, y) = (p.x - 0.5, p.y - 0.5);
        [y.floor(), y.ceil()].into_iter().any(|j| {
            [x.floor(), x.ceil()].into_iter().any(|i| {
                self.area
                    .index(i as u32, j as u32)
                    .is_some_and(|i| self.hidden[i])
            })
        })
    }

    fn visible(&self, p: Point) -> Option<[f32; 3]> {
        if !usable(p, self.input) || self.hidden(p) {
            return None;
        }
        let c = sample(self.input, p);
        (c[3] >= 0.98).then(|| rgb(c))
    }

    fn endpoint(&self, p: Point, x: f64, y: f64) -> Option<Endpoint> {
        for step in 1..=22 {
            let at = offset(p, x, y, f64::from(step));
            if !usable(at, self.input) {
                return None;
            }
            if self.hidden(at) {
                continue;
            }
            let color = self.visible(at)?;
            let l = oklab(color)[0];
            let side = |t| self.visible(offset(at, -y, x, t)).map(|c| oklab(c)[0] - l);
            return Some(Endpoint {
                color,
                distance: step as f32,
                profile: [side(-1.4), side(1.4)],
            });
        }
        None
    }
}

struct Endpoint {
    color: [f32; 3],
    distance: f32,
    profile: [Option<f32>; 2],
}

fn offset(p: Point, x: f64, y: f64, scale: f64) -> Point {
    Point {
        x: p.x + x * scale,
        y: p.y + y * scale,
    }
}

fn dot(x: (f64, f64), y: (f64, f64)) -> f64 {
    x.0 * y.0 + x.1 * y.1
}

fn directions() -> [(f64, f64); HALF_DIRECTIONS] {
    std::array::from_fn(|i| {
        let (sin, cos) = (i as f64 * std::f64::consts::PI / HALF_DIRECTIONS as f64).sin_cos();
        (cos, sin)
    })
}

fn predict(
    context: &Context<'_>,
    p: Point,
    normal: (f64, f64),
    directions: &[(f64, f64)],
) -> Option<[f32; 3]> {
    let mut best = None;
    for &(x, y) in directions {
        let Some((a, b)) = context.endpoint(p, x, y).zip(context.endpoint(p, -x, -y)) else {
            continue;
        };
        let span = a.distance + b.distance;
        if span > 31.0 {
            continue;
        }
        let al = oklab(a.color);
        let bl = oklab(b.color);
        let chroma = (al[1] - bl[1]).hypot(al[2] - bl[2]);
        let lightness = (al[0] - bl[0]).abs();
        if chroma > 0.075 || lightness > 0.13 {
            continue;
        }
        let (mut aligned, mut mismatch) = (0.0_f32, 0.0_f32);
        for (u, v) in a.profile.into_iter().zip(b.profile.into_iter().rev()) {
            if let Some((u, v)) = u.zip(v) {
                if u * v > 0.0 {
                    aligned = aligned.max(u.abs().min(v.abs()));
                }
                mismatch = mismatch.max((u - v).abs());
            }
        }
        // Reward continuation of the same signed edge on both sides. On a smooth
        // surface the shortest crossing closest to the strand normal wins.
        if mismatch > 0.12 || (lightness > 0.07 && aligned < 0.02) {
            continue;
        }
        let deviation = (1.0 - dot((x, y), normal).abs()) as f32;
        let score = chroma + lightness + 0.45 * mismatch + 0.0022 * span + 0.011 * deviation
            - 0.58 * aligned.min(0.18);
        if best.is_none_or(|(s, _)| score < s) {
            let c =
                std::array::from_fn(|i| (b.distance * a.color[i] + a.distance * b.color[i]) / span);
            best = Some((score, c));
        }
    }
    best.map(|(_, c)| c)
}

fn normals(stroke: &Stroke, area: Area, size: (u32, u32)) -> Vec<(f64, f64)> {
    let mut nearest = vec![(f64::INFINITY, (1.0, 0.0)); area.len()];
    let dabs = stroke.dabs();
    let width = f64::from(stroke.brush.radius) + 0.75;
    for pair in dabs.windows(2) {
        let (a, b) = (pair[0].point, pair[1].point);
        let delta = (b.x - a.x, b.y - a.y);
        let length = delta.0.hypot(delta.1);
        if length < 1e-9 {
            continue;
        }
        let normal = (-delta.1 / length, delta.0 / length);
        let Some(local) =
            Area::bounds([a, b].into_iter(), width, size).and_then(|s| s.intersection(area))
        else {
            continue;
        };
        for i in 0..local.len() {
            let p = local.point(i);
            let t = (dot((p.x - a.x, p.y - a.y), delta) / length.powi(2)).clamp(0.0, 1.0);
            let d = distance(p, offset(a, delta.0, delta.1, t));
            let (x, y) = local.xy(i);
            let j = area.index(x, y).unwrap();
            if d < nearest[j].0 {
                nearest[j] = (d, normal);
            }
        }
    }
    nearest.into_iter().map(|(_, normal)| normal).collect()
}

pub(in crate::retouch) fn reconstruct(
    input: &Raster,
    patch: &mut Patch,
    coverage: &Coverage,
    strokes: &[Stroke],
    strength: f32,
) {
    let size = (input.width, input.height);
    let dirs = directions();
    let mut hidden = vec![false; patch.area.len()];
    for stroke in strokes.iter().filter(|stroke| stroke.active()) {
        if let Some(area) = stroke
            .area(size)
            .and_then(|area| area.intersection(patch.area))
        {
            for (i, _) in stroke
                .rasterize(area, size)
                .into_iter()
                .enumerate()
                .filter(|(_, w)| *w > 0.0)
            {
                let (x, y) = area.xy(i);
                hidden[patch.area.index(x, y).unwrap()] = true;
            }
        }
    }
    let context = Context {
        input,
        area: patch.area,
        hidden: &hidden,
    };
    for stroke in strokes.iter().filter(|stroke| stroke.active()) {
        let Some(area) = stroke.area(size).and_then(|a| a.intersection(patch.area)) else {
            continue;
        };
        let ink = stroke.rasterize(area, size);
        let normal = normals(stroke, area, size);
        let plan: Vec<_> = ink
            .into_par_iter()
            .enumerate()
            .filter_map(|(i, w)| {
                let (x, y) = area.xy(i);
                let amount = w * coverage.at(x, y) * strength;
                (amount > 0.0).then(|| {
                    let p = pixel(input, x, y);
                    let predicted = if p[3] >= 0.98 {
                        predict(&context, area.point(i), normal[i], &dirs)
                    } else {
                        None
                    };
                    (
                        patch.area.index(x, y).unwrap(),
                        amount,
                        predicted.map(|color| with_rgb(color, p[3])),
                    )
                })
            })
            .collect();
        // Publish a complete correction only when every requested sample has support.
        if plan.iter().any(|(_, _, p)| p.is_none()) {
            patch.repair_issues.push(RepairIssue {
                stroke_id: stroke.id,
                kind: RepairIssueKind::AmbiguousStructure,
                bounds: area.into(),
                skipped_pixels: plan.len(),
            });
            continue;
        }
        for (i, weight, replacement) in plan {
            patch.pixels[i] = mix(patch.pixels[i], replacement.unwrap(), weight);
            patch.mark(i, weight);
        }
    }
}

pub(in crate::retouch) fn diagnostic(
    input: &Raster,
    patch: &Patch,
    x: u32,
    y: u32,
) -> Option<(f32, f32, f32)> {
    let i = patch.area.index(x, y)?;
    if patch.ink[i] < 0.18 || x < 2 || y < 2 || x + 2 >= input.width || y + 2 >= input.height {
        return None;
    }
    let before = |x, y| oklab(rgb(pixel(input, x, y)))[0];
    let after = |x, y| {
        oklab(rgb(patch
            .area
            .index(x, y)
            .map_or_else(|| pixel(input, x, y), |i| patch.pixels[i])))[0]
    };
    Some(ridge_diagnostic(x, y, before, after))
}

pub(crate) fn ridge_diagnostic(
    x: u32,
    y: u32,
    before: impl Fn(u32, u32) -> f32,
    after: impl Fn(u32, u32) -> f32,
) -> (f32, f32, f32) {
    let center = before(x, y);
    let new_center = after(x, y);
    let mut ridges = [(0.0_f32, 0.0_f32); 4];
    let mut gradient = 0.0_f32;
    for ((dx, dy), r) in [(1_i32, 0_i32), (0, 1), (1, 1), (1, -1)]
        .into_iter()
        .zip(&mut ridges)
    {
        let coord = |n| ((x as i32 + n * dx) as u32, (y as i32 + n * dy) as u32);
        let (a, b) = coord(-2);
        let (c, d) = coord(2);
        let response = |l: f32, r: f32| {
            if l * r > 0.0 {
                l.abs().min(r.abs())
            } else {
                0.0
            }
        };
        let (l, rgt) = (before(a, b), before(c, d));
        let (nl, nr) = (after(a, b), after(c, d));
        *r = (
            response(center - l, center - rgt),
            response(new_center - nl, new_center - nr),
        );
        gradient = gradient.max(((rgt - l) - (nr - nl)).abs());
    }
    let (a, b) = ridges
        .into_iter()
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .unwrap();
    (a, b, gradient)
}

pub(crate) fn is_residual(before: f32, after: f32) -> bool {
    before >= 0.025 && after >= 0.015 && after >= 0.55 * before
}

pub(in crate::retouch) fn quality(input: &Raster, patch: &Patch) -> HairQuality {
    let mut result = HairQuality::default();
    let mut bounds = None;
    for i in 0..patch.area.len() {
        let (x, y) = patch.area.xy(i);
        let Some((before, after, gradient)) = diagnostic(input, patch, x, y) else {
            continue;
        };
        result.sampled_pixels += 1;
        result.mean_ridge_contrast_before += f64::from(before);
        result.mean_ridge_contrast_after += f64::from(after);
        result.mean_directional_gradient_change += f64::from(gradient);
        if is_residual(before, after) {
            result.suspected_residual_pixels += 1;
            let unit = Area {
                x,
                y,
                width: 1,
                height: 1,
            };
            bounds = Some(bounds.map_or(unit, |area: Area| area.union(unit)));
        }
    }
    result.residual_bounds = bounds.map(Into::into);
    let n = result.sampled_pixels.max(1) as f64;
    result.mean_ridge_contrast_before /= n;
    result.mean_ridge_contrast_after /= n;
    result.mean_directional_gradient_change /= n;
    result
}
