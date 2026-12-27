use super::{PortraitLandmarks, XY, invalid};
use crate::external::alignment::distance;
use crate::{PatchTransform, PixelRegion, Result, color::Raster, vision::PortraitDetector};

const LEFT: &[usize] = &[
    33, 160, 159, 158, 133, 153, 145, 144, 468, 469, 470, 471, 472,
];
const RIGHT: &[usize] = &[
    263, 387, 386, 385, 362, 380, 374, 373, 473, 474, 475, 476, 477,
];
const LIPS: &[usize] = &[
    61, 185, 40, 39, 37, 0, 267, 269, 270, 409, 291, 375, 321, 405, 314, 17, 84, 181, 91, 146, 78,
    191, 80, 81, 82, 13, 312, 311, 310, 415, 308, 324, 318, 402, 317, 14, 87, 178, 88, 95,
];
const JAW: &[usize] = &[
    234, 93, 132, 58, 172, 136, 150, 149, 176, 148, 152, 377, 400, 378, 379, 365, 397, 288, 361,
    323, 454,
];
const BROWS: &[usize] = &[
    70, 63, 105, 66, 107, 55, 65, 52, 53, 46, 336, 296, 334, 293, 300, 285, 295, 282, 283, 276,
];
const NOSE: &[usize] = &[
    168, 6, 197, 195, 5, 4, 1, 2, 98, 97, 64, 48, 129, 94, 326, 327, 294, 278, 358,
];
const FOLDS: &[usize] = &[
    122, 351, 193, 417, 205, 425, 206, 426, 92, 322, 207, 427, 187, 411, 50, 280, 117, 346, 36, 266,
];

pub(super) struct Region {
    pub name: &'static str,
    pub(super) indices: &'static [usize],
    pub radius: f32,
    pub weight: f32,
    pub focus: f32,
}

const fn region(
    name: &'static str,
    indices: &'static [usize],
    radius: f32,
    weight: f32,
    focus: f32,
) -> Region {
    Region {
        name,
        indices,
        radius,
        weight,
        focus,
    }
}

pub(super) const REGIONS: [Region; 7] = [
    region("left_eye", LEFT, 0.20, 0.96, 0.14),
    region("right_eye", RIGHT, 0.20, 0.96, 0.14),
    region("lips", LIPS, 0.20, 0.96, 0.14),
    region("jaw", JAW, 0.16, 0.38, 0.),
    region("brows", BROWS, 0.18, 0.66, 0.),
    region("nose", NOSE, 0.215, 0.93, 0.15),
    region("folds", FOLDS, 0.245, 0.70, 0.),
];

pub(super) struct Anchor {
    pub point: XY,
    pub target: XY,
    pub confidence: f32,
    pub group: usize,
}

pub(super) struct Mesh {
    pub anchors: Vec<Anchor>,
    pub span: f64,
    pub detections: [usize; 2],
}

struct Sample {
    point: XY,
    variance: f64,
}

fn consensus(samples: &[Vec<XY>]) -> Result<Vec<Sample>> {
    if samples.len() < 2 {
        return Err(invalid(
            "need one visible principal face at two or more scales",
        ));
    }
    Ok((0..478)
        .map(|i| {
            let mut variance = 0.;
            let point = std::array::from_fn(|j| {
                let mut v: Vec<_> = samples.iter().map(|p| p[i][j]).collect();
                v.sort_by(f64::total_cmp);
                let n = v.len();
                let mean = v.iter().sum::<f64>() / n as f64;
                variance += v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n as f64;
                (v[(n - 1) / 2] + v[n / 2]) * 0.5
            });
            Sample { point, variance }
        })
        .collect())
}

fn detect(
    detector: &PortraitDetector,
    raster: &Raster,
    transform: PatchTransform,
) -> Result<(Vec<Sample>, usize)> {
    let dir = tempfile::tempdir()?;

    let rgb = image::RgbImage::from_fn(raster.width, raster.height, |x, y| {
        image::Rgb(
            super::refine::rgb(raster.pixels[(y * raster.width + x) as usize])
                .map(|v| v.round() as u8),
        )
    });
    let mut samples = vec![];
    for (i, edge) in [960, 720, 1280].into_iter().enumerate() {
        let scale = edge as f64 / raster.width.max(raster.height) as f64;
        image::imageops::resize(
            &rgb,
            (raster.width as f64 * scale).round().max(1.) as u32,
            (raster.height as f64 * scale).round().max(1.) as u32,
            image::imageops::FilterType::Triangle,
        )
        .save(dir.path().join(format!("{i}.png")))?;
    }
    for mut faces in detector.faces(dir.path())? {
        let size = |face: &[XY]| {
            ((face[33][0] - face[263][0]) * raster.width as f64)
                .hypot((face[33][1] - face[263][1]) * raster.height as f64)
        };
        faces.sort_by(|a, b| size(a).total_cmp(&size(b)));
        let Some(face) = faces.pop() else { continue };
        if faces.last().is_some_and(|f| size(f) > 0.65 * size(&face)) {
            continue;
        }
        samples.push(
            face.iter()
                .map(|p| transform.map([p[0] * raster.width as f64, p[1] * raster.height as f64]))
                .collect(),
        );
    }
    Ok((consensus(&samples)?, samples.len()))
}

pub(super) fn bounds(points: impl Iterator<Item = XY>, pad: f64, w: u32, h: u32) -> PixelRegion {
    let (mut x, mut y, mut right, mut bottom) = (w, h, 0, 0);
    for [u, v] in points {
        x = x.min((u - pad).floor() as u32);
        y = y.min((v - pad).floor() as u32);
        right = right.max(((u + pad).ceil() as u32).min(w));
        bottom = bottom.max(((v + pad).ceil() as u32).min(h));
    }
    PixelRegion {
        x,
        y,
        width: right.saturating_sub(x),
        height: bottom.saturating_sub(y),
    }
}

impl Mesh {
    pub fn automatic(
        detector: &PortraitDetector,
        reference: &Raster,
        master: &Raster,
        matrix: PatchTransform,
    ) -> Result<Self> {
        let (a, n) = detect(detector, reference, matrix.inverse())?;
        let (b, m) = detect(detector, master, PatchTransform::IDENTITY)?;
        let span = distance(a[33].point, a[263].point);
        if span < 1.
            || !(0.7..1.35).contains(&(distance(b[33].point, b[263].point) / span))
            || [33, 263, 1].iter().any(|&i| {
                distance(a[i].point, b[i].point) > 0.25 * span
                    || a[i].variance + b[i].variance > (0.09 * span).powi(2)
            })
        {
            return Err(invalid(
                "face positions, scale or pose disagree; check portrait alignment",
            ));
        }
        let mut anchors = Vec::new();
        for (group, region) in REGIONS.iter().enumerate() {
            for &id in region.indices {
                let (p, q) = (&a[id], &b[id]);
                let variance = (p.variance + q.variance) / (0.033 * span).powi(2);
                let confidence = if variance.is_finite() && distance(p.point, q.point) < 0.14 * span
                {
                    (-variance).exp() as f32
                } else {
                    0.
                };
                anchors.push(Anchor {
                    point: p.point,
                    target: q.point,
                    confidence,
                    group,
                });
            }
        }
        Ok(Self {
            anchors,
            span,
            detections: [n, m],
        })
    }

    pub fn source_points(
        &self,
        matrix: PatchTransform,
        place: PixelRegion,
    ) -> (PixelRegion, PortraitLandmarks) {
        let points = |group| {
            self.anchors
                .iter()
                .filter(move |p| p.group == group && p.confidence > 0.1)
                .map(|a| matrix.map(a.point))
                .filter(|&[x, y]| {
                    (0.0..place.width as f64).contains(&x)
                        && (0.0..place.height as f64).contains(&y)
                })
                .collect::<Vec<_>>()
        };
        let face = bounds(
            self.anchors.iter().map(|a| matrix.map(a.point)),
            0.32 * self.span * matrix.matrix[0][0].hypot(matrix.matrix[1][0]),
            place.width,
            place.height,
        );
        (
            face,
            PortraitLandmarks::Manual {
                left_eye: points(0),
                right_eye: points(1),
                lips: points(2),
                jaw: points(3),
            },
        )
    }

    pub fn from_points(groups: &[Vec<XY>; 4], matrix: PatchTransform) -> Option<Self> {
        if groups[..2].iter().any(|eye| eye.len() < 2) {
            return None;
        }
        let native = matrix.inverse();
        let span = groups[0]
            .iter()
            .flat_map(|a| {
                groups[1]
                    .iter()
                    .map(move |b| distance(native.map(*a), native.map(*b)))
            })
            .fold(0., f64::max);
        if span < 1. {
            return None;
        }
        let anchors = groups
            .iter()
            .enumerate()
            .flat_map(|(group, points)| {
                points.iter().map(move |p| {
                    let point = native.map(*p);
                    Anchor {
                        point,
                        target: point,
                        group,
                        confidence: 1.,
                    }
                })
            })
            .collect();
        Some(Self {
            anchors,
            span,
            detections: [0; 2],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_outlying_scale_changes_uncertainty_without_dragging_the_median() {
        let frame = vec![[5., 8.]; 478];
        assert!(consensus(std::slice::from_ref(&frame)).is_err());
        let mut outlier = frame.clone();
        outlier[33] = [42., -9.];
        let mesh = consensus(&[frame.clone(), frame, outlier]).unwrap();
        assert_eq!(mesh[33].point, [5., 8.]);
        assert!(mesh[33].variance > mesh[263].variance);
    }
}
