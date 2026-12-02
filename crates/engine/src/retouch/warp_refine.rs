use rayon::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    PixelRegion, Point, Result,
    color::{Pixel, Raster},
};

use super::warp::{Vector, at, footprint, position};
use super::{
    Area, BrushPoint, Coverage, LiquifyStroke, WarpDiagnostics, invalid, pixel, review, sample,
    usable,
};

/// Fixed source-oriented points and continuous lines on the native edit grid.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WarpConstraints {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = 64))]
    pub anchors: Vec<Point>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = 32))]
    pub lines: Vec<[Point; 2]>,
}

impl WarpConstraints {
    pub(super) fn validate(&self) -> Result<()> {
        if self.anchors.len() > 64
            || self.lines.len() > 32
            || self
                .anchors
                .iter()
                .chain(self.lines.iter().flatten())
                .any(|p| !(p.x.is_finite() && p.y.is_finite()))
            || self
                .lines
                .iter()
                .any(|[a, b]| super::brush::distance(*a, *b) < 1.0)
        {
            return Err(invalid(
                "liquify constraints need finite anchors and distinct line endpoints at least 1 px apart",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct WarpRefinement {
    /// Scale applied to the composed inverse displacement to keep it valid.
    pub field_scale: f32,
    pub unscaled_foldover_cells: u64,
    pub unscaled_out_of_bounds_samples: u64,
    pub unscaled_protected_footprints: u64,
    pub unscaled_displacement_limit_samples: u64,
    pub unscaled_maximum_displacement_pixels: f32,
    pub protection_attenuated_pixels: u64,
    pub strain_review_cells: u64,
    pub assessed_cells: u64,
    pub minimum_principal_stretch: f32,
    pub maximum_principal_stretch: f32,
    pub maximum_displacement_gradient: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub line_displacement_pixels: Vec<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anchor_displacement_pixels: Vec<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unresolved_contour_points: Vec<usize>,
    pub strokes: Vec<WarpStrokeMeasurement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attenuated_regions: Vec<WarpRegion>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct WarpRegion {
    pub bounds: PixelRegion,
    pub field_scale: f32,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct WarpStrokeMeasurement {
    pub stroke_id: uuid::Uuid,
    /// Peak native-pixel inverse step before protection, after brush and artistic strength.
    pub requested_step_pixels: f32,
    /// Peak inverse step after protection and before the final field scale.
    pub protected_step_pixels: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<WarpControlMeasurement>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct WarpControlMeasurement {
    pub source: Point,
    pub requested_destination: Point,
    /// Forward position after all composed strokes and constraints.
    pub achieved_destination: Option<Point>,
    pub destination_error_pixels: Option<f64>,
}

pub(super) fn falloff(value: f32) -> f32 {
    let t = value.clamp(0.0, 1.0);
    (t * t * t * (10.0 + t * (-15.0 + 6.0 * t))).clamp(0.0, 1.0)
}

fn brush_taper(t: f32, falloff: f32) -> f32 {
    // Integrate a C1 slope with eased ends and a constant middle. The end
    // derivatives vanish, and the transition spreads strain more uniformly
    // than applying the falloff exponent inside a quintic smoothstep.
    const SHOULDER: f32 = 0.20;
    let distance = t.min(1.0 - t);
    let u = (distance / SHOULDER).min(1.0);
    let half = (SHOULDER * u * u * u * (1.0 - 0.5 * u) + (distance - SHOULDER).max(0.0))
        / (1.0 - SHOULDER);
    let value = if t < 0.5 { half } else { 1.0 - half };
    value.powf(0.5 + 0.5 * falloff)
}

pub(super) fn brush_weight(item: &LiquifyStroke, dab: BrushPoint, point: Point) -> f32 {
    let brush = item.stroke.brush;
    let outer = brush.radius + 0.5;
    let inner = (brush.radius * brush.hardness - 0.5).clamp(0.0, 0.8 * outer);
    let distance = super::brush::distance(dab.point, point) as f32;
    let t = ((outer - distance) / (outer - inner)).clamp(0.0, 1.0);
    brush_taper(t, item.falloff) * dab.pressure * brush.flow
}

#[derive(Clone, Copy)]
pub(super) enum Pin {
    Point(Point),
    Line([Point; 2]),
}

impl Pin {
    fn distance(self, point: Point) -> f32 {
        match self {
            Self::Point(anchor) => super::brush::distance(anchor, point) as f32,
            Self::Line([a, b]) => super::contour::segment_distance(point, [a, b]) as f32,
        }
    }

    fn bounds(self, radius: f32, size: (u32, u32)) -> Option<Area> {
        match self {
            Self::Point(p) => Area::bounds([p].into_iter(), f64::from(radius), size),
            Self::Line(line) => Area::bounds(line.into_iter(), f64::from(radius), size),
        }
    }
}

pub(super) struct Protection {
    pub weights: Vec<f32>,
    /// Zero at all pixel centers that must remain fixed, including a
    /// one-pixel collar where a subpixel anchor's bilinear samples lie.
    pub fixed: Coverage,
}

pub(super) fn protection(
    area: Area,
    coverage: &Coverage,
    maximum: f32,
    size: (u32, u32),
    pins: &[Pin],
) -> Protection {
    let grid = coverage.area;
    let stride = grid.width as usize;
    let mut fixed = Coverage {
        area: grid,
        weights: coverage.weights.clone(),
    };
    for pin in pins {
        let Some(bounds) = pin.bounds(1.5, size).and_then(|b| b.intersection(grid)) else {
            continue;
        };
        for i in 0..bounds.len() {
            if pin.distance(bounds.point(i)) <= std::f32::consts::SQRT_2 {
                let (x, y) = bounds.xy(i);
                fixed.weights[grid.index(x, y).unwrap()] = 0.0;
            }
        }
    }
    let width = 2.25 * maximum + 3.0;
    let soft_seed: [f32; 256] = std::array::from_fn(|i| {
        let weight = i as f32 / 256.0;
        let (mut low, mut high) = (0.0, 1.0);
        for _ in 0..12 {
            let mid = (low + high) * 0.5;
            if falloff(mid) < weight {
                low = mid;
            } else {
                high = mid;
            }
        }
        1.0 + width * (low + high) * 0.5
    });
    let mut distance: Vec<_> = fixed
        .weights
        .iter()
        .enumerate()
        .map(|(i, &weight)| {
            let (x, y) = grid.xy(i);
            if weight == 0.0 || x == 0 || y == 0 || x + 1 == size.0 || y + 1 == size.1 {
                0.0
            } else if weight < 1.0 {
                soft_seed[(weight * 256.0) as usize]
            } else {
                f32::INFINITY
            }
        })
        .collect();
    // Two-pass 8-neighbor chamfer distance. The coefficients conservatively
    // underestimate Euclidean distance in every direction.
    let cost_axis = 0.923_879_5;
    let cost_diagonal = 1.306_562_9;
    for i in 0..distance.len() {
        let column = i % stride;
        if column > 0 {
            distance[i] = distance[i].min(distance[i - 1] + cost_axis);
        }
        if i >= stride {
            distance[i] = distance[i].min(distance[i - stride] + cost_axis);
            if column > 0 {
                distance[i] = distance[i].min(distance[i - stride - 1] + cost_diagonal);
            }
            if column + 1 < stride {
                distance[i] = distance[i].min(distance[i - stride + 1] + cost_diagonal);
            }
        }
    }
    for i in (0..distance.len()).rev() {
        let column = i % stride;
        if column + 1 < stride {
            distance[i] = distance[i].min(distance[i + 1] + cost_axis);
        }
        if i + stride < distance.len() {
            distance[i] = distance[i].min(distance[i + stride] + cost_axis);
            if column > 0 {
                distance[i] = distance[i].min(distance[i + stride - 1] + cost_diagonal);
            }
            if column + 1 < stride {
                distance[i] = distance[i].min(distance[i + stride + 1] + cost_diagonal);
            }
        }
    }
    let weights = (0..area.len())
        .into_par_iter()
        .map(|i| {
            let (x, y) = area.xy(i);
            let j = grid.index(x, y).unwrap();
            fixed.weights[j].min(falloff((distance[j] - 1.0) / width))
        })
        .collect();
    Protection { weights, fixed }
}

pub(super) fn halo(maximum: f32) -> u32 {
    (2.25 * maximum + 5.0).ceil() as u32
}

#[derive(Default)]
struct Geometry {
    stats: WarpDiagnostics,
    foldovers: u64,
    out_of_bounds: u64,
    protected: u64,
    limited: u64,
    strain: u64,
    cells: u64,
    minimum_stretch: f32,
    maximum_stretch: f32,
    gradient: f32,
}

impl Geometry {
    fn valid(&self) -> bool {
        self.stats.invalid_samples == 0 && self.foldovers == 0
    }
}

fn geometry(
    input: &Raster,
    field: &[Vector],
    area: Area,
    fixed: &Coverage,
    limit: f32,
    scale: f32,
) -> Geometry {
    let mut out = Geometry {
        stats: WarpDiagnostics {
            min_jacobian: 1.0,
            max_jacobian: 1.0,
            ..Default::default()
        },
        minimum_stretch: 1.0,
        maximum_stretch: 1.0,
        ..Default::default()
    };
    let mut total = 0.0;
    for (i, vector) in field.iter().enumerate() {
        let delta = vector.map(|v| v * scale);
        let length_sq = delta[0] * delta[0] + delta[1] * delta[1];
        if length_sq == 0.0 {
            continue;
        }
        let (x, y) = area.xy(i);
        let from = position(x, y, delta);
        let length = length_sq.sqrt();
        let limited = length > limit + 1e-5;
        let out_of_bounds = !usable(from, input);
        let protected = !out_of_bounds && (fixed.at(x, y) == 0.0 || !footprint(fixed, from));
        out.out_of_bounds += u64::from(out_of_bounds);
        out.protected += u64::from(protected);
        out.limited += u64::from(limited);
        out.stats.invalid_samples += u64::from(out_of_bounds || protected || limited);
        out.stats.maximum_displacement = out.stats.maximum_displacement.max(length);
        total += f64::from(length);
        out.stats.displaced_pixels += 1;
    }
    if out.stats.displaced_pixels != 0 {
        out.stats.mean_displacement = total / out.stats.displaced_pixels as f64;
    }

    for y in area.y.saturating_sub(1)..(area.y + area.height).min(input.height - 1) {
        for x in area.x.saturating_sub(1)..(area.x + area.width).min(input.width - 1) {
            let [a, b, c, d] = [
                at(field, area, x, y),
                at(field, area, x + 1, y),
                at(field, area, x, y + 1),
                at(field, area, x + 1, y + 1),
            ];
            if a == b && a == c && a == d {
                continue;
            }
            out.cells += 1;
            let diff = |start: Vector, end: Vector| {
                [(end[0] - start[0]) * scale, (end[1] - start[1]) * scale]
            };
            let mut fold = false;
            let mut strain = false;
            // The determinant of a bilinear map is affine in each cell.
            // Its four corners bound it over the complete cell.
            for [ux, uy] in [diff(a, b), diff(c, d)] {
                for [vx, vy] in [diff(a, c), diff(b, d)] {
                    let u = [1.0 + ux, uy];
                    let v = [vx, 1.0 + vy];
                    let determinant = u[0] * v[1] - u[1] * v[0];
                    out.stats.min_jacobian = out.stats.min_jacobian.min(determinant);
                    out.stats.max_jacobian = out.stats.max_jacobian.max(determinant);
                    fold |= determinant <= 0.0 || !determinant.is_finite();
                    // Singular values detect shear even when area is unchanged.
                    let uu = u[0] * u[0] + u[1] * u[1];
                    let vv = v[0] * v[0] + v[1] * v[1];
                    let uv = u[0] * v[0] + u[1] * v[1];
                    let largest = (0.5 * (uu + vv + (uu - vv).hypot(2.0 * uv))).sqrt();
                    let smallest = if largest > 0.0 {
                        determinant.abs() / largest
                    } else {
                        0.0
                    };
                    out.minimum_stretch = out.minimum_stretch.min(smallest);
                    out.maximum_stretch = out.maximum_stretch.max(largest);
                    let gradient = (ux * ux + uy * uy + vx * vx + vy * vy).sqrt();
                    out.gradient = out.gradient.max(gradient);
                    strain |= smallest < 0.60 || largest > 1.65 || gradient > 0.75;
                }
            }
            out.foldovers += u64::from(fold);
            out.strain += u64::from(strain);
        }
    }
    out.stats.invalid_cells = out.foldovers;
    out
}

pub(super) fn qualify_field(
    input: &Raster,
    field: &mut [Vector],
    area: Area,
    fixed: &Coverage,
    limit: f32,
    protection_attenuated_pixels: u64,
) -> Result<WarpDiagnostics> {
    let proposed = geometry(input, field, area, fixed, limit, 1.0);
    let summarize = |accepted: &Geometry, scale| WarpRefinement {
        field_scale: scale,
        unscaled_foldover_cells: proposed.foldovers,
        unscaled_out_of_bounds_samples: proposed.out_of_bounds,
        unscaled_protected_footprints: proposed.protected,
        unscaled_displacement_limit_samples: proposed.limited,
        unscaled_maximum_displacement_pixels: proposed.stats.maximum_displacement,
        protection_attenuated_pixels,
        strain_review_cells: accepted.strain,
        assessed_cells: accepted.cells,
        minimum_principal_stretch: accepted.minimum_stretch,
        maximum_principal_stretch: accepted.maximum_stretch,
        maximum_displacement_gradient: accepted.gradient,
        line_displacement_pixels: vec![],
        anchor_displacement_pixels: vec![],
        unresolved_contour_points: vec![],
        strokes: vec![],
        attenuated_regions: vec![],
    };
    if proposed.valid() && proposed.stats.min_jacobian >= 0.25 {
        let diagnostics = summarize(&proposed, 1.0);
        return Ok(WarpDiagnostics {
            refinement: Some(diagnostics),
            ..proposed.stats
        });
    }

    // Retest each candidate. A convex blend with identity does not in
    // general preserve a Jacobian bound for arbitrary 2D transforms.
    let mut scale: f32 = (limit / proposed.stats.maximum_displacement).clamp(0.0, 1.0);
    for _ in 0..12 {
        let candidate = geometry(input, field, area, fixed, limit, scale);
        if candidate.valid()
            && candidate.stats.min_jacobian >= 0.25
            && candidate.stats.displaced_pixels > 0
        {
            let diagnostics = summarize(&candidate, scale);
            field
                .par_iter_mut()
                .for_each(|vector| *vector = vector.map(|v| v * scale));
            return Ok(WarpDiagnostics {
                refinement: Some(diagnostics),
                ..candidate.stats
            });
        }
        scale *= 0.75;
    }
    Err(review(format!(
        "liquify has no usable constrained field: {} folded cells, {} out-of-bounds samples, {} protected footprints, {} samples above the displacement limit",
        proposed.foldovers, proposed.out_of_bounds, proposed.protected, proposed.limited,
    )))
}

/// A pixel cell may straddle the edge of a stroke rectangle. Keep
/// neighboring rectangles in one solve and leave a zero sample between
/// independent components.
pub(super) fn add_region(regions: &mut Vec<Area>, mut area: Area, size: (u32, u32)) {
    let mut i = 0;
    while i < regions.len() {
        if area.grow(1, size).intersection(regions[i]).is_some() {
            area = area.union(regions.swap_remove(i));
            i = 0;
        } else {
            i += 1;
        }
    }
    regions.push(area);
}

pub(super) fn qualify_components(
    input: &Raster,
    field: &mut [Vector],
    area: Area,
    fixed: &Coverage,
    limit: f32,
    regions: &[Area],
    protection_attenuated_pixels: u64,
) -> Result<WarpDiagnostics> {
    if regions.len() <= 1 {
        let mut stats = qualify_field(
            input,
            field,
            area,
            fixed,
            limit,
            protection_attenuated_pixels,
        )?;
        let refinement = stats.refinement.as_mut().unwrap();
        if refinement.field_scale < 1.0 {
            refinement.attenuated_regions.push(WarpRegion {
                bounds: regions.first().copied().unwrap_or(area).into(),
                field_scale: refinement.field_scale,
            });
        }
        return Ok(stats);
    }
    let mut parts = regions.iter().map(|&region| {
        let mut local = (0..region.len())
            .map(|i| {
                let (x, y) = region.xy(i);
                at(field, area, x, y)
            })
            .collect::<Vec<_>>();
        let mut stats = qualify_field(input, &mut local, region, fixed, limit, 0)?;
        let refinement = stats.refinement.as_mut().unwrap();
        if refinement.field_scale < 1.0 {
            refinement.attenuated_regions.push(WarpRegion {
                bounds: region.into(),
                field_scale: refinement.field_scale,
            });
            for (i, vector) in local.into_iter().enumerate() {
                let (x, y) = region.xy(i);
                field[area.index(x, y).unwrap()] = vector;
            }
        }
        Ok::<_, crate::Error>(stats)
    });
    let mut total = parts.next().unwrap()?;
    total.mean_displacement *= total.displaced_pixels as f64;
    for part in parts {
        let part = part?;
        total.mean_displacement += part.mean_displacement * part.displaced_pixels as f64;
        total.displaced_pixels += part.displaced_pixels;
        total.maximum_displacement = total.maximum_displacement.max(part.maximum_displacement);
        total.min_jacobian = total.min_jacobian.min(part.min_jacobian);
        total.max_jacobian = total.max_jacobian.max(part.max_jacobian);
        let a = total.refinement.as_mut().unwrap();
        let b = part.refinement.unwrap();
        a.field_scale = a.field_scale.min(b.field_scale);
        a.unscaled_foldover_cells += b.unscaled_foldover_cells;
        a.unscaled_out_of_bounds_samples += b.unscaled_out_of_bounds_samples;
        a.unscaled_protected_footprints += b.unscaled_protected_footprints;
        a.unscaled_displacement_limit_samples += b.unscaled_displacement_limit_samples;
        a.unscaled_maximum_displacement_pixels = a
            .unscaled_maximum_displacement_pixels
            .max(b.unscaled_maximum_displacement_pixels);
        a.strain_review_cells += b.strain_review_cells;
        a.assessed_cells += b.assessed_cells;
        a.minimum_principal_stretch = a.minimum_principal_stretch.min(b.minimum_principal_stretch);
        a.maximum_principal_stretch = a.maximum_principal_stretch.max(b.maximum_principal_stretch);
        a.maximum_displacement_gradient = a
            .maximum_displacement_gradient
            .max(b.maximum_displacement_gradient);
        a.attenuated_regions.extend(b.attenuated_regions);
    }
    if total.displaced_pixels > 0 {
        total.mean_displacement /= total.displaced_pixels as f64;
    }
    total
        .refinement
        .as_mut()
        .unwrap()
        .protection_attenuated_pixels = protection_attenuated_pixels;
    Ok(total)
}

pub(super) fn forward(source: Point, field: &impl Fn(Point) -> Vector) -> Option<Point> {
    let offset = |p: Point, x: f64, y: f64| Point {
        x: p.x + x,
        y: p.y + y,
    };
    let residual = |p: Point| {
        let [dx, dy] = field(p).map(f64::from);
        [p.x + dx - source.x, p.y + dy - source.y]
    };
    let mut p = source;
    for _ in 0..24 {
        let [rx, ry] = residual(p);
        let error = rx.hypot(ry);
        if error < 0.0001 {
            return Some(p);
        }
        let h = 0.125;
        let derivative = |dx: f64, dy: f64| {
            let a = residual(offset(p, dx, dy));
            let b = residual(offset(p, -dx, -dy));
            [(a[0] - b[0]) / (2.0 * h), (a[1] - b[1]) / (2.0 * h)]
        };
        let [ux, uy] = derivative(h, 0.0);
        let [vx, vy] = derivative(0.0, h);
        let det = ux * vy - vx * uy;
        if det <= 0.0 || !det.is_finite() {
            break;
        }
        let dx = (vy * rx - vx * ry) / det;
        let dy = (ux * ry - uy * rx) / det;
        let step = (0..8).find_map(|backoff| {
            let gain = 0.5_f64.powi(backoff);
            let candidate = offset(p, -gain * dx, -gain * dy);
            let [rx, ry] = residual(candidate);
            (rx.hypot(ry) < error).then_some(candidate)
        });
        let Some(next) = step else {
            break;
        };
        p = next;
    }
    let [x, y] = residual(p);
    (x.hypot(y) <= 0.02).then_some(p)
}

pub(super) fn sample_detail(input: &Raster, fixed: &Coverage, point: Point) -> Pixel {
    let x = point.x - 0.5;
    let y = point.y - 0.5;
    let ix = x as u32;
    let iy = y as u32;
    if ix == 0 || iy == 0 || ix + 2 >= input.width || iy + 2 >= input.height {
        return sample(input, point);
    }
    let alpha = pixel(input, ix, iy)[3];
    let mut taps = [[[0.0; 4]; 4]; 4];
    for (row, samples) in taps.iter_mut().enumerate() {
        for (column, value) in samples.iter_mut().enumerate() {
            let (a, b) = (ix - 1 + column as u32, iy - 1 + row as u32);
            *value = pixel(input, a, b);
            if fixed.at(a, b) == 0.0 || value[3] != alpha {
                return sample(input, point);
            }
        }
    }
    let cubic = |[a, b, c, d]: [f32; 4], t: f32| {
        let m = 0.5 * (c - a);
        let n = 0.5 * (d - b);
        let delta = c - b;
        (b + t * (m + t * (3.0 * delta - 2.0 * m - n + t * (m + n - 2.0 * delta))))
            .clamp(b.min(c), b.max(c))
    };
    let (tx, ty) = (x.fract() as f32, y.fract() as f32);
    std::array::from_fn(|channel| {
        let rows = taps.map(|values| cubic(values.map(|p| p[channel]), tx));
        cubic(rows, ty)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_raster() -> (Raster, Area, Coverage) {
        let area = Area {
            x: 0,
            y: 0,
            width: 96,
            height: 80,
        };
        let pixels = (0..area.len())
            .map(|i| {
                let (x, y) = area.xy(i);
                let value = |coordinate: f32| 0.5 + 0.35 * (coordinate * 0.95).cos();
                [value(x as f32), value(y as f32), 0.3, 1.0]
            })
            .collect();
        let input = Raster {
            width: area.width,
            height: area.height,
            pixels,
        };
        let coverage = Coverage {
            area,
            weights: vec![1.0; area.len()],
        };
        (input, area, coverage)
    }

    #[test]
    fn brush_taper_spreads_the_default_transition_without_losing_the_peak() {
        let refined = |t| brush_taper(t, 1.5);
        let legacy = |t| super::super::smooth(t).powf(1.5);
        let peak_slope = |sample: &dyn Fn(f32) -> f32| {
            (0..1000)
                .map(|i| {
                    let t = i as f32 / 1000.0;
                    1000.0 * (sample(t + 0.001) - sample(t))
                })
                .fold(0.0_f32, f32::max)
        };
        assert_eq!(refined(0.0), 0.0);
        assert_eq!(refined(1.0), 1.0);
        assert!(peak_slope(&refined) < peak_slope(&legacy) * 0.95);
    }

    #[test]
    fn detail_sampler_reduces_fractional_shift_error_and_respects_protected_taps() {
        let (input, _, mut coverage) = test_raster();
        let mut linear = 0.0;
        let mut cubic = 0.0;
        for x in 10..80 {
            let p = Point {
                x: f64::from(x) + 0.9,
                y: 31.5,
            };
            let expected = 0.5 + 0.35 * ((x as f32 + 0.4) * 0.95).cos();
            linear += (sample(&input, p)[0] - expected).powi(2);
            cubic += (sample_detail(&input, &coverage, p)[0] - expected).powi(2);
        }
        assert!(cubic < linear * 0.65, "cubic {cubic} vs bilinear {linear}");
        let p = Point { x: 22.75, y: 31.5 };
        let protected_tap = coverage.area.index(21, 31).unwrap();
        coverage.weights[protected_tap] = 0.0;
        assert_eq!(sample_detail(&input, &coverage, p), sample(&input, p));
    }

    #[test]
    fn refinement_rejects_folded_candidate_and_distinguishes_stretch_from_invalidity() {
        let (input, area, coverage) = test_raster();
        let mut folded = vec![[0.0; 2]; area.len()];
        folded[area.index(44, 40).unwrap()] = [1.2, 0.0];
        folded[area.index(45, 40).unwrap()] = [-1.2, 0.0];
        let report = qualify_field(&input, &mut folded, area, &coverage, 2.0, 0).unwrap();
        let details = report.refinement.unwrap();
        assert_eq!(report.invalid_cells, 0);
        assert!(details.field_scale < 1.0 && details.unscaled_foldover_cells != 0);

        let mut shear = vec![[0.0; 2]; area.len()];
        shear[area.index(55, 40).unwrap()] = [0.7, 0.0];
        let report = qualify_field(&input, &mut shear, area, &coverage, 2.0, 0).unwrap();
        let details = report.refinement.unwrap();
        assert_eq!(details.field_scale, 1.0);
        assert!(details.strain_review_cells > 0);
        assert_eq!(details.unscaled_foldover_cells, 0);
    }
}
