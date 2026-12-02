use super::*;

fn visible_endpoint(
    input: &Raster,
    area: Area,
    hidden: &[bool],
    x: u32,
    y: u32,
    direction: (i32, i32),
) -> Option<([f32; 3], f32, [f32; 2])> {
    let (dx, dy) = direction;
    let visible = |x: i32, y: i32| {
        if x < 0 || y < 0 || x >= input.width as i32 || y >= input.height as i32 {
            return None;
        }
        let (x, y) = (x as u32, y as u32);
        let p = pixel(input, x, y);
        (p[3] >= 0.98 && !area.index(x, y).is_some_and(|j| hidden[j])).then(|| rgb(p))
    };
    for step in 1..=24 {
        let px = x as i32 + step * dx;
        let py = y as i32 + step * dy;
        if px < 0 || py < 0 || px >= input.width as i32 || py >= input.height as i32 {
            return None;
        }
        if area.index(px as u32, py as u32).is_some_and(|j| hidden[j]) {
            continue;
        }
        let base = visible(px, py)?;
        let luma = oklab(base)[0];
        let profile = [-1, 1].map(|sign| {
            visible(px - dy * sign, py + dx * sign).map_or(0.0, |c| oklab(c)[0] - luma)
        });
        return Some((base, step as f32, profile));
    }
    None
}

fn directional(
    input: &Raster,
    area: Area,
    hidden: &[bool],
    x: u32,
    y: u32,
) -> Option<([f32; 3], f32)> {
    let mut best = None;
    for (dx, dy) in [(1, 0), (0, 1), (1, 1), (1, -1)] {
        let Some((from, a, left)) = visible_endpoint(input, area, hidden, x, y, (dx, dy)) else {
            continue;
        };
        let Some((to, b, right)) = visible_endpoint(input, area, hidden, x, y, (-dx, -dy)) else {
            continue;
        };
        let agreement = color_distance(from, to);
        if agreement > 0.09 {
            continue;
        }
        let structure = left
            .into_iter()
            .zip(right.into_iter().rev())
            .map(|(a, b)| {
                if a * b > 0.0 {
                    a.abs().min(b.abs())
                } else {
                    0.0
                }
            })
            .fold(0.0, f32::max);
        let score = agreement + 0.0008 * (a + b) - 0.4 * structure.min(0.2);
        let color = std::array::from_fn(|i| (b * from[i] + a * to[i]) / (a + b));
        if best.is_none_or(|(previous, _, _)| score < previous) {
            best = Some((score, color, structure));
        }
    }
    best.map(|(_, color, structure)| (color, structure))
}

pub(in crate::retouch) fn reconstruct(
    input: &Raster,
    patch: &mut Patch,
    coverage: &Coverage,
    strokes: &[Stroke],
    strength: f32,
) {
    let size = (input.width, input.height);
    let area = patch.area;
    let mut hidden = vec![false; area.len()];
    let active = strokes.iter().filter(|stroke| stroke.active());
    for stroke in active.clone() {
        let Some(part) = stroke.area(size).and_then(|b| b.intersection(area)) else {
            continue;
        };
        for (i, weight) in stroke.rasterize(part, size).into_iter().enumerate() {
            let (x, y) = part.xy(i);
            let j = area.index(x, y).unwrap();
            hidden[j] |= weight > 0.0 && coverage.at(x, y) > 0.0;
        }
    }
    let follows_edge = hidden.iter().enumerate().any(|(i, &hidden_pixel)| {
        if !hidden_pixel {
            return false;
        }
        let (x, y) = area.xy(i);
        directional(input, area, &hidden, x, y).is_some_and(|(_, strength)| strength >= 0.055)
    });
    if !follows_edge
        && super::super::inpaint::apply(input, patch, coverage, strokes, strength).is_ok()
    {
        return;
    }
    for stroke in active {
        let Some(part) = stroke.area(size).and_then(|b| b.intersection(area)) else {
            continue;
        };
        let mut skipped = 0;
        let mut unresolved = None;
        for (i, weight) in stroke.rasterize(part, size).into_iter().enumerate() {
            let (x, y) = part.xy(i);
            let amount = weight * coverage.at(x, y) * strength;
            if amount <= 0.0 {
                continue;
            }
            let j = area.index(x, y).unwrap();
            let p = pixel(input, x, y);
            if let Some((color, _)) = (p[3] >= 0.98)
                .then(|| directional(input, area, &hidden, x, y))
                .flatten()
            {
                patch.pixels[j] = mix(patch.pixels[j], with_rgb(color, p[3]), amount);
                patch.mark(j, amount);
            } else {
                patch
                    .unresolved_repair
                    .get_or_insert_with(|| vec![false; area.len()])[j] = true;
                skipped += 1;
                let pixel_area = Area {
                    x,
                    y,
                    width: 1,
                    height: 1,
                };
                unresolved = Some(unresolved.map_or(pixel_area, |a: Area| a.union(pixel_area)));
            }
        }
        if let Some(bounds) = unresolved {
            patch.repair_issues.push(RepairIssue {
                stroke_id: stroke.id,
                kind: RepairIssueKind::AmbiguousStructure,
                bounds: bounds.into(),
                skipped_pixels: skipped,
            });
        }
    }
}
