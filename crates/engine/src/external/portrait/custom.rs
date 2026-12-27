use super::{
    ExternalAsset, ExternalPreparation, PortraitRegion, PortraitStatus, invalid,
    mesh::{self, Anchor, Mesh, REGIONS},
    refine::{self, Refinement},
    store,
};
use crate::{
    Error, PixelRegion, Project, Result,
    color::{self, Raster},
    pipeline, project, resource,
};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
    process::Command,
    time::Duration,
};

const LANDMARKS: usize = 478;
const ROW_WIDTH: usize = 11;
type Measurements = [[f64; ROW_WIDTH]; LANDMARKS];

unsafe extern "C" {
    fn portrait_refine(
        w: i32,
        h: i32,
        rows: *const f64,
        guide: *const u8,
        rgb: *mut u8,
        metrics: *mut f64,
    ) -> i32;
}

fn restore(w: u32, h: u32, rows: &Measurements, guide: &[u8], rgb: &mut [u8]) -> Result<[f64; 5]> {
    let count = u64::from(w) * u64::from(h);
    if w < 4
        || h < 4
        || count > i32::MAX as u64 / 3
        || count * 3 != guide.len() as u64
        || guide.len() != rgb.len()
        || rows.iter().any(|p| {
            p.iter().any(|x| !x.is_finite())
                || p[..8].iter().any(|x| x.abs() > 4.)
                || p[8..10].iter().any(|x| x.abs() > w.max(h) as f64)
                || !(0.0..=1.).contains(&p[10])
        })
    {
        return Err(invalid("invalid portrait measurement or RGB dimensions"));
    }
    let mut metrics = [0.; 5];
    let status = unsafe {
        portrait_refine(
            w as i32,
            h as i32,
            rows.as_flattened().as_ptr(),
            guide.as_ptr(),
            rgb.as_mut_ptr(),
            metrics.as_mut_ptr(),
        )
    };
    match status {
        0 => Ok(metrics),
        1 => Err(invalid("check framing and face choice")),
        2 => Err(invalid("unstable face")),
        4 => Err(invalid("portrait displacement exceeds area limits")),
        _ => Err(invalid("native portrait refinement failed")),
    }
}

fn require_opaque(guide: &Raster, candidate: &Raster) -> Result<()> {
    for (name, raster) in [("guide", guide), ("candidate", candidate)] {
        if raster.pixels.iter().any(|pixel| pixel[3] != 1.) {
            return Err(invalid(format!(
                "face_mesh requires a fully opaque {name} PNG"
            )));
        }
    }
    Ok(())
}

fn copy_verified(mut input: impl Read, path: &Path, expected: &str) -> Result<()> {
    let mut copy = File::create_new(path)?;
    io::copy(&mut input, &mut copy)?;
    if project::hash_file(&mut copy)? != expected {
        return Err(Error::source_modified(
            "portrait input differs from its recorded hash",
        ));
    }
    Ok(())
}

fn measure(
    project: &Project,
    prep: &ExternalPreparation,
    original: &ExternalAsset,
    reference: &Raster,
    image: &Raster,
) -> Result<MeasuredPortrait> {
    let (w, h) = (image.width, image.height);
    let (sw, sh) = prep.manifest.stage_size;
    if prep.manifest.stage != 0
        || (reference.width, reference.height) != (sw, sh)
        || (sw as f64 * h as f64 / (sh as f64 * w as f64) - 1.).abs() > 0.02
    {
        return Err(invalid(
            "face_mesh needs full stage 0 PNGs with matching framing and orientation",
        ));
    }
    let retained = 16 * (sw as u64 * sh as u64 + w as u64 * h as u64);
    resource::check_bytes(retained + 96 * w as u64 * h as u64)?;
    require_opaque(reference, image)?;
    let dir = tempfile::tempdir()?;
    let path = |name: &str| dir.path().join(name);
    let photo = project.photo(&prep.manifest.photo_id.to_string())?;
    copy_verified(
        project.open_verified_source(&photo)?,
        &path("source.input"),
        &prep.manifest.source_blake3,
    )?;
    copy_verified(
        store::open_asset(project, prep.id, original)?,
        &path("candidate.input"),
        &original.blake3,
    )?;
    let mut cmd = Command::new(
        std::env::var_os("OPENRETOUCH_REFINE_PYTHON").unwrap_or_else(|| "python3".into()),
    );
    cmd.current_dir(dir.path())
        .env("MPLCONFIGDIR", path("mpl"))
        .env("MPL_IGNORE_SYSTEM_FONTS", "1")
        .args(["-I", "-c", include_str!("refine/landmarks.py")])
        .args([sw, sh, w, h].map(|n| n.to_string()));
    let out = crate::native_process::capture(
        &mut cmd,
        "portrait landmarks",
        Duration::from_secs(180),
        65536,
        |group| resource::check_bytes(retained + resource::resident_process_group(group)),
    )?;
    if !out.status.success() {
        return Err(invalid(format!(
            "portrait measurement failed: {}",
            String::from_utf8_lossy(&out.stderr)
                .lines()
                .last()
                .unwrap_or("check FaceMesh, OpenCV and ImageMagick")
        )));
    }
    let detections = match String::from_utf8_lossy(&out.stdout).trim() {
        "2 2" => [2, 2],
        "2 3" => [2, 3],
        "3 2" => [3, 2],
        "3 3" => [3, 3],
        _ => return Err(invalid("invalid face scale counts")),
    };
    let read = |name: &str, buf: &mut [u8]| -> Result<()> {
        let mut input = File::open(path(name))?;
        if input.metadata()?.len() != buf.len() as u64 {
            return Err(invalid("portrait measurement size mismatch"));
        }
        input.read_exact(buf)?;
        Ok(())
    };
    let mut rows = [[0.; ROW_WIDTH]; LANDMARKS];
    read(
        "measurements",
        bytemuck::cast_slice_mut(rows.as_flattened_mut()),
    )?;
    let mut guide = vec![0; w as usize * h as usize * 3];
    let mut rgb = guide.clone();
    read("source.rgb", &mut guide)?;
    read("gen.rgb", &mut rgb)?;
    Ok(MeasuredPortrait {
        rows,
        detections,
        guide,
        rgb,
    })
}

struct MeasuredPortrait {
    rows: Measurements,
    detections: [usize; 2],
    guide: Vec<u8>,
    rgb: Vec<u8>,
}

fn corrected_pixels(image: &Raster, rgb: &[[u8; 3]]) -> (Raster, PixelRegion, u64) {
    let (w, h) = (image.width, image.height);
    let mut pixels = image.clone();
    let mut changed = 0;
    let mut area = None::<PixelRegion>;
    for (i, (pixel, &c)) in pixels.pixels.iter_mut().zip(rgb).enumerate() {
        if refine::rgb(*pixel).map(|v| v.round() as u8) == c {
            continue;
        }
        let linear =
            color::srgb_linear_to_rec2020(c.map(|v| color::srgb_to_linear(v as f32 / 255.)));
        pixel[..3].copy_from_slice(&linear);
        changed += 1;
        let p = PixelRegion {
            x: i as u32 % w,
            y: i as u32 / w,
            width: 1,
            height: 1,
        };
        area = Some(area.map_or(p, |a| a.union(p)));
    }
    let area = area.unwrap_or(PixelRegion {
        x: 0,
        y: 0,
        width: w,
        height: h,
    });
    (pixels, area, changed)
}

fn review_regions(
    rows: &Measurements,
    span: f64,
    image: &Raster,
    pixels: &Raster,
) -> (Vec<Anchor>, Vec<PortraitRegion>) {
    let (w, h) = (image.width, image.height);
    let mut anchors = vec![];
    let mut regions = vec![];
    for (group, spec) in REGIONS.iter().enumerate() {
        let mut matched = 0;
        let mut corrected = false;
        for &id in spec.indices {
            let p = rows[id];
            let point = [p[0] * w as f64, p[1] * h as f64];
            anchors.push(Anchor {
                point,
                target: [p[4] * w as f64, p[5] * h as f64],
                confidence: 1.,
                group,
            });
            if p[10] > 0. {
                matched += 1;
                let a = mesh::bounds(std::iter::once(point), span * spec.radius as f64, w, h);
                corrected |= (a.y..a.y + a.height).any(|y| {
                    (a.x..a.x + a.width).any(|x| {
                        let i = (y * w + x) as usize;
                        pixels.pixels[i] != image.pixels[i]
                    })
                });
            }
        }
        let status = if corrected {
            PortraitStatus::Corrected
        } else if matched > 0 {
            PortraitStatus::Aligned
        } else {
            PortraitStatus::InsufficientEvidence
        };
        regions.push(PortraitRegion {
            region: spec.name.into(),
            attempted: spec.indices.len(),
            matched,
            status,
            strokes: vec![],
        });
    }
    (anchors, regions)
}

pub(super) fn run(
    project: &Project,
    prep: &ExternalPreparation,
    original: &ExternalAsset,
    reference: &Raster,
    image: &Raster,
) -> Result<(Mesh, Refinement)> {
    let MeasuredPortrait {
        rows,
        detections,
        guide,
        mut rgb,
    } = measure(project, prep, original, reference, image)?;
    let [span, maximum, before, warped, after] =
        restore(image.width, image.height, &rows, &guide, &mut rgb)?;
    let (pixels, area, changed) = corrected_pixels(image, rgb.as_chunks::<3>().0);
    let (anchors, regions) = review_regions(&rows, span, image, &pixels);
    Ok((
        Mesh {
            anchors,
            span,
            detections,
        },
        Refinement {
            area,
            pixels: pipeline::region(&pixels, area),
            regions,
            error: [before as f32, warped as f32, after as f32],
            fine_max: maximum as f32,
            changed,
        },
    ))
}

#[test]
fn refine_rejects_transparency_in_either_input() {
    let frame = |alpha| Raster {
        width: 2,
        height: 1,
        pixels: vec![[0., 0., 0., 1.], [0., 0., 0., alpha]],
    };
    let opaque = frame(1.);
    require_opaque(&opaque, &opaque).unwrap();
    for (guide, candidate) in [(frame(0.), frame(1.)), (frame(1.), frame(0.5))] {
        let error = require_opaque(&guide, &candidate).unwrap_err();
        assert_eq!(error.code, crate::ErrorCode::InvalidArgument);
    }
}

#[test]
fn measurement_copy_rejects_same_length_substitution() {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let hash = blake3::hash(b"original").to_hex();
    let changed = (&b"orig"[..]).chain(&b"edit"[..]);
    let error = copy_verified(changed, &dir.path().join("candidate.input"), &hash).unwrap_err();
    assert_eq!(error.code, crate::ErrorCode::SourceModified);
}

#[test]
fn two_pass_refine_matches_reference_rgb() {
    use sha2::{Digest, Sha256};
    let rows = std::array::from_fn(|i| {
        let x = match i {
            33 => 24,
            263 => 72,
            _ => 30 + i % 37,
        } as f64
            / 96.;
        let y = (34 + i % 31) as f64 / 96.;
        [x, y, 0.002, 0.003, x, y, 0.002, 0.003, 0.35, -0.28, 0.8]
    });
    let frame = |factor: usize| {
        (0..96 * 96 * 3)
            .map(|i| (i * factor + i / 288 * 13) as u8)
            .collect::<Vec<_>>()
    };
    let mut rgb = frame(19);
    restore(96, 96, &rows, &frame(31), &mut rgb).unwrap();
    assert_eq!(
        format!("{:x}", Sha256::digest(rgb)),
        "34efe5aa53c62d231ad00d5c316855611a916b6394ec02d5ddbf2009e4161e5c"
    );
}
