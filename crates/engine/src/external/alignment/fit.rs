use super::{AlignmentModel, Pair, PatchTransform, XY, distance};

pub(super) fn fit(model: AlignmentModel, points: &[Pair]) -> Option<PatchTransform> {
    if points.len() < model.minimum() {
        return None;
    }
    let means = |coord: fn(&Pair) -> XY| {
        let sum = points
            .iter()
            .map(coord)
            .fold([0.0; 2], |[x, y], [a, b]| [x + a, y + b]);
        sum.map(|v| v / points.len() as f64)
    };
    let [cx, cy] = means(|p| p.candidate);
    let [sx, sy] = means(|p| p.reference);
    let mut xx = 0.0;
    let mut xy = 0.0;
    let mut yy = 0.0;
    let mut cross = [[0.0; 2]; 2];
    let mut error = [0.0; 2];
    for p in points {
        let [x, y] = [p.candidate[0] - cx, p.candidate[1] - cy];
        let [u, v] = [p.reference[0] - sx, p.reference[1] - sy];
        xx += x * x;
        xy += x * y;
        yy += y * y;
        cross[0][0] += x * u;
        cross[0][1] += y * u;
        cross[1][0] += x * v;
        cross[1][1] += y * v;
        error[0] += u * u;
        error[1] += v * v;
    }
    let [[xu, yu], [xv, yv]] = cross;
    let linear = match model {
        AlignmentModel::Original => return Some(PatchTransform::IDENTITY),
        AlignmentModel::Translation => [[1.0, 0.0], [0.0, 1.0]],
        AlignmentModel::Similarity => {
            let mass = xx + yy;
            if mass < 1e-8 {
                return None;
            }
            let (a, b) = ((xu + yv) / mass, (xv - yu) / mass);
            [[a, -b], [b, a]]
        }
        AlignmentModel::AxisScale => {
            if xx.min(yy) < 1e-8 || xx * yy - xy * xy < 0.01 * xx * yy {
                return None;
            }
            // Orthogonal axes with independent scale. The maximum explained variance
            // gives the rotation analytically by maximizing a quadratic in sin/cos.
            let a = xu * xu / xx + yv * yv / yy;
            let b = xv * xv / xx + yu * yu / yy;
            let c = xu * xv / xx - yu * yv / yy;
            let angle = 0.5 * (2.0 * c).atan2(a - b);
            let (mut sin, mut cos) = angle.sin_cos();
            if (xu * cos + xv * sin) / xx + (yv * cos - yu * sin) / yy < 0.0 {
                sin = -sin;
                cos = -cos;
            }
            let (s, t) = ((xu * cos + xv * sin) / xx, (yv * cos - yu * sin) / yy);
            if s <= 0.0 || t <= 0.0 {
                return None;
            }
            [[s * cos, -t * sin], [s * sin, t * cos]]
        }
        AlignmentModel::Affine => {
            // Centered least squares with rank checks for both the input and output.
            let determinant = xx * yy - xy * xy;
            if determinant < (0.01 * xx * yy).max(1e-8) || error[0].min(error[1]) < 1e-8 {
                return None;
            }
            cross.map(|[a, b]| {
                [
                    (yy * a - xy * b) / determinant,
                    (xx * b - xy * a) / determinant,
                ]
            })
        }
    };
    let [[a, b], [d, e]] = linear;
    let matrix = PatchTransform {
        matrix: [[a, b, sx - a * cx - b * cy], [d, e, sy - d * cx - e * cy]],
    };
    matrix.validate().ok().map(|()| matrix)
}

pub(super) fn residual(matrix: PatchTransform, point: &Pair) -> f64 {
    distance(matrix.map(point.candidate), point.reference)
}

fn bounded(matrix: PatchTransform) -> bool {
    let [[a, b, _], [d, e, _]] = matrix.matrix;
    (0.72..=1.38).contains(&a.hypot(d))
        && (0.72..=1.38).contains(&b.hypot(e))
        && a > 0.7
        && e > 0.7
        && b.abs().max(d.abs()) < 0.35
        && (a * b + d * e).abs() < 0.28
}

#[derive(Clone, Copy)]
pub(super) struct Fit {
    pub model: AlignmentModel,
    pub matrix: PatchTransform,
    pub inliers: usize,
    pub rms: f64,
}

impl Fit {
    fn score(
        model: AlignmentModel,
        matrix: PatchTransform,
        points: &[Pair],
        threshold: f64,
    ) -> Self {
        let (mut count, mut error) = (0, 0.0);
        for p in points {
            let r = residual(matrix, p);
            if r <= threshold {
                count += 1;
                error += r * r;
            }
        }
        Self {
            model,
            matrix,
            inliers: count,
            rms: (error / count.max(1) as f64).sqrt(),
        }
    }

    fn preference(self) -> f64 {
        self.inliers as f64 - 1.8 * self.model as u8 as f64 - 2.5 * self.rms
    }
}

pub(super) const MODELS: [AlignmentModel; 5] = [
    AlignmentModel::Original,
    AlignmentModel::Translation,
    AlignmentModel::Similarity,
    AlignmentModel::AxisScale,
    AlignmentModel::Affine,
];

pub(super) fn separation(a: PatchTransform, b: PatchTransform, width: f64, height: f64) -> f64 {
    [[0.0, 0.0], [width, 0.0], [0.0, height], [width, height]]
        .into_iter()
        .map(|p| distance(a.map(p), b.map(p)))
        .fold(0.0, f64::max)
}

pub(super) fn consensus(points: &[Pair], threshold: f64, size: XY) -> Vec<Fit> {
    if points.len() < 6 {
        return vec![];
    }
    let mut best = Vec::<Fit>::new();
    let mut add = |model, matrix| {
        if !bounded(matrix) {
            return;
        }
        let mut candidate = Fit::score(model, matrix, points, threshold);
        if candidate.inliers < 6 {
            return;
        }
        let inliers: Vec<_> = points
            .iter()
            .copied()
            .filter(|p| residual(matrix, p) <= threshold)
            .collect();
        if let Some(refined) = fit(model, &inliers).filter(|&m| bounded(m)) {
            let refined = Fit::score(model, refined, points, threshold);
            if refined.preference() >= candidate.preference() {
                candidate = refined;
            }
        }
        let same =
            |c: &Fit| separation(c.matrix, candidate.matrix, size[0], size[1]) < threshold * 3.0;
        if let Some(existing) = best.iter_mut().find(|c| same(c)) {
            if candidate.preference() > existing.preference() {
                *existing = candidate;
            }
        } else {
            best.push(candidate);
        }
        best.sort_by(|a, b| b.preference().total_cmp(&a.preference()));
        best.truncate(5);
    };
    for model in MODELS {
        if let Some(matrix) = fit(model, points) {
            add(model, matrix);
        }
    }
    let mut state = 124927_u64;
    for attempt in 0..680 {
        let mut sample = [points[attempt % points.len()]; 3];
        for point in &mut sample[1..] {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            *point = points[(state >> 32) as usize % points.len()];
        }
        for model in MODELS.into_iter().skip(1) {
            if let Some(matrix) = fit(model, &sample[..model.minimum()]) {
                add(model, matrix);
            }
        }
    }
    best
}

pub(super) fn refine(points: &[Pair], matrix: PatchTransform, threshold: f64) -> Option<Fit> {
    let inliers: Vec<_> = points
        .iter()
        .copied()
        .filter(|p| residual(matrix, p) < threshold * 2.0)
        .collect();
    if inliers.len() < 6 {
        return None;
    }
    MODELS
        .into_iter()
        .filter_map(|model| {
            fit(model, &inliers)
                .filter(|&m| bounded(m))
                .map(|m| Fit::score(model, m, points, threshold))
        })
        .filter(|m| m.inliers >= 6)
        .max_by(|a, b| a.preference().total_cmp(&b.preference()))
}
