use crate::{Error, Result};
use std::path::PathBuf;

#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct FastDiagnostics {
    pub worker: PathBuf,
    pub model: PathBuf,
    pub runtime: PathBuf,
    pub provider: Option<String>,
    pub tile_progress: bool,
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn check_fast() -> Result<FastDiagnostics> {
    Err(Error::unsupported("Fast requires macOS or Linux"))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn setup() -> Result<FastDiagnostics> {
    use crate::ErrorCode;
    let mut missing = Vec::new();
    let mut configured_file = |name: &str, fallback: Option<PathBuf>| {
        let path = std::env::var_os(name).map(PathBuf::from).or(fallback);
        if let Some(file) = path
            .as_ref()
            .and_then(|p| p.canonicalize().ok())
            .filter(|p| p.is_file())
        {
            return Some(file);
        }
        let value = path
            .as_deref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "unset".into());
        missing.push(format!("{name} ({value})"));
        None
    };
    let sibling = std::env::current_exe()
        .and_then(|p| p.canonicalize())
        .ok()
        .map(|p| p.with_file_name("openretouch-upscale"));
    let (Some(worker), Some(model), Some(runtime)) = (
        configured_file("OPENRETOUCH_UPSCALE_WORKER", sibling),
        configured_file("OPENRETOUCH_UPSCALE_MODEL", None),
        configured_file("OPENRETOUCH_UPSCALE_RUNTIME", None),
    ) else {
        return Err(Error::new(
            ErrorCode::Inference,
            format!(
                "Fast requires existing local files. Check {}",
                missing.join(", ")
            ),
        ));
    };

    Ok(FastDiagnostics {
        worker,
        model,
        runtime,
        provider: None,
        tile_progress: false,
    })
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl FastDiagnostics {
    pub(super) fn command(&self) -> std::process::Command {
        let mut command = std::process::Command::new(&self.worker);
        command.arg(&self.runtime).arg(&self.model);
        command
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn check_fast() -> Result<FastDiagnostics> {
    use crate::ErrorCode;
    use std::{io::Read, path::Path, time::Duration};

    const SOURCE: usize = 16;
    const TARGET: usize = 32;
    let mut check = setup()?;
    let dir = tempfile::tempdir()?;
    let input = dir.path().join("input.rgba");
    let output = Path::new("output.rgba");
    let progress = output.with_extension("progress");
    std::fs::write(
        &input,
        bytemuck::cast_slice(&[[0.25f32, 0.5, 0.75, 1.0]; SOURCE * SOURCE]),
    )?;
    let result = crate::native_process::capture(
        check
            .command()
            .env("OPENRETOUCH_FAST_PROBE", "1")
            .env("OPENRETOUCH_UPSCALE_PROGRESS", dir.path().join(&progress))
            .arg(input)
            .arg(dir.path().join(output))
            .args([SOURCE, SOURCE, TARGET, TARGET].map(|edge| edge.to_string())),
        "Fast preflight worker",
        Duration::from_secs(300),
        64 * 1024,
        |_| Ok(()),
    )
    .map_err(|mut error| {
        error.message = format!("Fast worker {}: {}", check.worker.display(), error.message);
        error
    })?;
    let trace = String::from_utf8_lossy(&result.stdout);
    if !result.status.success() {
        let stage = trace
            .lines()
            .rev()
            .find_map(|line| line.strip_prefix("fast: "))
            .unwrap_or("worker");
        let diagnostic = String::from_utf8_lossy(&result.stderr);
        let hint = if diagnostic.contains("Failed to create a working directory") {
            " Check the Core ML temporary directory and sandbox write permissions."
        } else {
            ""
        };
        return Err(Error::new(
            ErrorCode::Inference,
            format!(
                "Fast {stage} failed ({}): {}{hint}",
                result.status,
                diagnostic.trim()
            ),
        ));
    }
    let invalid = || {
        Error::new(
            ErrorCode::Inference,
            "Fast worker returned missing or invalid probe pixels",
        )
    };
    let mut pixels = [[0f32; 4]; TARGET * TARGET];
    let mut file = crate::assets::open_regular(dir.path(), output).map_err(|_| invalid())?;
    if file.metadata()?.len() != std::mem::size_of_val(&pixels) as u64 {
        return Err(invalid());
    }
    file.read_exact(bytemuck::cast_slice_mut(&mut pixels))?;
    if pixels
        .iter()
        .any(|p| p.iter().any(|v| !v.is_finite()) || (p[3] - 1.).abs() > 0.001)
    {
        return Err(invalid());
    }
    check.provider = trace
        .lines()
        .find_map(|line| line.strip_prefix("provider: ").map(String::from));
    check.tile_progress = crate::assets::open_regular(dir.path(), &progress)
        .ok()
        .and_then(|file| serde_json::from_reader::<_, (u32, u32)>(file.take(128)).ok())
        == Some((1, 1));
    Ok(check)
}
