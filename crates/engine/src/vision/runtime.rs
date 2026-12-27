use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use image::{ImageEncoder, codecs::png::PngEncoder};
use rayon::prelude::*;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

use super::*;
use crate::{
    Error, ErrorCode, Project, Result,
    color::{linear_to_srgb, rec2020_to_srgb_linear},
    model::base_stage,
    project::{check_expected, photo_in, receipt, signature, sync_dir},
    resource,
};

const PLATFORM: &str = "macos-aarch64";
const MAX_EDGE: u32 = 1280;
const GRID: usize = 256;
const SAM_SOURCE: &str = "https://huggingface.co/onnx-community/sam2-hiera-tiny/tree/13811f1/onnx";
const SEG_SOURCE: &str =
    "https://huggingface.co/litert-community/MediaPipe-ImageSegmenter-Selfie-Multiclass";
const FACE_SOURCE: &str = "https://ai.google.dev/edge/mediapipe/solutions/vision/face_landmarker";
const POSE_SOURCE: &str = "https://ai.google.dev/edge/mediapipe/solutions/vision/pose_landmarker";

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ModelManifest {
    pub id: String,
    pub version: String,
    pub files: Vec<ModelFile>,
    pub source: String,
    pub license: String,
    pub license_source: String,
    pub input_dimensions: String,
    pub input_normalization: String,
    pub output: String,
    pub labels: Vec<String>,
    pub providers: Vec<ExecutionProvider>,
    pub limitations: String,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ModelFile {
    pub filename: String,
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct RuntimeManifest {
    pub id: String,
    pub version: String,
    pub sha256: String,
    pub provider: ExecutionProvider,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct VisionCapabilities {
    pub compatible_platform: bool,
    pub qualified_platform: String,
    pub models: Vec<ModelManifest>,
    pub runtimes: Vec<RuntimeManifest>,
    pub automatic_regions: Vec<Region>,
    pub anatomical_proposals: Vec<Region>,
    pub manual_only_regions: Vec<Region>,
    pub max_input_edge: u32,
    pub max_prompts: u32,
}

fn model_file(filename: &str, sha256: &str) -> ModelFile {
    ModelFile {
        filename: filename.into(),
        sha256: sha256.into(),
    }
}

fn runtime(id: &str, version: &str, sha256: &str) -> RuntimeManifest {
    RuntimeManifest {
        id: id.into(),
        version: version.into(),
        sha256: sha256.into(),
        provider: ExecutionProvider::Cpu,
    }
}

impl VisionCapabilities {
    pub fn discover() -> Self {
        Self {
            compatible_platform:cfg!(all(target_os="macos",target_arch="aarch64")),
            qualified_platform:PLATFORM.into(),
            models:vec![
                ModelManifest { id:"mediapipe_selfie_multiclass".into(),version:"float32/1".into(),
                    files:vec![model_file("selfie-multiclass.tflite","c6748b1253a99067ef71f7e26ca71096cd449baefa8f101900ea23016507e0e0")],
                    source:SEG_SOURCE.into(),license:"Apache-2.0".into(),license_source:SEG_SOURCE.into(),
                    input_dimensions:"1×256×256×3 NHWC f32".into(),input_normalization:"sRGB bytes: (value - 127.5) / 127.5".into(),
                    output:"1×256×256×6 f32; save score minus largest competing class score".into(),
                    labels:["background","hair","body_skin","face_skin","clothing","other"].map(str::to_owned).into(),
                    providers:vec![ExecutionProvider::Cpu],limitations:"Coarse whole-photo classes; other is not an accessory label. No instance ownership.".into() },
                ModelManifest { id:"sam2_hiera_tiny".into(),version:"13811f1".into(),
                    files:vec![model_file("vision_encoder.onnx","fecccb8e954751e63020123f554951c15ca5bff6351b2c7c5a16967062ee53dd"),
                        model_file("prompt_encoder_mask_decoder.onnx","ca28fac6340e2429cb6412690bfac68b8c1a98b828ef611ab252a25827eb325c")],
                    source:SAM_SOURCE.into(),license:"Apache-2.0".into(),license_source:"https://github.com/facebookresearch/sam2#license".into(),
                    input_dimensions:"1×3×1024×1024 NCHW f32; 1×N×2 points; 1×N labels".into(),
                    input_normalization:"sRGB / 255, ImageNet per-channel mean and standard deviation".into(),
                    output:"1×3×256×256 mask logits; select among 3 candidates using predicted IoU and, for weak automatic proposals, semantic overlap".into(),
                    labels:vec!["prompt_foreground".into()],providers:vec![ExecutionProvider::Cpu],
                    limitations:"Class-agnostic; a point can select part of a person or a non-person. Predicted IoU is not measured accuracy.".into() },
                ModelManifest { id:"mediapipe_face_landmarker".into(),version:"float16/1".into(),
                    files:vec![model_file("face.task","64184e229b263107bc2b804c6625db1341ff2bb731874b0bcc2fe6544e0bc9ff")],
                    source:FACE_SOURCE.into(),license:"Apache-2.0 (Face Mesh model card; task bundle redistribution unverified)".into(),
                    license_source:"https://storage.googleapis.com/mediapipe-assets/Model%20Card%20MediaPipe%20Face%20Mesh%20V2.pdf".into(),
                    input_dimensions:"sRGB photo, at most 1280 pixels on the long side; Tasks handles internal crops".into(),
                    input_normalization:"sRGB u8; Tasks applies model normalization".into(),
                    output:"Up to 6 faces, 478 normalized (x,y,z) points per face".into(),labels:vec!["face_mesh".into()],
                    providers:vec![ExecutionProvider::Cpu],limitations:"Covered, profile and small faces may be missed. No face-region boundary confidence.".into() },
                ModelManifest { id:"mediapipe_pose_landmarker_lite".into(),version:"float16/1".into(),
                    files:vec![model_file("pose.task","59929e1d1ee95287735ddd833b19cf4ac46d29bc7afddbbf6753c459690d574a")],
                    source:POSE_SOURCE.into(),license:"Apache-2.0 (BlazePose model card; task bundle redistribution unverified)".into(),
                    license_source:"https://storage.googleapis.com/mediapipe-assets/Model%20Card%20BlazePose%20GHUM%203D.pdf".into(),
                    input_dimensions:"sRGB photo, at most 1280 pixels on the long side; Tasks handles internal crops".into(),
                    input_normalization:"sRGB u8; Tasks applies model normalization".into(),
                    output:"Up to 6 poses, 33 normalized (x,y,z) points with model visibility and presence".into(),
                    labels:vec!["pose_33".into()],providers:vec![ExecutionProvider::Cpu],
                    limitations:"Crossed limbs, back views, occlusion and mirroring require review of anatomical side.".into() },
            ],
            runtimes:vec![
                runtime("litert-xnnpack","LiteRT-LM v0.10.2","382effa82b9830d96f73f9ed545462c9eb64786b5f63d8f3c5affb3a16fd28eb"),
                runtime("onnxruntime","1.24.4","f958c8c8f50a787f64cd13aa5f07710b97075d9869c6983dc0001d2452100eaa"),
                runtime("mediapipe-tasks","0.10.35","f183acadefa74df7d9651beb3ff8339320c544020920e8d9038637f50bfdd453"),
            ],
            automatic_regions:regions::SEMANTIC.to_vec(),
            anatomical_proposals:regions::ANATOMICAL.to_vec(),
            manual_only_regions:regions::MANUAL.to_vec(),
            max_input_edge:MAX_EDGE,max_prompts:12,
        }
    }
}

fn failure(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::Inference, message)
}

fn canonical(path: PathBuf, directory: bool) -> Result<PathBuf> {
    let path = path
        .canonicalize()
        .map_err(|e| failure(format!("{}: {e}", path.display())))?;
    if (directory && !path.is_dir()) || (!directory && !path.is_file()) {
        return Err(failure(format!(
            "invalid vision file or directory {}",
            path.display()
        )));
    }
    Ok(path)
}

fn sha(path: &Path) -> Result<String> {
    let mut file = File::open(path).map_err(|e| failure(format!("{}: {e}", path.display())))?;
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash).map_err(|e| failure(format!("{}: {e}", path.display())))?;
    Ok(format!("{:x}", hash.finalize()))
}

type FaceFrames = Vec<Vec<Vec<[f64; 2]>>>;

pub(crate) struct PortraitDetector {
    models: PathBuf,
    runtime: PathBuf,
}

impl PortraitDetector {
    pub fn locate(project: &Project) -> Result<Self> {
        let default = std::env::home_dir().map(|d| d.join(".local/share/openretouch/portrait"));
        let root = std::env::var_os("OPENRETOUCH_PORTRAIT_DIR")
            .map(PathBuf::from)
            .or_else(|| default.filter(|d| d.is_dir()));
        let (models, runtime) = if let Some(root) = root {
            let runtime = root.join("libmediapipe.dylib");
            (root, runtime)
        } else if let Some(installed) = project.vision_installations()?.pop() {
            (installed.config.models, installed.config.mediapipe)
        } else {
            return Err(failure(
                "install face.task and libmediapipe.dylib in ~/.local/share/openretouch/portrait or install a vision bundle",
            ));
        };
        Ok(Self { models, runtime })
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn faces(&self, directory: &Path) -> Result<FaceFrames> {
        let mut worker = std::env::current_exe()?;
        if worker.file_stem().and_then(|s| s.to_str()) != Some("openretouch") {
            worker = std::env::var_os("OPENRETOUCH_PORTRAIT_WORKER")
                .map(PathBuf::from)
                .ok_or_else(|| {
                    failure("set OPENRETOUCH_PORTRAIT_WORKER to the openretouch executable")
                })?;
        }
        let output = crate::native_process::capture(
            Command::new(worker)
                .arg("--portrait-landmarks")
                .arg(&self.runtime)
                .arg(&self.models)
                .arg(directory),
            "portrait landmarks",
            Duration::from_secs(60),
            1_048_576,
            |_| Ok(()),
        )?;
        if !output.status.success() {
            let log = String::from_utf8_lossy(&output.stderr);
            let detail = log
                .lines()
                .find(|line| line.contains("Check failed"))
                .or_else(|| log.lines().last())
                .unwrap_or("check graphics access and the MediaPipe installation");
            return Err(failure(format!(
                "portrait detector exited with {}: {}",
                output.status,
                detail.chars().take(300).collect::<String>()
            )));
        }
        let frames: FaceFrames = serde_json::from_slice(&output.stdout)?;
        if frames.len() != 3
            || frames.iter().any(|f| {
                f.len() > 6
                    || f.iter().any(|face| {
                        face.len() != 478
                            || face.iter().flatten().any(|v| !(-1.0..=2.0).contains(v))
                    })
            })
        {
            return Err(failure("invalid portrait landmark response"));
        }
        Ok(frames)
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    pub fn faces(&self, _: &Path) -> Result<FaceFrames> {
        Err(failure("portrait detection requires Apple Silicon"))
    }
}

pub fn run_portrait_detector(runtime: &Path, models: &Path, directory: &Path) -> Result<()> {
    let caps = VisionCapabilities::discover();
    let model = caps
        .models
        .iter()
        .flat_map(|m| &m.files)
        .find(|m| m.filename == "face.task")
        .unwrap();
    let lib = caps
        .runtimes
        .iter()
        .find(|r| r.id == "mediapipe-tasks")
        .unwrap();
    let runtime = canonical(runtime.to_owned(), false)?;
    if !caps.compatible_platform
        || sha(&runtime)? != lib.sha256
        || sha(&models.join("face.task"))? != model.sha256
    {
        return Err(failure(
            "portrait detection needs the pinned Apple Silicon MediaPipe runtime and face.task",
        ));
    }
    let detector = landmarks::Detector::open(&runtime).map_err(|e| failure(e.to_string()))?;
    let mut frames = Vec::new();
    for i in 0..3 {
        let file = directory.join(format!("{i}.png"));
        let (w, h) = image::image_dimensions(&file)?;
        if w.max(h) > 1280 {
            return Err(failure("portrait detector frame exceeds 1280 pixels"));
        }
        let (faces, _) = detector
            .run(models, &file, false)
            .map_err(|e| failure(e.to_string()))?;
        frames.push(
            faces
                .into_iter()
                .map(|face| face.into_iter().map(|p| [p.x, p.y]).collect::<Vec<_>>())
                .collect::<Vec<_>>(),
        );
    }
    serde_json::to_writer(io::stdout().lock(), &frames)?;
    Ok(())
}

fn verify_installation(installation: &VisionInstallation) -> Result<()> {
    let config = &installation.config;
    let check = |path: &Path, expected: &str| -> Result<()> {
        if sha(path)? != expected {
            return Err(failure(format!("SHA-256 mismatch for {}", path.display())));
        }
        Ok(())
    };
    check(&config.worker, &installation.worker_sha256)?;
    for (path, info) in [&config.litert, &config.onnx, &config.mediapipe]
        .into_iter()
        .zip(&installation.runtimes)
    {
        check(path, &info.sha256)?;
    }
    for asset in installation.models.iter().flat_map(|model| &model.files) {
        check(&config.models.join(&asset.filename), &asset.sha256)?;
    }
    Ok(())
}

fn worker(config: &VisionConfig) -> Command {
    let mut command = Command::new(&config.worker);
    command.env_remove("DYLD_INSERT_LIBRARIES");
    command.env_remove("DYLD_FALLBACK_LIBRARY_PATH");
    command.env(
        "DYLD_LIBRARY_PATH",
        config
            .litert
            .parent()
            .expect("canonical LiteRT library parent"),
    );
    command.stdin(Stdio::null());
    command
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn probe_worker(config: &VisionConfig) -> Result<()> {
    let result = crate::native_process::capture(
        worker(config).arg("--protocol"),
        "vision worker probe",
        Duration::from_secs(30),
        64 * 1024,
        |_| Ok(()),
    )
    .map_err(|error| failure(format!("worker probe failed: {error}")))?;
    if !result.status.success() || result.stdout != b"1\n" {
        return Err(failure(format!(
            "wrong vision worker protocol or runtime: {}",
            String::from_utf8_lossy(&result.stderr)
        )));
    }
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn probe_worker(_config: &VisionConfig) -> Result<()> {
    Err(failure(
        "vision worker probe is unavailable on this platform",
    ))
}

fn installation_in(db: &Connection, id: Uuid) -> Result<VisionInstallation> {
    let raw: String = db
        .query_row(
            "SELECT record FROM vision_installations WHERE id=?1",
            [id.to_string()],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| {
            Error::new(
                ErrorCode::NotFound,
                format!("vision installation {id} was not found"),
            )
        })?;
    Ok(serde_json::from_str(&raw)?)
}

fn analysis_by(db: &Connection, column: &str, value: &str) -> Result<Option<VisionAnalysis>> {
    let query = match column {
        "id" => "SELECT record FROM vision_analyses WHERE id=?1",
        _ => "SELECT record FROM vision_analyses WHERE cache_key=?1",
    };
    let raw: Option<String> = db.query_row(query, [value], |row| row.get(0)).optional()?;
    raw.as_deref().map(decode_analysis).transpose()
}

fn decode_analysis(record: &str) -> Result<VisionAnalysis> {
    let analysis: VisionAnalysis = serde_json::from_str(record)?;
    if analysis.version != 1 {
        return Err(Error::unsupported("unsupported vision analysis version"));
    }
    Ok(analysis)
}

pub(crate) fn analysis_in(db: &Connection, id: Uuid) -> Result<VisionAnalysis> {
    analysis_by(db, "id", &id.to_string())?.ok_or_else(|| {
        Error::new(
            ErrorCode::NotFound,
            format!("vision analysis {id} was not found"),
        )
    })
}

pub(crate) fn subject_in(
    db: &Connection,
    photo: Uuid,
    id: Uuid,
) -> Result<(VisionAnalysis, usize)> {
    let analysis_id: String = db
        .query_row(
            "SELECT analysis_id FROM vision_subjects WHERE photo_id=?1 AND id=?2",
            params![photo.to_string(), id.to_string()],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| {
            Error::new(
                ErrorCode::NotFound,
                format!("subject {id} was not found in this photo"),
            )
        })?;
    let analysis = analysis_in(
        db,
        Uuid::parse_str(&analysis_id).map_err(|_| failure("invalid saved analysis ID"))?,
    )?;
    let index = analysis
        .subjects
        .iter()
        .position(|subject| subject.id == id)
        .ok_or_else(|| failure("invalid saved subject index"))?;
    Ok((analysis, index))
}

pub(crate) fn subject_role(db: &Connection, photo: Uuid, name: &str) -> Result<Option<Uuid>> {
    let id: Option<String> = db
        .query_row(
            "SELECT subject_id FROM subject_roles WHERE photo_id=?1 AND name=?2",
            params![photo.to_string(), name],
            |r| r.get(0),
        )
        .optional()?;
    id.map(|id| Uuid::parse_str(&id).map_err(|_| failure("invalid saved role subject")))
        .transpose()
}

#[derive(Clone, Deserialize, Serialize)]
struct WorkerPrompt {
    bounds: Option<[f32; 4]>,
    positive: Vec<[f32; 2]>,
    negative: Vec<[f32; 2]>,
}

impl WorkerPrompt {
    fn new(prompt: &SubjectPrompt, width: u32, height: u32) -> Result<Self> {
        if prompt.positive.len() + prompt.negative.len() > 32
            || (prompt.bounds.is_none() && prompt.positive.is_empty())
        {
            return Err(Error::argument(
                "each subject prompt needs a box or positive point and at most 32 points",
            ));
        }
        let (w, h) = (f64::from(width), f64::from(height));
        let points = |p: &[Point]| -> Result<Vec<_>> {
            p.iter()
                .map(|p| {
                    if !(0.0..w).contains(&p.x) || !(0.0..h).contains(&p.y) {
                        Err(Error::argument(
                            "segmentation prompt is outside the source image",
                        ))
                    } else {
                        Ok([(p.x / w) as f32, (p.y / h) as f32])
                    }
                })
                .collect()
        };
        let bounds = match prompt.bounds {
            Some(rect) if rect.fits(Rect::image(width, height)) => Some([
                (rect.x / w) as f32,
                (rect.y / h) as f32,
                ((rect.x + rect.width) / w) as f32,
                ((rect.y + rect.height) / h) as f32,
            ]),
            Some(_) => return Err(Error::argument("prompt box is outside the source image")),
            None => None,
        };
        Ok(Self {
            bounds,
            positive: points(&prompt.positive)?,
            negative: points(&prompt.negative)?,
        })
    }

    fn source(&self, width: u32, height: u32) -> SubjectPrompt {
        let (w, h) = (f64::from(width), f64::from(height));
        let points = |p: &[[f32; 2]]| {
            p.iter()
                .map(|p| Point {
                    x: f64::from(p[0]) * w,
                    y: f64::from(p[1]) * h,
                })
                .collect()
        };
        SubjectPrompt {
            bounds: self.bounds.map(|[x0, y0, x1, y1]| Rect {
                x: f64::from(x0) * w,
                y: f64::from(y0) * h,
                width: f64::from(x1 - x0) * w,
                height: f64::from(y1 - y0) * h,
            }),
            positive: points(&self.positive),
            negative: points(&self.negative),
        }
    }
}

#[derive(Serialize)]
struct WorkerRequest<'a> {
    models: &'a Path,
    onnx: &'a Path,
    mediapipe: &'a Path,
    prompts: Vec<WorkerPrompt>,
}

#[derive(Deserialize)]
struct WorkerResult {
    protocol: u32,
    faces: Vec<Vec<Landmark>>,
    poses: Vec<Vec<Landmark>>,
    proposals: Vec<Proposal>,
    landmark_ms: u64,
    semantic_ms: u64,
    sam_ms: u64,
    sam_encoder_ms: Option<u64>,
}

#[derive(Deserialize)]
struct Proposal {
    auto: Option<DetectionSource>,
    prompt: WorkerPrompt,
    predicted_iou: f32,
    decoder_ms: u64,
}

fn load_grid(file: &Path, len: usize) -> Result<(Vec<f32>, Vec<u8>)> {
    let file = File::open(file).map_err(|e| failure(format!("missing vision evidence: {e}")))?;
    let mut bytes = Vec::with_capacity(len * 4);
    file.take((len * 4 + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() != len * 4 {
        return Err(failure("unexpected vision evidence byte count"));
    }
    let values: Vec<f32> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(f32::from_le_bytes)
        .collect();
    if values.iter().any(|v| !v.is_finite()) {
        return Err(failure("non-finite vision output"));
    }
    Ok((values, bytes))
}

fn freeze_grid(dir: &Path, file: &Path, channels: u32) -> Result<(EvidenceGrid, Vec<f32>)> {
    let (values, bytes) = load_grid(file, GRID * GRID * channels as usize)?;
    let blake3 = blake3::hash(&bytes).to_string();
    let dest = dir.join(&blake3);
    let mut temp = crate::storage::staging_file(dir)?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    match temp.persist_noclobber(&dest) {
        Ok(_) => sync_dir(dir)?,
        Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {
            if crate::project::hash_path(&dest)? != blake3 {
                return Err(failure("stored vision evidence was modified"));
            }
        }
        Err(e) => return Err(e.error.into()),
    }
    Ok((
        EvidenceGrid {
            blake3,
            width: GRID as u32,
            height: GRID as u32,
            channels,
        },
        values,
    ))
}

pub(super) fn grid(project: &Project, record: &EvidenceGrid) -> Result<Vec<f32>> {
    if record.blake3.len() != 64
        || !record.blake3.bytes().all(|c| c.is_ascii_hexdigit())
        || record.width != GRID as u32
        || record.height != GRID as u32
        || ![1, 6].contains(&record.channels)
    {
        return Err(failure("invalid vision evidence reference"));
    }
    let (values, bytes) = load_grid(
        &project.root.join("vision-v1").join(&record.blake3),
        GRID * GRID * record.channels as usize,
    )?;
    if blake3::hash(&bytes).to_string() != record.blake3 {
        return Err(failure("stored vision evidence was modified"));
    }
    Ok(values)
}

fn active_lock(directory: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(directory.join("active.lock"))?;
    file.try_lock().map_err(|e| match e {
        std::fs::TryLockError::WouldBlock => Error::new(
            ErrorCode::JobConflict,
            "a vision worker is already active in this project",
        ),
        std::fs::TryLockError::Error(e) => e.into(),
    })?;
    Ok(file)
}

struct ActiveMarker(PathBuf);
impl Drop for ActiveMarker {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn check_cancel(marker: &Path) -> Result<()> {
    if !marker.exists() {
        return Err(Error::new(
            ErrorCode::Canceled,
            "vision analysis was canceled",
        ));
    }
    Ok(())
}

fn cancel_error() -> Error {
    Error::new(ErrorCode::Canceled, "vision analysis was canceled")
}

fn claim_completion(marker: &Path) -> Result<()> {
    fs::remove_file(marker).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            cancel_error()
        } else {
            e.into()
        }
    })
}

fn run_worker(
    config: &VisionConfig,
    work: &Path,
    marker: &Path,
    timeout_seconds: u64,
) -> Result<(u64, u64)> {
    let start = Instant::now();
    let log = work.join("worker.log");
    let mut command = worker(config);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let budget = resource::budget()?;
    let mut child = command
        .args([
            work.join("input.json"),
            work.join("photo.png"),
            work.to_owned(),
        ])
        .current_dir(work)
        .stdout(Stdio::null())
        .stderr(File::create(&log)?)
        .spawn()
        .map_err(|e| failure(format!("could not start vision worker: {e}")))?;
    let stop = |child: &mut std::process::Child| {
        #[cfg(target_os = "macos")]
        resource::stop_process_group(child.id(), child);
        #[cfg(not(target_os = "macos"))]
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    };
    #[cfg(target_os = "macos")]
    let mut peak = 0;
    #[cfg(not(target_os = "macos"))]
    let peak = 0;
    let status = loop {
        let done = match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                #[cfg(target_os = "macos")]
                {
                    peak = peak.max(resource::resident_process_group(child.id()));
                }
                if !marker.exists() {
                    Err(cancel_error())
                } else if peak > budget {
                    Err(failure(
                        "vision worker exceeded the configured memory budget",
                    ))
                } else if start.elapsed() >= Duration::from_secs(timeout_seconds) {
                    Err(failure("vision worker exceeded its time limit"))
                } else {
                    Ok(())
                }
            }
            Err(e) => Err(e.into()),
        };
        if let Err(e) = done {
            stop(&mut child);
            return Err(e);
        }
        thread::sleep(Duration::from_millis(25));
    };
    if !status.success() {
        let mut log_tail = Vec::new();
        File::open(log)?.take(8192).read_to_end(&mut log_tail)?;
        return Err(failure(format!(
            "vision worker failed ({status}): {}",
            String::from_utf8_lossy(&log_tail)
        )));
    }
    Ok((start.elapsed().as_millis() as u64, peak))
}

fn bounds_of(logits: &[f32], width: u32, height: u32) -> Option<PixelRegion> {
    let mut bounds = (GRID, GRID, 0, 0);
    for (i, _) in logits.iter().enumerate().filter(|&(_, v)| *v > 0.0) {
        let (x, y) = (i % GRID, i / GRID);
        bounds = (
            bounds.0.min(x),
            bounds.1.min(y),
            bounds.2.max(x + 1),
            bounds.3.max(y + 1),
        );
    }
    if bounds.2 == 0 {
        return None;
    }
    let x = (bounds.0 as u64 * u64::from(width) / GRID as u64) as u32;
    let y = (bounds.1 as u64 * u64::from(height) / GRID as u64) as u32;
    let right = (bounds.2 as u64 * u64::from(width)).div_ceil(GRID as u64) as u32;
    let bottom = (bounds.3 as u64 * u64::from(height)).div_ceil(GRID as u64) as u32;
    Some(PixelRegion {
        x,
        y,
        width: right - x,
        height: bottom - y,
    })
}

fn association(
    landmarks: &[Landmark],
    candidates: &[Vec<f32>],
    confidence_required: bool,
) -> Option<usize> {
    let points: Vec<_> = landmarks
        .iter()
        .filter(|p| {
            (!confidence_required
                || p.visibility.unwrap_or(0.0) >= 0.55 && p.presence.unwrap_or(0.0) >= 0.55)
                && (0.0..1.0).contains(&p.x)
                && (0.0..1.0).contains(&p.y)
        })
        .collect();
    if points.len() < 3 {
        return None;
    }
    let mut hits: Vec<_> = candidates
        .iter()
        .enumerate()
        .map(|(i, logits)| {
            let count = points
                .iter()
                .filter(|p| {
                    logits[(p.y * GRID as f32) as usize * GRID + (p.x * GRID as f32) as usize] > 0.0
                })
                .count();
            (count, i)
        })
        .collect();
    hits.sort_unstable_by(|a, b| b.cmp(a));
    let (top, index) = *hits.first()?;
    let second = hits.get(1).map_or(0, |p| p.0);
    (top * 10 >= points.len() * 6 && (top - second) * 10 >= points.len() * 3).then_some(index)
}

fn assign(
    landmarks: Vec<Vec<Landmark>>,
    candidates: &[Vec<f32>],
    width: u32,
    height: u32,
    confidence_required: bool,
) -> (Vec<Vec<Landmark>>, Vec<Vec<Landmark>>) {
    let mut assigned: Vec<Vec<Landmark>> = vec![Vec::new(); candidates.len()];
    let mut crowded = vec![false; candidates.len()];
    let mut unassigned = Vec::new();
    for mut group in landmarks {
        let recipient = association(&group, candidates, confidence_required);
        for p in &mut group {
            p.x *= width as f32;
            p.y *= height as f32;
        }
        if let Some(index) = recipient {
            if !assigned[index].is_empty() {
                unassigned.push(std::mem::take(&mut assigned[index]));
                crowded[index] = true;
            }
            if !crowded[index] {
                assigned[index] = group;
                continue;
            }
        }
        unassigned.push(group);
    }
    (assigned, unassigned)
}

fn response_from_worker(work: &Path, dir: &Path, analysis: &mut VisionAnalysis) -> Result<()> {
    let file = File::open(work.join("results.json"))
        .map_err(|e| failure(format!("missing vision worker result: {e}")))?;
    let output: WorkerResult = serde_json::from_reader(BufReader::new(file.take(2 * 1024 * 1024)))
        .map_err(|e| failure(format!("invalid vision worker result: {e}")))?;
    if output.protocol != 1
        || output.proposals.len() > 12
        || output.faces.len() > 6
        || output.poses.len() > 6
        || output.faces.iter().any(|g| g.len() != 478)
        || output.poses.iter().any(|g| g.len() != 33)
        || output
            .proposals
            .iter()
            .any(|p| !p.predicted_iou.is_finite())
    {
        return Err(failure("incompatible vision worker result"));
    }
    analysis.semantic_margins = freeze_grid(dir, &work.join("classes.f32"), 6)?.0;
    let (width, height) = (analysis.width, analysis.height);
    let mut all_logits = Vec::with_capacity(output.proposals.len());
    for (index, proposal) in output.proposals.into_iter().enumerate() {
        let (mask_logits, logits) =
            freeze_grid(dir, &work.join(format!("subject-{index}.f32")), 1)?;
        let bounds = bounds_of(&logits, width, height);
        let positive = logits.iter().filter(|v| **v > 0.0).count();
        let state = if positive == 0 {
            RegionState::NotVisible
        } else if positive == logits.len() {
            RegionState::Ambiguous
        } else {
            RegionState::NeedsReview
        };
        analysis.subjects.push(Subject {
            id: Uuid::new_v4(),
            bounds,
            prompt: proposal.prompt.source(width, height),
            detection: proposal.auto.unwrap_or(DetectionSource::Prompt),
            predicted_iou: proposal.predicted_iou,
            decoder_ms: proposal.decoder_ms,
            mask_logits,
            face_landmarks: vec![],
            pose_landmarks: vec![],
            overlaps: vec![],
            state,
        });
        all_logits.push(logits);
    }
    let ids: Vec<_> = analysis.subjects.iter().map(|s| s.id).collect();
    let (faces, unassigned_faces) = assign(output.faces, &all_logits, width, height, false);
    let (poses, unassigned_poses) = assign(output.poses, &all_logits, width, height, true);
    analysis.unassigned_faces = unassigned_faces;
    analysis.unassigned_poses = unassigned_poses;
    for (i, ((subject, face), pose)) in analysis
        .subjects
        .iter_mut()
        .zip(faces)
        .zip(poses)
        .enumerate()
    {
        subject.face_landmarks = face;
        subject.pose_landmarks = pose;
        let count = all_logits[i].iter().filter(|&&v| v > 0.0).count();
        for (j, data) in all_logits.iter().enumerate().filter(|(j, _)| *j != i) {
            let overlap = data
                .iter()
                .zip(&all_logits[i])
                .filter(|(a, b)| **a > 0.0 && **b > 0.0)
                .count();
            if overlap > 0 {
                subject.overlaps.push(SubjectOverlap {
                    subject: ids[j],
                    fraction_of_this_mask: overlap as f32 / count as f32,
                });
            }
            if overlap * 5 > count && count > 0 {
                subject.state = RegionState::Ambiguous;
            }
        }
    }
    analysis.timing.landmark_ms = output.landmark_ms;
    analysis.timing.semantic_ms = output.semantic_ms;
    analysis.timing.sam_ms = output.sam_ms;
    analysis.timing.sam_encoder_ms = output.sam_encoder_ms;
    analysis.models_used = analysis
        .installation
        .models
        .iter()
        .filter(|m| m.id != "sam2_hiera_tiny" || output.sam_encoder_ms.is_some())
        .map(|m| m.id.clone())
        .collect();
    if analysis.subjects.is_empty() {
        analysis
            .warnings
            .push("No person candidate was found. Supply explicit point or box prompts.".into());
    }
    if !analysis.unassigned_faces.is_empty() || !analysis.unassigned_poses.is_empty() {
        analysis
            .warnings
            .push("Some landmarks could not be uniquely matched to an instance mask.".into());
    }
    Ok(())
}

impl Project {
    pub fn vision_install(
        &mut self,
        mut config: VisionConfig,
        request: Option<&str>,
    ) -> Result<VisionInstallation> {
        let key = signature("vision install", &config)?;
        if let Some(result) = receipt(&self.db, request, &key)? {
            return Ok(result);
        }
        let capabilities = VisionCapabilities::discover();
        if !capabilities.compatible_platform {
            return Err(Error::unsupported(
                "vision CPU worker is qualified on macOS Apple Silicon",
            ));
        }
        config.worker = canonical(config.worker, false)?;
        config.models = canonical(config.models, true)?;
        config.litert = canonical(config.litert, false)?;
        config.onnx = canonical(config.onnx, false)?;
        config.mediapipe = canonical(config.mediapipe, false)?;
        if config.litert.file_name().and_then(|s| s.to_str()) != Some("libLiteRt.dylib") {
            return Err(Error::argument(
                "LiteRT runtime filename must be libLiteRt.dylib",
            ));
        }
        let installation = VisionInstallation {
            id: Uuid::new_v4(),
            worker_sha256: sha(&config.worker)?,
            config,
            models: capabilities.models,
            runtimes: capabilities.runtimes,
        };
        verify_installation(&installation)?;
        probe_worker(&installation.config)?;
        self.mutation(request, &key, |tx| {
            tx.execute(
                "INSERT INTO vision_installations(id,record) VALUES (?1,?2)",
                params![
                    installation.id.to_string(),
                    serde_json::to_string(&installation)?
                ],
            )?;
            Ok(installation)
        })
    }

    pub fn vision_installations(&self) -> Result<Vec<VisionInstallation>> {
        self.list_records("SELECT record FROM vision_installations ORDER BY rowid")
    }

    pub fn vision_check(&self, id: Uuid) -> Result<VisionInstallation> {
        let installation = installation_in(&self.db, id)?;
        verify_installation(&installation)?;
        Ok(installation)
    }

    pub fn vision_analyze(
        &mut self,
        photo_ref: &str,
        command: AnalyzePhoto,
        request: Option<&str>,
    ) -> Result<VisionAnalysis> {
        let key = signature("vision analyze", &(photo_ref, &command))?;
        if let Some(result) = receipt(&self.db, request, &key)? {
            return Ok(result);
        }
        let start = Instant::now();
        if command.prompts.len() > 12
            || !(1..=120).contains(&command.timeout_seconds)
            || command.cancel_id.is_some_and(|id| id.is_nil())
        {
            return Err(Error::argument(
                "vision requires at most 12 prompts, a non-nil cancellation ID and timeout of 1–120 seconds",
            ));
        }
        let photo = self.photo(photo_ref)?;
        check_expected(&photo, command.expect_revision)?;
        let revision = self.revision(photo_ref, &command.revision)?;
        self.open_verified_source(&photo)?;
        let installation = installation_in(&self.db, command.installation)?;
        let stage = base_stage(&photo, revision.graph.raw_develop.as_ref());
        let cache = signature(
            "vision-worker-v1",
            &(photo.id, &stage.key, installation.id, &command.prompts),
        )?;
        if let Some(found) = analysis_by(&self.db, "cache_key", &cache)? {
            return self.mutation(request, &key, |tx| {
                check_expected(&photo_in(tx, photo_ref)?, Some(photo.current_revision))?;
                Ok(found)
            });
        }
        resource::check_bytes(1536 * 1024 * 1024)?;
        let directory = self.root.join("vision-v1");
        fs::create_dir_all(&directory)?;
        let control = self.vision_control_directory();
        crate::cache::prepare(control.parent().unwrap())?;
        crate::cache::real_directory(&control)?;
        let _lock = active_lock(&control)?;
        let marker = ActiveMarker(control.join(format!(
            "running-{}",
            command.cancel_id.unwrap_or_else(Uuid::new_v4)
        )));
        drop(File::create(&marker.0)?);
        verify_installation(&installation)?;
        let work = tempfile::Builder::new()
            .prefix(crate::storage::TEMP_PREFIX)
            .tempdir_in(&directory)?;
        let (width, height) = (photo.source.width, photo.source.height);
        let prompts = command
            .prompts
            .iter()
            .map(|p| WorkerPrompt::new(p, width, height))
            .collect::<Result<_>>()?;
        let input = WorkerRequest {
            models: &installation.config.models,
            onnx: &installation.config.onnx,
            mediapipe: &installation.config.mediapipe,
            prompts,
        };
        fs::write(work.path().join("input.json"), serde_json::to_vec(&input)?)?;
        let input_size = {
            let (raster, _) =
                self.render_prefix_scaled(&photo, revision.clone(), 0, Some(MAX_EDGE))?;
            let mut pixels = vec![0_u8; raster.pixels.len() * 3];
            pixels
                .par_chunks_exact_mut(3)
                .zip(raster.pixels.par_iter())
                .for_each(|(p, &[r, g, b, a])| {
                    let rgb = if a > 0.0 {
                        rec2020_to_srgb_linear([r / a, g / a, b / a])
                    } else {
                        [0.0; 3]
                    };
                    for c in 0..3 {
                        p[c] = (linear_to_srgb(rgb[c].clamp(0.0, 1.0)) * 255.0).round() as u8;
                    }
                });
            PngEncoder::new(File::create(work.path().join("photo.png"))?).write_image(
                &pixels,
                raster.width,
                raster.height,
                image::ExtendedColorType::Rgb8,
            )?;
            [raster.width, raster.height]
        };
        check_cancel(&marker.0)?;
        let prepare_ms = start.elapsed().as_millis() as u64;
        let (worker_ms, peak_worker_rss_bytes) = run_worker(
            &installation.config,
            work.path(),
            &marker.0,
            command.timeout_seconds,
        )?;
        let mut analysis = VisionAnalysis {
            version: 1,
            id: Uuid::new_v4(),
            photo_id: photo.id,
            source_blake3: photo.asset_hash.clone(),
            width,
            height,
            input: MaskStage {
                revision_id: revision.id,
                stage: 0,
                stage_key: stage.key,
                transform_id: stage.transform_id,
            },
            installation,
            inference_image: input_size,
            timing: AnalysisTiming {
                prepare_ms,
                worker_ms,
                peak_worker_rss_bytes,
                landmark_ms: 0,
                semantic_ms: 0,
                sam_ms: 0,
                sam_encoder_ms: None,
            },
            models_used: Vec::new(),
            semantic_margins: EvidenceGrid {
                blake3: String::new(),
                width: 0,
                height: 0,
                channels: 0,
            },
            subjects: Vec::new(),
            unassigned_faces: Vec::new(),
            unassigned_poses: Vec::new(),
            warnings: vec![
                "Inspect mask boundaries and landmark ownership before using model proposals."
                    .into(),
            ],
        };
        response_from_worker(work.path(), &directory, &mut analysis)?;
        self.mutation(request, &key, |tx| {
            claim_completion(&marker.0)?;
            check_expected(&photo_in(tx, photo_ref)?, Some(photo.current_revision))?;
            if let Some(found) = analysis_by(tx, "cache_key", &cache)? {
                return Ok(found);
            }
            tx.execute(
                "INSERT INTO vision_analyses(id,photo_id,cache_key,record) VALUES (?1,?2,?3,?4)",
                params![
                    analysis.id.to_string(),
                    photo.id.to_string(),
                    cache,
                    serde_json::to_string(&analysis)?
                ],
            )?;
            for subject in &analysis.subjects {
                tx.execute(
                    "INSERT INTO vision_subjects(id,photo_id,analysis_id) VALUES (?1,?2,?3)",
                    params![
                        subject.id.to_string(),
                        photo.id.to_string(),
                        analysis.id.to_string()
                    ],
                )?;
            }
            Ok(analysis)
        })
    }

    fn vision_control_directory(&self) -> PathBuf {
        let hash = blake3::hash(self.file.path.as_os_str().as_encoded_bytes()).to_hex();
        self.cache_root().join("vision-control").join(hash.as_str())
    }

    pub fn vision_cancel(&self, id: Uuid) -> Result<()> {
        let path = self
            .vision_control_directory()
            .join(format!("running-{id}"));
        fs::remove_file(path).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                Error::not_found("no active analysis with that cancellation ID")
            } else {
                e.into()
            }
        })
    }

    pub fn vision_analysis(&self, id: Uuid) -> Result<VisionAnalysis> {
        analysis_in(&self.db, id)
    }

    pub fn vision_analyses(&self, photo: &str) -> Result<Vec<Uuid>> {
        let photo = self.photo(photo)?;
        let mut statement = self
            .db
            .prepare("SELECT id FROM vision_analyses WHERE photo_id=?1 ORDER BY rowid")?;
        statement
            .query_map([photo.id.to_string()], |r| r.get::<_, String>(0))?
            .map(|r| Uuid::parse_str(&r?).map_err(|_| failure("invalid saved analysis ID")))
            .collect()
    }
}

pub(crate) fn validate_evidence(project: &Project) -> Result<()> {
    let mut statement = project.db.prepare("SELECT record FROM vision_analyses")?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    let mut seen = std::collections::HashSet::new();
    for raw in rows {
        let analysis = decode_analysis(&raw?)?;
        for reference in std::iter::once(&analysis.semantic_margins)
            .chain(analysis.subjects.iter().map(|s| &s.mask_logits))
        {
            if seen.insert((
                reference.blake3.clone(),
                reference.width,
                reference.height,
                reference.channels,
            )) {
                grid(project, reference)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn association_rejects_overlapping_and_unowned_landmarks() {
        let landmarks: Vec<_> = (0..4)
            .map(|_| Landmark {
                x: 0.25,
                y: 0.25,
                z: 0.0,
                visibility: Some(0.9),
                presence: Some(0.95),
            })
            .collect();
        let mut own = vec![-1.0; GRID * GRID];
        own[GRID / 4 * GRID + GRID / 4] = 1.0;
        let empty = vec![-1.0; GRID * GRID];
        assert_eq!(
            association(&landmarks, &[empty.clone(), own.clone()], true),
            Some(1)
        );
        assert_eq!(association(&landmarks, &[own.clone(), own], true), None);
        assert_eq!(association(&landmarks, &[empty], true), None);
    }
}
