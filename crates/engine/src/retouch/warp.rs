use rayon::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Point, Result, color::Raster};

use super::{Area, Coverage, Patch, Stroke, WarpDiagnostics, invalid, review, sample, usable};

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LiquifyMode {
    Push,
    Pinch,
    Bulge,
    Restore,
    Smooth,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LiquifyStroke {
    pub mode: LiquifyMode,
    pub stroke: Stroke,
    /// A single-point push can use an explicit forward vector in source pixels.
    pub vector: Option<[f32; 2]>,
    #[serde(default = "falloff")]
    #[schemars(range(min = 0.5, max = 4.0))]
    pub falloff: f32,
}

fn falloff() -> f32 {
    1.5
}

impl LiquifyStroke {
    pub(super) fn validate(&self) -> Result<()> {
        if !(0.5..=4.0).contains(&self.falloff)
            || self.vector.is_some_and(|[x, y]| {
                self.mode != LiquifyMode::Push
                    || self.stroke.path.len() != 1
                    || !x.is_finite()
                    || !y.is_finite()
                    || x.hypot(y) > 256.0
            })
            || (self.mode == LiquifyMode::Push
                && self.stroke.path.len() == 1
                && self.vector.is_none())
        {
            return Err(invalid(
                "invalid liquify falloff or push vector; a single-point push needs a vector up to 256 px",
            ));
        }
        Ok(())
    }
}

type Vector = [f32; 2];

fn at(field: &[Vector], area: Area, x: u32, y: u32) -> Vector {
    area.index(x, y).map_or([0.0; 2], |i| field[i])
}

fn position(x: u32, y: u32, [dx, dy]: Vector) -> Point {
    Point {
        x: f64::from(x) + 0.5 + f64::from(dx),
        y: f64::from(y) + 0.5 + f64::from(dy),
    }
}

fn field_sample(field: &[Vector], area: Area, p: Point) -> Vector {
    let x = p.x - 0.5;
    let y = p.y - 0.5;
    let tx = (x - x.floor()) as f32;
    let ty = (y - y.floor()) as f32;
    let ix = x.floor() as i32;
    let iy = y.floor() as i32;
    let samples = [
        at(field, area, ix as u32, iy as u32),
        at(field, area, (ix + 1) as u32, iy as u32),
        at(field, area, ix as u32, (iy + 1) as u32),
        at(field, area, (ix + 1) as u32, (iy + 1) as u32),
    ];
    std::array::from_fn(|c| {
        let a = samples[0][c] * (1.0 - tx) + samples[1][c] * tx;
        let b = samples[2][c] * (1.0 - tx) + samples[3][c] * tx;
        a * (1.0 - ty) + b * ty
    })
}

pub(super) fn transition_width(maximum: f32) -> u32 {
    ((1.5 * maximum).ceil() as u32 + 5).min(96)
}

fn protected_transition(coverage: &Coverage, x: u32, y: u32, width: u32) -> f32 {
    let start = coverage.at(x, y);
    if start == 0.0 {
        return 0.0;
    }
    let mut w = start;
    for step in 1..=width as i32 {
        let feather = super::smooth((step - 1) as f32 / width as f32);
        for (dx, dy) in [
            (step, 0),
            (-step, 0),
            (0, step),
            (0, -step),
            (step, step),
            (step, -step),
            (-step, step),
            (-step, -step),
        ] {
            let neighbor = coverage.at((x as i32 + dx) as u32, (y as i32 + dy) as u32);
            w = w.min(neighbor + (1.0 - neighbor) * feather);
        }
    }
    w
}

fn footprint(coverage: &Coverage, p: Point) -> bool {
    let x = p.x - 0.5;
    let y = p.y - 0.5;
    [x.floor() as u32, x.ceil() as u32].into_iter().all(|x| {
        [y.floor() as u32, y.ceil() as u32]
            .into_iter()
            .all(|y| coverage.at(x, y) > 0.0)
    })
}

fn evaluate(
    input: &Raster,
    field: &[Vector],
    area: Area,
    coverage: &Coverage,
    limit: f32,
) -> Result<WarpDiagnostics> {
    let mut info = WarpDiagnostics {
        min_jacobian: 1.0,
        max_jacobian: 1.0,
        ..Default::default()
    };
    let mut sum = 0.0_f64;
    for (i, &[dx, dy]) in field.iter().enumerate() {
        let distance = dx.hypot(dy);
        if distance == 0.0 {
            continue;
        }
        let (x, y) = area.xy(i);
        let from = position(x, y, [dx, dy]);
        if !distance.is_finite()
            || distance > limit + 1e-4
            || !usable(from, input)
            || !footprint(coverage, from)
        {
            info.invalid_samples += 1;
        }
        info.maximum_displacement = info.maximum_displacement.max(distance);
        sum += f64::from(distance);
        info.displaced_pixels += 1;
    }
    for y in area.y.saturating_sub(1)..(area.y + area.height).min(input.height - 1) {
        for x in area.x.saturating_sub(1)..(area.x + area.width).min(input.width - 1) {
            let [a, b, c, d] = [
                at(field, area, x, y),
                at(field, area, x + 1, y),
                at(field, area, x, y + 1),
                at(field, area, x + 1, y + 1),
            ];
            let horizontal =
                |start: Vector, end: Vector| [1.0 + end[0] - start[0], end[1] - start[1]];
            let vertical =
                |start: Vector, end: Vector| [end[0] - start[0], 1.0 + end[1] - start[1]];
            for u in [horizontal(a, b), horizontal(c, d)] {
                for v in [vertical(a, c), vertical(b, d)] {
                    let jacobian = u[0] * v[1] - u[1] * v[0];
                    info.min_jacobian = info.min_jacobian.min(jacobian);
                    info.max_jacobian = info.max_jacobian.max(jacobian);
                    if !jacobian.is_finite()
                        || !(0.55..=1.65).contains(&jacobian)
                        || u[0].hypot(u[1]) > 1.75
                        || v[0].hypot(v[1]) > 1.75
                    {
                        info.invalid_cells += 1;
                    }
                }
            }
        }
    }
    if info.invalid_samples > 0 || info.invalid_cells > 0 {
        return Err(review(format!(
            "liquify rejected: {} invalid footprints or displacements, {} invalid cell checks, Jacobian {:.3}–{:.3}; lower strength, broaden falloff or review protection",
            info.invalid_samples, info.invalid_cells, info.min_jacobian, info.max_jacobian
        )));
    }
    if info.displaced_pixels > 0 {
        info.mean_displacement = sum / info.displaced_pixels as f64;
    }
    Ok(info)
}

pub(super) fn apply(
    input: &Raster,
    patch: &mut Patch,
    coverage: &Coverage,
    strokes: &[LiquifyStroke],
    strength: f32,
    maximum: f32,
    anatomy: Option<&super::AnatomyGeometry>,
) -> Result<WarpDiagnostics> {
    let size = (input.width, input.height);
    let mut field = vec![[0.0; 2]; patch.area.len()];
    let width = transition_width(maximum);
    let protection: Vec<_> = (0..patch.area.len())
        .into_par_iter()
        .map(|i| {
            let (x, y) = patch.area.xy(i);
            protected_transition(coverage, x, y, width)
        })
        .collect();
    for item in strokes.iter().filter(|s| s.stroke.active()) {
        let stroke = &item.stroke;
        let Some(area) = stroke.area(size).and_then(|a| a.intersection(patch.area)) else {
            continue;
        };
        let dabs = stroke.dabs();
        let ink = stroke.rasterize(area, size);
        let mut motion = vec![[0.0; 2]; area.len()];
        if item.mode == LiquifyMode::Push {
            let travels = std::iter::once((dabs[0], item.vector.unwrap_or([0.0; 2]))).chain(
                dabs.windows(2).map(|d| {
                    let vector = [
                        (d[1].point.x - d[0].point.x) as f32,
                        (d[1].point.y - d[0].point.y) as f32,
                    ];
                    (d[1], vector)
                }),
            );
            for (dab, [dx, dy]) in travels {
                let Some(part) = Area::bounds(
                    std::iter::once(dab.point),
                    f64::from(stroke.brush.radius) + 0.5,
                    size,
                )
                .and_then(|a| a.intersection(area)) else {
                    continue;
                };
                for i in 0..part.len() {
                    let (x, y) = part.xy(i);
                    let j = area.index(x, y).unwrap();
                    let w = stroke.dab_weight(dab, part.point(i)).powf(item.falloff);
                    motion[j][0] -= dx * w;
                    motion[j][1] -= dy * w;
                }
            }
        } else if matches!(item.mode, LiquifyMode::Pinch | LiquifyMode::Bulge) {
            let mut weight = vec![0.0; area.len()];
            let sign = if item.mode == LiquifyMode::Pinch {
                1.0
            } else {
                -1.0
            };
            for dab in dabs {
                let Some(part) = Area::bounds(
                    std::iter::once(dab.point),
                    f64::from(stroke.brush.radius) + 0.5,
                    size,
                )
                .and_then(|a| a.intersection(area)) else {
                    continue;
                };
                for i in 0..part.len() {
                    let (x, y) = part.xy(i);
                    let j = area.index(x, y).unwrap();
                    let p = part.point(i);
                    let w = stroke.dab_weight(dab, p);
                    weight[j] += w;
                    motion[j][0] += sign * (p.x - dab.point.x) as f32 * w;
                    motion[j][1] += sign * (p.y - dab.point.y) as f32 * w;
                }
            }
            for (vector, w) in motion.iter_mut().zip(weight) {
                if w > 0.0 {
                    *vector = vector.map(|v| 0.25 * v / w);
                }
            }
        }
        let next: Vec<Vector> = (0..area.len())
            .into_par_iter()
            .map(|i| {
                let (x, y) = area.xy(i);
                let old = at(&field, patch.area, x, y);
                let support = protection[patch.area.index(x, y).unwrap()];
                let w = ink[i].powf(item.falloff) * support * strength;
                if w == 0.0 {
                    return old;
                }
                match item.mode {
                    LiquifyMode::Restore => old.map(|v| v * (1.0 - w)),
                    LiquifyMode::Smooth => {
                        let neighbors = [
                            at(&field, patch.area, x.wrapping_sub(1), y),
                            at(&field, patch.area, x + 1, y),
                            at(&field, patch.area, x, y.wrapping_sub(1)),
                            at(&field, patch.area, x, y + 1),
                        ];
                        std::array::from_fn(|c| {
                            old[c] * (1.0 - w)
                                + w * 0.25 * neighbors.iter().map(|p| p[c]).sum::<f32>()
                        })
                    }
                    mode => {
                        let scale = if mode == LiquifyMode::Push {
                            strength * support * stroke.strength * stroke.brush.opacity
                        } else {
                            w
                        };
                        let step = motion[i].map(|v| v * scale);
                        let earlier = field_sample(&field, patch.area, position(x, y, step));
                        std::array::from_fn(|c| step[c] + earlier[c])
                    }
                }
            })
            .collect();
        for (i, delta) in next.into_iter().enumerate() {
            let (x, y) = area.xy(i);
            field[patch.area.index(x, y).unwrap()] = delta;
        }
    }
    let mut diagnostics = evaluate(input, &field, patch.area, coverage, maximum)?;
    if let Some(anatomy) = anatomy {
        diagnostics.anatomy =
            Some(anatomy.measure(|point| field_sample(&field, patch.area, point))?);
    }
    patch
        .pixels
        .par_iter_mut()
        .zip(patch.ink.par_iter_mut())
        .zip(field.par_iter())
        .enumerate()
        .for_each(|(i, ((pixel, ink), &delta))| {
            let length = delta[0].hypot(delta[1]);
            if length > 0.0 {
                let (x, y) = patch.area.xy(i);
                *pixel = sample(input, position(x, y, delta));
                *ink = (length / maximum).min(1.0);
            }
        });
    patch.field = Some(field);
    Ok(diagnostics)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Point,
        retouch::{Brush, BrushPoint},
    };
    use uuid::Uuid;

    #[test]
    fn warp_pins_hard_protection_and_restore_recovers_the_input() {
        let area = Area {
            x: 0,
            y: 0,
            width: 64,
            height: 48,
        };
        let input = Raster {
            width: 64,
            height: 48,
            pixels: (0..area.len())
                .map(|i| {
                    let (x, y) = area.xy(i);
                    [x as f32 / 64.0, y as f32 / 48.0, 0.3, 1.0]
                })
                .collect(),
        };
        let coverage = Coverage {
            area,
            weights: (0..area.len())
                .map(|i| {
                    let (x, y) = area.xy(i);
                    f32::from(x > 2 && x < 61 && y > 2 && y < 45 && x != 40)
                })
                .collect(),
        };
        let stroke = Stroke {
            id: Uuid::new_v4(),
            enabled: true,
            strength: 1.0,
            path: vec![BrushPoint {
                point: Point { x: 31.5, y: 24.5 },
                pressure: 1.0,
                radius: None,
            }],
            brush: Brush {
                radius: 16.0,
                hardness: 0.2,
                opacity: 1.0,
                flow: 1.0,
                spacing: 0.25,
            },
        };
        let push = LiquifyStroke {
            stroke,
            mode: LiquifyMode::Push,
            vector: Some([1.5, 0.0]),
            falloff: 1.5,
        };
        let mut patch = Patch::new(&input, area);
        let warp = apply(
            &input,
            &mut patch,
            &coverage,
            std::slice::from_ref(&push),
            1.0,
            2.5,
            None,
        )
        .unwrap();
        assert_eq!(warp.invalid_samples, 0);
        assert!(warp.maximum_displacement <= 1.5 && warp.maximum_displacement > 1.2);
        for (i, &value) in coverage.weights.iter().enumerate() {
            if value == 0.0 {
                assert_eq!(input.pixels[i], patch.pixels[i]);
            }
        }
        let mut patch = Patch::new(&input, area);
        let mut restore = push.clone();
        restore.mode = LiquifyMode::Restore;
        restore.vector = None;
        restore.stroke.brush.radius = 32.0;
        restore.stroke.brush.hardness = 1.0;
        let restored = apply(
            &input,
            &mut patch,
            &coverage,
            &[push, restore],
            1.0,
            2.5,
            None,
        )
        .unwrap();
        assert!(restored.maximum_displacement < warp.maximum_displacement * 0.3);
    }

    #[test]
    fn foldover_is_rejected_even_where_input_bounds_contain_the_footprint() {
        let area = Area {
            x: 0,
            y: 0,
            width: 6,
            height: 6,
        };
        let input = Raster {
            width: 6,
            height: 6,
            pixels: vec![[0.1, 0.2, 0.3, 1.0]; 36],
        };
        let coverage = Coverage {
            area,
            weights: vec![1.0; 36],
        };
        let mut field = vec![[0.0; 2]; 36];
        field[14] = [1.2, 0.0];
        field[15] = [-1.2, 0.0];
        let failure = evaluate(&input, &field, area, &coverage, 2.0).unwrap_err();
        assert_eq!(failure.code, crate::ErrorCode::RetouchNeedsReview);
        assert!(failure.message.contains("0 invalid footprints"));
    }
}
