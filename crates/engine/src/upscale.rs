use std::borrow::Cow;

use crate::{Error, ErrorCode, ExportUpscale, Project, Result, color::Raster};

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn run(
    project: &Project,
    raster: Cow<'_, Raster>,
    target: (u32, u32),
    mode: ExportUpscale,
) -> Result<Raster> {
    use std::{
        fs::File,
        io::{BufReader, BufWriter, Read, Write},
        path::PathBuf,
        process::Command,
        time::Duration,
    };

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

    let (mut command, label) = match mode {
        ExportUpscale::Quality => {
            let root = std::env::var_os("OPENRETOUCH_SEEDVR2_DIR")
                .map(PathBuf::from)
                .filter(|p| p.join("inference_cli.py").is_file())
                .ok_or_else(|| Error::new(ErrorCode::Inference,
                    "Set OPENRETOUCH_SEEDVR2_DIR to the SeedVR2 checkout containing inference_cli.py"))?
                .canonicalize()?;
            let python = root.join(".venv/bin/python");
            if !python.is_file() {
                return Err(Error::new(
                    ErrorCode::Inference,
                    "Install SeedVR2 dependencies in OPENRETOUCH_SEEDVR2_DIR/.venv",
                ));
            }
            let mut cmd = Command::new(python);
            cmd.args(["-I", "-c", include_str!("seedvr2.py")]).arg(root);
            (cmd, "SeedVR2 3B")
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
    // The NMKD worker keeps one input raster, one output band and a bounded set of tile tensors.
    const WORKER_SCRATCH: u64 = 768 * 1024 * 1024;
    project.check_render_bytes(
        (owned_bytes + u64::from(source.0) * 16)
            .max(source_bytes + WORKER_SCRATCH)
            .max(output_bytes),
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
    drop(raster);

    let result = crate::native_process::capture(
        command
            .arg(input)
            .arg(&output)
            .args([source.0, source.1, target.0, target.1].map(|edge| edge.to_string())),
        &format!("{label} upscale worker"),
        Duration::from_secs(60 * 60),
        64 * 1024,
        |_| project.check_render_cancellation(),
    )?;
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
    let output = File::open(output)?;
    if output.metadata()?.len() != output_bytes {
        return Err(Error::new(
            ErrorCode::Inference,
            "Upscale worker returned unexpected raster dimensions",
        ));
    }
    let mut output = BufReader::new(output);
    let mut pixels: Vec<Pixel> = vec![[0.0; 4]; (output_bytes / 16) as usize];
    for row in pixels.chunks_exact_mut(target.0 as usize) {
        project.check_render_cancellation()?;
        output.read_exact(bytemuck::cast_slice_mut(row))?;
        for pixel in row {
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
) -> Result<Raster> {
    Err(Error::new(
        ErrorCode::Unsupported,
        "AI upscaling is supported on macOS and Linux",
    ))
}
