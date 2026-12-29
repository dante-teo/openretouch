use super::{PortraitLandmarks, XY, invalid};
use crate::external::alignment::distance;
use crate::{
    PatchTransform, PixelRegion, Result,
    color::{self, Raster},
    vision::PortraitDetector,
};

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

const GROUPS: [&[usize]; 7] = [LEFT, RIGHT, LIPS, JAW, BROWS, NOSE, FOLDS];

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
) -> Result<Vec<Sample>> {
    let dir = tempfile::tempdir()?;

    let rgb = image::RgbImage::from_fn(raster.width, raster.height, |x, y| {
        let [r, g, b, _] = raster.pixels[(y * raster.width + x) as usize];
        image::Rgb(
            color::rec2020_to_srgb_linear([r, g, b])
                .map(|v| (255. * color::linear_to_srgb(v)).round() as u8),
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
    consensus(&samples)
}

fn bounds(points: impl Iterator<Item = XY>, pad: f64, w: u32, h: u32) -> PixelRegion {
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

pub(super) fn automatic(
    detector: &PortraitDetector,
    reference: &Raster,
    master: &Raster,
    matrix: PatchTransform,
    place: PixelRegion,
) -> Result<(PixelRegion, PortraitLandmarks)> {
    let a = detect(detector, reference, matrix.inverse())?;
    let b = detect(detector, master, PatchTransform::IDENTITY)?;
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
    let mapped = |&id: &usize| matrix.map(a[id].point);
    let face = bounds(
        GROUPS.iter().flat_map(|group| group.iter()).map(mapped),
        0.32 * span * matrix.matrix[0][0].hypot(matrix.matrix[1][0]),
        place.width,
        place.height,
    );
    let points = |group: &[usize]| {
        group
            .iter()
            .filter(|&&id| {
                let (p, q) = (&a[id], &b[id]);
                let variance = (p.variance + q.variance) / (0.033 * span).powi(2);
                variance.is_finite()
                    && distance(p.point, q.point) < 0.14 * span
                    && (-variance).exp() as f32 > 0.1
            })
            .map(mapped)
            .filter(|&[x, y]| {
                (0.0..place.width as f64).contains(&x) && (0.0..place.height as f64).contains(&y)
            })
            .collect()
    };
    Ok((
        face,
        PortraitLandmarks::Manual {
            left_eye: points(LEFT),
            right_eye: points(RIGHT),
            lips: points(LIPS),
            jaw: points(JAW),
        },
    ))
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
