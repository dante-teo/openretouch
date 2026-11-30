use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Error, ErrorCode, Result, SourceInfo, color,
    project::{hash_file, hash_path, sync_dir},
};

const VERSION: &str = "5.13";
const PROFILE: &str = "openretouch-raw-v1";

pub(crate) fn supported_extension(extension: &str) -> bool {
    matches!(
        extension,
        "cr2" | "cr3" | "nef" | "arw" | "raf" | "dng" | "rw2" | "orf" | "sr2"
    )
}

pub(crate) fn raw_extension(extension: &str) -> bool {
    supported_extension(extension)
        || matches!(
            extension,
            "3fr"
                | "crw"
                | "dcr"
                | "erf"
                | "iiq"
                | "kdc"
                | "mef"
                | "mos"
                | "mrw"
                | "nrw"
                | "pef"
                | "raw"
                | "rwl"
                | "srf"
                | "srw"
                | "x3f"
        )
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum RawWhiteBalance {
    #[default]
    AsShot,
    Custom {
        #[schemars(range(min = 1500, max = 25000))]
        kelvin: u32,
        /// RawTherapee green multiplier.
        #[schemars(range(min = 0.02, max = 5.0))]
        green: f64,
    },
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Demosaic {
    #[default]
    Quality,
    Fast,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraProfile {
    #[default]
    CameraMatrix,
    Bundled,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RawVignetting {
    /// RawTherapee amount. Positive values brighten the edges.
    #[schemars(range(min = -100, max = 100))]
    pub amount: i8,
    /// Radius control in native RawTherapee slider units.
    #[serde(default = "vignette_radius")]
    #[schemars(range(min = 0, max = 100))]
    pub radius: u8,
    #[serde(default = "vignette_strength")]
    #[schemars(range(min = 1, max = 100))]
    pub strength: u8,
}

const fn vignette_radius() -> u8 {
    50
}
const fn vignette_strength() -> u8 {
    1
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct RawSettings {
    pub white_balance: RawWhiteBalance,
    #[schemars(range(min = -5.0, max = 5.0))]
    pub exposure_ev: f64,
    pub highlight_recovery: bool,
    pub demosaic: Demosaic,
    pub camera_profile: CameraProfile,
    /// RawTherapee black offsets in sensor sample units.
    #[schemars(range(min = -1000.0, max = 1000.0))]
    pub black_level: f64,
    /// Correct lateral chromatic aberration at the RAW sensor stage.
    pub chromatic_aberration: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lens_vignetting: Option<RawVignetting>,
    #[schemars(range(min = 0, max = 5))]
    pub false_color_passes: u8,
    pub hot_pixel_filter: bool,
}

/// Recorded separately from downstream operations because this stage always reads the original sensor file.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct RawDevelopment {
    pub version: u32,
    pub settings: RawSettings,
    pub backend: String,
    pub backend_version: String,
    pub backend_blake3: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_format: Option<String>,
    pub profile_name: String,
    pub processing_profile: String,
    pub dependency_blake3: String,
    pub tiff_blake3: String,
    pub output_icc_blake3: String,
    pub output_icc_description: String,
    pub source_interpretation: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Deserialize, Serialize)]
struct Developed {
    record: RawDevelopment,
    info: SourceInfo,
}

impl RawSettings {
    fn profile(&self) -> Result<String> {
        if !(-5.0..=5.0).contains(&self.exposure_ev)
            || !(-1000.0..=1000.0).contains(&self.black_level)
            || self.false_color_passes > 5
            || self.lens_vignetting.is_some_and(|v| {
                !(-100..=100).contains(&v.amount)
                    || v.radius > 100
                    || !(1..=100).contains(&v.strength)
            })
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "RAW settings are outside their documented ranges",
            ));
        }
        let white_balance = match self.white_balance {
            RawWhiteBalance::AsShot => "Setting=Camera\n".into(),
            RawWhiteBalance::Custom { kelvin, green }
                if (1500..=25000).contains(&kelvin) && (0.02..=5.0).contains(&green) =>
            {
                format!("Setting=Custom\nTemperature={kelvin}\nGreen={green}\n")
            }
            RawWhiteBalance::Custom { .. } => {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "custom RAW white balance needs 1500–25000 K and a green multiplier of 0.02–5",
                ));
            }
        };
        let (bayer, xtrans) = match self.demosaic {
            Demosaic::Quality => ("amaze", "3-pass (best)"),
            Demosaic::Fast => ("fast", "fast"),
        };
        let input = match self.camera_profile {
            CameraProfile::CameraMatrix => "(camera)",
            CameraProfile::Bundled => "(cameraICC)",
        };
        let Self {
            exposure_ev,
            highlight_recovery,
            black_level,
            chromatic_aberration,
            false_color_passes,
            hot_pixel_filter,
            ..
        } = self;
        let mut profile = format!(
            "[Version]\nVersion=353\n\n\
             [Exposure]\nAuto=false\nCompensation={exposure_ev}\nCurve=0;\nCurve2=0;\n\n\
             [HLRecovery]\nEnabled={highlight_recovery}\nMethod=Coloropp\n\n\
             [White Balance]\nEnabled=true\nStandardObserver=TWO_DEGREES\n{white_balance}\n\
             [RAW]\nCA={chromatic_aberration}\nHotPixelFilter={hot_pixel_filter}\nDeadPixelFilter={hot_pixel_filter}\n\n\
             [RAW Bayer]\nMethod={bayer}\nBorder=4\nCcSteps={false_color_passes}\n\
             PreBlack0={black_level}\nPreBlack1={black_level}\nPreBlack2={black_level}\nPreBlack3={black_level}\n\n\
             [RAW X-Trans]\nMethod={xtrans}\nBorder=7\nCcSteps={false_color_passes}\n\
             PreBlackRed={black_level}\nPreBlackGreen={black_level}\nPreBlackBlue={black_level}\n\n\
             [Color Management]\nInputProfile={input}\nWorkingProfile=Rec2020\nToneCurve=false\n\
             ApplyLookTable=false\nOutputProfile=RTv4_sRGB\nOutputProfileIntent=Relative\nOutputBPC=false\n"
        );
        if let Some(v) = self.lens_vignetting {
            profile.push_str(&format!(
                "\n[Vignetting Correction]\nAmount={}\nRadius={}\nStrength={}\nCenterX=0\nCenterY=0\n",
                v.amount, v.radius, v.strength));
        }
        Ok(profile)
    }
}

fn key(asset_hash: &str, backend: &str, profile: &str, format: Option<&str>) -> String {
    let mut hash = blake3::Hasher::new();
    for part in [PROFILE, VERSION, asset_hash, backend, profile]
        .into_iter()
        .chain(format)
    {
        hash.update(&(part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    hash.finalize().to_hex().to_string()
}

impl RawDevelopment {
    pub(crate) fn validate(&self, asset_hash: &str, width: u32, height: u32) -> Result<()> {
        if self.version != 1 || self.backend != "RawTherapee" || self.backend_version != VERSION {
            return Err(Error::new(
                ErrorCode::Unsupported,
                "unsupported RAW development version",
            ));
        }
        if (self.width, self.height) != (width, height)
            || self.profile_name != PROFILE
            || blake3::Hash::from_hex(&self.tiff_blake3).is_err()
            || self.settings.profile()? != self.processing_profile
            || self.dependency_blake3
                != key(
                    asset_hash,
                    &self.backend_blake3,
                    &self.processing_profile,
                    self.source_format.as_deref(),
                )
        {
            return Err(Error::new(
                ErrorCode::InvalidGraph,
                "RAW development must match the original asset and its oriented pixel grid",
            ));
        }
        Ok(())
    }
}

fn command(backend: &Path, directory: &Path) -> Command {
    let mut cmd = Command::new(backend);
    cmd.env("RT_SETTINGS", directory.join("settings"))
        .env("RT_CACHE", directory.join("cache"))
        .env("OMP_NUM_THREADS", "1")
        .env("OMP_DYNAMIC", "FALSE")
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
    cmd
}

fn backend() -> Result<PathBuf> {
    let fallback = Path::new("/Applications/RawTherapee.app/Contents/MacOS/rawtherapee-cli");
    std::env::var_os("OPENRETOUCH_RAWTHERAPEE")
        .map(PathBuf::from)
        .or_else(|| fallback.is_file().then(|| fallback.to_path_buf()))
        .and_then(|path| path.canonicalize().ok())
        .filter(|path| path.is_file())
        .ok_or_else(|| Error::new(ErrorCode::Unsupported,
            "RAW development requires RawTherapee CLI 5.13; set OPENRETOUCH_RAWTHERAPEE to its executable"))
}

fn backend_digest(backend: &Path) -> Result<String> {
    fn files(directory: &Path, resources: &mut Vec<PathBuf>) -> Result<()> {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                files(&entry.path(), resources)?;
            } else if kind.is_file() || kind.is_symlink() && entry.path().is_file() {
                resources.push(entry.path());
            }
        }
        Ok(())
    }
    let mut hash = blake3::Hasher::new();
    hash.update(hash_path(backend)?.as_bytes());
    if let Some(bin) = backend.parent()
        && bin.file_name().is_some_and(|name| name == "MacOS")
        && let Some(contents) = bin.parent()
    {
        let share = contents.join("Resources/share");
        let mut resources: Vec<_> = ["camconst.json", "cammatrices.json", "dcraw.json"]
            .into_iter()
            .map(|name| share.join(name))
            .filter(|path| path.is_file())
            .collect();
        let actual_cli = bin.join("rawtherapee-cli-bin");
        if actual_cli.is_file() {
            resources.push(actual_cli);
        }
        for subdir in ["dcpprofiles", "iccprofiles"] {
            let path = share.join(subdir);
            if path.is_dir() {
                files(&path, &mut resources)?;
            }
        }
        resources.sort_unstable();
        for path in resources {
            let relative = path
                .strip_prefix(contents)
                .expect("bundle resource is in Contents");
            let relative = relative.to_string_lossy();
            hash.update(&(relative.len() as u64).to_le_bytes());
            hash.update(relative.as_bytes());
            hash.update(hash_path(&path)?.as_bytes());
        }
    }
    Ok(hash.finalize().to_hex().to_string())
}

fn verify_container(source: &mut File, extension: &str) -> Result<()> {
    let mut header = [0; 16];
    source.rewind()?;
    let mut input = BufReader::new(source);
    input
        .read_exact(&mut header)
        .map_err(|_| Error::new(ErrorCode::Unsupported, "RAW file header is incomplete"))?;
    let tiff = matches!(&header[..4], b"II*\0" | b"MM\0*");
    let valid = match extension {
        "cr3" => &header[4..12] == b"ftypcrx ",
        "cr2" => tiff && &header[8..10] == b"CR",
        "raf" => &header == b"FUJIFILMCCD-RAW ",
        "rw2" => &header[..4] == b"IIU\0",
        "orf" => matches!(&header[..4], b"IIRO" | b"MMOR" | b"IIRS"),
        "dng" if tiff => {
            input.rewind()?;
            exif::Reader::new()
                .continue_on_error(true)
                .read_from_container(&mut input)
                .or_else(|e| e.distill_partial_result(|_| ()))
                .is_ok_and(|exif| {
                    exif.fields()
                        .any(|field| field.tag == exif::Tag(exif::Context::Tiff, 50706))
                })
        }
        "arw" | "nef" | "sr2" if tiff => {
            input.rewind()?;
            let make = match extension {
                "nef" => b"NIKON".as_slice(),
                _ => b"SONY".as_slice(),
            };
            exif::Reader::new().continue_on_error(true).read_from_container(&mut input)
                .or_else(|e| e.distill_partial_result(|_| ())).is_ok_and(|exif| {
                    exif.get_field(exif::Tag::Make, exif::In::PRIMARY).is_some_and(|field| {
                        matches!(&field.value, exif::Value::Ascii(values) if values.first().is_some_and(|v| v.starts_with(make)))
                    })
                })
        }
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(Error::new(
            ErrorCode::Unsupported,
            format!(
                "file does not have the expected {extension} RAW header or identifying camera metadata"
            ),
        ))
    }
}

#[cfg(target_os = "macos")]
fn limited_output(mut command: Command, directory: &Path, budget: u64) -> Result<Output> {
    use std::{os::unix::process::CommandExt, thread, time::Duration};
    let mut stdout = tempfile::tempfile_in(directory)?;
    let mut stderr = tempfile::tempfile_in(directory)?;
    let mut child = command
        .process_group(0)
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?)
        .spawn()?;
    let group = child.id();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                stop_raw_group(group, &mut child);
                return Err(error.into());
            }
        }
        if resident_raw_group(group) > budget {
            stop_raw_group(group, &mut child);
            return Err(Error::new(
                ErrorCode::Unsupported,
                format!("RawTherapee exceeded the configured memory budget of {budget} bytes"),
            ));
        }
        thread::sleep(Duration::from_millis(25));
    };
    fn log(file: &mut File) -> std::io::Result<Vec<u8>> {
        file.rewind()?;
        let mut bytes = Vec::new();
        file.take(64 * 1024).read_to_end(&mut bytes)?;
        Ok(bytes)
    }
    Ok(Output {
        status,
        stdout: log(&mut stdout)?,
        stderr: log(&mut stderr)?,
    })
}

#[cfg(target_os = "macos")]
fn resident_raw_group(group: u32) -> u64 {
    // Darwin proc_info.h, PROC_PGRP_ONLY. Include the backend payload when
    // the app launcher starts it as a separate process in the same group.
    const PROC_PGRP_ONLY: u32 = 2;
    let mut pids = [0_i32; 32];
    let available = unsafe {
        libc::proc_listpids(
            PROC_PGRP_ONLY,
            group,
            pids.as_mut_ptr().cast(),
            std::mem::size_of_val(&pids) as i32,
        )
    };
    let count = (available.max(0) as usize / std::mem::size_of::<i32>()).min(pids.len());
    pids[..count]
        .iter()
        .filter(|&&pid| pid > 0)
        .fold(0_u64, |total, &pid| {
            let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::uninit();
            let success = unsafe {
                libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, info.as_mut_ptr().cast())
            } == 0;
            if success {
                total.saturating_add(unsafe { info.assume_init() }.ri_resident_size)
            } else {
                total
            }
        })
}

#[cfg(target_os = "macos")]
fn stop_raw_group(group: u32, child: &mut std::process::Child) {
    // This group was created for this conversion. Killing it also stops a launcher child.
    unsafe {
        libc::kill(-(group as i32), libc::SIGKILL);
    }
    let _ = child.wait();
}

#[cfg(target_os = "linux")]
fn limited_output(mut command: Command, _directory: &Path, budget: u64) -> Result<Output> {
    use std::os::unix::process::CommandExt;
    // Linux enforces the address-space limit on allocations in the worker.
    unsafe {
        command.pre_exec(move || {
            let value = libc::rlimit {
                rlim_cur: budget as libc::rlim_t,
                rlim_max: budget as libc::rlim_t,
            };
            if libc::setrlimit(libc::RLIMIT_AS, &value) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let result = command.output()?;
    if !result.status.success() {
        let logs = [result.stderr.as_slice(), result.stdout.as_slice()];
        if logs.iter().any(|bytes| {
            String::from_utf8_lossy(bytes)
                .to_ascii_lowercase()
                .contains("bad_alloc")
        }) {
            return Err(Error::new(
                ErrorCode::Unsupported,
                format!(
                    "RawTherapee exceeded the configured address-space budget of {budget} bytes"
                ),
            ));
        }
    }
    Ok(result)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn limited_output(_command: Command, _directory: &Path, _budget: u64) -> Result<Output> {
    Err(Error::new(
        ErrorCode::Unsupported,
        "RAW memory limiting requires macOS or Linux",
    ))
}

pub(crate) fn develop(
    root: &Path,
    source: &mut File,
    extension: &str,
    asset_hash: &str,
    settings: &RawSettings,
) -> Result<(RawDevelopment, SourceInfo)> {
    if !supported_extension(extension) {
        return Err(Error::new(
            ErrorCode::Unsupported,
            format!("RAW format {extension} is unsupported"),
        ));
    }
    verify_container(source, extension)?;
    let profile = settings.profile()?;
    let backend = backend()?;
    let backend_blake3 = backend_digest(&backend)?;
    let dependency_blake3 = key(asset_hash, &backend_blake3, &profile, Some(extension));
    let directory = root.join("developed-v1");
    fs::create_dir_all(&directory)?;
    let manifest = directory.join(format!("{dependency_blake3}.json"));
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(directory.join(format!("{dependency_blake3}.lock")))?;
    lock.lock()?;
    if let Ok(bytes) = fs::read(&manifest)
        && let Ok(saved) = serde_json::from_slice::<Developed>(&bytes)
        && saved
            .record
            .validate(asset_hash, saved.info.width, saved.info.height)
            .is_ok()
        && saved.record.dependency_blake3 == dependency_blake3
        && open_materialized(&directory, &saved.record).is_ok()
    {
        return Ok((saved.record, saved.info));
    }
    let work = tempfile::tempdir_in(&directory)?;
    fs::create_dir(work.path().join("settings"))?;
    fs::create_dir(work.path().join("cache"))?;
    let reported = command(&backend, work.path()).arg("-v").output()?;
    let version = format!("RawTherapee, version {VERSION}, command line.");
    if ![reported.stdout, reported.stderr].iter().any(|bytes| {
        String::from_utf8_lossy(bytes)
            .lines()
            .any(|line| line.trim() == version)
    }) {
        return Err(Error::new(
            ErrorCode::Unsupported,
            format!("expected {version}"),
        ));
    }
    let input = work.path().join(format!("source.{extension}"));
    let mut snapshot = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&input)?;
    source.rewind()?;
    io::copy(source, &mut snapshot)?;
    if hash_file(&mut snapshot)? != asset_hash {
        return Err(Error::new(
            ErrorCode::SourceModified,
            "RAW source changed during development",
        ));
    }
    drop(snapshot);
    let profile_path = work.path().join("settings.pp3");
    fs::write(&profile_path, &profile)?;
    let output = work.path().join("developed.tif");
    let mut process = command(&backend, work.path());
    process
        .arg("-o")
        .arg(&output)
        .arg("-p")
        .arg(&profile_path)
        .args(["-t", "-b32", "-c"])
        .arg(&input);
    let result = limited_output(process, work.path(), crate::resource::budget()?)?;
    if !result.status.success() || !output.is_file() {
        let details = format!(
            "{} {}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        let detail = details
            .split_whitespace()
            .take(70)
            .collect::<Vec<_>>()
            .join(" ");
        return Err(Error::new(
            ErrorCode::Unsupported,
            format!(
                "RawTherapee could not develop this RAW camera model, compression or file: {detail}"
            ),
        ));
    }
    let mut tiff = File::open(&output)?;
    let (mut info, _) = color::decode(&mut tiff)?;
    if info.bits_per_sample != 32
        || info.sample_type != "float"
        || info.icc_description.as_deref() != Some("RTv4_sRGB")
    {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "RAW development did not produce the required tagged float TIFF",
        ));
    }
    let tiff_blake3 = hash_file(&mut tiff)?;
    tiff.sync_all()?;
    let record = RawDevelopment {
        version: 1,
        settings: settings.clone(),
        backend: "RawTherapee".into(),
        backend_version: VERSION.into(),
        backend_blake3,
        source_format: Some(extension.into()),
        profile_name: PROFILE.into(),
        processing_profile: profile,
        dependency_blake3,
        tiff_blake3,
        output_icc_blake3: info.icc_blake3.clone().expect("profile was validated"),
        output_icc_description: "RTv4_sRGB".into(),
        source_interpretation: "camera RAW developed to display-referred RTv4_sRGB float RGB"
            .into(),
        width: info.width,
        height: info.height,
    };
    info.format = extension.into();
    info.interpretation = record.source_interpretation.clone();
    fs::rename(&output, materialized_path(&directory, &record.tiff_blake3))?;
    sync_dir(&directory)?;
    let mut temp = tempfile::NamedTempFile::new_in(&directory)?;
    serde_json::to_writer(
        &mut temp,
        &Developed {
            record: record.clone(),
            info: info.clone(),
        },
    )?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    temp.persist(&manifest).map_err(|e| e.error)?;
    sync_dir(&directory)?;
    Ok((record, info))
}

pub(crate) fn open(
    root: &Path,
    asset: &str,
    record: &RawDevelopment,
    width: u32,
    height: u32,
) -> Result<File> {
    record.validate(asset, width, height)?;
    open_materialized(&root.join("developed-v1"), record)
}

fn materialized_path(directory: &Path, digest: &str) -> PathBuf {
    directory.join(format!("tiff-{digest}.tif"))
}

fn open_materialized(directory: &Path, record: &RawDevelopment) -> Result<File> {
    let mut file = File::open(materialized_path(directory, &record.tiff_blake3))
        .or_else(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                File::open(directory.join(format!("{}.tif", record.dependency_blake3)))
            } else {
                Err(e)
            }
        })
        .map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                Error::new(
                    ErrorCode::InvalidProject,
                    "materialized RAW TIFF is missing",
                )
            } else {
                e.into()
            }
        })?;
    if hash_file(&mut file)? != record.tiff_blake3 {
        return Err(Error::new(
            ErrorCode::InvalidProject,
            "materialized RAW TIFF differs from the saved development",
        ));
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_tiff_identity_preserves_old_development_for_the_same_recipe() {
        let project = tempfile::tempdir().unwrap();
        let directory = project.path().join("developed-v1");
        fs::create_dir(&directory).unwrap();
        let asset = "test-asset";
        let backend = "test-backend";
        let settings = RawSettings::default();
        let profile = settings.profile().unwrap();
        let dependency_blake3 = key(asset, backend, &profile, Some("nef"));
        let old_bytes = b"first backend output";
        let new_bytes = b"second backend output";
        let old = RawDevelopment {
            version: 1,
            settings,
            backend: "RawTherapee".into(),
            backend_version: VERSION.into(),
            backend_blake3: backend.into(),
            source_format: Some("nef".into()),
            profile_name: PROFILE.into(),
            processing_profile: profile,
            dependency_blake3,
            tiff_blake3: blake3::hash(old_bytes).to_string(),
            output_icc_blake3: String::new(),
            output_icc_description: String::new(),
            source_interpretation: String::new(),
            width: 1,
            height: 1,
        };
        let legacy = directory.join(format!("{}.tif", old.dependency_blake3));
        fs::write(&legacy, old_bytes).unwrap();
        let new = RawDevelopment {
            tiff_blake3: blake3::hash(new_bytes).to_string(),
            ..old.clone()
        };
        let destination = materialized_path(&directory, &new.tiff_blake3);
        fs::write(&destination, new_bytes).unwrap();

        let read = |record| {
            let mut bytes = Vec::new();
            open(project.path(), asset, record, 1, 1)
                .unwrap()
                .read_to_end(&mut bytes)
                .unwrap();
            bytes
        };
        assert_eq!(read(&old), old_bytes);
        assert_eq!(read(&new), new_bytes);
        fs::rename(legacy, materialized_path(&directory, &old.tiff_blake3)).unwrap();
        assert_eq!(read(&old), old_bytes);
        assert_eq!(read(&new), new_bytes);
        fs::write(&destination, old_bytes).unwrap();
        assert_eq!(
            open(project.path(), asset, &new, 1, 1).unwrap_err().code,
            ErrorCode::InvalidProject
        );
        assert_eq!(read(&old), old_bytes);
    }
}
