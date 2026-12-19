use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidArgument,
    NotFound,
    AlreadyExists,
    Unsupported,
    InvalidProject,
    InvalidImage,
    StaleMask,
    StaleRetouch,
    RetouchNeedsReview,
    InsufficientSkinSample,
    MaskNeedsReview,
    Inference,
    InvalidGraph,
    RevisionConflict,
    RequestConflict,
    SourceModified,
    OutputCollision,
    JobConflict,
    Canceled,
    Io,
    Database,
    Internal,
}

impl ErrorCode {
    pub fn exit_status(self) -> i32 {
        match self {
            Self::InvalidArgument | Self::InvalidGraph => 2,
            Self::NotFound => 3,
            Self::AlreadyExists
            | Self::RevisionConflict
            | Self::RequestConflict
            | Self::OutputCollision
            | Self::JobConflict
            | Self::StaleMask
            | Self::StaleRetouch
            | Self::RetouchNeedsReview
            | Self::InsufficientSkinSample
            | Self::MaskNeedsReview => 4,
            Self::Unsupported | Self::Inference => 5,
            Self::InvalidProject | Self::InvalidImage | Self::SourceModified => 6,
            Self::Canceled => 7,
            Self::Io | Self::Database | Self::Internal => 1,
        }
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize, thiserror::Error)]
#[error("{message}")]
pub struct Error {
    pub code: ErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_id: Option<uuid::Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region_state: Option<crate::RegionState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<Box<ErrorContext>>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
pub struct ErrorContext {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub photo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_revision: Option<uuid::Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<uuid::Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<uuid::Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_stage: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skin_sample: Option<SkinSampleFailure>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<uuid::Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affected_operations: Vec<OperationDependency>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct SkinSampleFailure {
    pub mask: Option<Uuid>,
    pub named_sample: Option<Uuid>,
    pub bounds: Option<crate::PixelRegion>,
    pub eligible_pixels: usize,
    pub minimum_pixels: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyAction {
    Reanchor,
    Revise,
    Disable,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct OperationDependency {
    pub operation: Uuid,
    pub input_stage: usize,
    pub code: ErrorCode,
    pub detail: String,
    pub authored_input_stage_key: Option<String>,
    pub candidate_input_stage_key: String,
    pub authored_transform_id: Option<String>,
    pub candidate_transform_id: String,
    pub actions: Vec<DependencyAction>,
}

impl Error {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            job_id: None,
            region_state: None,
            context: None,
        }
    }

    pub(crate) fn argument(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidArgument, message)
    }

    pub(crate) fn unsupported(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Unsupported, message)
    }

    pub(crate) fn invalid_graph(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidGraph, message)
    }

    pub(crate) fn invalid_project(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidProject, message)
    }

    pub(crate) fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, message)
    }

    pub(crate) fn source_modified(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::SourceModified, message)
    }

    pub(crate) fn invalid_image(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidImage, message)
    }

    pub(crate) fn with_context(mut self, update: impl FnOnce(&mut ErrorContext)) -> Self {
        update(self.context.get_or_insert_with(Box::default));
        self
    }

    pub(crate) fn region(mut self, state: crate::RegionState) -> Self {
        self.region_state = Some(state);
        self
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::new(ErrorCode::Io, error.to_string())
    }
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::new(ErrorCode::Database, error.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::new(ErrorCode::Internal, error.to_string())
    }
}

impl From<image::ImageError> for Error {
    fn from(error: image::ImageError) -> Self {
        let code = match error {
            image::ImageError::Unsupported(_) => ErrorCode::Unsupported,
            image::ImageError::IoError(_) => ErrorCode::Io,
            _ => ErrorCode::InvalidImage,
        };
        Self::new(code, error.to_string())
    }
}
