use std::{collections::VecDeque, fs::File, io::BufReader, path::Path};

use image::{DynamicImage, ImageReader};
use rayon::prelude::*;

use super::*;
use crate::{
    adjustment::{luminance, oklab},
    color::{Raster, linear_to_srgb, rec2020_to_srgb_linear},
    resource,
};

pub(super) fn needs_raster(definition: &SelectionDefinition) -> bool {
    matches!(
        definition,
        SelectionDefinition::Color { .. }
            | SelectionDefinition::Flood { .. }
            | SelectionDefinition::Refine {
                refinement: Refinement::EdgeAware { .. }
                    | Refinement::Guided { .. }
                    | Refinement::Boundary { .. },
                ..
            }
    )
}

pub(super) struct Grid {
    pub width: usize,
    pub height: usize,
}

impl Grid {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width: width as usize,
            height: height as usize,
        }
    }

    pub fn len(&self) -> usize {
        self.width * self.height
    }

    fn frame(&self) -> Rect {
        Rect::image(self.width as u32, self.height as u32)
    }

    fn check_point(&self, p: Point) -> Result<()> {
        if (0.0..=self.width as f64).contains(&p.x) && (0.0..=self.height as f64).contains(&p.y) {
            Ok(())
        } else {
            Err(argument("selection point is outside the source grid"))
        }
    }

    fn index(&self, p: Point) -> Result<usize> {
        self.check_point(p)?;
        if p.x == self.width as f64 || p.y == self.height as f64 {
            return Err(argument("sample point must be inside a source pixel"));
        }
        Ok(p.y as usize * self.width + p.x as usize)
    }

    pub fn checked_roi(&self, roi: PixelRegion) -> Result<PixelRegion> {
        if Rect::from(roi).fits(self.frame()) {
            Ok(roi)
        } else {
            Err(argument(
                "mask ROI must be nonempty and fit the native source grid",
            ))
        }
    }

    fn edges(&self, rect: Rect) -> (usize, usize, usize, usize) {
        (
            rect.x.floor().max(0.0) as usize,
            (rect.x + rect.width).ceil().min(self.width as f64) as usize,
            rect.y.floor().max(0.0) as usize,
            (rect.y + rect.height).ceil().min(self.height as f64) as usize,
        )
    }

    fn paint(&self, bounds: Rect, coverage: impl Fn(Point) -> f64 + Sync) -> Vec<f32> {
        let (x0, x1, y0, y1) = self.edges(bounds);
        let mut out = vec![0.0; self.len()];
        out.par_chunks_mut(self.width)
            .enumerate()
            .skip(y0)
            .take(y1 - y0)
            .for_each(|(y, row)| {
                for (x, dest) in row.iter_mut().enumerate().skip(x0).take(x1 - x0) {
                    let mut total = 0.0;
                    for dy in [0.125, 0.375, 0.625, 0.875] {
                        for dx in [0.125, 0.375, 0.625, 0.875] {
                            total += coverage(Point {
                                x: x as f64 + dx,
                                y: y as f64 + dy,
                            });
                        }
                    }
                    *dest = (total / 16.0) as f32;
                }
            });
        out
    }

    fn polygon(&self, points: &[Point]) -> Result<Vec<f32>> {
        if !(3..=8192).contains(&points.len()) {
            return Err(argument("path needs 3 to 8192 flattened vertices"));
        }
        let (mut x0, mut y0, mut x1, mut y1) = (f64::INFINITY, f64::INFINITY, 0.0_f64, 0.0_f64);
        for &p in points {
            self.check_point(p)?;
            x0 = x0.min(p.x);
            y0 = y0.min(p.y);
            x1 = x1.max(p.x);
            y1 = y1.max(p.y);
        }
        if x1 <= x0 || y1 <= y0 {
            return Err(argument("path has empty bounds"));
        }
        // Scan each of the four subpixel rows once. Only crossing edges are sorted.
        let bounds = Rect {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        };
        let (x0, x1, y0, y1) = self.edges(bounds);
        if (y1 - y0) as u64 * points.len() as u64 > 100_000_000 {
            return Err(argument("path exceeds the rasterization work limit"));
        }
        let edges: Vec<_> = points.iter().zip(points.iter().cycle().skip(1)).collect();
        let mut out = vec![0.0; self.len()];
        out.par_chunks_mut(self.width)
            .enumerate()
            .skip(y0)
            .take(y1 - y0)
            .for_each_init(Vec::<f64>::new, |crossings, (y, row)| {
                for dy in [0.125, 0.375, 0.625, 0.875] {
                    let sy = y as f64 + dy;
                    crossings.clear();
                    crossings.extend(
                        edges
                            .iter()
                            .filter(|(a, b)| (a.y > sy) != (b.y > sy))
                            .map(|(a, b)| a.x + (sy - a.y) * (b.x - a.x) / (b.y - a.y)),
                    );
                    crossings.sort_unstable_by(f64::total_cmp);
                    for &[left, right] in crossings.as_chunks::<2>().0 {
                        let start = ((left * 4.0 - 0.5).ceil() as usize).max(x0 * 4);
                        let end = ((right * 4.0 - 0.5).ceil() as usize).min(x1 * 4);
                        if end <= start {
                            continue;
                        }
                        let first = start / 4;
                        let last = (end - 1) / 4;
                        for (x, item) in row.iter_mut().enumerate().take(last + 1).skip(first) {
                            let covered = end.min((x + 1) * 4) - start.max(x * 4);
                            *item += covered as f32 / 16.0;
                        }
                    }
                }
            });
        Ok(out)
    }

    fn neighbors(&self, i: usize) -> impl Iterator<Item = usize> {
        let (x, y) = (i % self.width, i / self.width);
        [
            x.checked_sub(1).map(|_| i - 1),
            (x + 1 < self.width).then_some(i + 1),
            y.checked_sub(1).map(|_| i - self.width),
            (y + 1 < self.height).then_some(i + self.width),
        ]
        .into_iter()
        .flatten()
    }
}

fn ellipse(grid: &Grid, rect: Rect, degrees: f64, feather: f64) -> Result<Vec<f32>> {
    if !rect.fits(grid.frame()) {
        return Err(argument("selection bounds must fit the source grid"));
    }
    if !degrees.is_finite() || !feather.is_finite() || feather < 0.0 {
        return Err(argument(
            "ellipse requires a finite rotation and a finite, nonnegative feather",
        ));
    }
    let degrees = degrees.rem_euclid(360.0);
    if degrees == 0.0 && feather == 0.0 {
        return Ok(grid.paint(rect, |p| {
            let x = (p.x - rect.x) / rect.width * 2.0 - 1.0;
            let y = (p.y - rect.y) / rect.height * 2.0 - 1.0;
            f64::from(x * x + y * y <= 1.0)
        }));
    }

    let (sin, cos) = degrees.to_radians().sin_cos();
    let [a, b] = [rect.width * 0.5, rect.height * 0.5];
    let [cx, cy] = [rect.x + a, rect.y + b];
    let dx = (a * cos).hypot(b * sin) + feather;
    let dy = (a * sin).hypot(b * cos) + feather;
    let x = (cx - dx).max(0.0);
    let y = (cy - dy).max(0.0);
    let bounds = Rect {
        x,
        y,
        width: (cx + dx).min(grid.width as f64) - x,
        height: (cy + dy).min(grid.height as f64) - y,
    };
    Ok(grid.paint(bounds, |p| {
        let x = p.x - cx;
        let y = p.y - cy;
        let u = x * cos + y * sin;
        let v = -x * sin + y * cos;
        let q = (u / a).hypot(v / b);
        if q <= 1.0 {
            return 1.0;
        }
        if feather == 0.0 || (q - 1.0) * a.min(b) >= feather {
            return 0.0;
        }
        // Find the closest point on the ellipse using the nonnegative Lagrange multiplier.
        let mut lo = 0.0;
        let mut hi = u.hypot(v) * (1.0 - 1.0 / q) * a.max(b);
        let closest = |t| [u / (1.0 + t / (a * a)), v / (1.0 + t / (b * b))];
        for _ in 0..24 {
            let t = (lo + hi) * 0.5;
            let [eu, ev] = closest(t);
            if (eu / a).hypot(ev / b) > 1.0 {
                lo = t;
            } else {
                hi = t;
            }
        }
        let [eu, ev] = closest((lo + hi) * 0.5);
        let t = (1.0 - (u - eu).hypot(v - ev) / feather).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }))
}

pub(super) fn evaluate(
    definition: &SelectionDefinition,
    grid: &Grid,
    raster: Option<&Raster>,
    manual_locks: Option<&[bool]>,
    mut input: impl FnMut(Uuid) -> Result<Vec<f32>>,
) -> Result<Vec<f32>> {
    match definition {
        SelectionDefinition::Rectangle { rect } => {
            if !rect.fits(grid.frame()) {
                return Err(argument("selection bounds must fit the source grid"));
            }
            // Exact area for axis-aligned rectangles, including subpixel edges.
            let (x0, x1, y0, y1) = grid.edges(*rect);
            let mut out = vec![0.0; grid.len()];
            out.par_chunks_mut(grid.width)
                .enumerate()
                .skip(y0)
                .take(y1 - y0)
                .for_each(|(y, row)| {
                    let h = (rect.y + rect.height).min(y as f64 + 1.0) - rect.y.max(y as f64);
                    for (x, w) in row.iter_mut().enumerate().skip(x0).take(x1 - x0) {
                        *w = (h
                            * ((rect.x + rect.width).min(x as f64 + 1.0) - rect.x.max(x as f64)))
                            as f32;
                    }
                });
            Ok(out)
        }
        SelectionDefinition::Ellipse {
            rect,
            rotation_degrees,
            feather_px,
        } => ellipse(
            grid,
            *rect,
            rotation_degrees.unwrap_or(0.0),
            feather_px.unwrap_or(0.0),
        ),
        SelectionDefinition::Polygon { points } => grid.polygon(points),
        SelectionDefinition::Bezier { start, segments } => {
            if !(1..=512).contains(&segments.len()) {
                return Err(argument("Bezier path needs 1 to 512 cubic segments"));
            }
            grid.check_point(*start)?;
            let mut points = vec![*start];
            let mut previous = *start;
            for part in segments {
                for p in [part.control1, part.control2, part.end] {
                    grid.check_point(p)?;
                }
                flatten(
                    [previous, part.control1, part.control2, part.end],
                    &mut points,
                    0,
                )?;
                previous = part.end;
            }
            grid.polygon(&points)
        }
        SelectionDefinition::Brush {
            points,
            settings,
            base,
            erase,
        } => {
            let old = base
                .map(input)
                .transpose()?
                .unwrap_or_else(|| vec![0.0; grid.len()]);
            brush(grid, old, points, *settings, *erase)
        }
        SelectionDefinition::Import { path, channel } => import(path, grid, *channel),
        SelectionDefinition::Patch {
            input: id,
            path,
            channel,
            roi,
        } => {
            grid.checked_roi(*roi)?;
            let mut out = id
                .map(&mut input)
                .transpose()?
                .unwrap_or_else(|| vec![0.0; grid.len()]);
            let patch = import(path, &Grid::new(roi.width, roi.height), *channel)?;
            for (dst, src) in out
                .chunks_exact_mut(grid.width)
                .skip(roi.y as usize)
                .zip(patch.chunks_exact(roi.width as usize))
            {
                let left = roi.x as usize;
                dst[left..left + src.len()].copy_from_slice(src);
            }
            Ok(out)
        }
        SelectionDefinition::Combine {
            operator,
            inputs,
            preserve,
        } => {
            let valid = match operator {
                MaskOperator::Invert => inputs.len() == 1,
                MaskOperator::Subtract | MaskOperator::Exclusive => inputs.len() == 2,
                _ => (2..=32).contains(&inputs.len()),
            };
            if !valid {
                return Err(argument("mask algebra received the wrong number of inputs"));
            }
            if preserve.len() > inputs.len() || preserve.iter().any(|id| !inputs.contains(id)) {
                return Err(argument(
                    "preserved correction masks must be inputs to the combination",
                ));
            }
            let mut out = input(inputs[0])?;
            if matches!(operator, MaskOperator::Invert) {
                out.par_iter_mut().for_each(|v| *v = 1.0 - *v);
            } else {
                for id in &inputs[1..] {
                    let next = input(*id)?;
                    out.par_iter_mut()
                        .zip(next.par_iter())
                        .for_each(|(a, b)| *a = operator.blend(*a, *b));
                }
            }
            Ok(out)
        }
        SelectionDefinition::Refine {
            input: id,
            refinement,
            ..
        } => {
            let values = input(*id)?;
            if let Refinement::Boundary {
                profile,
                radius,
                roi,
                preserve,
            } = *refinement
            {
                let preserve = preserve.map(input).transpose()?;
                return super::boundary::refine(
                    grid,
                    values,
                    raster.expect("boundary raster"),
                    profile,
                    radius,
                    roi,
                    super::boundary::Locks {
                        explicit: preserve.as_deref(),
                        manual: manual_locks,
                    },
                );
            }
            let original = manual_locks.map(|_| values.clone());
            let mut refined = refine(grid, values, *refinement, raster)?;
            if let Some((locks, original)) = manual_locks.zip(original) {
                refined.par_iter_mut().zip(locks).zip(original).for_each(
                    |((value, locked), prior)| {
                        if *locked {
                            *value = prior;
                        }
                    },
                );
            }
            Ok(refined)
        }
        SelectionDefinition::Color { range } => color(grid, raster.expect("color raster"), range),
        SelectionDefinition::Flood {
            seed,
            tolerance,
            transition,
        } => flood(
            grid,
            raster.expect("flood raster"),
            *seed,
            *tolerance,
            *transition,
        ),
        SelectionDefinition::SubjectRegion { .. } | SelectionDefinition::SceneRegion { .. } => {
            unreachable!("subject selection is resolved by vision")
        }
    }
}

fn midpoint(a: Point, b: Point) -> Point {
    Point {
        x: (a.x + b.x) * 0.5,
        y: (a.y + b.y) * 0.5,
    }
}

fn flatten([a, b, c, d]: [Point; 4], out: &mut Vec<Point>, depth: u32) -> Result<()> {
    let distance2 = |p: Point, q: Point| (p.x - q.x).powi(2) + (p.y - q.y).powi(2);
    let chord = |t: f64| Point {
        x: a.x + (d.x - a.x) * t,
        y: a.y + (d.y - a.y) * t,
    };
    if depth >= 16 || distance2(b, chord(1.0 / 3.0)).max(distance2(c, chord(2.0 / 3.0))) <= 0.0625 {
        if out.len() >= 8192 {
            return Err(argument("Bezier path exceeds the flattening limit"));
        }
        out.push(d);
        return Ok(());
    }
    let (ab, bc, cd) = (midpoint(a, b), midpoint(b, c), midpoint(c, d));
    let (left, right) = (midpoint(ab, bc), midpoint(bc, cd));
    let middle = midpoint(left, right);
    flatten([a, ab, left, middle], out, depth + 1)?;
    flatten([middle, right, cd, d], out, depth + 1)
}

fn brush(
    grid: &Grid,
    mut values: Vec<f32>,
    points: &[StrokePoint],
    s: BrushSettings,
    erase: bool,
) -> Result<Vec<f32>> {
    let stroke = brush_stroke(grid, points, s)?;
    values.par_iter_mut().zip(stroke).for_each(|(old, v)| {
        let w = v * s.opacity;
        *old = if erase {
            *old * (1.0 - w)
        } else {
            *old + (1.0 - *old) * w
        };
    });
    Ok(values)
}

pub(super) fn brush_stroke(
    grid: &Grid,
    points: &[StrokePoint],
    s: BrushSettings,
) -> Result<Vec<f32>> {
    if !(1..=16_384).contains(&points.len())
        || !(0.5..=4096.0).contains(&s.radius)
        || !(0.05..=1.0).contains(&s.spacing)
        || [s.hardness, s.opacity, s.flow]
            .iter()
            .any(|v| !(0.0..=1.0).contains(v))
    {
        return Err(argument("invalid brush settings or point count"));
    }
    for p in points {
        grid.check_point(Point { x: p.x, y: p.y })?;
        if !(0.0..=1.0).contains(&p.pressure) {
            return Err(argument("brush pressure must be between zero and one"));
        }
    }
    let mut stroke = vec![0.0_f32; grid.len()];
    let mut work = 0_u64;
    let mut dabs = 0_u64;
    let mut stamp = |p: StrokePoint| -> Result<()> {
        dabs += 1;
        if dabs > 200_000 {
            return Err(argument("brush stroke has too many dabs"));
        }
        if p.pressure == 0.0 {
            return Ok(());
        }
        let radius = s.radius * f64::from(p.pressure);
        let (x0, x1, y0, y1) = grid.edges(Rect {
            x: p.x - radius - 0.5,
            y: p.y - radius - 0.5,
            width: 2.0 * radius + 1.0,
            height: 2.0 * radius + 1.0,
        });
        work += (x1 - x0) as u64 * (y1 - y0) as u64;
        if work > 200_000_000 {
            return Err(argument(
                "brush stroke exceeds the rasterization work limit",
            ));
        }
        let inner = radius * f64::from(s.hardness);
        for y in y0..y1 {
            for x in x0..x1 {
                let distance = (p.x - x as f64 - 0.5).hypot(p.y - y as f64 - 0.5);
                if distance > radius + 0.5 {
                    continue;
                }
                let weight = if distance <= inner - 0.5 {
                    1.0
                } else {
                    ((radius + 0.5 - distance) / (radius - inner + 1.0)).clamp(0.0, 1.0) as f32
                };
                let dest = &mut stroke[y * grid.width + x];
                *dest += (1.0 - *dest) * weight * s.flow * p.pressure;
            }
        }
        Ok(())
    };
    stamp(points[0])?;
    let spacing = (s.radius * s.spacing).max(0.25);
    let mut next = spacing;
    let mut tail = false;
    for pair in points.windows(2) {
        let [a, b] = [pair[0], pair[1]];
        let length = (b.x - a.x).hypot(b.y - a.y);
        while next <= length {
            let t = next / length;
            stamp(StrokePoint {
                x: a.x + (b.x - a.x) * t,
                y: a.y + (b.y - a.y) * t,
                pressure: a.pressure + (b.pressure - a.pressure) * t as f32,
            })?;
            next += spacing;
        }
        next -= length;
        tail = next < spacing - 1e-7;
    }
    if tail {
        stamp(*points.last().expect("nonempty stroke"))?;
    }
    Ok(stroke)
}

fn import(path: &Path, grid: &Grid, channel: MaskChannel) -> Result<Vec<f32>> {
    let mut reader = ImageReader::new(BufReader::new(File::open(path)?)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(grid.width as u32);
    limits.max_image_height = Some(grid.height as u32);
    limits.max_alloc = Some(resource::budget()? / 2);
    reader.limits(limits);
    let image = reader.decode()?;
    if (image.width() as usize, image.height() as usize) != (grid.width, grid.height) {
        return Err(argument(
            "imported mask dimensions must exactly match the source grid or patch ROI",
        ));
    }
    match (channel, image) {
        (MaskChannel::Gray, DynamicImage::ImageLuma8(im)) => Ok(im
            .into_raw()
            .into_iter()
            .map(|v| f32::from(v) / 255.0)
            .collect()),
        (MaskChannel::Gray, DynamicImage::ImageLuma16(im)) => Ok(im
            .into_raw()
            .into_iter()
            .map(|v| f32::from(v) / 65535.0)
            .collect()),
        (MaskChannel::Gray, DynamicImage::ImageLumaA8(im)) => {
            Ok(im.pixels().map(|p| f32::from(p[0]) / 255.0).collect())
        }
        (MaskChannel::Gray, DynamicImage::ImageLumaA16(im)) => {
            Ok(im.pixels().map(|p| f32::from(p[0]) / 65535.0).collect())
        }
        (MaskChannel::Gray, _) => Err(argument("gray mask import requires a grayscale image")),
        (MaskChannel::Alpha, DynamicImage::ImageLumaA8(im)) => {
            Ok(im.pixels().map(|p| f32::from(p[1]) / 255.0).collect())
        }
        (MaskChannel::Alpha, DynamicImage::ImageLumaA16(im)) => {
            Ok(im.pixels().map(|p| f32::from(p[1]) / 65535.0).collect())
        }
        (MaskChannel::Alpha, DynamicImage::ImageRgba8(im)) => {
            Ok(im.pixels().map(|p| f32::from(p[3]) / 255.0).collect())
        }
        (MaskChannel::Alpha, DynamicImage::ImageRgba16(im)) => {
            Ok(im.pixels().map(|p| f32::from(p[3]) / 65535.0).collect())
        }
        (MaskChannel::Alpha, DynamicImage::ImageRgba32F(im)) => {
            let values: Vec<_> = im.pixels().map(|p| p[3]).collect();
            if values.par_iter().any(|v| !(0.0..=1.0).contains(v)) {
                return Err(argument(
                    "imported mask alpha must be finite and between 0 and 1",
                ));
            }
            Ok(values)
        }
        _ => Err(argument("alpha mask import requires an alpha channel")),
    }
}

#[derive(Clone, Copy)]
enum Filter {
    Max,
    Min,
    Average,
}

fn line<'a>(
    input: impl Iterator<Item = f32>,
    radius: usize,
    filter: Filter,
    output: impl Iterator<Item = &'a mut f32>,
) {
    let mut queue = VecDeque::<(usize, f32)>::new();
    let mut sum = 0.0_f64;
    let mut input = input.enumerate();
    let mut end = 0;
    for (center, dst) in output.enumerate() {
        let start = center.saturating_sub(radius);
        while queue.front().is_some_and(|&(i, _)| i < start) {
            let (_, v) = queue.pop_front().expect("nonempty queue");
            sum -= f64::from(v);
        }
        while end <= center + radius {
            let Some((i, v)) = input.next() else {
                break;
            };
            match filter {
                Filter::Average => sum += f64::from(v),
                Filter::Max => {
                    while queue.back().is_some_and(|&(_, old)| old <= v) {
                        queue.pop_back();
                    }
                }
                Filter::Min => {
                    while queue.back().is_some_and(|&(_, old)| old >= v) {
                        queue.pop_back();
                    }
                }
            }
            queue.push_back((i, v));
            end += 1;
        }
        *dst = match filter {
            Filter::Average => (sum / (end - start) as f64) as f32,
            _ => queue.front().expect("nonempty neighborhood").1,
        };
    }
}

fn filter(grid: &Grid, input: Vec<f32>, radius: u32, kind: Filter) -> Result<Vec<f32>> {
    if !(1..=128).contains(&radius) {
        return Err(argument("refinement radius must be 1–128 source pixels"));
    }
    let mut columns = vec![0.0; grid.len()];
    let mut out = vec![0.0; grid.len()];
    // Transpose in tiles to keep both passes sequential within each line.
    out.par_chunks_mut(grid.width)
        .zip(input.par_chunks(grid.width))
        .for_each(|(out, row)| {
            line(row.iter().copied(), radius as usize, kind, out.iter_mut());
        });
    transpose(&out, &mut columns, grid.width, grid.height);
    let mut filtered = input;
    filtered
        .par_chunks_mut(grid.height)
        .zip(columns.par_chunks(grid.height))
        .for_each(|(out, row)| {
            line(row.iter().copied(), radius as usize, kind, out.iter_mut());
        });
    transpose(&filtered, &mut out, grid.height, grid.width);
    Ok(out)
}

fn transpose(input: &[f32], out: &mut [f32], width: usize, height: usize) {
    out.par_chunks_mut(height * 32)
        .enumerate()
        .for_each(|(tile, columns)| {
            for y0 in (0..height).step_by(32) {
                for (c, out) in columns.chunks_exact_mut(height).enumerate() {
                    for y in y0..(y0 + 32).min(height) {
                        out[y] = input[y * width + tile * 32 + c];
                    }
                }
            }
        });
}

fn refine(
    grid: &Grid,
    values: Vec<f32>,
    r: Refinement,
    raster: Option<&Raster>,
) -> Result<Vec<f32>> {
    match r {
        Refinement::Dilate { radius } => filter(grid, values, radius, Filter::Max),
        Refinement::Erode { radius } => filter(grid, values, radius, Filter::Min),
        Refinement::Open { radius } => filter(
            grid,
            filter(grid, values, radius, Filter::Min)?,
            radius,
            Filter::Max,
        ),
        Refinement::Close { radius } => filter(
            grid,
            filter(grid, values, radius, Filter::Max)?,
            radius,
            Filter::Min,
        ),
        Refinement::Feather { radius } => filter(grid, values, radius, Filter::Average),
        Refinement::Smooth { radius } => filter(
            grid,
            filter(grid, values, radius, Filter::Average)?,
            radius,
            Filter::Average,
        ),
        Refinement::Components {
            threshold,
            min_area,
            largest_only,
        } => components(grid, values, threshold, min_area, largest_only, false),
        Refinement::FillHoles {
            threshold,
            max_area,
        } => components(grid, values, threshold, max_area, false, true),
        Refinement::Boundary { .. } => unreachable!("boundary inputs are resolved separately"),
        Refinement::Guided { radius, epsilon } => {
            guided(grid, values, raster.expect("guide raster"), radius, epsilon)
        }
        Refinement::EdgeAware {
            radius,
            color_sigma,
        } => edge(
            grid,
            values,
            raster.expect("guide raster"),
            radius,
            color_sigma,
        ),
    }
}

fn components(
    grid: &Grid,
    mut values: Vec<f32>,
    threshold: f32,
    area: u32,
    largest: bool,
    holes: bool,
) -> Result<Vec<f32>> {
    if !(0.0..=1.0).contains(&threshold) || threshold == 0.0 {
        return Err(argument("component threshold must be in (0, 1]"));
    }
    let mut visited = vec![false; grid.len()];
    let mut region = Vec::<u32>::new();
    let mut best = Vec::<u32>::new();
    let member = |value: f32| (value >= threshold) != holes;
    for start in 0..grid.len() {
        if visited[start] || !member(values[start]) {
            continue;
        }
        visited[start] = true;
        region.clear();
        region.push(start as u32);
        let mut cursor = 0;
        let mut boundary = false;
        while cursor < region.len() {
            let i = region[cursor] as usize;
            let (x, y) = (i % grid.width, i / grid.width);
            boundary |= x == 0 || y == 0 || x + 1 == grid.width || y + 1 == grid.height;
            for n in grid.neighbors(i) {
                if !visited[n] && member(values[n]) {
                    visited[n] = true;
                    region.push(n as u32);
                }
            }
            cursor += 1;
        }
        if holes && !boundary && region.len() <= area as usize {
            region.iter().for_each(|&i| values[i as usize] = 1.0);
        } else if !holes && (region.len() < area as usize || largest) {
            if largest && region.len() >= area as usize && region.len() > best.len() {
                best.iter().for_each(|&i| values[i as usize] = 0.0);
                std::mem::swap(&mut region, &mut best);
            } else {
                region.iter().for_each(|&i| values[i as usize] = 0.0);
            }
        }
    }
    if !holes {
        values
            .iter_mut()
            .filter(|v| **v < threshold)
            .for_each(|v| *v = 0.0);
    }
    Ok(values)
}

pub(super) fn rgb(pixel: [f32; 4]) -> Option<[f32; 3]> {
    let [r, g, b, a] = pixel;
    (a > 0.0).then(|| [r / a, g / a, b / a])
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1]).hypot(a[2] - b[2])
}

fn edge(
    grid: &Grid,
    values: Vec<f32>,
    raster: &Raster,
    radius: u32,
    sigma: f32,
) -> Result<Vec<f32>> {
    if !(1..=8).contains(&radius) || !(0.001..=1.0).contains(&sigma) {
        return Err(argument(
            "edge refinement needs radius 1–8 and color_sigma 0.001–1",
        ));
    }
    let radius = radius as usize;
    let guide: Vec<_> = raster
        .pixels
        .par_iter()
        .map(|&p| rgb(p).map(oklab))
        .collect();
    let spatial: Vec<_> = (0..=2 * radius * radius)
        .map(|d| (-2.0 * d as f32 / (radius * radius) as f32).exp())
        .collect();
    Ok(values
        .par_iter()
        .enumerate()
        .map(|(i, &v)| {
            let Some(base) = guide[i] else {
                return v;
            };
            let (x, y) = (i % grid.width, i / grid.width);
            let (left, right) = (x.saturating_sub(radius), (x + radius).min(grid.width - 1));
            let (top, bottom) = (y.saturating_sub(radius), (y + radius).min(grid.height - 1));
            let mut total = 0.0;
            let mut weight_sum = 0.0;
            let mut varied = v > 0.0 && v < 1.0;
            if !varied {
                varied = (top..=bottom).any(|ny| {
                    values[ny * grid.width + left..=ny * grid.width + right]
                        .iter()
                        .any(|&n| n != v)
                });
            }
            if !varied {
                return v;
            }
            for ny in top..=bottom {
                for nx in left..=right {
                    let j = ny * grid.width + nx;
                    if let Some(other) = guide[j] {
                        let d = x.abs_diff(nx).pow(2) + y.abs_diff(ny).pow(2);
                        let w = spatial[d] * (-0.5 * (distance(base, other) / sigma).powi(2)).exp();
                        total += w * values[j];
                        weight_sum += w;
                    }
                }
            }
            (total / weight_sum).clamp(0.0, 1.0)
        })
        .collect())
}

pub(super) fn guided(
    grid: &Grid,
    values: Vec<f32>,
    raster: &Raster,
    radius: u32,
    epsilon: f32,
) -> Result<Vec<f32>> {
    if !(0.000001..=1.0).contains(&epsilon) || !(1..=128).contains(&radius) {
        return Err(argument(
            "guided refinement needs radius 1–128 and epsilon 0.000001–1",
        ));
    }
    resource::check_pixels(raster.width, raster.height, 56)?;
    let guide: Vec<_> = raster
        .pixels
        .par_iter()
        .map(|&p| rgb(p).map_or(0.0, |c| oklab(c)[0].clamp(0.0, 1.0)))
        .collect();
    let average = |values| filter(grid, values, radius, Filter::Average);
    let mean_guide = average(guide.clone())?;
    let mean_mask = average(values.clone())?;
    let mut a = average(guide.par_iter().zip(&values).map(|(i, p)| i * p).collect())?;
    let variance = average(guide.par_iter().map(|i| i * i).collect())?;
    let mut b: Vec<_> = a
        .par_iter_mut()
        .zip(variance)
        .zip(&mean_guide)
        .zip(&mean_mask)
        .map(|(((cross, var), mi), mp)| {
            *cross = (*cross - mi * mp) / ((var - mi * mi).max(0.0) + epsilon);
            mp - *cross * mi
        })
        .collect();
    drop(mean_guide);
    // Limit the filter to the original uncertain boundary. Uniform interiors and
    // exteriors keep their original value exactly, including protected zeros.
    a = average(a)?;
    b = average(b)?;
    Ok(values
        .into_par_iter()
        .zip(guide)
        .zip(a)
        .zip(b)
        .zip(mean_mask)
        .map(|((((source, light), a), b), mean)| {
            if (mean <= 1e-6 && source <= 1e-6) || (mean >= 0.999999 && source >= 0.999999) {
                source
            } else {
                (a * light + b).clamp(0.0, 1.0)
            }
        })
        .collect())
}

fn validate_range(min: f32, max: f32, transition: f32) -> Result<()> {
    if !min.is_finite()
        || !max.is_finite()
        || min > max
        || !transition.is_finite()
        || transition < 0.0
    {
        return Err(argument("invalid range or transition width"));
    }
    Ok(())
}

fn falloff(distance: f32, transition: f32) -> f32 {
    if distance <= 0.0 {
        1.0
    } else if transition == 0.0 {
        0.0
    } else {
        let t = (1.0 - distance / transition).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
}

fn coordinates(space: ColorMatchSpace, rgb: [f32; 3]) -> [f32; 3] {
    match space {
        ColorMatchSpace::Oklab => oklab(rgb),
        ColorMatchSpace::Srgb => {
            rec2020_to_srgb_linear(rgb).map(|v| linear_to_srgb(v.clamp(0.0, 1.0)))
        }
        ColorMatchSpace::LinearRec2020 => rgb,
    }
}

fn color(grid: &Grid, raster: &Raster, range: &ColorRange) -> Result<Vec<f32>> {
    let map = |weight: &(dyn Fn([f32; 3]) -> f32 + Sync)| {
        raster
            .pixels
            .par_iter()
            .map(|&p| rgb(p).map_or(0.0, weight))
            .collect()
    };
    match range {
        ColorRange::Luminance {
            min,
            max,
            transition,
        }
        | ColorRange::Chroma {
            min,
            max,
            transition,
        } => {
            validate_range(*min, *max, *transition)?;
            Ok(map(&|p| {
                let value = match range {
                    ColorRange::Luminance { .. } => luminance(p),
                    _ => {
                        let [_, a, b] = oklab(p);
                        a.hypot(b)
                    }
                };
                falloff((*min - value).max(value - *max), *transition)
            }))
        }
        ColorRange::Hue {
            start,
            end,
            transition,
            min_chroma,
        } => {
            if ![start, end, transition]
                .iter()
                .all(|v| (0.0..=360.0).contains(*v))
                || !min_chroma.is_finite()
                || *min_chroma < 0.0
            {
                return Err(argument(
                    "hue requires angles in 0–360 and nonnegative minimum chroma",
                ));
            }
            Ok(map(&|p| {
                let [_, a, b] = oklab(p);
                if a.hypot(b) <= *min_chroma {
                    return 0.0;
                }
                let hue = b.atan2(a).to_degrees().rem_euclid(360.0);
                let length = if *start == 0.0 && *end == 360.0 {
                    360.0
                } else {
                    (*end - *start).rem_euclid(360.0)
                };
                let shifted = (hue - *start).rem_euclid(360.0);
                falloff((shifted - length).min(360.0 - shifted), *transition)
            }))
        }
        ColorRange::Samples {
            space,
            include,
            exclude,
            tolerance,
            transition,
        } => {
            validate_range(0.0, *tolerance, *transition)?;
            if !(1..=32).contains(&include.len()) || exclude.len() > 32 {
                return Err(argument(
                    "provide 1–32 inclusion and up to 32 exclusion samples",
                ));
            }
            let decode = |items: &[ColorSample]| -> Result<Vec<[f32; 3]>> {
                items
                    .iter()
                    .map(|sample| match *sample {
                        ColorSample::Value { value }
                            if value.iter().all(|x| x.is_finite() && x.abs() <= 128.0) =>
                        {
                            Ok(value)
                        }
                        ColorSample::Value { .. } => Err(argument("invalid sample channels")),
                        ColorSample::Point { point } => rgb(raster.pixels[grid.index(point)?])
                            .map(|p| coordinates(*space, p))
                            .ok_or_else(|| argument("sample pixel is transparent")),
                        ColorSample::Mean { rect } => {
                            if !Rect::from(rect).fits(grid.frame()) {
                                return Err(argument(
                                    "sample rectangle is outside the source grid",
                                ));
                            }
                            let (x0, x1, y0, y1) = grid.edges(rect.into());
                            let mut sum = [0.0_f64; 3];
                            let mut count = 0_u64;
                            for y in y0..y1 {
                                for &pixel in
                                    &raster.pixels[y * grid.width + x0..y * grid.width + x1]
                                {
                                    if let Some(value) = rgb(pixel) {
                                        let value = coordinates(*space, value);
                                        for c in 0..3 {
                                            sum[c] += f64::from(value[c]);
                                        }
                                        count += 1;
                                    }
                                }
                            }
                            if count == 0 {
                                return Err(argument("sample region is transparent"));
                            }
                            Ok(sum.map(|v| (v / count as f64) as f32))
                        }
                    })
                    .collect()
            };
            let includes = decode(include)?;
            let excludes = decode(exclude)?;
            Ok(map(&|p| {
                let p = coordinates(*space, p);
                let nearest = |values: &[[f32; 3]]| {
                    values
                        .iter()
                        .map(|&v| distance(p, v))
                        .fold(f32::INFINITY, f32::min)
                };
                falloff(nearest(&includes) - *tolerance, *transition)
                    * (1.0 - falloff(nearest(&excludes) - *tolerance, *transition))
            }))
        }
    }
}

fn flood(
    grid: &Grid,
    raster: &Raster,
    seed: Point,
    tolerance: f32,
    transition: f32,
) -> Result<Vec<f32>> {
    validate_range(0.0, tolerance, transition)?;
    let start = grid.index(seed)?;
    let sample = rgb(raster.pixels[start])
        .map(oklab)
        .ok_or_else(|| argument("flood seed is transparent"))?;
    let mut values = vec![0.0; grid.len()];
    let mut seen = vec![false; grid.len()];
    let mut queue = VecDeque::from([start as u32]);
    seen[start] = true;
    while let Some(i) = queue.pop_front() {
        let i = i as usize;
        if let Some(p) = rgb(raster.pixels[i]) {
            let weight = falloff(distance(sample, oklab(p)) - tolerance, transition);
            values[i] = weight;
            if weight > 0.0 {
                for n in grid.neighbors(i) {
                    if !seen[n] {
                        seen[n] = true;
                        queue.push_back(n as u32);
                    }
                }
            }
        }
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ellipse_rotates_clockwise_and_feathers_outward_in_source_pixels() {
        let grid = Grid::new(64, 64);
        let rect = Rect {
            x: 18.0,
            y: 28.0,
            width: 28.0,
            height: 8.0,
        };
        let rotated = ellipse(&grid, rect, 45.0, 0.0).unwrap();
        let index = |x: usize, y: usize| y * grid.width + x;
        assert_eq!(rotated[index(39, 39)], 1.0);
        assert_eq!(rotated[index(39, 24)], 0.0);

        let feathered = ellipse(&grid, rect, 90.0, 4.0).unwrap();
        assert_eq!(feathered[index(34, 31)], 1.0);
        assert!(feathered[index(36, 31)] > feathered[index(38, 31)]);
        assert!(feathered[index(38, 31)] > 0.0);
        assert_eq!(feathered[index(40, 31)], 0.0);
    }

    #[test]
    fn guided_filter_favors_a_native_visible_boundary() {
        let grid = Grid::new(12, 1);
        let raster = Raster {
            width: 12,
            height: 1,
            pixels: (0..12)
                .map(|x| {
                    let y = if x < 6 { 0.02 } else { 0.8 };
                    [y, y, y, 1.0]
                })
                .collect(),
        };
        let coarse = vec![1.0, 1.0, 1.0, 0.95, 0.8, 0.6, 0.4, 0.2, 0.05, 0.0, 0.0, 0.0];
        let refined = guided(&grid, coarse.clone(), &raster, 2, 0.001).unwrap();
        assert!(
            refined[5] > coarse[5] && refined[6] < coarse[6],
            "{refined:?}"
        );
        assert_eq!(refined[0], 1.0);
        assert_eq!(refined[11], 0.0);
    }

    #[test]
    fn soft_operators_and_refinement_have_exact_small_grid_results() {
        assert_eq!(MaskOperator::Subtract.blend(0.75, 0.25), 0.5);
        assert_eq!(MaskOperator::Exclusive.blend(0.25, 0.75), 0.5);
        assert_eq!(MaskOperator::Union.blend(0.25, 0.75), 0.75);
        assert_eq!(MaskOperator::Intersection.blend(0.25, 0.75), 0.25);
        let grid = Grid::new(3, 1);
        assert_eq!(
            filter(&grid, vec![0.0, 0.75, 0.25], 1, Filter::Average).unwrap(),
            vec![0.375, 1.0 / 3.0, 0.5]
        );
        assert_eq!(
            filter(&grid, vec![0.0, 0.75, 0.25], 1, Filter::Min).unwrap(),
            vec![0.0, 0.0, 0.25]
        );
        assert_eq!(
            filter(&grid, vec![0.0, 0.75, 0.25], 1, Filter::Max).unwrap(),
            vec![0.75; 3]
        );
        let grid = Grid::new(3, 3);
        let mut ring = vec![0.8; 9];
        ring[4] = 0.2;
        assert_eq!(
            components(&grid, ring, 0.5, 1, false, true).unwrap()[4],
            1.0
        );
        let values = vec![0.9, 0.0, 0.7, 0.8, 0.0, 0.0, 0.0, 0.0, 0.0];
        assert_eq!(
            components(&grid, values, 0.5, 1, true, false).unwrap(),
            vec![0.9, 0.0, 0.0, 0.8, 0.0, 0.0, 0.0, 0.0, 0.0]
        );
    }
}
