use rayon::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Error, ErrorCode, MAX_DIMENSION, MAX_PIXELS, Point, Rect, Result,
    color::{Pixel, Raster},
};

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Canvas {
    #[default]
    Keep,
    Expand,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Resample {
    Nearest,
    #[default]
    Bilinear,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
pub enum AspectRatio {
    #[default]
    #[serde(rename = "original")]
    Original,
    #[serde(rename = "1:1")]
    Square,
    #[serde(rename = "4:5")]
    FourFive,
    #[serde(rename = "3:2")]
    ThreeTwo,
    #[serde(rename = "4:3")]
    FourThree,
    #[serde(rename = "9:16")]
    NineSixteen,
    #[serde(rename = "16:9")]
    SixteenNine,
}

impl AspectRatio {
    fn terms(self) -> Option<(u32, u32)> {
        Some(match self {
            Self::Original => return None,
            Self::Square => (1, 1),
            Self::FourFive => (4, 5),
            Self::ThreeTwo => (3, 2),
            Self::FourThree => (4, 3),
            Self::NineSixteen => (9, 16),
            Self::SixteenNine => (16, 9),
        })
    }

    fn ratio(self, original: f64) -> f64 {
        self.terms().map_or(original, |(width, height)| {
            f64::from(width) / f64::from(height)
        })
    }
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Composition {
    #[schemars(description = "Clockwise rotation about the current canvas center.")]
    #[schemars(range(min = -180.0, max = 180.0))]
    pub rotate_degrees: f64,
    pub flip_horizontal: bool,
    pub flip_vertical: bool,
    #[schemars(
        description = "Horizontal projective taper about the center, in normalized input coordinates."
    )]
    #[schemars(range(min = -0.8, max = 0.8))]
    pub horizontal_perspective: f64,
    #[schemars(
        description = "Vertical projective taper about the center, in normalized input coordinates."
    )]
    #[schemars(range(min = -0.8, max = 0.8))]
    pub vertical_perspective: f64,
    #[schemars(
        description = "Input quad in normalized coordinates, in top-left, top-right, bottom-right, bottom-left order."
    )]
    pub rectify_quad: Option<[Point; 4]>,
    #[schemars(description = "Center crop to this aspect ratio after the transformation.")]
    pub aspect: Option<AspectRatio>,
    pub canvas: Canvas,
    pub resample: Resample,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Homography(pub [[f64; 3]; 3]);

impl Homography {
    pub(crate) const IDENTITY: Self = Self([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);

    pub(crate) fn rect(r: Rect) -> Self {
        Self([[r.width, 0.0, r.x], [0.0, r.height, r.y], [0.0, 0.0, 1.0]])
    }

    pub(crate) fn multiply(self, other: Self) -> Self {
        let mut result = [[0.0; 3]; 3];
        for (row, output) in result.iter_mut().enumerate() {
            for (col, value) in output.iter_mut().enumerate() {
                *value = (0..3).map(|i| self.0[row][i] * other.0[i][col]).sum();
            }
        }
        Self(result)
    }

    fn divisor(self, point: Point) -> f64 {
        let [x, y, w] = self.0[2];
        x * point.x + y * point.y + w
    }

    pub(crate) fn map(self, point: Point) -> Result<Point> {
        let w = self.divisor(point);
        if !w.is_finite() || w.abs() < 1e-12 {
            return Err(invalid("perspective map crosses infinity"));
        }
        let map_row = |[x, y, offset]: [f64; 3]| (x * point.x + y * point.y + offset) / w;
        let (x, y) = (map_row(self.0[0]), map_row(self.0[1]));
        if x.is_finite() && y.is_finite() {
            Ok(Point { x, y })
        } else {
            Err(invalid("non-finite perspective mapping"))
        }
    }

    pub(crate) fn inverse(self) -> Result<Self> {
        let [[a, b, c], [d, e, f], [g, h, i]] = self.0;
        let cofactors = [
            [e * i - f * h, c * h - b * i, b * f - c * e],
            [f * g - d * i, a * i - c * g, c * d - a * f],
            [d * h - e * g, b * g - a * h, a * e - b * d],
        ];
        let det = a * cofactors[0][0] + b * cofactors[1][0] + c * cofactors[2][0];
        if !det.is_finite() || det.abs() < 1e-12 {
            return Err(invalid("singular composition transform"));
        }
        Ok(Self(cofactors.map(|row| row.map(|value| value / det))))
    }

    pub(crate) fn bounds(self, width: f64, height: f64) -> Result<Rect> {
        let points = corners(width, height);
        let signs = points.map(|point| self.divisor(point).is_sign_positive());
        if signs.iter().any(|sign| *sign != signs[0]) {
            return Err(invalid("composition crosses the perspective horizon"));
        }
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        );
        for point in points {
            let point = self.map(point)?;
            min_x = min_x.min(point.x);
            min_y = min_y.min(point.y);
            max_x = max_x.max(point.x);
            max_y = max_y.max(point.y);
        }
        Ok(Rect {
            x: min_x,
            y: min_y,
            width: max_x - min_x,
            height: max_y - min_y,
        })
    }
}

fn invalid(message: &str) -> Error {
    Error::new(ErrorCode::InvalidGraph, message)
}

fn corners(width: f64, height: f64) -> [Point; 4] {
    [
        Point { x: 0.0, y: 0.0 },
        Point { x: width, y: 0.0 },
        Point {
            x: width,
            y: height,
        },
        Point { x: 0.0, y: height },
    ]
}

fn quad_from_square(quad: [Point; 4]) -> Result<Homography> {
    let usable = |point: Point| (0.0..=1.0).contains(&point.x) && (0.0..=1.0).contains(&point.y);
    if !quad.into_iter().all(usable) {
        return Err(invalid(
            "perspective quad points must be within the normalized input",
        ));
    }
    for i in 0..4 {
        let [a, b, c] = [quad[i], quad[(i + 1) % 4], quad[(i + 2) % 4]];
        if (b.x - a.x) * (c.y - b.y) - (b.y - a.y) * (c.x - b.x) <= 1e-5 {
            return Err(invalid(
                "perspective quad must be clockwise, convex and nondegenerate",
            ));
        }
    }
    let [a, b, c, d] = quad;
    let (dx1, dx2, dx3) = (b.x - c.x, d.x - c.x, a.x - b.x + c.x - d.x);
    let (dy1, dy2, dy3) = (b.y - c.y, d.y - c.y, a.y - b.y + c.y - d.y);
    let det = dx1 * dy2 - dx2 * dy1;
    let g = (dx3 * dy2 - dx2 * dy3) / det;
    let h = (dx1 * dy3 - dx3 * dy1) / det;
    let transform = Homography([
        [b.x - a.x + g * b.x, d.x - a.x + h * d.x, a.x],
        [b.y - a.y + g * b.y, d.y - a.y + h * d.y, a.y],
        [g, h, 1.0],
    ]);
    transform.bounds(1.0, 1.0)?;
    Ok(transform)
}

impl Composition {
    pub(crate) fn validate(&self) -> Result<()> {
        if !(-180.0..=180.0).contains(&self.rotate_degrees)
            || !(-0.8..=0.8).contains(&self.horizontal_perspective)
            || !(-0.8..=0.8).contains(&self.vertical_perspective)
            || (self.rectify_quad.is_some()
                && (self.horizontal_perspective != 0.0
                    || self.vertical_perspective != 0.0
                    || self.canvas == Canvas::Expand))
        {
            return Err(invalid(
                "invalid rotation or perspective, or four-point rectification combined with taper or expanded canvas",
            ));
        }
        if let Some(points) = self.rectify_quad {
            quad_from_square(points)?;
        }
        Ok(())
    }

    pub(crate) fn can_fuse(&self) -> bool {
        self.canvas == Canvas::Expand && self.aspect.is_none() && self.rectify_quad.is_none()
    }

    pub(crate) fn step(
        &self,
        width: u32,
        height: u32,
        original_aspect: f64,
    ) -> Result<(Homography, u32, u32)> {
        self.validate()?;
        let (w, h) = (f64::from(width), f64::from(height));
        if self.rotate_degrees == 0.0
            && !self.flip_horizontal
            && !self.flip_vertical
            && self.horizontal_perspective == 0.0
            && self.vertical_perspective == 0.0
            && self.rectify_quad.is_none()
            && self
                .aspect
                .is_none_or(|aspect| (w / h - aspect.ratio(original_aspect)).abs() < 1e-12)
        {
            return Ok((Homography::IDENTITY, width, height));
        }
        let pixel = Homography::rect(Rect::image(width, height));
        let normalized = pixel.inverse()?;
        let shifted = Homography::rect(Rect {
            x: w * 0.5,
            y: h * 0.5,
            width: 1.0,
            height: 1.0,
        });
        let (sin, cos) = self.rotate_degrees.to_radians().sin_cos();
        let (fx, fy) = (
            if self.flip_horizontal { -1.0 } else { 1.0 },
            if self.flip_vertical { -1.0 } else { 1.0 },
        );
        let rotate = shifted
            .multiply(Homography([
                [cos * fx, -sin * fy, 0.0],
                [sin * fx, cos * fy, 0.0],
                [0.0, 0.0, 1.0],
            ]))
            .multiply(shifted.inverse()?);
        let normalized_center = Homography::rect(Rect {
            x: 0.5,
            y: 0.5,
            width: 1.0,
            height: 1.0,
        });
        let perspective = if let Some(points) = self.rectify_quad {
            quad_from_square(points)?.inverse()?
        } else {
            normalized_center
                .multiply(Homography([
                    [1.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0],
                    [self.horizontal_perspective, self.vertical_perspective, 1.0],
                ]))
                .multiply(normalized_center.inverse()?)
        };
        let forward = rotate
            .multiply(pixel)
            .multiply(perspective)
            .multiply(normalized);
        let fallback = Rect::image(width, height);
        let mut canvas = if self.canvas == Canvas::Expand {
            forward.bounds(w, h)?
        } else {
            fallback
        };
        if let Some(aspect) = self.aspect {
            let ratio = aspect.ratio(original_aspect);
            let new_width = canvas.width.min(canvas.height * ratio);
            let new_height = canvas.height.min(canvas.width / ratio);
            canvas.x += (canvas.width - new_width) * 0.5;
            canvas.y += (canvas.height - new_height) * 0.5;
            canvas.width = new_width;
            canvas.height = new_height;
        }
        let round_extent = |value: f64| {
            if self.canvas == Canvas::Expand && self.aspect.is_none() {
                (value - 1e-9).ceil()
            } else {
                value.round()
            }
        };
        let (out_width, out_height) = if let Some((x, y)) = self.aspect.and_then(AspectRatio::terms)
        {
            let scale = ((canvas.width / f64::from(x)).min(canvas.height / f64::from(y)) + 1e-9)
                .floor() as u32;
            (x.saturating_mul(scale), y.saturating_mul(scale))
        } else {
            (
                round_extent(canvas.width) as u32,
                round_extent(canvas.height) as u32,
            )
        };
        if out_width == 0
            || out_height == 0
            || out_width > MAX_DIMENSION
            || out_height > MAX_DIMENSION
            || u64::from(out_width) * u64::from(out_height) > MAX_PIXELS
        {
            return Err(invalid(
                "transformed canvas exceeds supported image dimensions",
            ));
        }
        if self.canvas == Canvas::Expand && self.aspect.is_none() {
            canvas.x -= (f64::from(out_width) - canvas.width) * 0.5;
            canvas.y -= (f64::from(out_height) - canvas.height) * 0.5;
            canvas.width = f64::from(out_width);
            canvas.height = f64::from(out_height);
        }
        let map = forward
            .inverse()?
            .multiply(Homography::rect(canvas))
            .multiply(Homography::rect(Rect::image(out_width, out_height)).inverse()?);
        map.bounds(f64::from(out_width), f64::from(out_height))?;
        Ok((map, out_width, out_height))
    }
}

pub(crate) fn warp(
    raster: Raster,
    step: Homography,
    width: u32,
    height: u32,
    resample: Resample,
) -> Result<Raster> {
    if step == Homography::IDENTITY && (width, height) == (raster.width, raster.height) {
        return Ok(raster);
    }
    warp_with(raster, width, height, resample, |point| step.map(point))
}

pub(crate) fn warp_with(
    raster: Raster,
    width: u32,
    height: u32,
    resample: Resample,
    map: impl Fn(Point) -> Result<Point> + Sync,
) -> Result<Raster> {
    crate::resource::check_bytes(
        16 * (u64::from(raster.width) * u64::from(raster.height)
            + u64::from(width) * u64::from(height)),
    )?;
    let mut pixels = vec![[0.0; 4]; width as usize * height as usize];
    let read = |x: i64, y: i64| -> Pixel {
        if (0..i64::from(raster.width)).contains(&x) && (0..i64::from(raster.height)).contains(&y) {
            raster.pixels[y as usize * raster.width as usize + x as usize]
        } else {
            [0.0; 4]
        }
    };
    pixels
        .par_chunks_mut(width as usize)
        .enumerate()
        .for_each(|(y, row)| {
            for (x, pixel) in row.iter_mut().enumerate() {
                let Ok(p) = map(Point {
                    x: x as f64 + 0.5,
                    y: y as f64 + 0.5,
                }) else {
                    continue;
                };
                if resample == Resample::Nearest {
                    *pixel = read(p.x.floor() as i64, p.y.floor() as i64);
                    continue;
                }
                let (px, py) = (p.x - 0.5, p.y - 0.5);
                let (left, top) = (px.floor() as i64, py.floor() as i64);
                let (dx, dy) = ((px - left as f64) as f32, (py - top as f64) as f32);
                let [a, b, c, d] = [
                    read(left, top),
                    read(left + 1, top),
                    read(left, top + 1),
                    read(left + 1, top + 1),
                ];
                *pixel = std::array::from_fn(|i| {
                    (a[i] * (1.0 - dx) + b[i] * dx) * (1.0 - dy)
                        + (c[i] * (1.0 - dx) + d[i] * dx) * dy
                });
            }
        });
    Ok(Raster {
        width,
        height,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projective_rectification_round_trips_and_rejects_crossed_corners() {
        let points = [
            Point { x: 0.15, y: 0.08 },
            Point { x: 0.83, y: 0.14 },
            Point { x: 0.92, y: 0.89 },
            Point { x: 0.05, y: 0.85 },
        ];
        let step = quad_from_square(points).unwrap();
        let inverse = step.inverse().unwrap();
        for (from, to) in corners(1.0, 1.0).into_iter().zip(points) {
            let mapped = step.map(from).unwrap();
            assert!((mapped.x - to.x).abs() < 1e-10 && (mapped.y - to.y).abs() < 1e-10);
            let mapped = inverse.map(to).unwrap();
            assert!((mapped.x - from.x).abs() < 1e-10 && (mapped.y - from.y).abs() < 1e-10);
        }
        assert!(quad_from_square([points[0], points[2], points[1], points[3]]).is_err());
    }
}
