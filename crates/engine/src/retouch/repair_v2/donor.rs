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
