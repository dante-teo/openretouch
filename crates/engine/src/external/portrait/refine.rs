use super::{
    PortraitRegion, PortraitStatus,
    flow::{Grid, MAX_FINE_FRACTION, Vector, ramp},
    invalid,
    mesh::{self, Anchor, Mesh, REGIONS},
    translate,
};
use crate::{
    PatchTransform, PixelRegion, Result,
    color::{self, Pixel, Raster},
    external::transform,
    pipeline, resource,
};

pub(super) fn rgb([r, g, b, _]: Pixel) -> [f32; 3] {
    color::rec2020_to_srgb_linear([r, g, b]).map(|v| 255. * color::linear_to_srgb(v))
}

fn light([r, g, b]: [f32; 3]) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn luminance(image: &Raster) -> Vec<f32> {
    image.pixels.iter().map(|&v| light(rgb(v))).collect()
}

fn cubic(t: f32) -> [f32; 4] {
    let t2 = t * t;
    let t3 = t2 * t;
    [
        -0.5 * t + t2 - 0.5 * t3,
        1. - 2.5 * t2 + 1.5 * t3,
        0.5 * t + 2. * t2 - 1.5 * t3,
        0.5 * (t3 - t2),
    ]
}

fn sample(image: &Raster, x: f32, y: f32) -> Option<Pixel> {
    if x < 1. || y < 1. || x + 2. >= image.width as f32 || y + 2. >= image.height as f32 {
        return None;
    }
    let mut value = [0.; 4];
    for (row, v) in cubic(y.fract()).into_iter().enumerate() {
        let start = (y as usize + row - 1) * image.width as usize + x as usize - 1;
        for (col, u) in cubic(x.fract()).into_iter().enumerate() {
            let p = image.pixels[start + col];
            if p[3] < 0.99999 {
                return None;
            }
            for c in 0..3 {
                value[c] += u * v * p[c]
            }
        }
    }
    value[3] = 1.;
    Some(value)
}

struct Support {
    flow: Vec<Vector>,
    structure: Vec<f32>,
    feature: Vec<f32>,
    regions: Vec<PortraitRegion>,
    membership: Vec<u8>,
}

impl Grid {
    fn frame_anchors(self) -> Vec<Anchor> {
        let mut points = Vec::new();
        let step = (self.span * 0.2).round() as usize;
        let margin = self.patch_radius() as usize;
        let positions = |length: usize| {
            let extent = length - 1 - 2 * margin;
            let intervals = extent.div_ceil(step).max(1);
            (0..=intervals).map(move |i| margin + (i * extent + intervals / 2) / intervals)
        };
        for y in positions(self.height) {
            for x in positions(self.width) {
                let point = [x as f64, y as f64];
                points.push(Anchor {
                    point,
                    target: point,
                    group: 0,
                    confidence: 1.,
                });
            }
        }
        points
    }

    fn support(self, facial: Option<&[Anchor]>, reference: &[f32], master: &[f32]) -> Support {
        const FRAME: [mesh::Region; 1] = [mesh::Region {
            name: "frame",
            indices: &[],
            radius: 0.25,
            weight: 0.96,
            focus: 0.16,
        }];
        let frame;
        let (anchors, specs): (&[Anchor], &[mesh::Region]) = if let Some(points) = facial {
            let count = points.iter().map(|p| p.group + 1).max().unwrap_or(0).max(4);
            (points, &REGIONS[..count.min(REGIONS.len())])
        } else {
            frame = self.frame_anchors();
            (&frame, &FRAME)
        };
        let a = self.band(reference, 0.012, 0.065);
        let b = self.band(master, 0.012, 0.065);
        let mut regions: Vec<_> = specs
            .iter()
            .map(|region| PortraitRegion {
                region: region.name.to_string(),
                attempted: 0,
                matched: 0,
                status: PortraitStatus::InsufficientEvidence,
                strokes: vec![],
            })
            .collect();
        let mut matches = vec![];
        let mut sources = std::collections::BTreeSet::new();
        let mut targets = std::collections::BTreeSet::new();
        for p in anchors {
            let region = &mut regions[p.group];
            region.attempted += 1;
            let point = p.point.map(|v| v.round() as i32);
            if sources.contains(&(p.group, point)) {
                continue;
            }
            if let Some((motion, confidence)) = self.correspondence(&a, &b, p, point) {
                let target = [point[0] + motion[0] as i32, point[1] + motion[1] as i32];
                if !targets.insert((p.group, target)) {
                    continue;
                }
                sources.insert((p.group, point));
                matches.push((p, motion, confidence));
                region.matched += 1;
            }
        }
        let mut flow = vec![[0.; 2]; self.count()];
        let mut mass = vec![0.; self.count()];
        let mut structure = vec![0f32; self.count()];
        let mut feature = structure.clone();
        let mut membership = vec![0u8; self.count()];
        for (p, [u, v], confidence) in matches {
            let region = &mut regions[p.group];
            if region.matched < 2 || (facial.is_some() && region.matched * 3 < region.attempted) {
                continue;
            }
            region.status = PortraitStatus::Aligned;
            let [cx, cy] = p.point.map(|v| v as f32);
            let spec = &specs[p.group];
            let radius = self.span * spec.radius;
            let focus = self.span * spec.focus;
            for y in (cy - radius) as usize..((cy + radius).ceil() as usize).min(self.height) {
                for x in (cx - radius) as usize..((cx + radius).ceil() as usize).min(self.width) {
                    let d2 = (x as f32 - cx).powi(2) + (y as f32 - cy).powi(2);
                    let i = y * self.width + x;
                    let w = confidence * ramp(1. - d2 / radius.powi(2));
                    if w > 0. {
                        membership[i] |= 1 << p.group;
                    }
                    structure[i] = structure[i].max(w * spec.weight);
                    if focus > 0. {
                        feature[i] = feature[i].max(confidence * ramp(1. - d2 / focus.powi(2)));
                    }
                    mass[i] += w * w;
                    flow[i][0] += w * w * u;
                    flow[i][1] += w * w * v;
                }
            }
        }
        for (i, f) in flow.iter_mut().enumerate() {
            let t = (mass[i] + 0.35).recip() * ramp(structure[i] * 2.5);
            *f = f.map(|v| v * t);
        }
        self.regularize(&mut flow);
        Support {
            flow,
            structure,
            feature,
            membership,
            regions,
        }
    }

    fn warp(self, master: &Raster, flow: &[Vector]) -> Vec<[f32; 3]> {
        flow.iter()
            .enumerate()
            .map(|(i, &[u, v])| {
                let (x, y) = ((i % self.width) as f32, (i / self.width) as f32);
                rgb(sample(master, x + u, y + v).unwrap_or(master.pixels[i]))
            })
            .collect()
    }

    fn structure_band(self, values: &[f32]) -> Vec<f32> {
        self.band(values, 0.011, 0.15)
    }

    fn error(self, a: &[f32], b: &[f32], mask: &[f32]) -> f32 {
        let band = self.structure_band(b);
        let mut error = 0.;
        let mut mass = 0.;
        for i in 0..a.len() {
            error += mask[i] * (a[i] - band[i]).abs();
            mass += mask[i];
        }
        error / mass.max(1.)
    }

    fn residual(
        self,
        reference: &Raster,
        warped: &[[f32; 3]],
        a: &[f32],
        b: &[f32],
        support: &Support,
    ) -> Vec<[f32; 3]> {
        let guide = self.band(a, 0.009, 0.165);
        let generated = self.band(b, 0.009, 0.165);
        let contrast = self.blur(guide.iter().map(|v| v.abs()).collect(), 0.025);
        let chroma: Vec<[f32; 3]> = reference
            .pixels
            .iter()
            .enumerate()
            .map(|(i, &p)| {
                let reference = rgb(p);
                std::array::from_fn(|c| reference[c] - a[i] - warped[i][c] + b[i])
            })
            .collect();
        let color = [0, 1, 2].map(|c| {
            self.band(
                &chroma.iter().map(|v| v[c]).collect::<Vec<_>>(),
                0.012,
                0.13,
            )
        });
        (0..self.count())
            .map(|i| {
                if support.structure[i] == 0. || reference.pixels[i][3] < 0.999 {
                    return [0.; 3];
                }
                let focus = support.feature[i];
                let edge = ramp((contrast[i] - 1.5) / 10.);
                let sheen = 1. - 0.98 * ramp((b[i] - 194.) / 53.);
                let agree = 1. - ramp(((guide[i] - generated[i]).abs() - 50.) / 68.);
                let protection = sheen * agree * (0.12 + 0.88 * edge);
                let strength = support.structure[i] * (0.63 + 0.36 * focus);
                let luma = 45. * ((guide[i] - generated[i]) / 45.).tanh();
                std::array::from_fn(|c| {
                    protection * (strength * luma + focus * 0.28 * color[c][i].clamp(-14., 14.))
                })
            })
            .collect()
    }
}

pub(super) struct Refinement {
    pub area: PixelRegion,
    pub pixels: Raster,
    pub regions: Vec<PortraitRegion>,
    pub error: [f32; 3],
    pub fine_max: f32,
    pub changed: u64,
}

pub(super) fn run(
    reference: &Raster,
    master: &Raster,
    matrix: PatchTransform,
    face: PixelRegion,
    mesh: Option<&Mesh>,
) -> Result<Refinement> {
    const EYE_SPAN: f32 = 160.;
    let (area, zoom) = if let Some(mesh) = mesh {
        (
            mesh::bounds(
                mesh.anchors.iter().map(|p| p.point),
                0.34 * mesh.span,
                master.width,
                master.height,
            ),
            f64::from(EYE_SPAN) / mesh.span,
        )
    } else {
        let area = PixelRegion {
            x: 0,
            y: 0,
            width: master.width,
            height: master.height,
        };
        (
            area,
            (640. / master.width.max(master.height) as f64).min(1.),
        )
    };
    let w = (area.width as f64 * zoom).ceil() as u32;
    let h = (area.height as f64 * zoom).ceil() as u32;
    if !(32..=1024).contains(&w) || !(32..=1024).contains(&h) {
        return Err(invalid(
            "refinement grid dimensions must be between 32 and 1024 pixels",
        ));
    }
    resource::check_bytes(
        192 * u64::from(w) * u64::from(h)
            + 32 * (master.pixels.len() + reference.pixels.len()) as u64,
    )?;
    let grid = Grid {
        width: w as usize,
        height: h as usize,
        span: if mesh.is_some() {
            EYE_SPAN
        } else {
            (w.min(h) as f32 / 3.).clamp(64., 160.)
        },
    };
    let view =
        translate(-(area.x as f64), -(area.y as f64)).then(PatchTransform::scale(zoom, zoom));
    let guide = transform::resample(reference.clone(), matrix.inverse().then(view), w, h)?;
    let base = transform::resample(master.clone(), view, w, h)?;
    let map = |p| view.map(p).map(|v| v - 0.5);
    let points = mesh.map(|mesh| {
        mesh.anchors
            .iter()
            .map(|p| Anchor {
                point: map(p.point),
                target: map(p.target),
                ..*p
            })
            .collect::<Vec<_>>()
    });
    let a = luminance(&guide);
    let b = luminance(&base);
    let mut support = grid.support(points.as_deref(), &a, &b);
    let target = grid.structure_band(&a);
    let score = |values: &[f32]| grid.error(&target, values, &support.structure);
    let before = score(&b);
    let mut warped = grid.warp(&base, &support.flow);
    let luma = |pixels: &[[f32; 3]]| pixels.iter().copied().map(light).collect::<Vec<_>>();
    let mut warped_light = luma(&warped);
    let mut aligned = score(&warped_light);
    if aligned >= before {
        support.flow.fill([0.; 2]);
        warped = base.pixels.iter().copied().map(rgb).collect();
        warped_light = b;
        aligned = before;
    }
    let fine = grid.refine(&a, &warped_light, &support.feature);
    let mut combined: Vec<_> = support
        .flow
        .iter()
        .zip(&fine)
        .map(|([x, y], [u, v])| [x + u, y + v])
        .collect();
    grid.regularize(&mut combined);
    let refined = grid.warp(&base, &combined);
    let refined_light = luma(&refined);
    let error = score(&refined_light);
    let mut fine_max = 0f32;
    if error < aligned {
        for (p, q) in combined.iter().zip(&support.flow) {
            fine_max = fine_max.max((p[0] - q[0]).hypot(p[1] - q[1]) / grid.span);
        }
        if fine_max <= MAX_FINE_FRACTION {
            warped = refined;
            warped_light = refined_light;
            support.flow = combined;
            aligned = error;
        } else {
            fine_max = 0.;
        }
    }
    let delta = grid.residual(&guide, &warped, &a, &warped_light, &support);
    let mut pixels = pipeline::region(master, area);
    let mut changed = 0;
    let mut changed_regions = 0u8;
    let crop = matrix.then(translate(-(face.x as f64), -(face.y as f64)));
    let fade = crop
        .matrix
        .map(|[a, b, _]| a.hypot(b) * (grid.span as f64 / zoom) * 0.03);
    for (i, p) in pixels.pixels.iter_mut().enumerate() {
        let (x, y) = (
            (i % area.width as usize) as f32,
            (i / area.width as usize) as f32,
        );
        let (gx, gy) = ((x + 0.5) * zoom as f32 - 0.5, (y + 0.5) * zoom as f32 - 0.5);
        let [u, v] = grid.sample(&support.flow, gx, gy);
        let shift = grid.sample(&delta, gx, gy);
        if p[3] != 1. || (u.hypot(v) < 0.001 && shift.iter().all(|c| c.abs() < 0.01)) {
            continue;
        }
        let (nx, ny) = (x + area.x as f32, y + area.y as f32);
        let [cx, cy] = crop.map([nx as f64 + 0.5, ny as f64 + 0.5]);
        let edge = (cx.min(face.width as f64 - cx) / fade[0])
            .min(cy.min(face.height as f64 - cy) / fade[1]);
        if edge <= 0. {
            continue;
        }
        let Some(moved) = sample(master, nx + u / zoom as f32, ny + v / zoom as f32) else {
            continue;
        };
        let old = rgb(moved);
        let next = std::array::from_fn(|c| {
            color::srgb_to_linear((old[c] + shift[c]).clamp(0., 255.) / 255.)
        });
        let mut corrected = color::srgb_linear_to_rec2020(next);
        if edge < 1. {
            let weight = ramp(edge as f32);
            for c in 0..3 {
                corrected[c] = p[c] + weight * (corrected[c] - p[c]);
            }
        }
        if p[..3] == corrected {
            continue;
        }
        p[..3].copy_from_slice(&corrected);
        changed += 1;
        let col = gx.round().clamp(0., (w - 1) as f32) as usize;
        let row = gy.round().clamp(0., (h - 1) as f32) as usize;
        changed_regions |= support.membership[row * grid.width + col];
    }
    let check = transform::resample(pixels.clone(), PatchTransform::scale(zoom, zoom), w, h)?;
    let mut after = score(&luminance(&check));
    if after >= before || changed == 0 {
        changed = 0;
        after = before;
        pixels = pipeline::region(master, area);
    } else {
        for (index, region) in support.regions.iter_mut().enumerate() {
            if changed_regions & (1 << index) != 0 {
                region.status = PortraitStatus::Corrected;
            }
        }
    }
    Ok(Refinement {
        area,
        pixels,
        regions: support.regions,
        error: [before, aligned, after],
        fine_max,
        changed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn displacement_converges_without_touching_flat_or_unsupported_regions() {
        let image = |offset: f32| Raster {
            width: 240,
            height: 160,
            pixels: (0..240 * 160)
                .map(|i| {
                    let (x, y) = ((i % 240) as f32, (i / 240) as f32);
                    let eye = |cx: f32| {
                        (-((x - cx).powi(2) / 120. + (y - 70. - offset).powi(2) / 15.)).exp()
                    };
                    let value = 0.54 - 0.39 * (eye(66.) + eye(174.));
                    [value, value, value, 1.]
                })
                .collect(),
        };
        let (guide, base) = (image(0.), image(4.));
        let mut mesh = Mesh::from_points(
            &[
                vec![[58., 70.], [66., 70.], [74., 70.]],
                vec![[166., 70.], [174., 70.], [182., 70.]],
                vec![],
                vec![],
            ],
            PatchTransform::IDENTITY,
        )
        .unwrap();
        for p in &mut mesh.anchors[3..] {
            p.confidence = 0.;
        }
        let face = PixelRegion {
            x: 0,
            y: 0,
            width: 240,
            height: 160,
        };
        let result = run(&guide, &base, PatchTransform::IDENTITY, face, Some(&mesh)).unwrap();
        let [before, aligned, after] = result.error;
        assert!(
            result.changed > 0 && after < aligned && aligned < before,
            "{:?}",
            result.error
        );
        assert!(result.fine_max <= 0.018);
        let original = pipeline::region(&base, result.area);
        for (i, p) in result.pixels.pixels.iter().enumerate() {
            let x = i % result.area.width as usize + result.area.x as usize;
            let y = i / result.area.width as usize + result.area.y as usize;
            if x > 108 || y.abs_diff(70) > 32 {
                assert_eq!(p, &original.pixels[i]);
            }
        }
        assert_eq!(
            run(&guide, &guide, PatchTransform::IDENTITY, face, Some(&mesh))
                .unwrap()
                .changed,
            0
        );

        for p in &mut mesh.anchors[3..] {
            p.confidence = 1.;
        }
        let mut one_eye = base.clone();
        for (i, p) in one_eye.pixels.iter_mut().enumerate() {
            if i % 240 >= 120 {
                *p = guide.pixels[i];
            }
        }
        let tight = PixelRegion {
            y: 69,
            height: 90,
            ..face
        };
        let result = run(
            &guide,
            &one_eye,
            PatchTransform::IDENTITY,
            tight,
            Some(&mesh),
        )
        .unwrap();
        assert!(matches!(
            result.regions[0].status,
            PortraitStatus::Corrected
        ));
        assert!(matches!(result.regions[1].status, PortraitStatus::Aligned));
        let original = pipeline::region(&one_eye, result.area);
        let above = ((tight.y - result.area.y) * result.area.width) as usize;
        assert!(above > 0);
        assert_eq!(original.pixels[..above], result.pixels.pixels[..above]);
    }

    #[test]
    fn frame_anchors_cover_both_edges_with_complete_patches() {
        for (width, height, span, margin) in [(640, 360, 120., 14.), (32, 32, 64., 7.)] {
            let grid = Grid {
                width,
                height,
                span,
            };
            let anchors = grid.frame_anchors();
            let last = [width as f64 - 1. - margin, height as f64 - 1. - margin];
            for x in [margin, last[0]] {
                for y in [margin, last[1]] {
                    assert!(anchors.iter().any(|p| p.point == [x, y]));
                }
            }
            assert!(
                anchors
                    .iter()
                    .all(|p| (margin..=last[0]).contains(&p.point[0])
                        && (margin..=last[1]).contains(&p.point[1]))
            );
        }
    }

    #[test]
    fn repeated_landmarks_are_one_match_per_grid_location() {
        let grid = Grid {
            width: 100,
            height: 100,
            span: 160.,
        };
        let image: Vec<_> = (0..grid.count()).map(|i| ((i * 37) % 97) as f32).collect();
        let anchors = [50., 50., 50.1].map(|x| Anchor {
            point: [x, 50.],
            target: [x, 50.],
            group: 0,
            confidence: 1.,
        });
        let support = grid.support(Some(&anchors), &image, &image);
        assert_eq!(support.regions[0].matched, 1);
        assert!(matches!(
            support.regions[0].status,
            PortraitStatus::InsufficientEvidence
        ));
        assert!(support.structure.iter().all(|&w| w == 0.));
    }
}
