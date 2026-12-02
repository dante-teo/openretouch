mod donor;
mod harmonic;
mod heal;
mod reconstruct;

pub use donor::{DonorMatch, DonorRejection};
use donor::{automatic, automatic_strand};
use heal::{local_plane, plane_at, screened_heal};
pub(super) use reconstruct::reconstruct;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    PixelRegion, Point,
    adjustment::{luminance, oklab},
    color::{Pixel, Raster},
};

use super::{
    Area, Coverage, DonorCandidate, Patch, Stroke, brush::distance, invalid, mix, one, pixel, rgb,
    sample, usable, with_rgb, yes,
};

/// Choose the repair footprint. Strand repair follows narrow paths with optional local radii.
#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RepairMode {
    #[default]
    Patch,
    Strand,
}

impl RepairMode {
    pub(crate) fn is_patch(&self) -> bool {
        *self == Self::Patch
    }
}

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
    pub(super) fn validate(&self) -> crate::Result<()> {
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

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RepairIssueKind {
    NoReliableDonor,
    AutomaticSearchRequiresSmallSpot,
    DonorOutsideSource,
    DonorExcluded,
    InsufficientBoundary,
    IncompatibleBoundary,
    ReconstructionLimit,
    AmbiguousStructure,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct RepairIssue {
    pub stroke_id: Uuid,
    pub kind: RepairIssueKind,
    pub bounds: PixelRegion,
    pub skipped_pixels: usize,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
pub struct RepairQuality {
    pub boundary_samples: usize,
    pub mean_boundary_gradient_change: f64,
    pub max_boundary_gradient_change: f32,
    pub suspected_seam_pixels: usize,
    pub mean_interior_gradient_before: f64,
    pub mean_interior_gradient_after: f64,
    pub reused_donor_strokes: usize,
}

#[derive(Clone, Copy)]
struct Transform {
    source: Point,
    origin: Point,
    aligned: bool,
    sin: f64,
    cos: f64,
    scale: f64,
}

impl Transform {
    fn new(stroke: &Stroke, source: Point, aligned: bool, degrees: f32, scale: f32) -> Self {
        let (sin, cos) = f64::from(degrees).to_radians().sin_cos();
        Self {
            source,
            origin: stroke.path[0].point,
            aligned,
            sin,
            cos,
            scale: f64::from(scale),
        }
    }

    fn at(self, dest: Point, dab: Point) -> Point {
        let anchor = if self.aligned { self.origin } else { dab };
        let x = dest.x - anchor.x;
        let y = dest.y - anchor.y;
        Point {
            x: self.source.x + self.scale * (self.cos * x - self.sin * y),
            y: self.source.y + self.scale * (self.sin * x + self.cos * y),
        }
    }
}

pub(super) fn donor_area(
    strokes: &[RepairStroke],
    size: (u32, u32),
    search_area: Area,
) -> Option<Area> {
    strokes
        .iter()
        .filter(|s| s.stroke.active())
        .filter_map(|entry| {
            let Donor::Point {
                point,
                aligned,
                rotation_degrees,
                scale,
            } = entry.donor
            else {
                return Some(search_area);
            };
            let transform = Transform::new(&entry.stroke, point, aligned, rotation_degrees, scale);
            let radius = f64::from(entry.stroke.brush.radius);
            Area::bounds(
                entry
                    .stroke
                    .path
                    .iter()
                    .map(|p| transform.at(p.point, p.point)),
                (radius * 2.0 + 4.0) * f64::from(scale) + 2.0,
                size,
            )
        })
        .reduce(Area::union)
}

pub(super) fn donor_footprint(entry: &RepairStroke, point: Point) -> Stroke {
    let (aligned, rotation, scale) = match entry.donor {
        Donor::Point {
            aligned,
            rotation_degrees,
            scale,
            ..
        } => (aligned, rotation_degrees, scale),
        Donor::Auto { .. } => (true, 0.0, 1.0),
    };
    let mut stroke = entry.stroke.clone();
    let transform = Transform::new(&stroke, point, aligned, rotation, scale);
    if !aligned {
        stroke.path.truncate(1);
        // With unaligned stamping the widest dab determines the donor extent.
        stroke.path[0].radius = None;
    }
    stroke.brush.radius *= scale;
    stroke.brush.spacing = stroke.brush.spacing.min(0.25);
    stroke.strength = 1.0;
    for p in &mut stroke.path {
        p.point = transform.at(p.point, p.point);
        p.radius = p.radius.map(|r| r * scale);
        p.pressure = 1.0;
    }
    stroke
}

fn shift(point: Point, x: f64, y: f64) -> Point {
    Point {
        x: point.x + x,
        y: point.y + y,
    }
}

fn taps(raster: &Raster, from: Point) -> [(u32, u32); 4] {
    let x = from.x - 0.5;
    let y = from.y - 0.5;
    let x0 = x as u32;
    let y0 = y as u32;
    let x1 = x0 + u32::from(x.fract() != 0.0 && x0 + 1 < raster.width);
    let y1 = y0 + u32::from(y.fract() != 0.0 && y0 + 1 < raster.height);
    [(x0, y0), (x0, y1), (x1, y0), (x1, y1)]
}

fn source_sample(
    donor: &Raster,
    mask: Option<&Coverage>,
    from: Point,
    sharp: bool,
) -> Result<Pixel, RepairIssueKind> {
    use RepairIssueKind::*;
    if !usable(from, donor) {
        return Err(DonorOutsideSource);
    }
    let permitted = |x, y| mask.is_none_or(|m| m.at(x, y) >= 0.995);
    let center = taps(donor, from);
    if !center.iter().all(|&(x, y)| permitted(x, y)) {
        return Err(DonorExcluded);
    }
    let bilinear = sample(donor, from);
    let (x0, y0) = center[0];
    let tx = (from.x - 0.5).fract() as f32;
    let ty = (from.y - 0.5).fract() as f32;
    if !sharp
        || (tx == 0.0 && ty == 0.0)
        || x0 == 0
        || y0 == 0
        || x0 + 2 >= donor.width
        || y0 + 2 >= donor.height
    {
        return Ok(bilinear);
    }
    let mut value = [0.0; 4];
    let cubic = |t: f32| {
        let t2 = t * t;
        let t3 = t2 * t;
        [
            -0.5 * t + t2 - 0.5 * t3,
            1.0 - 2.5 * t2 + 1.5 * t3,
            0.5 * t + 2.0 * t2 - 1.5 * t3,
            -0.5 * t2 + 0.5 * t3,
        ]
    };
    for (dy, wy) in cubic(ty).into_iter().enumerate() {
        for (dx, wx) in cubic(tx).into_iter().enumerate() {
            if wx == 0.0 || wy == 0.0 {
                continue;
            }
            let x = x0 - 1 + dx as u32;
            let y = y0 - 1 + dy as u32;
            let p = pixel(donor, x, y);
            if p[3] != 1.0 || !permitted(x, y) {
                return Ok(bilinear);
            }
            for (v, c) in value.iter_mut().zip(p) {
                *v += wx * wy * c;
            }
        }
    }
    let neighborhood = center.map(|(x, y)| pixel(donor, x, y));
    for (i, v) in value.iter_mut().take(3).enumerate() {
        let lo = neighborhood
            .iter()
            .map(|p| p[i])
            .fold(f32::INFINITY, f32::min);
        let hi = neighborhood
            .iter()
            .map(|p| p[i])
            .fold(f32::NEG_INFINITY, f32::max);
        *v = v.clamp(lo, hi);
    }
    value[3] = 1.0;
    Ok(value)
}

#[derive(Clone, Copy)]
struct Sources<'a> {
    input: &'a Raster,
    donor: &'a Raster,
    donor_mask: Option<&'a Coverage>,
}

impl Sources<'_> {
    fn sample(self, at: Point, heal: bool) -> Result<Pixel, RepairIssueKind> {
        let value = source_sample(self.donor, self.donor_mask, at, !heal)?;
        if heal && value[3] < 0.95 {
            return Err(RepairIssueKind::InsufficientBoundary);
        }
        Ok(value)
    }
}

fn delta(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| a[i] - b[i])
}

fn color_distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    let [l, c, d] = delta(oklab(a), oklab(b));
    l.abs() + (c.hypot(d) * 0.75)
}

const NEIGHBORS: [(i32, i32); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];

fn aligned_colors(
    sources: Sources<'_>,
    transform: Transform,
    area: Area,
    ink: &[f32],
    active: &[usize],
    radius: f64,
    heal: bool,
) -> Result<Vec<Pixel>, RepairIssueKind> {
    let mut colors = vec![[0.0; 4]; area.len()];
    for &i in active {
        colors[i] = sources.sample(transform.at(area.point(i), transform.origin), heal)?;
    }
    if heal {
        screened_heal(sources, transform, area, ink, active, radius, &mut colors)?;
    }
    Ok(colors)
}

fn unaligned_colors(
    sources: Sources<'_>,
    transform: Transform,
    stroke: &Stroke,
    area: Area,
    ink: &[f32],
    heal: bool,
) -> Result<Vec<Pixel>, RepairIssueKind> {
    let size = (sources.input.width, sources.input.height);
    let mut colors = vec![[0.0; 4]; area.len()];
    let mut deposited = vec![0.0; area.len()];
    let radius = f64::from(stroke.brush.radius);
    for dab in stroke.dabs() {
        let Some(part) = Area::bounds(std::iter::once(dab.point), radius + 0.5, size)
            .and_then(|b| b.intersection(area))
        else {
            continue;
        };
        let plane = if heal
            && (0..part.len()).any(|i| {
                let (x, y) = part.xy(i);
                ink[area.index(x, y).unwrap()] > 0.0 && stroke.dab_weight(dab, part.point(i)) > 0.0
            }) {
            local_plane(sources, transform, dab.point, radius, area, ink)?
        } else {
            [[0.0; 3]; 3]
        };
        for i in 0..part.len() {
            let (x, y) = part.xy(i);
            let j = area.index(x, y).unwrap();
            let point = part.point(i);
            let w = stroke.dab_weight(dab, point);
            if w <= 0.0 || ink[j] <= 0.0 {
                continue;
            }
            let mut src = sources.sample(transform.at(point, dab.point), heal)?;
            if heal {
                let correction = plane_at(plane, dab.point, radius, point);
                let color = rgb(src);
                src = with_rgb(
                    std::array::from_fn(|c| color[c] + correction[c]),
                    pixel(sources.input, x, y)[3],
                );
            }
            colors[j] = mix(colors[j], src, w);
            deposited[j] += (1.0 - deposited[j]) * w;
        }
    }
    for (color, weight) in colors.iter_mut().zip(deposited) {
        if weight > 0.0 {
            *color = color.map(|c| c / weight);
        }
    }
    Ok(colors)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply(
    input: &Raster,
    donor: &Raster,
    patch: &mut Patch,
    coverage: &Coverage,
    donor_mask: Option<&Coverage>,
    strokes: &[RepairStroke],
    mut unavailable: Vec<Area>,
    strength: f32,
    heal: bool,
    strand_repair: bool,
) -> Vec<DonorCandidate> {
    let sources = Sources {
        input,
        donor,
        donor_mask,
    };
    let size = (input.width, input.height);
    let earlier = unavailable.len();
    unavailable.extend(
        strokes
            .iter()
            .filter(|entry| entry.stroke.active())
            .filter_map(|entry| entry.stroke.area(size)),
    );
    let blocked = (strand_repair
        && strokes
            .iter()
            .any(|entry| entry.stroke.active() && matches!(entry.donor, Donor::Auto { .. })))
    .then(|| {
        let mut weights = vec![0.0; patch.area.len()];
        for stroke in strokes
            .iter()
            .map(|entry| &entry.stroke)
            .filter(|stroke| stroke.active())
        {
            if let Some(area) = stroke
                .area(size)
                .and_then(|area| area.intersection(patch.area))
            {
                for (i, weight) in stroke
                    .rasterize(area, size)
                    .into_iter()
                    .enumerate()
                    .filter(|(_, w)| *w > 0.0)
                {
                    let (x, y) = area.xy(i);
                    weights[patch.area.index(x, y).unwrap()] = weight;
                }
            }
        }
        Coverage {
            area: patch.area,
            weights,
        }
    });
    let mut used = Vec::new();
    let mut proposals = Vec::new();
    for entry in strokes.iter().filter(|s| s.stroke.active()) {
        let stroke = &entry.stroke;
        let radius = f64::from(stroke.brush.radius);
        let Some(area) = stroke.area(size).and_then(|a| a.intersection(patch.area)) else {
            continue;
        };
        let mut ink = stroke.rasterize(area, size);
        let active: Vec<_> = ink
            .iter_mut()
            .enumerate()
            .filter_map(|(i, w)| {
                let (x, y) = area.xy(i);
                *w *= coverage.at(x, y) * strength;
                if heal && pixel(input, x, y)[3] == 0.0 {
                    *w = 0.0;
                }
                (*w > 0.0).then_some(i)
            })
            .collect();
        if active.is_empty() {
            continue;
        }
        let render = |transform: Transform| {
            let colors = if transform.aligned {
                aligned_colors(sources, transform, area, &ink, &active, radius, heal)
            } else {
                unaligned_colors(sources, transform, stroke, area, &ink, heal)
            }?;
            Ok((transform, colors))
        };
        let result = match entry.donor {
            Donor::Point {
                point,
                aligned,
                rotation_degrees,
                scale,
            } => render(Transform::new(
                stroke,
                point,
                aligned,
                rotation_degrees,
                scale,
            )),
            Donor::Auto { search_radius } => {
                let (mut candidates, failure) = if let Some(blocked) = &blocked {
                    automatic_strand(
                        input,
                        donor_mask.unwrap_or(coverage),
                        stroke,
                        search_radius,
                        (&unavailable, earlier),
                        blocked,
                        &used,
                    )
                } else {
                    automatic(
                        input,
                        donor_mask.unwrap_or(coverage),
                        stroke,
                        search_radius,
                        &unavailable,
                        &used,
                    )
                };
                let mut outcome = Err(failure.unwrap_or(RepairIssueKind::NoReliableDonor));
                for candidate in candidates.iter_mut().filter(|c| c.rejection.is_none()) {
                    let transform = Transform::new(stroke, candidate.point, true, 0.0, 1.0);
                    match render(transform) {
                        Ok(result) => {
                            candidate.selected = Some(true);
                            outcome = Ok(result);
                            break;
                        }
                        Err(failure) => {
                            candidate.rejection =
                                Some(DonorRejection::BoundaryReconstructionFailed);
                            outcome = Err(failure);
                        }
                    }
                }
                proposals.extend(candidates);
                outcome
            }
        };
        let (transform, colors) = match result {
            Ok(result) => result,
            Err(failure) => {
                let pixels = patch
                    .unresolved_repair
                    .get_or_insert_with(|| vec![false; patch.area.len()]);
                let bounds = active
                    .iter()
                    .copied()
                    .map(|i| {
                        let (x, y) = area.xy(i);
                        pixels[patch.area.index(x, y).expect("repair area is in patch")] = true;
                        Area {
                            x,
                            y,
                            width: 1,
                            height: 1,
                        }
                    })
                    .reduce(Area::union)
                    .expect("active repair support");
                patch.repair_issues.push(RepairIssue {
                    stroke_id: stroke.id,
                    kind: failure,
                    bounds: bounds.into(),
                    skipped_pixels: active.len(),
                });
                continue;
            }
        };
        if used
            .iter()
            .any(|(p, r)| distance(*p, transform.source) < r + radius * transform.scale)
        {
            patch.reused_donor_strokes += 1;
        }
        for i in active {
            let (x, y) = area.xy(i);
            let j = patch.area.index(x, y).unwrap();
            patch.pixels[j] = mix(patch.pixels[j], colors[i], ink[i]);
            patch.mark(j, ink[i]);
        }
        used.push((transform.source, radius * transform.scale));
    }
    proposals
}

fn gradient(a: Pixel, b: Pixel) -> f32 {
    color_distance(rgb(a), rgb(b))
}

fn boundary_changes<'a>(
    input: &'a Raster,
    patch: &'a Patch,
    i: usize,
) -> impl Iterator<Item = f32> + 'a {
    let (x, y) = patch.area.xy(i);
    let pre = pixel(input, x, y);
    let post = patch.pixels[i];
    NEIGHBORS.into_iter().filter_map(move |(dx, dy)| {
        let nx = x.checked_add_signed(dx)?;
        let ny = y.checked_add_signed(dy)?;
        if nx >= input.width
            || ny >= input.height
            || patch
                .area
                .index(nx, ny)
                .is_some_and(|j| patch.ink[j] > 0.0 && patch.ink[i] - patch.ink[j] < 0.09)
        {
            return None;
        }
        let neighbor = pixel(input, nx, ny);
        Some((gradient(post, neighbor) - gradient(pre, neighbor)).max(0.0))
    })
}

pub(super) const SEAM_THRESHOLD: f32 = 0.012;

pub(super) fn seam_at(input: &Raster, patch: &Patch, i: usize) -> f32 {
    if patch.ink[i] == 0.0 {
        return 0.0;
    }
    boundary_changes(input, patch, i).fold(0.0, f32::max)
}

pub(super) fn quality(input: &Raster, patch: &Patch) -> RepairQuality {
    let mut result = RepairQuality {
        reused_donor_strokes: patch.reused_donor_strokes,
        ..Default::default()
    };
    let mut interior = 0;
    for (i, &ink) in patch.ink.iter().enumerate() {
        if ink == 0.0 {
            continue;
        }
        let mut max_seam = 0.0_f32;
        for change in boundary_changes(input, patch, i) {
            result.boundary_samples += 1;
            result.mean_boundary_gradient_change += f64::from(change);
            max_seam = max_seam.max(change);
        }
        result.max_boundary_gradient_change = result.max_boundary_gradient_change.max(max_seam);
        result.suspected_seam_pixels += usize::from(max_seam > SEAM_THRESHOLD);
        let (x, y) = patch.area.xy(i);
        for (dx, dy) in [(1, 0), (0, 1)] {
            let (nx, ny) = (x + dx, y + dy);
            if let Some(j) = patch
                .area
                .index(nx, ny)
                .filter(|&j| patch.ink[j] >= 0.5 && ink >= 0.5)
            {
                result.mean_interior_gradient_before +=
                    f64::from(gradient(pixel(input, x, y), pixel(input, nx, ny)));
                result.mean_interior_gradient_after +=
                    f64::from(gradient(patch.pixels[i], patch.pixels[j]));
                interior += 1;
            }
        }
    }
    result.mean_boundary_gradient_change /= result.boundary_samples.max(1) as f64;
    result.mean_interior_gradient_before /= f64::from(interior.max(1));
    result.mean_interior_gradient_after /= f64::from(interior.max(1));
    result
}

#[cfg(test)]
mod tests;
