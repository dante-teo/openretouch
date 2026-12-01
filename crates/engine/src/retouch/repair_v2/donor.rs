use super::*;

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct DonorMatch {
    pub lightness_delta: f32,
    pub chroma_delta: f32,
    pub gradient_delta: f32,
    pub orientation_delta: f32,
    pub fine_texture_delta: f32,
    pub coarse_texture_delta: f32,
    pub distance_px: f64,
    pub overlap_with_used_donor: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DonorRejection {
    OutsideSource,
    OutsideDonorSelection,
    RepairedArea,
    Transparency,
    IncompatibleStructure,
    BoundaryReconstructionFailed,
}

fn lab_at(raster: &Raster, point: Point) -> Option<[f32; 3]> {
    if !usable(point, raster) {
        return None;
    }
    let value = sample(raster, point);
    (value[3] >= 0.95).then(|| oklab(rgb(value)))
}

struct Signature {
    color: [f32; 3],
    boundary: [f32; 24],
    orientation: [f32; 2],
    fine: f32,
    coarse: f32,
}

fn remove_lighting_trend(values: &mut [f32; 24]) {
    let basis =
        std::array::from_fn::<_, 24, _>(|i| (i as f32 * std::f32::consts::TAU / 24.0).sin_cos());
    let mut mean = 0.0;
    let mut slope = [0.0; 2];
    for (&value, &(sin, cos)) in values.iter().zip(&basis) {
        mean += value / 24.0;
        slope[0] += value * sin / 12.0;
        slope[1] += value * cos / 12.0;
    }
    for (value, (sin, cos)) in values.iter_mut().zip(basis) {
        *value -= mean + slope[0] * sin + slope[1] * cos;
    }
}

fn signature(raster: &Raster, center: Point, radius: f64, donor: bool) -> Option<Signature> {
    let mut result = Signature {
        color: [0.0; 3],
        boundary: [0.0; 24],
        orientation: [0.0; 2],
        fine: 0.0,
        coarse: 0.0,
    };
    let mut radial = [0.0; 24];
    for (i, radial_delta) in radial.iter_mut().enumerate() {
        let angle = f64::from(i as u32) * std::f64::consts::TAU / 24.0;
        let (sin, cos) = angle.sin_cos();
        let at = |r| shift(center, r * cos, r * sin);
        let inner = lab_at(raster, at(radius + 1.5))?;
        let outer = lab_at(raster, at(radius * 1.6 + 2.0))?;
        for (sum, value) in result.color.iter_mut().zip(inner) {
            *sum += value / 24.0;
        }
        result.boundary[i] = inner[0];
        *radial_delta = inner[0] - outer[0];

        // The destination core may contain the defect. Compare gradients just outside
        // it to gradients measured both outside and within the donor footprint.
        let p = if donor && i % 2 == 0 {
            at(radius * 0.6)
        } else {
            at(radius + 2.5)
        };
        let dx = lab_at(raster, shift(p, 1.0, 0.0))?[0] - lab_at(raster, shift(p, -1.0, 0.0))?[0];
        let dy = lab_at(raster, shift(p, 0.0, 1.0))?[0] - lab_at(raster, shift(p, 0.0, -1.0))?[0];
        let magnitude = dx.hypot(dy);
        result.fine += magnitude / 48.0;
        if magnitude > 1e-6 {
            result.orientation[0] += (dx * dx - dy * dy) / (48.0 * magnitude);
            result.orientation[1] += dx * dy / (24.0 * magnitude);
        }
    }
    // Affine illumination is restored by healing. Compare the residual shape,
    // so an evenly lit donor can still match a gently shaded destination.
    remove_lighting_trend(&mut result.boundary);
    remove_lighting_trend(&mut radial);
    result.coarse = radial.into_iter().map(f32::abs).sum::<f32>() / 24.0;
    Some(result)
}

fn rank(
    target: &Signature,
    donor: &Signature,
    distance_px: f64,
    range: f64,
    reused: bool,
) -> (DonorMatch, f32) {
    let [dl, da, db] = std::array::from_fn(|i| donor.color[i] - target.color[i]);
    let mut angular =
        std::array::from_fn::<_, 24, _>(|i| (target.boundary[i] - donor.boundary[i]).abs());
    angular.sort_unstable_by(f32::total_cmp);
    let measurements = DonorMatch {
        lightness_delta: dl.abs(),
        chroma_delta: da.hypot(db),
        gradient_delta: angular[..21].iter().sum::<f32>() / 21.0,
        orientation_delta: (target.orientation[0] - donor.orientation[0])
            .hypot(target.orientation[1] - donor.orientation[1]),
        fine_texture_delta: (target.fine - donor.fine).abs(),
        coarse_texture_delta: (target.coarse - donor.coarse).abs(),
        distance_px,
        overlap_with_used_donor: reused,
    };
    let score = 0.65 * measurements.lightness_delta
        + 1.6 * measurements.chroma_delta
        + 2.2 * measurements.gradient_delta
        + 1.6 * measurements.orientation_delta
        + 2.4 * measurements.fine_texture_delta
        + 1.2 * measurements.coarse_texture_delta
        + 0.012 * (distance_px / range) as f32
        + if reused { 0.075 } else { 0.0 };
    (measurements, score)
}

pub(super) fn automatic(
    input: &Raster,
    coverage: &Coverage,
    stroke: &Stroke,
    search_radius: u32,
    unavailable: &[Area],
    used: &[(Point, f64)],
) -> (Vec<DonorCandidate>, Option<RepairIssueKind>) {
    use DonorRejection::*;
    let size = (input.width, input.height);
    let origin = stroke.path[0].point;
    let radius = f64::from(stroke.brush.radius);
    if stroke.path.len() != 1 || radius > 48.0 {
        return (
            vec![],
            Some(RepairIssueKind::AutomaticSearchRequiresSmallSpot),
        );
    }
    let Some(target) = signature(input, origin, radius, false) else {
        return (vec![], Some(RepairIssueKind::InsufficientBoundary));
    };
    let range = f64::from(search_radius);
    let stride = (radius * 0.4).max(range / 24.0).max(1.0);
    let steps = (range / stride).floor() as i32;
    let extent = (radius * 1.6 + 2.0).max(radius + 3.5) + 1.0;
    let mut rejected = Vec::new();
    let mut ranked = Vec::new();
    let reject = |list: &mut Vec<DonorCandidate>, mut candidate: DonorCandidate, reason| {
        candidate.rejection = Some(reason);
        if list.iter().filter(|c| c.rejection == Some(reason)).count() < 3 {
            list.push(candidate);
        }
    };
    for dy in -steps..=steps {
        for dx in -steps..=steps {
            let offset = f64::from(dx).hypot(f64::from(dy)) * stride;
            if !(radius * 2.0 + 3.0..=range).contains(&offset) {
                continue;
            }
            let point = shift(origin, f64::from(dx) * stride, f64::from(dy) * stride);
            let mut candidate = DonorCandidate {
                stroke_id: stroke.id,
                point,
                score: 1.0,
                measurements: None,
                rejection: None,
                selected: Some(false),
            };
            if !usable(shift(point, -extent, -extent), input)
                || !usable(shift(point, extent, extent), input)
            {
                reject(&mut rejected, candidate, OutsideSource);
                continue;
            }
            if coverage.at(point.x as u32, point.y as u32) < 0.995 {
                reject(&mut rejected, candidate, OutsideDonorSelection);
                continue;
            }
            let footprint = Area::bounds(std::iter::once(point), extent, size).unwrap();
            let sampled = Area::bounds(std::iter::once(point), radius + 1.5, size).unwrap();
            if unavailable
                .iter()
                .any(|area| sampled.intersection(*area).is_some())
            {
                reject(&mut rejected, candidate, RepairedArea);
                continue;
            }
            let Some(source) = signature(input, point, radius, true) else {
                reject(&mut rejected, candidate, Transparency);
                continue;
            };
            let reused = used.iter().any(|(p, r)| distance(*p, point) < r + radius);
            let (measurements, score) = rank(&target, &source, offset, range, reused);
            candidate.score = score;
            candidate.measurements = Some(measurements);
            ranked.push((candidate, footprint));
        }
    }
    ranked.sort_by(|(a, _), (b, _)| a.score.total_cmp(&b.score));
    let mut options = Vec::new();
    for (candidate, footprint) in ranked {
        let m = candidate.measurements.as_ref().unwrap();
        if m.gradient_delta > 0.060
            || (m.orientation_delta > 0.050 && m.gradient_delta > 0.018)
            || m.fine_texture_delta > 0.047
            || m.lightness_delta > 0.20
            || m.chroma_delta > 0.08
            || candidate.score
                - if m.overlap_with_used_donor {
                    0.075
                } else {
                    0.0
                }
                > 0.23
        {
            reject(&mut rejected, candidate, IncompatibleStructure);
            continue;
        }
        if options.len() == 10 {
            continue;
        }
        if (0..footprint.len()).any(|i| {
            let (x, y) = footprint.xy(i);
            coverage.at(x, y) < 0.995
        }) {
            reject(&mut rejected, candidate, OutsideDonorSelection);
            continue;
        }
        options.push(candidate);
    }
    let issue = options
        .is_empty()
        .then_some(RepairIssueKind::NoReliableDonor);
    options.extend(rejected);
    (options, issue)
}

struct StrandAnchor {
    point: Point,
    normal: (f64, f64),
    radius: f64,
}

fn strand_signature(
    raster: &Raster,
    anchor: &StrandAnchor,
    dx: f64,
    dy: f64,
) -> Option<([f32; 3], [f32; 2], f32)> {
    let p = shift(anchor.point, dx, dy);
    let at = |across, along| {
        lab_at(
            raster,
            shift(
                p,
                anchor.normal.0 * across - anchor.normal.1 * along,
                anchor.normal.1 * across + anchor.normal.0 * along,
            ),
        )
    };
    let r = anchor.radius + 1.5;
    let a = at(-r, 0.0)?;
    let b = at(r, 0.0)?;
    let left = at(-r - 1.5, 0.0)?;
    let right = at(r + 1.5, 0.0)?;
    let tangent = (at(-r, 1.5)?[0] - at(-r, -1.5)?[0] + at(r, 1.5)?[0] - at(r, -1.5)?[0]) * 0.5;
    let normal = ((right[0] - b[0]) + (a[0] - left[0])) * 0.5;
    let texture = ((left[0] - a[0]).abs() + (right[0] - b[0]).abs() + (a[0] - b[0]).abs()) / 3.0;
    Some((
        std::array::from_fn(|i| (a[i] + b[i]) * 0.5),
        [normal, tangent],
        texture,
    ))
}

pub(super) fn automatic_strand(
    input: &Raster,
    coverage: &Coverage,
    stroke: &Stroke,
    radius: u32,
    unavailable: (&[Area], usize),
    blocked: &Coverage,
    used: &[(Point, f64)],
) -> (Vec<DonorCandidate>, Option<RepairIssueKind>) {
    let (unavailable, earlier) = unavailable;
    let dabs = stroke.dabs();
    if dabs.len() < 2 {
        return automatic(input, coverage, stroke, radius, unavailable, used);
    }
    let anchors: Vec<_> = (0..dabs.len())
        .step_by((dabs.len() / 14).max(1))
        .chain(std::iter::once(dabs.len() - 1))
        .map(|i| {
            let a = dabs[i.saturating_sub(1)].point;
            let b = dabs[(i + 1).min(dabs.len() - 1)].point;
            let len = distance(a, b).max(1e-9);
            StrandAnchor {
                point: dabs[i].point,
                normal: ((a.y - b.y) / len, (b.x - a.x) / len),
                radius: f64::from(dabs[i].radius.unwrap_or(stroke.brush.radius)),
            }
        })
        .collect();
    let Some(target): Option<Vec<_>> = anchors
        .iter()
        .map(|a| strand_signature(input, a, 0.0, 0.0))
        .collect()
    else {
        return (vec![], Some(RepairIssueKind::InsufficientBoundary));
    };
    let size = (input.width, input.height);
    let range = f64::from(radius);
    let stride = (range / 13.0).max(1.0);
    let steps = (range / stride).floor() as i32;
    let origin = stroke.path[0].point;
    let mut ranked = Vec::new();
    let mut rejected = Vec::new();
    let excluded = |x, y| {
        if blocked.area.index(x, y).is_some() {
            blocked.at(x, y) > 0.0
                || unavailable[..earlier]
                    .iter()
                    .any(|area| area.index(x, y).is_some())
        } else {
            unavailable.iter().any(|area| area.index(x, y).is_some())
        }
    };
    let reject = |out: &mut Vec<DonorCandidate>, mut c: DonorCandidate, reason| {
        c.rejection = Some(reason);
        if out.iter().filter(|d| d.rejection == Some(reason)).count() < 3 {
            out.push(c);
        }
    };
    for y in -steps..=steps {
        for x in -steps..=steps {
            let (dx, dy) = (f64::from(x) * stride, f64::from(y) * stride);
            let offset = dx.hypot(dy);
            if !(3.0..=range).contains(&offset) {
                continue;
            }
            let point = shift(origin, dx, dy);
            let mut c = DonorCandidate {
                stroke_id: stroke.id,
                point,
                score: 1.0,
                measurements: None,
                rejection: None,
                selected: Some(false),
            };
            let mut failure = None;
            let mut m = DonorMatch {
                lightness_delta: 0.0,
                chroma_delta: 0.0,
                gradient_delta: 0.0,
                orientation_delta: 0.0,
                fine_texture_delta: 0.0,
                coarse_texture_delta: 0.0,
                distance_px: offset,
                overlap_with_used_donor: used
                    .iter()
                    .any(|(p, r)| distance(*p, point) < r + f64::from(stroke.brush.radius)),
            };
            for (a, &(color, gradient, texture)) in anchors.iter().zip(&target) {
                let p = shift(a.point, dx, dy);
                let r = a.radius + 1.0;
                if !usable(shift(p, -r, -r), input) || !usable(shift(p, r, r), input) {
                    failure = Some(DonorRejection::OutsideSource);
                    break;
                }
                let (cx, cy) = (p.x as u32, p.y as u32);
                if coverage.at(cx, cy) < 0.995 {
                    failure = Some(DonorRejection::OutsideDonorSelection);
                    break;
                }
                if excluded(cx, cy) {
                    failure = Some(DonorRejection::RepairedArea);
                    break;
                }
                let Some((sc, sg, st)) = strand_signature(input, a, dx, dy) else {
                    failure = Some(DonorRejection::Transparency);
                    break;
                };
                m.lightness_delta += (sc[0] - color[0]).abs();
                m.chroma_delta += (sc[1] - color[1]).hypot(sc[2] - color[2]);
                m.gradient_delta += (sg[0].hypot(sg[1]) - gradient[0].hypot(gradient[1])).abs();
                m.orientation_delta += (sg[0] - gradient[0]).hypot(sg[1] - gradient[1]);
                m.fine_texture_delta += (st - texture).abs();
                m.coarse_texture_delta += (sg[0] - gradient[0]).abs();
            }
            if let Some(reason) = failure {
                reject(&mut rejected, c, reason);
                continue;
            }
            let n = anchors.len() as f32;
            m.lightness_delta /= n;
            m.chroma_delta /= n;
            m.gradient_delta /= n;
            m.orientation_delta /= n;
            m.fine_texture_delta /= n;
            m.coarse_texture_delta /= n;
            c.score = 0.65 * m.lightness_delta
                + 1.6 * m.chroma_delta
                + 2.0 * m.orientation_delta
                + 2.4 * m.fine_texture_delta
                + 0.012 * (offset / range) as f32
                + if m.overlap_with_used_donor {
                    0.075
                } else {
                    0.0
                };
            let incompatible = m.lightness_delta > 0.12
                || m.chroma_delta > 0.06
                || m.orientation_delta > 0.048
                || m.fine_texture_delta > 0.04;
            c.measurements = Some(m);
            if incompatible {
                reject(&mut rejected, c, DonorRejection::IncompatibleStructure);
            } else {
                ranked.push((c, dx, dy));
            }
        }
    }
    ranked.sort_by(|a, b| a.0.score.total_cmp(&b.0.score));
    let mut proposals = Vec::new();
    for (c, dx, dy) in ranked.into_iter().take(48) {
        let mut failure = None;
        for dab in &dabs {
            let p = shift(dab.point, dx, dy);
            let r = f64::from(dab.radius.unwrap_or(stroke.brush.radius)) + 1.5;
            if !usable(shift(p, -r, -r), input) || !usable(shift(p, r, r), input) {
                failure = Some(DonorRejection::OutsideSource);
                break;
            }
            let area = Area::bounds([p].into_iter(), r, size).unwrap();
            for i in 0..area.len() {
                if distance(area.point(i), p) > r {
                    continue;
                }
                let (x, y) = area.xy(i);
                if excluded(x, y) {
                    failure = Some(DonorRejection::RepairedArea);
                    break;
                }
                if coverage.at(x, y) < 0.995 {
                    failure = Some(DonorRejection::OutsideDonorSelection);
                    break;
                }
                if pixel(input, x, y)[3] < 0.98 {
                    failure = Some(DonorRejection::Transparency);
                    break;
                }
            }
            if failure.is_some() {
                break;
            }
        }
        if let Some(reason) = failure {
            reject(&mut rejected, c, reason);
        } else {
            proposals.push(c);
            if proposals.len() == 10 {
                break;
            }
        }
    }
    let issue = proposals
        .is_empty()
        .then_some(RepairIssueKind::NoReliableDonor);
    proposals.extend(rejected);
    (proposals, issue)
}
