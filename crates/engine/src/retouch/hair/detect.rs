use super::*;

const NORMALS: [(f64, f64); 8] = [
    (1.0, 0.0),
    (0.923879533, 0.382683432),
    (
        std::f64::consts::FRAC_1_SQRT_2,
        std::f64::consts::FRAC_1_SQRT_2,
    ),
    (0.382683432, 0.923879533),
    (0.0, 1.0),
    (-0.382683432, 0.923879533),
    (
        -std::f64::consts::FRAC_1_SQRT_2,
        std::f64::consts::FRAC_1_SQRT_2,
    ),
    (-0.923879533, 0.382683432),
];

#[derive(Clone, Copy, Default)]
struct Ridge {
    score: f32,
    contrast: f32,
    width: f32,
    direction: u8,
    bright: bool,
}

fn at(grid: &[f32], area: Area, p: Point) -> Option<f32> {
    let x = p.x - 0.5;
    let y = p.y - 0.5;
    if x < 0.0 || y < 0.0 {
        return None;
    }
    let (fx, fy) = (x.fract() as f32, y.fract() as f32);
    let (x, y) = (x as u32, y as u32);
    let sample = |x, y| area.index(x, y).map(|i| grid[i]).filter(|v| v.is_finite());
    let a = sample(x, y)?;
    let b = sample(x + 1, y)?;
    let c = sample(x, y + 1)?;
    let d = sample(x + 1, y + 1)?;
    Some((a + (b - a) * fx) * (1.0 - fy) + (c + (d - c) * fx) * fy)
}

fn ridge(grid: &[f32], area: Area, x: u32, y: u32, threshold: f32) -> Ridge {
    let value = grid[area.index(x, y).unwrap()];
    if !value.is_finite() {
        return Ridge::default();
    }
    let mut best = Ridge::default();
    for (direction, (dx, dy)) in NORMALS.into_iter().enumerate() {
        let mut profile = [None; 4];
        for (index, radius) in [1.25, 2.0, 3.2, 5.0].into_iter().enumerate() {
            let side = |sign| {
                at(
                    grid,
                    area,
                    Point {
                        x: f64::from(x) + 0.5 + sign * radius * dx,
                        y: f64::from(y) + 0.5 + sign * radius * dy,
                    },
                )
            };
            let Some((a, b)) = side(-1.0).zip(side(1.0)) else {
                continue;
            };
            let (a, b) = (value - a, value - b);
            if a * b > 0.0 {
                let contrast = a.abs().min(b.abs());
                profile[index] = Some((contrast, (a - b).abs(), a > 0.0));
            }
        }
        let Some((index, &(contrast, asymmetry, bright))) = profile
            .iter()
            .enumerate()
            .filter_map(|(i, p)| p.as_ref().map(|p| (i, p)))
            .filter(|(_, (contrast, imbalance, _))| {
                *contrast >= threshold && *imbalance <= 1.5 * contrast
            })
            .max_by(|(i, a), (j, b)| {
                (a.0 / (1.0 + 0.22 * *i as f32)).total_cmp(&(b.0 / (1.0 + 0.22 * *j as f32)))
            })
        else {
            continue;
        };
        let score = (contrast - 0.24 * asymmetry) / (1.0 + 0.22 * index as f32);
        if score <= best.score {
            continue;
        }
        let first = profile
            .iter()
            .position(|p| p.is_some_and(|(v, _, s)| s == bright && v >= 0.55 * contrast))
            .unwrap_or(index);
        best = Ridge {
            score,
            contrast,
            bright,
            direction: direction as u8,
            width: [1.0, 2.0, 3.5, 5.5][first],
        };
    }
    best
}

fn agreement(a: u8, b: u8) -> bool {
    let delta = a.abs_diff(b);
    delta <= 2 || delta >= 6
}

fn neighbor(area: Area, x: u32, y: u32, dx: i32, dy: i32) -> Option<usize> {
    area.index(x.checked_add_signed(dx)?, y.checked_add_signed(dy)?)
}

fn tangent(r: Ridge) -> (f64, f64) {
    let (x, y) = NORMALS[r.direction as usize];
    (-y, x)
}

fn trace(area: Area, ridges: &[Ridge], used: &mut [bool], seed: usize, sign: f64) -> Vec<usize> {
    let mut path = Vec::new();
    let mut current = seed;
    let (tx, ty) = tangent(ridges[seed]);
    let mut forward = (sign * tx, sign * ty);
    for _ in 0..511 {
        let (x, y) = area.xy(current);
        let r = ridges[current];
        let mut best = None;
        for dy in -1..=1 {
            for dx in -1..=1 {
                let length = f64::from(dx).hypot(f64::from(dy));
                if length == 0.0 {
                    continue;
                }
                let progress = (f64::from(dx) * forward.0 + f64::from(dy) * forward.1) / length;
                if progress < 0.59 {
                    continue;
                }
                let Some(index) = neighbor(area, x, y, dx, dy) else {
                    continue;
                };
                let other = ridges[index];
                if used[index]
                    || other.score == 0.0
                    || other.bright != r.bright
                    || !agreement(r.direction, other.direction)
                {
                    continue;
                }
                let score = other.score * progress as f32;
                if best.is_none_or(|(previous, _)| score > previous) {
                    best = Some((score, index));
                }
            }
        }
        let Some((_, next)) = best else {
            break;
        };
        let (a, b) = tangent(ridges[next]);
        let sign = (forward.0 * a + forward.1 * b).signum();
        forward = (a * sign, b * sign);
        used[next] = true;
        path.push(next);
        current = next;
    }
    path
}

fn classify(area: Area, indices: &[usize], masks: [Option<&Coverage>; 3]) -> FlyawayContext {
    let count = |mask: &Coverage| {
        indices
            .iter()
            .filter(|&&i| {
                let (x, y) = area.xy(i);
                mask.at(x, y) >= 0.5
            })
            .count()
    };
    let length = indices.len();
    let [hair, face, clothing] = masks.map(|m| m.map_or(0, count));
    if hair * 5 >= length * 4 {
        FlyawayContext::HairTexture
    } else if hair > 0 && face > 0 {
        FlyawayContext::Hairline
    } else if hair > 0
        || masks[0].is_some_and(|mask| {
            indices.iter().any(|&i| {
                let (x, y) = area.xy(i);
                [
                    (-7, 0),
                    (7, 0),
                    (0, -7),
                    (0, 7),
                    (-5, -5),
                    (5, -5),
                    (-5, 5),
                    (5, 5),
                ]
                .into_iter()
                .any(|(dx, dy)| {
                    x.checked_add_signed(dx)
                        .zip(y.checked_add_signed(dy))
                        .is_some_and(|(x, y)| mask.at(x, y) >= 0.5)
                })
            })
        })
    {
        FlyawayContext::Silhouette
    } else if face * 2 >= length {
        FlyawayContext::Face
    } else if clothing * 2 >= length {
        FlyawayContext::Clothing
    } else if masks.iter().all(Option::is_some) {
        FlyawayContext::Background
    } else {
        FlyawayContext::Unclassified
    }
}

pub(super) fn select(
    raster: &Raster,
    coverage: &Coverage,
    masks: [Option<&Coverage>; 3],
    settings: &DetectFlyaways,
    set_id: Uuid,
) -> Result<Vec<FlyawayCandidate>> {
    let area = coverage.area;
    let size = (raster.width, raster.height);
    let guide = area.grow(8, size);
    let lightness: Vec<_> = (0..guide.len())
        .into_par_iter()
        .map(|i| {
            let (x, y) = guide.xy(i);
            let p = pixel(raster, x, y);
            if p[3] < 0.95 {
                f32::NAN
            } else {
                oklab(rgb(p))[0]
            }
        })
        .collect();
    let ridges: Vec<_> = (0..area.len())
        .into_par_iter()
        .map(|i| {
            let (x, y) = area.xy(i);
            if coverage.at(x, y) < 0.2 {
                Ridge::default()
            } else {
                ridge(&lightness, guide, x, y, settings.threshold)
            }
        })
        .collect();
    let peaks: Vec<_> = ridges
        .par_iter()
        .enumerate()
        .map(|(i, &r)| {
            if r.score == 0.0 {
                return Ridge::default();
            }
            let (x, y) = area.xy(i);
            let (a, b) = NORMALS[r.direction as usize];
            let (dx, dy) = (a.round() as i32, b.round() as i32);
            if [-1, 1].into_iter().any(|sign| {
                neighbor(area, x, y, sign * dx, sign * dy).is_some_and(|j| {
                    let n = ridges[j];
                    n.bright == r.bright
                        && agreement(r.direction, n.direction)
                        && (n.score > r.score || (n.score == r.score && j < i))
                })
            }) {
                Ridge::default()
            } else {
                r
            }
        })
        .collect();
    let mut seeds: Vec<_> = peaks
        .iter()
        .enumerate()
        .filter(|(_, r)| r.score > 0.0)
        .map(|(i, _)| i)
        .collect();
    seeds.par_sort_unstable_by(|&a, &b| peaks[b].score.total_cmp(&peaks[a].score).then(a.cmp(&b)));
    let mut used = vec![false; area.len()];
    let mut found = Vec::new();
    for seed in seeds {
        if used[seed] {
            continue;
        }
        used[seed] = true;
        let mut indices = trace(area, &peaks, &mut used, seed, -1.0);
        indices.reverse();
        indices.push(seed);
        indices.extend(trace(area, &peaks, &mut used, seed, 1.0));
        let length: f64 = indices
            .windows(2)
            .map(|p| distance(area.point(p[0]), area.point(p[1])))
            .sum();
        if length < f64::from(settings.min_length) || indices.len() < 4 {
            continue;
        }
        let n = indices.len() as f32;
        let directions = indices
            .windows(2)
            .filter(|p| {
                peaks[p[0]].direction.abs_diff(peaks[p[1]].direction) <= 1
                    || peaks[p[0]].direction.abs_diff(peaks[p[1]].direction) == 7
            })
            .count();
        let direction_agreement = directions as f32 / (n - 1.0);
        let mean_width_px = indices.iter().map(|&i| peaks[i].width).sum::<f32>() / n;
        if length < 2.8 * f64::from(mean_width_px) || direction_agreement < 0.55 {
            continue;
        }
        let mean_contrast_oklab = indices.iter().map(|&i| peaks[i].contrast).sum::<f32>() / n;
        let context = classify(area, &indices, masks);
        let path: Vec<_> = indices
            .iter()
            .map(|&i| StrandPoint {
                point: area.point(i),
                width: peaks[i].width,
            })
            .collect();
        let evidence = StrandEvidence {
            arc_length_px: length,
            mean_contrast_oklab,
            mean_width_px,
            direction_agreement,
            // Morphology and a semantic boundary do not establish artistic intent.
            possible_intentional_strand: true,
        };
        let score = mean_contrast_oklab * direction_agreement * (length as f32).ln_1p();
        found.push((
            score,
            FlyawayCandidate {
                id: super::super::blemish::id(&serde_json::to_vec(&(set_id, area.xy(seed)))?),
                status: BlemishStatus::Unreviewed,
                context,
                bounds: bounds(&path, size)?,
                path,
                evidence: Some(evidence),
            },
        ));
        // A bounded shortlist avoids retaining all paths in highly textured ROIs.
        if found.len() == settings.limit * 2 {
            found.sort_by(|(a, _), (b, _)| b.total_cmp(a));
            found.truncate(settings.limit);
        }
    }
    found.sort_by(|(a, _), (b, _)| b.total_cmp(a));
    found.truncate(settings.limit);
    Ok(found.into_iter().map(|(_, c)| c).collect())
}
