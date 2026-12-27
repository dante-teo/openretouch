use super::{PortraitRegion, PortraitStatus, XY};
use crate::{
    Brush, BrushPoint, LiquifyMode, LiquifyStroke, PatchTransform, PixelRegion, Point, Stroke,
    color::Raster,
    external::alignment::{self, distance, search},
};
use uuid::Uuid;

pub(super) fn regions(
    source: &Raster,
    candidate: &Raster,
    face: PixelRegion,
    panel: PatchTransform,
    view: PatchTransform,
    groups: [Vec<XY>; 4],
    qualified: bool,
) -> Vec<PortraitRegion> {
    debug_assert_eq!(
        (source.width, source.height),
        (candidate.width, candidate.height)
    );
    let width = face.width.min(320) as usize;
    let height = width * face.height as usize / face.width as usize;
    let grid = PatchTransform::scale(
        width as f64 / candidate.width as f64,
        height as f64 / candidate.height as f64,
    );
    let placement_to_grid = panel.then(grid);
    let grid_to_native = view.then(grid).inverse();
    let source = search::Grid::sample(source, None, width, height);
    let candidate = search::Grid::sample(candidate, None, width, height);
    ["left_eye", "right_eye", "lips", "jaw"]
        .into_iter()
        .zip(groups)
        .map(|(name, mut points)| {
            for point in &mut points {
                *point = placement_to_grid.map(*point);
            }
            region(
                name,
                &points,
                &source,
                &candidate,
                grid_to_native,
                qualified,
            )
        })
        .collect()
}

fn edge_pair(
    source: &search::Grid,
    candidate: &search::Grid,
    point: XY,
    radius: i32,
) -> Option<alignment::Pair> {
    let mut gradient = [0.; 2];
    for i in -2..=2 {
        for j in -2..=2 {
            let (x, y) = (f64::from(i), f64::from(j));
            let v = f64::from(source.bilinear([point[0] + x, point[1] + y])?);
            gradient[0] += x * v;
            gradient[1] += y * v;
        }
    }
    let length = distance(gradient, [0., 0.]);
    if length < 0.6 {
        return None;
    }
    let [nx, ny] = gradient.map(|v| v / length);
    let position = |t: f64, s: f64| [point[0] + nx * t - ny * s, point[1] + ny * t + nx * s];
    let contrast = |grid: &search::Grid, t: f64, s: f64| -> Option<f32> {
        Some(grid.bilinear(position(t + 1.5, s))? - grid.bilinear(position(t - 1.5, s))?)
    };
    let peak = |grid: &search::Grid| -> Option<f64> {
        let mut profile = Vec::new();
        for i in -radius..=radius {
            let mut sum = 0.;
            for j in -3..=3 {
                sum += contrast(grid, i.into(), j.into())?;
            }
            profile.push(sum / 7.);
        }
        let (index, &best) = profile
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))?;
        if best < 0.09
            || index == 0
            || index + 1 == profile.len()
            || profile
                .iter()
                .enumerate()
                .any(|(j, &v)| index.abs_diff(j) > 2 && v > 0.8 * best)
        {
            return None;
        }
        let (left, right) = (profile[index - 1], profile[index + 1]);
        let delta = 0.5 * (right - left) / (2. * best - left - right).max(0.001);
        let t = index as f64 - radius as f64 + f64::from(delta);
        let support = (-3..=3)
            .filter(|&j| contrast(grid, t, j.into()).is_some_and(|v| v > 0.3 * best))
            .count();
        (support >= 5).then_some(t)
    };
    let a = peak(source)?;
    let b = peak(candidate)?;
    if a.abs() > 2.5 || (a - b).abs() > radius as f64 * 0.75 {
        return None;
    }
    Some(alignment::Pair {
        reference: position(a, 0.),
        candidate: position(b, 0.),
        score: None,
    })
}

fn correspondences(
    source: &search::Grid,
    candidate: &search::Grid,
    points: &[XY],
) -> Vec<alignment::Pair> {
    let radius = (source.width as i32 / 36).clamp(3, 10);
    let find =
        |a, b, p: &[XY]| search::matches(a, b, p, PatchTransform::IDENTITY, radius, false).pairs;
    let forward = find(source, candidate, points);
    let reverse = find(
        candidate,
        source,
        &forward.iter().map(|p| p.candidate).collect::<Vec<_>>(),
    );
    let mut pairs: Vec<_> = forward
        .into_iter()
        .filter(|p| {
            p.score.unwrap_or_default() >= 0.84
                && reverse.iter().any(|q| {
                    q.reference == p.candidate && distance(q.candidate, p.reference) < 0.85
                })
        })
        .collect();
    for &point in points {
        if !pairs.iter().any(|p| p.reference == point)
            && let Some(pair) = edge_pair(source, candidate, point, radius)
        {
            pairs.push(pair);
        }
    }
    pairs.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    pairs
}

fn region(
    name: &str,
    points: &[XY],
    source: &search::Grid,
    candidate: &search::Grid,
    native: PatchTransform,
    qualified: bool,
) -> PortraitRegion {
    let mut report = PortraitRegion {
        region: name.into(),
        attempted: points.len(),
        matched: 0,
        status: PortraitStatus::ReviewAlignment,
        strokes: vec![],
    };
    if !qualified {
        return report;
    }
    let mut kept: Vec<alignment::Pair> = Vec::new();
    let spacing = (source.width as f64 * 0.022).max(3.);
    for pair in correspondences(source, candidate, points) {
        if kept.iter().all(|p| {
            let separation = distance(pair.reference, p.reference);
            let spread = distance(pair.candidate, p.candidate);
            separation > spacing
                && spread > spacing * 0.8
                && (0.6..1.6).contains(&(spread / separation))
        }) {
            kept.push(pair);
            if let Some(stroke) = correction_stroke(pair, native, spacing) {
                report.strokes.push(stroke);
            }
        }
    }
    report.matched = kept.len();
    report.status = if report.matched < 2 || report.matched * 3 < points.len() {
        report.strokes.clear();
        PortraitStatus::InsufficientEvidence
    } else if report.strokes.is_empty() {
        PortraitStatus::Aligned
    } else {
        PortraitStatus::Corrected
    };
    report
}

fn correction_stroke(
    pair: alignment::Pair,
    native: PatchTransform,
    spacing: f64,
) -> Option<LiquifyStroke> {
    let at = native.map(pair.candidate);
    let to = native.map(pair.reference);
    let movement = distance(at, to);
    if distance(pair.candidate, pair.reference) < 0.32 {
        return None;
    }
    let r = distance(
        at,
        native.map([pair.candidate[0] + spacing * 1.75, pair.candidate[1]]),
    )
    .clamp(3., 256.);
    let gain = if pair.score.is_some() {
        0.72_f64
    } else {
        0.50_f64
    }
    .min(0.21 * r / movement);
    Some(LiquifyStroke {
        mode: LiquifyMode::Push,
        stroke: Stroke {
            id: Uuid::new_v4(),
            enabled: true,
            strength: 1.,
            brush: Brush {
                radius: r as f32,
                hardness: 0.,
                opacity: 1.,
                flow: 1.,
                spacing: 0.25,
            },
            path: vec![BrushPoint {
                point: Point { x: at[0], y: at[1] },
                pressure: 1.,
                radius: None,
            }],
        },
        vector: Some(std::array::from_fn(|i| ((to[i] - at[i]) * gain) as f32)),
        falloff: 1.5,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lip_edges_close_toward_source_only_with_consistent_polarity_and_registration() {
        let mouth = |opening: std::ops::Range<usize>, polarity: f32| search::Grid {
            width: 216,
            height: 96,
            stable: vec![true; 216 * 96],
            luma: (0..216 * 96)
                .map(|i| {
                    if opening.contains(&(i / 216)) {
                        -polarity
                    } else {
                        0.
                    }
                })
                .collect(),
        };
        let source = mouth(42..54, 1.);
        let points = [[91., 42.], [107., 42.], [91., 54.], [107., 54.]];
        let check = |sign, qualified| {
            region(
                "lips",
                &points,
                &source,
                &mouth(40..56, sign),
                PatchTransform::IDENTITY,
                qualified,
            )
        };
        let result = check(1., true);
        assert_eq!(result.strokes.len(), 4);
        for item in result.strokes {
            let [x, y] = item.vector.unwrap();
            assert!(x.abs() < 1e-4 && (0.5..1.5).contains(&y.abs()));
            assert_eq!(y > 0., item.stroke.path[0].point.y < 48.);
        }
        for result in [check(-1., true), check(0., true), check(1., false)] {
            assert!(result.strokes.is_empty());
            assert!(matches!(
                result.status,
                PortraitStatus::ReviewAlignment | PortraitStatus::InsufficientEvidence
            ));
        }
    }
}
