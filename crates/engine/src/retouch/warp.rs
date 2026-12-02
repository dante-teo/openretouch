use rayon::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Point, Result, color::Raster};

use super::{
    Area, Coverage, Patch, Stroke, WarpConstraints, WarpControlMeasurement, WarpDiagnostics,
    WarpStrokeMeasurement, invalid, review, sample, usable,
    warp_refine::{self, Pin},
};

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

pub(super) type Vector = [f32; 2];

pub(super) fn at(field: &[Vector], area: Area, x: u32, y: u32) -> Vector {
    area.index(x, y).map_or([0.0; 2], |i| field[i])
}

pub(super) fn position(x: u32, y: u32, [dx, dy]: Vector) -> Point {
    Point {
        x: f64::from(x) + 0.5 + f64::from(dx),
        y: f64::from(y) + 0.5 + f64::from(dy),
    }
}

pub(super) fn field_sample(field: &[Vector], area: Area, p: Point) -> Vector {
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

pub(super) fn footprint(coverage: &Coverage, p: Point) -> bool {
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

pub(super) fn transition_motion(strokes: &[LiquifyStroke], strength: f32, limit: f32) -> f32 {
    strokes
        .iter()
        .filter(|item| item.stroke.active())
        .map(|item| {
            let stroke = &item.stroke;
            let motion = match item.mode {
                LiquifyMode::Push => item.vector.map_or_else(
                    || {
                        stroke
                            .path
                            .windows(2)
                            .map(|pair| super::brush::distance(pair[0].point, pair[1].point) as f32)
                            .sum()
                    },
                    |[x, y]| x.hypot(y),
                ),
                LiquifyMode::Pinch | LiquifyMode::Bulge => 0.25 * stroke.brush.radius,
                LiquifyMode::Restore | LiquifyMode::Smooth => 0.0,
            };
            motion * (strength * stroke.strength * stroke.brush.flow * stroke.brush.opacity)
        })
        .fold(0.0_f32, f32::max)
        .min(limit)
}

pub(super) struct WarpOptions<'a> {
    pub maximum: f32,
    pub anatomy: Option<&'a super::AnatomyGeometry>,
    pub refined: bool,
    pub constraints: Option<&'a WarpConstraints>,
}

pub(super) fn apply(
    input: &Raster,
    patch: &mut Patch,
    coverage: &Coverage,
    strokes: &[LiquifyStroke],
    strength: f32,
    options: WarpOptions<'_>,
) -> Result<WarpDiagnostics> {
    let WarpOptions {
        maximum,
        anatomy,
        refined,
        constraints,
    } = options;
    let size = (input.width, input.height);
    let mut field = vec![[0.0; 2]; patch.area.len()];
    let pins: Vec<_> = anatomy
        .into_iter()
        .flat_map(|a| a.anchors())
        .map(Pin::Point)
        .chain(
            constraints
                .into_iter()
                .flat_map(|c| c.anchors.iter().copied().map(Pin::Point)),
        )
        .chain(
            constraints
                .into_iter()
                .flat_map(|c| c.lines.iter().copied().map(Pin::Line)),
        )
        .collect();
    let refined_protection = refined.then(|| {
        warp_refine::protection(
            patch.area,
            coverage,
            transition_motion(strokes, strength, maximum),
            size,
            &pins,
        )
    });
    let legacy_protection;
    let protection = if let Some(protection) = &refined_protection {
        &protection.weights
    } else {
        let width = transition_width(maximum);
        legacy_protection = (0..patch.area.len())
            .into_par_iter()
            .map(|i| {
                let (x, y) = patch.area.xy(i);
                protected_transition(coverage, x, y, width)
            })
            .collect::<Vec<_>>();
        &legacy_protection
    };
    let mut attenuated = refined.then(|| vec![false; patch.area.len()]);
    let mut measurements = Vec::new();
    let mut regions = Vec::new();
    for item in strokes.iter().filter(|s| s.stroke.active()) {
        let stroke = &item.stroke;
        let Some(area) = stroke.area(size).and_then(|a| a.intersection(patch.area)) else {
            continue;
        };
        if refined
            && matches!(
                item.mode,
                LiquifyMode::Push | LiquifyMode::Pinch | LiquifyMode::Bulge | LiquifyMode::Smooth
            )
        {
            warp_refine::add_region(&mut regions, area, size);
        }
        let dabs = stroke.dabs();
        let ink = if refined {
            if item.mode == LiquifyMode::Push {
                vec![]
            } else {
                stroke.rasterize_with(area, size, |dab, p| warp_refine::brush_weight(item, dab, p))
            }
        } else {
            stroke.rasterize(area, size)
        };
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
                    let p = part.point(i);
                    let w = if refined {
                        warp_refine::brush_weight(item, dab, p)
                    } else {
                        stroke.dab_weight(dab, p).powf(item.falloff)
                    };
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
                    let w = if refined {
                        warp_refine::brush_weight(item, dab, p)
                    } else {
                        stroke.dab_weight(dab, p)
                    };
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
        let geometric = matches!(
            item.mode,
            LiquifyMode::Push | LiquifyMode::Pinch | LiquifyMode::Bulge
        );
        let mut requested_step = 0.0_f32;
        let mut protected_step = 0.0_f32;
        let step_strength = strength * stroke.strength * stroke.brush.opacity;
        if geometric && let Some(attenuated) = &mut attenuated {
            for (i, vector) in motion.iter().enumerate() {
                let (x, y) = area.xy(i);
                let j = patch.area.index(x, y).unwrap();
                let scale = if item.mode == LiquifyMode::Push {
                    step_strength
                } else {
                    strength * ink[i]
                };
                let unprotected = vector[0].hypot(vector[1]) * scale;
                let protected = unprotected * protection[j];
                requested_step = requested_step.max(unprotected);
                protected_step = protected_step.max(protected);
                attenuated[j] |= unprotected - protected > 0.001;
            }
            let control = item.vector.map(|[dx, dy]| {
                let first = stroke.path[0];
                let factor = step_strength * stroke.brush.flow * first.pressure;
                WarpControlMeasurement {
                    source: Point {
                        x: first.point.x - f64::from(dx * factor),
                        y: first.point.y - f64::from(dy * factor),
                    },
                    requested_destination: first.point,
                    achieved_destination: None,
                    destination_error_pixels: None,
                }
            });
            measurements.push(WarpStrokeMeasurement {
                stroke_id: stroke.id,
                requested_step_pixels: requested_step,
                protected_step_pixels: protected_step,
                control,
            });
        }

        let next: Vec<Vector> = (0..area.len())
            .into_par_iter()
            .map(|i| {
                let (x, y) = area.xy(i);
                let old = at(&field, patch.area, x, y);
                let support = protection[patch.area.index(x, y).unwrap()];
                let w = if !refined {
                    ink[i].powf(item.falloff) * support * strength
                } else if item.mode == LiquifyMode::Push {
                    f32::from(motion[i] != [0.0; 2]) * support * step_strength
                } else {
                    ink[i] * support * strength
                };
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
    let mut diagnostics = if let Some(protection) = &refined_protection {
        let count = attenuated.into_iter().flatten().filter(|&v| v).count() as u64;
        warp_refine::qualify_components(
            input,
            &mut field,
            patch.area,
            &protection.fixed,
            maximum,
            &regions,
            count,
        )?
    } else {
        evaluate(input, &field, patch.area, coverage, maximum)?
    };
    if let Some(refinement) = &mut diagnostics.refinement {
        for measurement in &mut measurements {
            if let Some(control) = &mut measurement.control {
                let achieved = warp_refine::forward(control.source, &|point| {
                    field_sample(&field, patch.area, point)
                });
                control.achieved_destination = achieved;
                control.destination_error_pixels =
                    achieved.map(|p| super::brush::distance(control.requested_destination, p));
            }
        }
        refinement.strokes = measurements;
        if let Some(constraints) = constraints {
            refinement.anchor_displacement_pixels = constraints
                .anchors
                .iter()
                .map(|&p| {
                    let [x, y] = field_sample(&field, patch.area, p);
                    f64::from(x.hypot(y))
                })
                .collect();
            refinement.line_displacement_pixels = constraints
                .lines
                .iter()
                .map(|[a, b]| {
                    let length = super::brush::distance(*a, *b);
                    let steps = length.ceil() as u32;
                    (0..=steps)
                        .map(|i| {
                            let t = f64::from(i) / f64::from(steps);
                            let [dx, dy] = field_sample(
                                &field,
                                patch.area,
                                Point {
                                    x: a.x + (b.x - a.x) * t,
                                    y: a.y + (b.y - a.y) * t,
                                },
                            );
                            f64::from(dx.hypot(dy))
                        })
                        .fold(0.0, f64::max)
                })
                .collect();
        }
    }
    if let Some(anatomy) = anatomy {
        let inverse = |point| field_sample(&field, patch.area, point);
        let forward = |point| {
            if refined {
                warp_refine::forward(point, &inverse).ok_or_else(|| {
                    review("cannot resolve forward anatomy from the constrained inverse field")
                })
            } else {
                super::reshape::forward_point(point, &inverse)
            }
        };
        let measurement = anatomy.measure(forward)?;
        if let Some(refinement) = &mut diagnostics.refinement {
            refinement.unresolved_contour_points = measurement.unresolved(anatomy);
        }
        diagnostics.anatomy = Some(measurement);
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
                let from = position(x, y, delta);
                *pixel = if let Some(protection) = &refined_protection {
                    warp_refine::sample_detail(input, &protection.fixed, from)
                } else {
                    sample(input, from)
                };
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
            WarpOptions {
                maximum: 2.5,
                anatomy: None,
                refined: false,
                constraints: None,
            },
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
            WarpOptions {
                maximum: 2.5,
                anatomy: None,
                refined: false,
                constraints: None,
            },
        )
        .unwrap();
        assert!(restored.maximum_displacement < warp.maximum_displacement * 0.3);
    }

    #[test]
    fn refined_push_composes_and_keeps_line_fixed_when_a_stroke_is_edited() {
        let area = Area {
            x: 0,
            y: 0,
            width: 128,
            height: 84,
        };
        let input = Raster {
            width: area.width,
            height: area.height,
            pixels: (0..area.len())
                .map(|i| {
                    let (x, y) = area.xy(i);
                    [x as f32 / 128.0, y as f32 / 84.0, 0.3, 1.0]
                })
                .collect(),
        };
        let coverage = Coverage {
            area,
            weights: vec![1.0; area.len()],
        };
        let stroke = |x: f64| {
            let mut s = super::super::reshape::push_stroke(Point { x, y: 42.5 }, [4.0, 0.0], 24.0);
            s.stroke.brush.hardness = 0.6;
            s
        };
        let mut strokes = vec![stroke(29.5), stroke(29.5), stroke(98.5)];
        let constraints = WarpConstraints {
            anchors: vec![Point { x: 93.0, y: 44.5 }],
            lines: vec![[Point { x: 36.5, y: 15.5 }, Point { x: 36.5, y: 70.5 }]],
        };
        let run = |strokes: &[LiquifyStroke]| {
            let mut patch = Patch::new(&input, area);
            let status = apply(
                &input,
                &mut patch,
                &coverage,
                strokes,
                1.0,
                WarpOptions {
                    maximum: 7.0,
                    anatomy: None,
                    refined: true,
                    constraints: Some(&constraints),
                },
            )
            .unwrap();
            (patch, status)
        };
        let (all, report) = run(&strokes);
        let details = report.refinement.unwrap();
        assert_eq!(details.line_displacement_pixels, vec![0.0]);
        assert!(details.protection_attenuated_pixels > 0);
        assert!(
            details
                .strokes
                .iter()
                .all(|s| s.requested_step_pixels == 4.0)
        );
        assert!(
            details.strokes[0]
                .control
                .as_ref()
                .unwrap()
                .destination_error_pixels
                .unwrap()
                > 0.1
        );
        assert!(!details.attenuated_regions.is_empty());
        let (repeat, _) = run(&strokes);
        assert_eq!(all.pixels, repeat.pixels);
        strokes[0].stroke.enabled = false;
        let (right_only, _) = run(&strokes);
        for i in 0..area.len() {
            let (x, y) = area.xy(i);
            if x == 36 || x > 120 && y < 14 {
                assert_eq!(input.pixels[i], all.pixels[i]);
            }
            if x > 75 {
                assert_eq!(all.pixels[i], right_only.pixels[i]);
            }
        }
        assert_ne!(all.pixels, right_only.pixels);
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
