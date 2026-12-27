mod alignment;
mod composite;
pub(crate) mod patch;
mod portrait;
pub(crate) mod store;
mod transform;

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Error, ErrorCode, ExportOptions, LocalMask, Mapping, PixelRegion, Selection};

pub use alignment::*;
pub use composite::{PatchColorMatch, PatchComposite, PatchSeam};
pub use portrait::*;
pub use transform::PatchTransform;

pub use patch::{
    ExternalPatch, ExternalView, FaceFeature, PatchApplication, PatchBlend, PatchDependency,
    PatchRestoration, PatchReview, PatchSheet, PatchSources, PixelSource, SourceArea,
    SourceContribution, SourceIdentity, SourceRegion, SourceReport, SourceSupport,
};

fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalRequest {
    pub photo: String,
    #[serde(default)]
    pub revision: Selection,
    pub stage: Option<usize>,
    pub masks: Option<LocalMask>,
    pub crop: Option<PixelRegion>,
    #[serde(default)]
    pub padding: u32,
    #[serde(default)]
    pub references: Vec<PathBuf>,
    #[serde(default)]
    pub format: ExternalFormat,
    #[serde(default)]
    pub output: ExportOptions,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalFormat {
    #[default]
    Png,
    Tiff,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct ExternalAsset {
    pub path: PathBuf,
    pub blake3: String,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ExternalManifest {
    pub version: u32,
    pub photo_id: Uuid,
    pub source_blake3: String,
    pub source_revision: Uuid,
    pub stage: usize,
    pub stage_key: String,
    pub crop: PixelRegion,
    pub stage_size: (u32, u32),
    pub integer_grid_origin: Option<(i64, i64)>,
    pub deformation_key: Option<String>,
    pub padding: u32,
    pub mapping: Mapping,
    pub image: ExternalAsset,
    pub effective_mask: ExternalAsset,
    pub masks: Vec<ExternalMaskAsset>,
    pub references: Vec<ExternalAsset>,
    pub format: ExternalFormat,
    pub profile: crate::ProfileInfo,
    pub bit_depth: u8,
    pub manifest_path: PathBuf,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ExternalMaskAsset {
    pub mask_id: Uuid,
    pub role: ExternalMaskRole,
    pub asset: ExternalAsset,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalMaskRole {
    Target,
    Exclusion,
    HardProtection,
    SoftProtection,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateDecision {
    #[default]
    Pending,
    Accepted,
    Rejected,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ImportExternal {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(description = "Embed original candidate bytes for reversible portrait correction.")]
    pub portrait: bool,
    pub preparation: Uuid,
    pub path: PathBuf,
    pub label: Option<String>,
    #[schemars(description = "The candidate content rectangle, in oriented input pixels.")]
    pub content: Option<PixelRegion>,
    #[schemars(description = "Where to place the candidate content on the prepared stage grid.")]
    pub placement: Option<PixelRegion>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ExternalCandidate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<ExternalAsset>,
    pub id: Uuid,
    pub label: Option<String>,
    pub asset: ExternalAsset,
    pub source_blake3: String,
    pub source: crate::SourceInfo,
    pub content: PixelRegion,
    pub placement: PixelRegion,
    pub decision: CandidateDecision,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ExternalPreparation {
    pub id: Uuid,
    pub manifest: ExternalManifest,
    pub masks: Option<LocalMask>,
    pub candidates: Vec<ExternalCandidate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub portraits: Vec<PortraitReview>,
    pub(crate) pinned_input: ExternalAsset,
    #[schemars(
        description = "Stage identities reissued for equivalent content during an operation migration."
    )]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) stage_binding: Option<ExternalStageBinding>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub(crate) struct ExternalStageBinding {
    stage_key: String,
    transform_id: String,
    deformation_key: Option<String>,
}

impl ExternalPreparation {
    pub(crate) fn stage_key(&self) -> &str {
        self.stage_binding
            .as_ref()
            .map_or(&self.manifest.stage_key, |stage| &stage.stage_key)
    }

    pub(crate) fn transform_id(&self) -> &str {
        self.stage_binding
            .as_ref()
            .map_or(&self.manifest.mapping.transform_id, |stage| {
                &stage.transform_id
            })
    }

    pub(crate) fn deformation_key(&self) -> Option<&str> {
        self.stage_binding
            .as_ref()
            .map_or(self.manifest.deformation_key.as_deref(), |stage| {
                stage.deformation_key.as_deref()
            })
    }

    pub(crate) fn assets(&self) -> impl Iterator<Item = &ExternalAsset> {
        [
            &self.manifest.image,
            &self.manifest.effective_mask,
            &self.pinned_input,
        ]
        .into_iter()
        .chain(self.manifest.masks.iter().map(|mask| &mask.asset))
        .chain(&self.manifest.references)
        .chain(self.candidates.iter().map(|candidate| &candidate.asset))
        .chain(self.candidates.iter().filter_map(|c| c.original.as_ref()))
        .chain(self.portraits.iter().map(|p| &p.sheet))
        .chain(
            self.portraits
                .iter()
                .filter_map(|p| p.refinement.as_ref()?.correction.as_ref()),
        )
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ExternalComparison {
    pub photo_id: Uuid,
    pub revision_id: Uuid,
    pub preparation_id: Uuid,
    pub candidate_ids: Vec<Uuid>,
    pub operation_id: Option<Uuid>,
    pub artifact: ExternalAsset,
    pub panels: Vec<String>,
    pub panel_mappings: Vec<Mapping>,
    pub measurements: Vec<PatchMeasurements>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
pub struct PatchMeasurements {
    pub changed_pixels: u64,
    pub outside_mask_changes: u64,
    pub hard_protection_violations: u64,
    pub changed_bounds: Option<PixelRegion>,
    pub placement: Option<PixelRegion>,
    pub mean_boundary_delta: f64,
    pub mean_detail_delta: f64,
    pub candidate_grid: (u32, u32),
    pub native_grid: (u32, u32),
}
