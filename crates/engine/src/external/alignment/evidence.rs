use uuid::Uuid;

use crate::{
    Project, Result,
    color::{Pixel, Raster},
    pipeline,
};

use super::{
    AlignmentEvidence, AlignmentProposal, AlignmentRegionStatus, Registration, XY, luminance,
    store, transform,
};

fn paint(image: &mut Raster, x: i32, y: i32, color: Pixel) {
    if x >= 0 && x < image.width as i32 && y >= 0 && y < image.height as i32 {
        image.pixels[y as usize * image.width as usize + x as usize] = color;
    }
}

fn line(image: &mut Raster, start: XY, end: XY, color: Pixel) {
    let steps = ((start[0] - end[0])
        .abs()
        .max((start[1] - end[1]).abs())
        .ceil() as usize)
        .clamp(1, 350);
    for i in 0..=steps {
        let t = i as f64 / steps as f64;
        paint(
            image,
            (start[0] + (end[0] - start[0]) * t).floor() as i32,
            (start[1] + (end[1] - start[1]) * t).floor() as i32,
            color,
        );
    }
}

fn cross(image: &mut Raster, [x, y]: XY, color: Pixel) {
    line(image, [x - 4.0, y], [x + 4.0, y], color);
    line(image, [x, y - 4.0], [x, y + 4.0], color);
}

fn edge(r: &Raster, i: usize) -> f32 {
    let width = r.width as usize;
    if i < width
        || i + width >= r.pixels.len()
        || i.is_multiple_of(width)
        || (i + 1).is_multiple_of(width)
        || [i, i - 1, i + 1, i - width, i + width]
            .into_iter()
            .any(|j| r.pixels[j][3] < 0.95)
    {
        return 0.0;
    }
    let luma = |j: usize| luminance(r.pixels[j]).max(0.0).sqrt();
    (luma(i + 1) - luma(i - 1)).hypot(luma(i + width) - luma(i - width))
}

pub(super) fn render(
    project: &Project,
    id: Uuid,
    reg: &Registration<'_>,
    proposal: &AlignmentProposal,
    opacity: f32,
) -> Result<AlignmentEvidence> {
    let reference = reg.reference;
    let (w, h) = (reference.width, reference.height);
    let candidate = transform::resample(
        Raster {
            width: reg.candidate.width,
            height: reg.candidate.height,
            pixels: reg.candidate.pixels.clone(),
        },
        proposal.transform,
        w,
        h,
    )?;
    let mut sheet = pipeline::canvas(w * 3, h * 2)?;
    pipeline::blit(&mut sheet, reference, 0, 0);
    pipeline::blit(&mut sheet, &candidate, w, 0);
    let mut panel = pipeline::canvas(w, h)?;
    for (i, p) in panel.pixels.iter_mut().enumerate() {
        let a = reference.pixels[i];
        let b = candidate.pixels[i];
        let left = 1.0 - opacity * b[3];
        *p = std::array::from_fn(|c| a[c] * left + b[c] * opacity);
    }
    pipeline::blit(&mut sheet, &panel, 2 * w, 0);
    for (i, p) in panel.pixels.iter_mut().enumerate() {
        let a = (edge(reference, i) * 4.0).clamp(0.0, 1.0);
        let b = (edge(&candidate, i) * 4.0).clamp(0.0, 1.0);
        *p = [a, b, b, 1.0];
    }
    pipeline::blit(&mut sheet, &panel, 0, h);
    for (p, a) in panel.pixels.iter_mut().zip(&reference.pixels) {
        let l = luminance(*a) * 0.55;
        *p = [l, l, l, 1.0];
    }
    for p in &proposal.correspondences {
        let color = if p.inlier {
            [0.05, 1.0, 0.05, 1.0]
        } else {
            [1.0, 0.16, 0.02, 1.0]
        };
        cross(&mut panel, p.reference, color);
        let [x, y] = p.reference;
        let end = [
            x + (p.projected[0] - x) * 3.0,
            y + (p.projected[1] - y) * 3.0,
        ];
        line(&mut panel, p.reference, end, [1.0, 0.8, 0.05, 1.0]);
    }
    pipeline::blit(&mut sheet, &panel, w, h);
    for region in &proposal.regions {
        let tint = match region.status {
            AlignmentRegionStatus::Consistent => [0.02, 0.18, 0.02],
            AlignmentRegionStatus::Displaced => [0.65, 0.025, 0.01],
            AlignmentRegionStatus::Unresolved => [0.40, 0.20, 0.01],
            AlignmentRegionStatus::Excluded => [0.025, 0.05, 0.22],
        };
        for y in region.region.y..region.region.y + region.region.height {
            for x in region.region.x..region.region.x + region.region.width {
                let i = (y * w + x) as usize;
                let l = luminance(reference.pixels[i]) * 0.45;
                panel.pixels[i] = [l + tint[0], l + tint[1], l + tint[2], 1.0];
            }
        }
    }
    pipeline::blit(&mut sheet, &panel, 2 * w, h);
    let artifact = store::png(
        project,
        id,
        &format!("alignment-{}.png", Uuid::new_v4()),
        &sheet,
    )?;
    let panel_mappings = (0..6)
        .map(|i| {
            let mut mapping = reg
                .mapping
                .expect("alignment evidence has a pinned mapping")
                .clone();
            mapping.artifact.x = f64::from(w * (i % 3));
            mapping.artifact.y = f64::from(h * (i / 3));
            mapping
        })
        .collect();
    Ok(AlignmentEvidence {
        artifact,
        panel_mappings,
        panels: [
            "pinned input",
            "aligned external result",
            "opacity overlay",
            "edges: reference red, return cyan",
            "correspondences: green inlier, red outlier, offset ×3",
            "local evidence: green consistent, red displaced, amber unresolved, blue excluded",
        ]
        .map(str::to_owned)
        .to_vec(),
    })
}
