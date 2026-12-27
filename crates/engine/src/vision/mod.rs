#[path = "../../../vision/src/landmarks.rs"]
mod landmarks;
pub(crate) use runtime::PortraitDetector;
pub use runtime::run_portrait_detector;
mod regions;
mod runtime;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

use crate::{MaskStage, PixelRegion, Point, Rect, Selection};

pub(crate) use regions::{
    draw_semantics, draw_subjects, evidence_legend, region_binding, resolve_region, resolve_scene,
    subject_laterality, subject_silhouette, validate_role,
};
pub use runtime::{ModelManifest, RuntimeManifest, VisionCapabilities};
pub(crate) use runtime::{analysis_in, subject_in, subject_role, validate_evidence};

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Region {
    Person,
    Background,
    Foreground,
    Hair,
    Skin,
    Face,
    FacialSkin,
    BodySkin,
    Clothing,
    Accessories,
    Forehead,
    Cheeks,
    Nose,
    Chin,
    Eyes,
    Eyebrows,
    Eyelids,
    Lips,
    Ears,
    Neck,
    Chest,
    SubjectLeftShoulder,
    SubjectRightShoulder,
    SubjectLeftUpperArm,
    SubjectRightUpperArm,
    SubjectLeftForearm,
    SubjectRightForearm,
    SubjectLeftHand,
    SubjectRightHand,
    Torso,
    Waist,
    Hips,
    SubjectLeftThigh,
    SubjectRightThigh,
    SubjectLeftLowerLeg,
    SubjectRightLowerLeg,
    SubjectLeftFoot,
    SubjectRightFoot,
    Eyelashes,
    Makeup,
    NaturalSkinMarks,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RegionState {
    Available,
    PartiallyVisible,
    NotVisible,
    Ambiguous,
    LateralityUnknown,
    NeedsReview,
    Unsupported,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Laterality {
    Unknown,
    Model,
    Swap,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionProvider {
    Cpu,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VisionConfig {
    pub worker: PathBuf,
    pub models: PathBuf,
    pub litert: PathBuf,
    pub onnx: PathBuf,
    pub mediapipe: PathBuf,
    pub provider: ExecutionProvider,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct VisionInstallation {
    pub id: Uuid,
    pub config: VisionConfig,
    pub worker_sha256: String,
    pub models: Vec<ModelManifest>,
    pub runtimes: Vec<RuntimeManifest>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectPrompt {
    pub bounds: Option<Rect>,
    #[serde(default)]
    pub positive: Vec<Point>,
    #[serde(default)]
    pub negative: Vec<Point>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AnalyzePhoto {
    pub installation: Uuid,
    #[serde(default)]
    pub revision: Selection,
    #[serde(default)]
    pub prompts: Vec<SubjectPrompt>,
    pub expect_revision: Option<Uuid>,
    pub cancel_id: Option<Uuid>,
    #[serde(default = "default_timeout")]
    #[schemars(range(min = 1, max = 120))]
    pub timeout_seconds: u64,
}

const fn default_timeout() -> u64 {
    30
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct VisionAnalysis {
    pub version: u32,
    pub id: Uuid,
    pub photo_id: Uuid,
    pub source_blake3: String,
    pub width: u32,
    pub height: u32,
    pub input: MaskStage,
    pub installation: VisionInstallation,
    pub inference_image: [u32; 2],
    pub timing: AnalysisTiming,
    pub models_used: Vec<String>,
    pub semantic_margins: EvidenceGrid,
    pub subjects: Vec<Subject>,
    pub unassigned_faces: Vec<Vec<Landmark>>,
    pub unassigned_poses: Vec<Vec<Landmark>>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct AnalysisTiming {
    pub prepare_ms: u64,
    pub worker_ms: u64,
    pub peak_worker_rss_bytes: u64,
    pub landmark_ms: u64,
    pub semantic_ms: u64,
    pub sam_ms: u64,
    pub sam_encoder_ms: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct EvidenceGrid {
    pub blake3: String,
    pub width: u32,
    pub height: u32,
    pub channels: u32,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct Landmark {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub visibility: Option<f32>,
    pub presence: Option<f32>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct Subject {
    pub id: Uuid,
    pub bounds: Option<PixelRegion>,
    pub prompt: SubjectPrompt,
    pub detection: DetectionSource,
    pub predicted_iou: f32,
    pub decoder_ms: u64,
    pub mask_logits: EvidenceGrid,
    pub face_landmarks: Vec<Landmark>,
    pub pose_landmarks: Vec<Landmark>,
    pub overlaps: Vec<SubjectOverlap>,
    pub state: RegionState,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct SubjectOverlap {
    pub subject: Uuid,
    pub fraction_of_this_mask: f32,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DetectionSource {
    Pose,
    Face,
    Prompt,
    Semantic,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct SubjectInspection {
    pub analysis: Uuid,
    pub photo: Uuid,
    pub subject: Subject,
    pub laterality: Laterality,
    pub roles: Vec<String>,
    pub regions: Vec<RegionAvailability>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct RegionAvailability {
    pub region: Region,
    pub state: RegionState,
    pub verified_mask: Option<Uuid>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BindRole {
    pub subject: Uuid,
    pub name: String,
    pub expect_revision: Option<Uuid>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CorrectSubject {
    pub subject: Uuid,
    pub laterality: Laterality,
    pub expect_revision: Option<Uuid>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BindRegion {
    pub subject: Uuid,
    pub region: Region,
    pub mask: Option<Uuid>,
    pub expect_revision: Option<Uuid>,
}
