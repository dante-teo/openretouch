use std::borrow::Cow;

use crate::{Error, ExportUpscale, Project, Result, color::Raster};

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn run(
    project: &Project,
    raster: Cow<'_, Raster>,
    target: (u32, u32),
    mode: ExportUpscale,
    options: &crate::ExportOptions,
    filter: crate::ExportResample,
) -> Result<Raster> {
    use std::{
        fs::File,
        io::{BufReader, BufWriter, Read, Write},
        path::PathBuf,
        process::Command,
        time::Duration,
    };

    use crate::ErrorCode;
    use crate::color::{
        Pixel, linear_to_srgb, rec2020_to_srgb_linear, srgb_linear_to_rec2020, srgb_to_linear,
    };

    fn configured_file(name: &str) -> Result<PathBuf> {
        std::env::var_os(name)
            .map(PathBuf::from)
            .and_then(|path| path.canonicalize().ok())
            .filter(|path| path.is_file())
            .ok_or_else(|| {
                Error::new(
                    ErrorCode::Inference,
                    format!("Set {name} to an existing file to use NMKD Superscale 8×"),
                )
            })
    }

    let global = options.upscale_strength.unwrap_or(1.);
    let blend = global != 1. || options.upscale_regions.iter().any(|r| r.strength != 1.);
    let (mut command, label) = match mode {
        ExportUpscale::Quality => {
            let root = std::env::var_os("OPENRETOUCH_KANDINSKY_DIR")
                .map(PathBuf::from)
                .filter(|p| p.join("model/model_index.json").is_file())
                .ok_or_else(|| Error::new(ErrorCode::Inference,
                    "Set OPENRETOUCH_KANDINSKY_DIR to the Kandinsky installation containing model/model_index.json"))?
                .canonicalize()?;
            let python = root.join(".venv/bin/python");
            if !python.is_file() {
                return Err(Error::new(
                    ErrorCode::Inference,
                    "Install Kandinsky dependencies in OPENRETOUCH_KANDINSKY_DIR/.venv",
                ));
            }
            let mut cmd = Command::new(python);
            cmd.args(["-I", "-c", include_str!("kandinsky.py")])
                .arg(root.join("model"))
                .arg(mode.factor(options.upscale_level).to_string())
                .arg(options.upscale_creativity.unwrap_or(4).to_string());
            (cmd, "Kandinsky ImageSR 2.0 Full 4B")
        }
        ExportUpscale::NmkdSuperscale8x => {
            let worker = if std::env::var_os("OPENRETOUCH_UPSCALE_WORKER").is_some() {
                configured_file("OPENRETOUCH_UPSCALE_WORKER")?
            } else {
                let sibling = std::env::current_exe()?
                    .canonicalize()?
                    .with_file_name("openretouch-upscale");
                if !sibling.is_file() {
                    return Err(Error::new(
                        ErrorCode::Inference,
                        "Install openretouch-upscale beside openretouch or set OPENRETOUCH_UPSCALE_WORKER",
                    ));
                }
                sibling
            };
            let model = configured_file("OPENRETOUCH_UPSCALE_MODEL")?;
            let runtime = configured_file("OPENRETOUCH_UPSCALE_RUNTIME")?;

            let mut cmd = Command::new(worker);
            cmd.arg(runtime).arg(model);
            (cmd, "NMKD")
        }
    };
    let source = (raster.width, raster.height);
    let source_bytes = raster.pixels.len() as u64 * 16;
    let output_bytes = u64::from(target.0) * u64::from(target.1) * 16;
    let owned_bytes = if matches!(raster, Cow::Owned(_)) {
        source_bytes
    } else {
        0
    };
    const WORKER_SCRATCH: u64 = 768 * 1024 * 1024;
    project.check_render_bytes(
        (owned_bytes + u64::from(source.0) * 16)
            .max(source_bytes + WORKER_SCRATCH + if blend { owned_bytes } else { 0 })
            .max(output_bytes + u64::from(target.0) * 16),
    )?;
    let directory = tempfile::tempdir()?;
    let input = directory.path().join("input.rgba");
    let output = directory.path().join("output.rgba");
    {
        let mut input = BufWriter::new(File::create(&input)?);
        let mut row = vec![[0.0; 4]; source.0 as usize];
        for pixels in raster.pixels.chunks_exact(source.0 as usize) {
            project.check_render_cancellation()?;
            for (&[r, g, b, a], out) in pixels.iter().zip(&mut row) {
                *out = if a > 0.0 {
                    let [r, g, b] = rec2020_to_srgb_linear([r / a, g / a, b / a]);
                    [
                        linear_to_srgb(r) * a,
                        linear_to_srgb(g) * a,
                        linear_to_srgb(b) * a,
                        a,
                    ]
                } else {
                    [0.0; 4]
                };
            }
            input.write_all(bytemuck::cast_slice(&row))?;
        }
        input.flush()?;
    }
    let base = blend.then_some(raster);

    use crate::ExportStage;
    let quality = mode == ExportUpscale::Quality;
    let mut stage = if quality {
        ExportStage::LoadingModel
    } else {
        ExportStage::Inference
    };
    let mut tiles = None;
    let mut last_poll = None;
    let mut observe = || {
        if quality
            && let Ok(file) = crate::assets::open_regular(
                directory.path(),
                std::path::Path::new("output.progress"),
            )
            && let Ok((done, total)) =
                serde_json::from_reader::<_, (Option<u32>, Option<u32>)>(file.take(128))
        {
            stage = ExportStage::Inference;
            if let Some((n, t)) = done.zip(total)
                && t > 0
                && n <= t
                && tiles.is_none_or(|(prev, count)| count == t && n >= prev)
            {
                tiles = Some((n, t));
            }
        }
        project.report_progress(stage, tiles);
    };
    observe();
    let result = crate::native_process::capture(
        command
            .arg(input)
            .arg(&output)
            .args([source.0, source.1, target.0, target.1].map(|edge| edge.to_string())),
        &format!("{label} upscale worker"),
        Duration::from_secs(60 * 60),
        64 * 1024,
        |_| {
            project.check_render_cancellation()?;
            let now = std::time::Instant::now();
            if last_poll.is_none_or(|last| now.duration_since(last) >= Duration::from_millis(200)) {
                observe();
                last_poll = Some(now);
            }
            Ok(())
        },
    )?;
    observe();
    if !result.status.success() {
        let diagnostic = String::from_utf8_lossy(&result.stderr);
        return Err(Error::new(
            ErrorCode::Inference,
            format!(
                "{label} upscale worker failed ({}): {}",
                result.status,
                diagnostic.trim()
            ),
        ));
    }
    project.check_render_cancellation()?;
    project.report_progress(ExportStage::Compositing, None);
    let output = File::open(output)?;
    if output.metadata()?.len() != output_bytes {
        return Err(Error::new(
            ErrorCode::Inference,
            "Upscale worker returned unexpected raster dimensions",
        ));
    }
    let mut output = BufReader::new(output);
    let mut pixels: Vec<Pixel> = if let Some(base) = base {
        crate::delivery::resample(
            project,
            base,
            crate::Rect::image(source.0, source.1),
            target,
            filter,
        )?
        .pixels
    } else {
        vec![[0.0; 4]; (output_bytes / 16) as usize]
    };
    let mut row = vec![[0.0f32; 4]; target.0 as usize];
    for (y, dest) in pixels.chunks_exact_mut(target.0 as usize).enumerate() {
        project.check_render_cancellation()?;
        output.read_exact(bytemuck::cast_slice_mut(&mut row))?;
        for pixel in &mut row {
            let [r, g, b, a] = *pixel;
            if pixel.iter().any(|value| !value.is_finite()) || !(0.0..=1.0).contains(&a) {
                return Err(Error::new(
                    ErrorCode::Inference,
                    "invalid upscale output samples",
                ));
            }
            *pixel = if a > 0.0 {
                let [r, g, b] = srgb_linear_to_rec2020(
                    [r, g, b].map(|value| srgb_to_linear((value / a).clamp(0.0, 1.0))),
                );
                [r * a, g * a, b * a, a]
            } else {
                [0.0; 4]
            };
        }
        if blend {
            for (x, (out, ai)) in dest.iter_mut().zip(&row).enumerate() {
                let s = strength_at(global, &options.upscale_regions, target, x, y);
                for (v, a) in out.iter_mut().zip(ai) {
                    *v = *v * (1. - s) + a * s;
                }
            }
        } else {
            dest.copy_from_slice(&row);
        }
    }
    Ok(Raster {
        width: target.0,
        height: target.1,
        pixels,
    })
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn run(
    _: &Project,
    _: Cow<'_, Raster>,
    _: (u32, u32),
    _: ExportUpscale,
    _: &crate::ExportOptions,
    _: crate::ExportResample,
) -> Result<Raster> {
    Err(Error::unsupported(
        "AI upscaling is supported on macOS and Linux",
    ))
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn strength_at(
    mut value: f32,
    regions: &[crate::UpscaleRegion],
    target: (u32, u32),
    x: usize,
    y: usize,
) -> f32 {
    let (w, h) = (target.0 as f64, target.1 as f64);
    let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
    for r in regions {
        let (left, top, right, bottom) =
            (r.x * w, r.y * h, (r.x + r.width) * w, (r.y + r.height) * h);
        if px < left || px >= right || py < top || py >= bottom {
            continue;
        }
        let fade = r.feather * (r.width * w).min(r.height * h);
        let distance = if r.ellipse {
            let dx = 2. * (px - left) / (right - left) - 1.;
            let dy = 2. * (py - top) / (bottom - top) - 1.;
            let radius = (dx * dx + dy * dy).sqrt();
            if radius > 1. {
                continue;
            }
            (1. - radius) * 0.5 * (right - left).min(bottom - top)
        } else {
            (px - left).min(right - px).min(py - top).min(bottom - py)
        };
        if distance >= fade {
            value = r.strength;
        } else {
            value += (r.strength - value) * (distance / fade) as f32;
        }
    }
    value
}

#[test]
fn regional_feather_fades_in_from_global_strength() {
    let region = crate::UpscaleRegion {
        x: 0.,
        y: 0.,
        width: 0.5,
        height: 1.,
        strength: 1.,
        feather: 0.25,
        ellipse: false,
    };
    assert!(region.valid());
    let oval = crate::UpscaleRegion {
        ellipse: true,
        ..region
    };
    assert_eq!(strength_at(0., &[oval], (16, 8), 0, 0), 0.);
    assert_eq!(strength_at(0., &[oval], (16, 8), 4, 4), 1.);
    assert_eq!(strength_at(0., &[region], (16, 8), 0, 4), 0.25);
    assert_eq!(strength_at(0., &[region], (16, 8), 3, 4), 1.);
    assert_eq!(strength_at(0., &[region], (16, 8), 8, 4), 0.);
    assert!(
        !crate::UpscaleRegion {
            strength: 1.1,
            ..region
        }
        .valid()
    );
    assert!(!crate::UpscaleRegion { x: 0.6, ..region }.valid());
}
