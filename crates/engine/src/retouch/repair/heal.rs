use super::*;

// Fit a gentle affine color correction to visible boundary pairs. A second pass
// downweights outliers such as fine texture or an isolated mark on the boundary.
fn boundary_plane(samples: &[(Point, [f32; 3])], origin: Point, scale: f64) -> [[f32; 3]; 3] {
    let mut coefficients = [[0.0; 3]; 3];
    for pass in 0..2 {
        let mut matrix = [[0.0_f64; 6]; 3];
        for &(point, color) in samples {
            let basis = [
                1.0,
                (point.x - origin.x) / scale,
                (point.y - origin.y) / scale,
            ];
            let weight = if pass == 0 {
                1.0
            } else {
                let residual = delta(color, plane_at(coefficients, origin, scale, point));
                let maximum = residual.into_iter().map(f32::abs).fold(0.0, f32::max);
                f64::from((0.04 / maximum.max(0.04)).max(0.05))
            };
            for (i, row) in matrix.iter_mut().enumerate() {
                for j in 0..3 {
                    row[j] += weight * basis[i] * basis[j];
                    row[j + 3] += weight * basis[i] * f64::from(color[j]);
                }
            }
        }
        let ridge = matrix[0][0] * 0.005;
        matrix[1][1] += ridge;
        matrix[2][2] += ridge;
        for i in 0..3 {
            let divisor = matrix[i][i];
            for value in &mut matrix[i][i..] {
                *value /= divisor;
            }
            let pivot = matrix[i];
            for (row_index, row) in matrix.iter_mut().enumerate() {
                if row_index == i {
                    continue;
                }
                let factor = row[i];
                for j in i..6 {
                    row[j] -= factor * pivot[j];
                }
            }
        }
        coefficients = matrix.map(|row| [row[3] as f32, row[4] as f32, row[5] as f32]);
    }
    coefficients
}

pub(super) fn plane_at(plane: [[f32; 3]; 3], origin: Point, scale: f64, point: Point) -> [f32; 3] {
    let x = ((point.x - origin.x) / scale) as f32;
    let y = ((point.y - origin.y) / scale) as f32;
    std::array::from_fn(|i| plane[0][i] + plane[1][i] * x + plane[2][i] * y)
}

pub(super) fn local_plane(
    sources: Sources<'_>,
    transform: Transform,
    dab: Point,
    radius: f64,
    area: Area,
    ink: &[f32],
) -> Result<[[f32; 3]; 3], RepairIssueKind> {
    let mut samples = Vec::with_capacity(48);
    for r in [radius + 2.0, radius * 1.6 + 2.0] {
        for i in 0..24 {
            let (sin, cos) = (f64::from(i) * std::f64::consts::TAU / 24.0).sin_cos();
            let p = shift(dab, r * cos, r * sin);
            if !usable(p, sources.input)
                || taps(sources.input, p)
                    .iter()
                    .any(|&(x, y)| area.index(x, y).is_some_and(|i| ink[i] > 0.0))
            {
                continue;
            }
            let dst = sample(sources.input, p);
            let Ok(src) = sources.sample(transform.at(p, dab), true) else {
                continue;
            };
            if dst[3] >= 0.95 {
                samples.push((p, delta(rgb(dst), rgb(src))));
            }
        }
    }
    if samples.len() < 12 {
        return Err(RepairIssueKind::InsufficientBoundary);
    }
    let plane = boundary_plane(&samples, dab, radius);
    if boundary_residual(&samples, plane, dab, radius) > 0.085 {
        return Err(RepairIssueKind::IncompatibleBoundary);
    }
    Ok(plane)
}

fn boundary_residual(
    boundary: &[(Point, [f32; 3])],
    plane: [[f32; 3]; 3],
    origin: Point,
    scale: f64,
) -> f32 {
    boundary
        .iter()
        .map(|&(p, color)| luminance(delta(color, plane_at(plane, origin, scale, p))).abs())
        .sum::<f32>()
        / boundary.len() as f32
}

#[allow(clippy::too_many_arguments)]
pub(super) fn screened_heal(
    sources: Sources<'_>,
    transform: Transform,
    area: Area,
    ink: &[f32],
    active: &[usize],
    radius: f64,
    colors: &mut [Pixel],
) -> Result<(), RepairIssueKind> {
    use RepairIssueKind::*;
    if active.len() > 250_000 {
        return Err(ReconstructionLimit);
    }
    let size = (sources.input.width, sources.input.height);
    let origin = Point {
        x: f64::from(area.x) + f64::from(area.width) * 0.5,
        y: f64::from(area.y) + f64::from(area.height) * 0.5,
    };
    let scale = f64::from(area.width.max(area.height));
    let mut fixed = vec![[0.0; 3]; area.len()];
    let mut boundary = Vec::new();
    let mut boundary_count: usize = 0;
    let step = (4 * active.len()).div_ceil(4096).max(1);
    for &i in active {
        let p = area.point(i);
        let (x, y) = area.xy(i);
        if x == 0 || y == 0 || x + 1 == size.0 || y + 1 == size.1 {
            return Err(InsufficientBoundary);
        }
        for (dx, dy) in NEIGHBORS {
            let nx = x.saturating_add_signed(dx);
            let ny = y.saturating_add_signed(dy);
            if area.index(nx, ny).is_some_and(|j| ink[j] > 0.0) {
                continue;
            }
            let neighbor = shift(p, f64::from(dx), f64::from(dy));
            let dst = pixel(sources.input, nx, ny);
            if dst[3] < 0.95 {
                return Err(InsufficientBoundary);
            }
            let src = sources.sample(transform.at(neighbor, transform.origin), true)?;
            let diff = delta(rgb(dst), rgb(src));
            for (acc, value) in fixed[i].iter_mut().zip(diff) {
                *acc += value;
            }
            if boundary_count.is_multiple_of(step) {
                boundary.push((neighbor, diff));
            }
            boundary_count += 1;
        }
    }
    if boundary.len() < 4 {
        return Err(InsufficientBoundary);
    }
    let plane = boundary_plane(&boundary, origin, scale);
    if boundary_residual(&boundary, plane, origin, scale) > 0.085 {
        return Err(IncompatibleBoundary);
    }

    // In correction space the donor gradient cancels out. The boundary holds the
    // destination-minus-donor difference, so the solve transports donor detail
    // while matching the destination RGB at the edge of the effective domain.
    let screen = (2.0 / radius.max(2.0).powi(2)) as f32;
    let mut correction = vec![[0.0; 3]; area.len()];
    for &i in active {
        correction[i] = plane_at(plane, origin, scale, area.point(i));
        for (sum, value) in fixed[i].iter_mut().zip(correction[i]) {
            *sum += screen * value;
        }
    }
    const MAX_ITERATIONS: u32 = 72;
    const UPDATE_TOLERANCE: f32 = 0.00015;
    let mut maximum = 0.0_f32;
    let mut iterations = 0;
    for _ in 0..MAX_ITERATIONS {
        iterations += 1;
        maximum = 0.0;
        for parity in 0..2 {
            for &i in active {
                let (x, y) = area.xy(i);
                if (x + y) % 2 != parity {
                    continue;
                }
                let mut sum = fixed[i];
                for (dx, dy) in NEIGHBORS {
                    let nx = x.saturating_add_signed(dx);
                    let ny = y.saturating_add_signed(dy);
                    if let Some(j) = area.index(nx, ny).filter(|&j| ink[j] > 0.0) {
                        for (acc, value) in sum.iter_mut().zip(correction[j]) {
                            *acc += value;
                        }
                    }
                }
                let next = sum.map(|value| value / (4.0 + screen));
                for e in delta(next, correction[i]) {
                    maximum = maximum.max(e.abs());
                }
                correction[i] = next;
            }
        }
        if maximum < UPDATE_TOLERANCE {
            break;
        }
    }
    crate::render_profile::record_screened_solve(|| {
        let mut residual = 0.0_f32;
        for &i in active {
            let (x, y) = area.xy(i);
            let mut sum = fixed[i];
            for (dx, dy) in NEIGHBORS {
                let nx = x.saturating_add_signed(dx);
                let ny = y.saturating_add_signed(dy);
                if let Some(j) = area.index(nx, ny).filter(|&j| ink[j] > 0.0) {
                    for (acc, value) in sum.iter_mut().zip(correction[j]) {
                        *acc += value;
                    }
                }
            }
            for (rhs, value) in sum.into_iter().zip(correction[i]) {
                residual = residual.max((rhs - (4.0 + screen) * value).abs());
            }
        }
        crate::render_profile::ScreenedSolve {
            active_pixels: active.len(),
            iterations,
            maximum_update: maximum,
            maximum_residual: residual,
            converged: maximum < UPDATE_TOLERANCE,
        }
    });
    for &i in active {
        let color = rgb(colors[i]);
        let (x, y) = area.xy(i);
        colors[i] = with_rgb(
            std::array::from_fn(|c| color[c] + correction[i][c]),
            pixel(sources.input, x, y)[3],
        );
    }
    Ok(())
}
