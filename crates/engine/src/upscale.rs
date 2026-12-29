#[cfg(any(target_os = "macos", target_os = "linux"))]
mod cache;
mod comparison;
pub use comparison::{UpscaleComparison, UpscaleVariant};

use std::borrow::Cow;

use crate::{Error, ExportUpscale, Project, Result, color::Raster};

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn run(
    project: &Project,
    raster: Cow<'_, Raster>,
    plan: &crate::delivery::ResizePlan,
    worker: Inference,
    mix: Blend<'_>,
) -> Result<(Raster, bool)> {
    let target = plan.target;
    let mode = worker.mode;
    use std::{io::BufReader, path::PathBuf, process::Command};

    use crate::ErrorCode;
    use crate::color::{Pixel, srgb_linear_to_rec2020, srgb_to_linear};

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

    let blend = mix.needs_base();
    let (command, label, entry) = match mode {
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
                .arg(worker.factor.to_string())
                .arg(worker.creativity.to_string());
            let entry = cache::Entry::new(project, root, &raster, target, worker);
            (cmd, "Kandinsky ImageSR 2.0 Full 4B", entry)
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
            (cmd, "NMKD", None)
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
    project.check_render_bytes(owned_bytes.max(output_bytes + u64::from(target.0) * 16))?;
    let cached = entry
        .as_ref()
        .map(|entry| entry.read(project))
        .transpose()?
        .flatten();
    let hit = cached.is_some();
    let packed = cached.as_ref().is_some_and(|(_, packed)| *packed);
    let (output, base) = if let Some((file, _)) = cached {
        (file, blend.then_some(raster))
    } else {
        const WORKER_SCRATCH: u64 = 768 * 1024 * 1024;
        project.check_render_bytes(
            (owned_bytes + u64::from(source.0) * 16)
                .max(source_bytes + WORKER_SCRATCH + if blend { owned_bytes } else { 0 }),
        )?;
        run_worker(
            project,
            raster,
            target,
            command,
            label,
            mode == ExportUpscale::Quality,
            blend,
        )?
    };
    let mut pack = entry.is_some() && !hit;
    project.report_progress(crate::ExportStage::Compositing, None);
    let mut output = BufReader::new(output);
    let mut pixels: Vec<Pixel> = if let Some(base) = base {
        plan.ordinary(project, base)?.into_owned().pixels
    } else {
        vec![[0.0; 4]; (output_bytes / 16) as usize]
    };
    let mut row = vec![[0.0f32; 4]; target.0 as usize];
    for (y, dest) in pixels.chunks_exact_mut(target.0 as usize).enumerate() {
        project.check_render_cancellation()?;
        cache::read_row(&mut output, &mut row, packed)?;
        if pack {
            pack = row.iter().copied().all(cache::packs_exactly);
        }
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
                *out = mix.pixel(*out, *ai, target, x, y);
            }
        } else {
            dest.copy_from_slice(&row);
        }
    }
    project.check_render_cancellation()?;
    if let Some(entry) = entry.filter(|_| !hit) {
        entry.save(project, pack, output.into_inner());
        project.check_render_cancellation()?;
    }
    Ok((
        Raster {
            width: target.0,
            height: target.1,
            pixels,
        },
        hit,
    ))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn run_worker<'a>(
    project: &Project,
    raster: Cow<'a, Raster>,
    target: (u32, u32),
    mut command: std::process::Command,
    label: &str,
    quality: bool,
    blend: bool,
) -> Result<(std::fs::File, Option<Cow<'a, Raster>>)> {
    use crate::{
        ErrorCode,
        color::{linear_to_srgb, rec2020_to_srgb_linear},
    };
    use std::{
        fs::File,
        io::{BufWriter, Read, Write},
        time::Duration,
    };
    let source = (raster.width, raster.height);
    let output_bytes = u64::from(target.0) * u64::from(target.1) * 16;
    let directory = tempfile::tempdir()?;
    let input = directory.path().join("input.rgba");
    let output_name = std::path::Path::new("output.rgba");
    let progress_name = output_name.with_extension("progress");
    let output = directory.path().join(output_name);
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

    if !quality {
        command.env(
            "OPENRETOUCH_UPSCALE_PROGRESS",
            directory.path().join(&progress_name),
        );
    }
    let mut stage = ExportStage::LoadingModel;
    let mut tiles = None;
    let mut last_poll = None;
    let mut observe = || {
        if let Ok(file) = crate::assets::open_regular(directory.path(), &progress_name)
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
        } else if !quality && stage == ExportStage::LoadingModel && output.is_file() {
            stage = ExportStage::Inference;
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

    let output = File::open(output)?;
    if output.metadata()?.len() != output_bytes {
        return Err(Error::new(
            ErrorCode::Inference,
            "Upscale worker returned unexpected raster dimensions",
        ));
    }
    Ok((output, base))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn run(
    _: &Project,
    _: Cow<'_, Raster>,
    _: &crate::delivery::ResizePlan,
    _: Inference,
    _: Blend<'_>,
) -> Result<(Raster, bool)> {
    Err(Error::unsupported(
        "AI upscaling is supported on macOS and Linux",
    ))
}

#[derive(Clone, Copy)]
pub(crate) struct Inference {
    pub mode: ExportUpscale,
    pub factor: u8,
    pub creativity: u8,
}

pub(crate) struct Blend<'a> {
    pub global: f32,
    pub regions: &'a [crate::UpscaleRegion],
}

impl Blend<'_> {
    pub(crate) fn enabled(&self) -> bool {
        self.global > 0. || self.regions.iter().any(|r| r.strength > 0.)
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn needs_base(&self) -> bool {
        self.global != 1. || self.regions.iter().any(|r| r.strength != 1.)
    }

    fn pixel(
        &self,
        base: crate::color::Pixel,
        ai: crate::color::Pixel,
        target: (u32, u32),
        x: usize,
        y: usize,
    ) -> crate::color::Pixel {
        let strength = strength_at(self.global, self.regions, target, x, y);
        std::array::from_fn(|i| base[i] * (1. - strength) + ai[i] * strength)
    }
}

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
