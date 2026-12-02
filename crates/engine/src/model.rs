use std::{collections::BTreeMap, path::PathBuf, str::FromStr};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Composition, Error, ErrorCode, Homography, LensMapping, LensProfile, Photographic, RadialMap,
    Result,
};

pub const GRAPH_VERSION: u32 = 1;
pub const MAX_DIMENSION: u32 = 32_768;
pub const MAX_PIXELS: u64 = 100_000_000;

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn image(width: u32, height: u32) -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            width: width.into(),
            height: height.into(),
        }
    }

    pub(crate) fn fits(self, bounds: Self) -> bool {
        // Mapping corners and reconstructing their far edge can round in opposite directions.
        let edge_at_most = |edge: f64, limit: f64| {
            edge <= limit || edge - limit <= 4.0 * f64::EPSILON * limit.abs().max(1.0)
        };
        [self.x, self.y, self.width, self.height]
            .iter()
            .all(|n| n.is_finite())
            && self.width > 0.0
            && self.height > 0.0
            && edge_at_most(bounds.x, self.x)
            && edge_at_most(bounds.y, self.y)
            && edge_at_most(self.x + self.width, bounds.x + bounds.width)
            && edge_at_most(self.y + self.height, bounds.y + bounds.height)
    }

    fn blend(self, other: Self, weight: f64) -> Self {
        if weight == 1.0 {
            return other;
        }
        let mix = |a: f64, b: f64| a + (b - a) * weight;
        Self {
            x: mix(self.x, other.x),
            y: mix(self.y, other.y),
            width: mix(self.width, other.width),
            height: mix(self.height, other.height),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CoordinateSystem {
    #[default]
    SourceOriented,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct Mapping {
    #[serde(default)]
    pub coordinate_system: CoordinateSystem,
    pub photo_id: Uuid,
    pub revision_id: Uuid,
    pub artifact: Rect,
    pub source: Rect,
    pub transform_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_unit_to_source: Option<Homography>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lens: Option<LensMapping>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bypass_operation: Option<Uuid>,
}

impl Mapping {
    pub(crate) fn set_artifact_transform_id(&mut self) {
        let definition = format!(
            "source-oriented-affine-v1/{:?}/{:?}",
            self.artifact, self.source
        );
        let definition = self
            .artifact_unit_to_source
            .map_or(definition.clone(), |matrix| {
                format!(
                    "source-oriented-projective-v1/{:?}/{matrix:?}",
                    self.artifact
                )
            });
        let definition = self.lens.map_or(definition, |lens| {
            format!("source-oriented-lens-v1/{:?}/{lens:?}", self.artifact)
        });
        self.transform_id = blake3::hash(definition.as_bytes()).to_hex().to_string();
    }

    pub fn map(&self, point: Point, to_source: bool) -> Result<Point> {
        if self.lens.is_some() || self.artifact_unit_to_source.is_some() {
            let artifact = Homography::rect(self.artifact);
            let (unit, mapped) = if to_source {
                let unit = artifact.inverse()?.map(point)?;
                let mapped = if let Some(lens) = self.lens {
                    lens.to_source(unit)?
                } else {
                    self.artifact_unit_to_source
                        .expect("mapped transform")
                        .map(unit)?
                };
                (unit, mapped)
            } else {
                let unit = if let Some(lens) = self.lens {
                    lens.source_to_unit(point)?
                } else {
                    self.artifact_unit_to_source
                        .expect("mapped transform")
                        .inverse()?
                        .map(point)?
                };
                (unit, artifact.map(unit)?)
            };
            if !(-1e-9..=1.0 + 1e-9).contains(&unit.x) || !(-1e-9..=1.0 + 1e-9).contains(&unit.y) {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "point is outside the artifact panel",
                ));
            }
            return Ok(mapped);
        }
        let (from, to) = if to_source {
            (self.artifact, self.source)
        } else {
            (self.source, self.artifact)
        };
        if !point.x.is_finite()
            || !point.y.is_finite()
            || point.x < from.x
            || point.x > from.x + from.width
            || point.y < from.y
            || point.y > from.y + from.height
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "point is outside the mapping rectangle",
            ));
        }
        Ok(Point {
            x: to.x + ((point.x - from.x) / from.width) * to.width,
            y: to.y + ((point.y - from.y) / from.height) * to.height,
        })
    }

    pub(crate) fn source_region(&self, region: Rect) -> Result<Rect> {
        let origin = self.map(
            Point {
                x: region.x,
                y: region.y,
            },
            true,
        )?;
        let end = self.map(
            Point {
                x: region.x + region.width,
                y: region.y + region.height,
            },
            true,
        )?;
        Ok(Rect {
            x: origin.x,
            y: origin.y,
            width: end.x - origin.x,
            height: end.y - origin.y,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Flag {
    #[default]
    None,
    Pick,
    Reject,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportMode {
    Copy,
    Reference,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorDomain {
    #[default]
    DisplayReferred,
    SceneReferred,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorSignalKind {
    HeifNclx,
    PngCicp,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ColorSignal {
    pub kind: ColorSignalKind,
    pub primaries: i32,
    pub transfer: i32,
    pub matrix: i32,
    pub full_range: bool,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct SourceInfo {
    pub format: String,
    pub encoded_width: u32,
    pub encoded_height: u32,
    pub width: u32,
    pub height: u32,
    pub exif_orientation: u8,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub container_orientation: bool,
    pub bits_per_sample: u8,
    pub sample_type: String,
    pub alpha: String,

    pub icc_blake3: Option<String>,
    pub icc_description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_signal: Option<ColorSignal>,
    #[serde(default)]
    pub color_domain: ColorDomain,
    pub interpretation: String,
    pub exif: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct Photo {
    pub id: Uuid,
    pub short_id: String,
    pub name: String,
    pub original_path: PathBuf,
    pub mode: ImportMode,
    pub asset_hash: String,
    pub rating: u8,
    pub flag: Flag,
    pub source: SourceInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_baseline: Option<crate::RawDevelopment>,
    pub initial_revision: Uuid,
    pub current_revision: Uuid,
}

impl Photo {
    pub(crate) fn development<'a>(
        &'a self,
        revision_development: Option<&'a crate::RawDevelopment>,
    ) -> Option<&'a crate::RawDevelopment> {
        revision_development.or(self.raw_baseline.as_ref())
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Sort {
    #[default]
    Imported,
    Name,
    Rating,
    CaptureTime,
    Flag,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct PhotoQuery {
    pub min_rating: Option<u8>,
    pub flag: Option<Flag>,
    pub sort: Sort,
    pub descending: bool,
    #[schemars(range(min = 1, max = 200))]
    pub limit: u32,
    pub offset: u32,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub offset: u32,
    pub limit: u32,
    pub total: u64,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Adjustment {
    Exposure {
        #[schemars(range(min = -10.0, max = 10.0))]
        ev: f64,
    },
    Crop {
        rect: Rect,
    },
    LensProfile {
        #[serde(default = "operation_version")]
        #[schemars(range(min = 1, max = 1))]
        version: u32,
        profile: LensProfile,
    },
    Geometry {
        #[serde(default = "operation_version")]
        #[schemars(range(min = 1, max = 1))]
        version: u32,
        parameters: Composition,
    },
    Photographic {
        #[serde(default = "operation_version")]
        #[schemars(range(min = 1, max = 2))]
        version: u32,
        parameters: Photographic,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mask: Option<crate::Mask>,
    },
    Retouch {
        #[serde(default = "operation_version")]
        #[schemars(range(min = 1, max = 2))]
        /// Version 2 is available for clone, heal and inpaint.
        version: u32,
        parameters: crate::Retouch,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        masks: Option<crate::LocalMask>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group: Option<Uuid>,
    },
    ExternalPatch {
        #[serde(default = "operation_version")]
        #[schemars(range(min = 1, max = 1))]
        version: u32,
        parameters: crate::ExternalPatch,
    },
    Localized {
        #[serde(default = "operation_version")]
        #[schemars(range(min = 1, max = 2))]
        version: u32,
        parameters: Photographic,
        masks: crate::LocalMask,
    },
}

impl Adjustment {
    // Checks that do not need a photo or the result of earlier edits.
    pub(crate) fn validate_parameters(&self, strength: f64) -> Result<()> {
        if !(0.0..=1.0).contains(&strength) {
            return Err(Error::new(
                ErrorCode::InvalidGraph,
                "strength must be between 0 and 1",
            ));
        }
        match self {
            Self::Exposure { ev } if !(-10.0..=10.0).contains(ev) => Err(Error::new(
                ErrorCode::InvalidGraph,
                "exposure must be between -10 and 10 EV",
            )),
            Self::Exposure { .. } | Self::Crop { .. } => Ok(()),
            Self::LensProfile { version, profile } => {
                validate_operation_version(*version, "lens profile")?;
                profile.validate()
            }
            Self::Geometry {
                version,
                parameters,
            } => {
                validate_operation_version(*version, "geometry")?;
                parameters.validate()
            }
            Self::Retouch {
                version,
                parameters,
                masks,
                ..
            } => {
                let supported_version = match *version {
                    2 => parameters.is_repair() || parameters.is_liquify(),
                    3 => parameters.is_repair(),
                    _ => false,
                };
                if !supported_version {
                    validate_operation_version(*version, "retouch")?;
                }
                if *version != 2
                    && matches!(
                        parameters,
                        crate::Retouch::Liquify {
                            constraints: Some(_),
                            ..
                        }
                    )
                {
                    return Err(Error::new(
                        ErrorCode::InvalidArgument,
                        "liquify constraints require retouch version 2",
                    ));
                }
                if parameters.donor_masks().is_some() && *version < 2 {
                    return Err(Error::new(
                        ErrorCode::InvalidArgument,
                        "donor masks require retouch version 2 or 3",
                    ));
                }
                if *version != 3
                    && parameters
                        .strokes()
                        .any(|s| s.path.iter().any(|p| p.radius.is_some()))
                {
                    return Err(Error::new(
                        ErrorCode::InvalidArgument,
                        "local path radii require retouch version 3",
                    ));
                }
                if *version == 3 && parameters.strokes().any(|s| s.brush.radius > 8.0) {
                    return Err(Error::new(
                        ErrorCode::InvalidArgument,
                        "strand repair supports brush radii up to 8 source pixels",
                    ));
                }
                if let Some(masks) = masks {
                    masks.validate()?;
                }
                parameters.validate(masks.as_ref())
            }
            Self::ExternalPatch {
                version,
                parameters,
            } => {
                validate_photographic_version(*version, "external patch")?;
                parameters.validate(*version)
            }
            Self::Localized {
                version,
                parameters,
                masks,
            } => {
                validate_photographic_version(*version, "localized")?;
                parameters.validate_version(*version)?;
                masks.validate()
            }
            Self::Photographic {
                version,
                parameters,
                mask,
            } => {
                validate_photographic_version(*version, "photographic")?;
                parameters.validate_version(*version)?;
                if let Some(mask) = mask {
                    mask.validate()?;
                }
                Ok(())
            }
        }
    }
}

fn validate_photographic_version(version: u32, operation: &str) -> Result<()> {
    if version == 2 {
        return Ok(());
    }
    validate_operation_version(version, operation)
}

fn validate_operation_version(version: u32, operation: &str) -> Result<()> {
    if version != operation_version() {
        return Err(Error::new(
            ErrorCode::Unsupported,
            format!("{operation} operation version {version} is unsupported"),
        ));
    }
    Ok(())
}

const fn operation_version() -> u32 {
    1
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct SpatialAnchor {
    pub stage: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_revision: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_stage_key: Option<String>,
    pub transform_id: String,
    pub source_window: Rect,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_unit_to_source: Option<Homography>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lens: Option<LensMapping>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct Operation {
    pub id: Uuid,
    pub enabled: bool,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub strength: f64,
    pub adjustment: Adjustment,
    pub anchor: Option<SpatialAnchor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<crate::PresetBinding>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct Graph {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_develop: Option<crate::RawDevelopment>,
    pub operations: Vec<Operation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preset_removals: Vec<crate::PresetBinding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub styles: Vec<crate::StyleGroup>,
}

impl Default for Graph {
    fn default() -> Self {
        Self {
            version: GRAPH_VERSION,
            raw_develop: None,
            operations: Vec::new(),
            preset_removals: Vec::new(),
            styles: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct Revision {
    pub id: Uuid,
    pub photo_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub created_at: i64,
    pub graph: Graph,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Edit {
    Add {
        adjustment: Adjustment,
        strength: f64,
        index: Option<usize>,
    },
    Update {
        id: Uuid,
        adjustment: Option<Adjustment>,
        strength: Option<f64>,
        enabled: Option<bool>,
    },
    Move {
        id: Uuid,
        index: usize,
    },
    Remove {
        id: Uuid,
    },
}

impl Edit {
    pub(crate) fn validate_numbers(&self) -> Result<()> {
        let (adjustment, strength) = match self {
            Self::Add {
                adjustment,
                strength,
                ..
            } => (Some(adjustment), Some(*strength)),
            Self::Update {
                adjustment,
                strength,
                ..
            } => (adjustment.as_ref(), *strength),
            _ => return Ok(()),
        };
        let valid_adjustment = match adjustment {
            Some(Adjustment::Exposure { ev }) => ev.is_finite(),
            Some(Adjustment::LensProfile { profile, .. }) => {
                profile.validate()?;
                true
            }
            Some(Adjustment::Geometry { parameters, .. }) => {
                parameters.validate()?;
                true
            }
            Some(
                Adjustment::Photographic { parameters, .. }
                | Adjustment::Localized { parameters, .. },
            ) => {
                parameters.validate()?;
                true
            }
            Some(Adjustment::Crop { rect }) => [rect.x, rect.y, rect.width, rect.height]
                .into_iter()
                .all(f64::is_finite),
            Some(value @ (Adjustment::Retouch { .. } | Adjustment::ExternalPatch { .. })) => {
                value.validate_parameters(strength.unwrap_or(1.0))?;
                true
            }
            None => true,
        };
        if !valid_adjustment || strength.is_some_and(|value| !value.is_finite()) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "operation parameters must be finite",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Navigation {
    Undo,
    Redo,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
#[serde(tag = "type", content = "id", rename_all = "snake_case")]
pub enum Selection {
    #[default]
    Current,
    Original,
    Revision(Uuid),
}

impl FromStr for Selection {
    type Err = Error;
    fn from_str(value: &str) -> Result<Self> {
        match value {
            "current" => Ok(Self::Current),
            "original" => Ok(Self::Original),
            id => id.parse().map(Self::Revision).map_err(|_| {
                Error::new(
                    ErrorCode::InvalidArgument,
                    "use current, original, or a revision UUID",
                )
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct PixelRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl From<PixelRegion> for Rect {
    fn from(value: PixelRegion) -> Self {
        Self {
            x: value.x.into(),
            y: value.y.into(),
            width: value.width.into(),
            height: value.height.into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct RenderTarget {
    pub photo_id: Uuid,
    pub revision_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bypass_operation: Option<Uuid>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RenderKind {
    Single {
        target: RenderTarget,
        roi: Option<PixelRegion>,
        max_edge: Option<u32>,
    },
    Clipping {
        target: RenderTarget,
        max_edge: u32,
    },
    Compare {
        before: RenderTarget,
        after: RenderTarget,
        max_edge: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        roi: Option<PixelRegion>,
    },
    FlyawayEvidence {
        set: Uuid,
        version: u32,
        target: RenderTarget,
        candidates: Vec<crate::FlyawayCandidate>,
        roi: Option<PixelRegion>,
    },
    BlemishEvidence {
        set: Uuid,
        #[serde(default = "operation_version")]
        version: u32,
        target: RenderTarget,
        spots: Vec<crate::BlemishCandidate>,
        roi: Option<PixelRegion>,
    },
    RetouchEvidence {
        target: RenderTarget,
        operation: Uuid,
        view: crate::RetouchView,
        roi: Option<PixelRegion>,
    },
    MaskEvidence {
        mask: Uuid,
        roi: Option<PixelRegion>,
        transparent: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        boundary: bool,
    },
    EffectiveMask {
        target: RenderTarget,
        operation: Uuid,
        roi: Option<PixelRegion>,
        transparent: bool,
    },
    SubjectEvidence {
        analysis: Uuid,
        roi: Option<PixelRegion>,
        max_edge: Option<u32>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        semantic: bool,
    },
    MaskContact {
        masks: Vec<Uuid>,
        columns: u32,
        cell: u32,
    },
    Contact {
        targets: Vec<RenderTarget>,
        columns: u32,
        cell: u32,
    },
    StyleComparison {
        style: Uuid,
        targets: Vec<RenderTarget>,
        strengths: Vec<f64>,
        roi: Option<PixelRegion>,
        cell: u32,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputFormat {
    Png,
    Jpeg,
    Tiff,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct RenderPlan {
    pub kind: RenderKind,
    pub path: PathBuf,
    pub format: OutputFormat,
    pub quality: u8,
    #[serde(default, skip_serializing_if = "crate::ExportOptions::is_default")]
    pub options: crate::ExportOptions,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct SelectionEvidence {
    pub masks: Vec<Uuid>,
    pub analyses: Vec<Uuid>,
    pub operation: Option<Uuid>,
    pub legend: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RetouchEvidence {
    Operation {
        photo_id: Uuid,
        revision_id: Uuid,
        operation_id: Uuid,
        version: u32,
        view: crate::RetouchView,
    },
    Flyaways {
        photo_id: Uuid,
        revision_id: Uuid,
        set_id: Uuid,
        version: u32,
    },
    Blemishes {
        photo_id: Uuid,
        revision_id: Uuid,
        set_id: Uuid,
        version: u32,
    },
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct Artifact {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub format: OutputFormat,
    pub bits_per_sample: u8,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub draft_thumbnail: bool,
    pub color_interpretation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icc_blake3: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub metadata_fields: Vec<String>,
    pub mappings: Vec<Mapping>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<SelectionEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retouch: Option<RetouchEvidence>,
    pub blake3: String,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Running,
    Prepared,
    Succeeded,
    Failed,
    Canceled,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct Job {
    pub id: Uuid,
    pub status: JobStatus,
    pub plan: RenderPlan,
    pub attempt: u32,
    pub created_at: i64,
    pub updated_at: i64,
    pub artifact: Option<Artifact>,
    pub error: Option<Error>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ProjectInfo {
    pub id: Uuid,
    pub path: PathBuf,
    pub schema_version: u32,
    pub photos: u64,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct Validation {
    pub project: ProjectInfo,
    pub checked_sources: u64,
    #[serde(default)]
    pub checked_references: u64,
    pub checked_revisions: u64,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct Diagnostics {
    pub platform: String,
    pub sqlite: String,
    pub little_cms: String,
    pub render_threads: usize,
    pub libheif: Option<String>,
    pub memory_budget_mib: Option<u64>,
    pub cache_budget_mib: Option<u64>,
    pub stage_budget_mib: Option<u64>,
    pub rawtherapee_path: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Geometry {
    pub(crate) window: Rect,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) source_transform: Option<Homography>,
    pub(crate) original_aspect: f64,
    pub(crate) source_size: (u32, u32),
    pub(crate) lens: Option<RadialMap>,
}

impl Geometry {
    pub(crate) fn unit_to_source(self) -> Homography {
        self.source_transform.map_or_else(
            || Homography::rect(self.window),
            |map| map.multiply(Homography::rect(Rect::image(self.width, self.height))),
        )
    }

    pub(crate) fn lens_mapping(self, unit_to_corrected: Homography) -> Option<LensMapping> {
        self.lens.map(|corrected_to_source| LensMapping {
            unit_to_corrected,
            corrected_to_source,
        })
    }

    pub(crate) fn pixels_to_source(self) -> Result<Homography> {
        if let Some(map) = self.source_transform {
            return Ok(map);
        }
        Ok(self
            .unit_to_source()
            .multiply(Homography::rect(Rect::image(self.width, self.height)).inverse()?))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Stage {
    pub(crate) geometry: Geometry,
    pub(crate) key: String,
    pub(crate) transform_id: String,
    pub(crate) step: Option<Homography>,
    pub(crate) deformation_key: Option<String>,
}

pub(crate) fn base_stage(photo: &Photo, raw_develop: Option<&crate::RawDevelopment>) -> Stage {
    let (width, height) = (photo.source.width, photo.source.height);
    let source_key = photo.development(raw_develop).map_or_else(
        || photo.asset_hash.clone(),
        |development| {
            let identity = format!(
                "{}/{}",
                development.dependency_blake3, development.tiff_blake3
            );
            blake3::hash(identity.as_bytes()).to_string()
        },
    );
    let key = format!("r2-linear-rec2020-f32-v1-{source_key}");
    Stage {
        geometry: Geometry {
            window: Rect::image(width, height),
            width,
            height,
            source_transform: None,
            original_aspect: f64::from(width) / f64::from(height),
            source_size: (width, height),
            lens: None,
        },
        step: None,
        deformation_key: None,
        transform_id: geometry_key(Rect::image(width, height), width, height),
        key,
    }
}

fn geometry_key(window: Rect, width: u32, height: u32) -> String {
    let text = format!("source-oriented-v1/{window:?}/{width}/{height}");
    blake3::hash(text.as_bytes()).to_hex().to_string()
}

fn operation_stage(previous: &Stage, op: &Operation, strength: f64) -> Result<Stage> {
    op.adjustment.validate_parameters(op.strength)?;
    let mut active = op.enabled && strength > 0.0;
    let mut stage = previous.clone();
    stage.step = None;
    match &op.adjustment {
        Adjustment::Crop { rect } => {
            let anchor = op.anchor.as_ref().ok_or_else(|| {
                Error::new(
                    ErrorCode::InvalidGraph,
                    "crop is missing its creation transform",
                )
            })?;
            if !rect.fits(anchor.source_window) || rect.width < 1.0 || rect.height < 1.0 {
                return Err(Error::new(
                    ErrorCode::InvalidGraph,
                    "crop needs at least one source pixel per side and must fit its creation stage",
                ));
            }
            if active {
                if previous.geometry.source_transform.is_some() || previous.geometry.lens.is_some()
                {
                    return Err(Error::new(
                        ErrorCode::InvalidGraph,
                        "source-aligned crop requires an unwarped grid; use geometry aspect after lens or projective correction",
                    ));
                }
                if !rect.fits(previous.geometry.window) {
                    return Err(Error::new(
                        ErrorCode::InvalidGraph,
                        format!("crop {} falls outside its upstream image", op.id),
                    ));
                }
                let window = previous.geometry.window.blend(*rect, op.strength);
                let width = window.width.round() as u32;
                let height = window.height.round() as u32;
                stage.geometry = Geometry {
                    window,
                    width,
                    height,
                    ..previous.geometry
                };
                stage.transform_id = geometry_key(window, width, height);
            }
        }
        Adjustment::Exposure { ev } => active &= *ev != 0.0,
        Adjustment::LensProfile { profile, .. } => {
            if active {
                let g = previous.geometry;
                if g.lens.is_some()
                    || g.source_transform.is_some()
                    || (g.width, g.height) != g.source_size
                    || g.window != Rect::image(g.width, g.height)
                {
                    return Err(Error::new(
                        ErrorCode::InvalidGraph,
                        "one active lens correction must run on the full grid before crop and geometry",
                    ));
                }
                let map = profile.map(g.width, g.height, op.strength)?;
                stage.geometry.lens = Some(map);
                let text = format!("source-oriented-lens-v1/{map:?}/{}/{}", g.width, g.height);
                stage.transform_id = blake3::hash(text.as_bytes()).to_hex().to_string();
            }
        }
        Adjustment::Geometry { parameters, .. } => {
            if active {
                if op.strength != 1.0 {
                    return Err(Error::new(
                        ErrorCode::InvalidGraph,
                        "geometry requires strength 1 or 0",
                    ));
                }
                let upstream = previous.geometry;
                let mut effective = parameters.clone();
                if let Some(points) = &mut effective.rectify_quad {
                    let anchor = op.anchor.as_ref().ok_or_else(|| {
                        Error::new(
                            ErrorCode::InvalidGraph,
                            "four-point rectification requires a creation anchor",
                        )
                    })?;
                    if anchor.transform_id != previous.transform_id {
                        let from = anchor
                            .stage_unit_to_source
                            .unwrap_or_else(|| Homography::rect(anchor.source_window));
                        let to = upstream.unit_to_source();
                        for point in points {
                            let source_point = if let Some(lens) = anchor.lens {
                                lens.to_source(*point)?
                            } else {
                                from.map(*point)?
                            };
                            let mapped = if let Some(lens) = upstream.lens_mapping(to) {
                                lens.source_to_unit(source_point)?
                            } else {
                                to.inverse()?.map(source_point)?
                            };
                            let snap = |value: f64| {
                                if value.abs() < 1e-12 {
                                    0.0
                                } else if (value - 1.0).abs() < 1e-12 {
                                    1.0
                                } else {
                                    value
                                }
                            };
                            *point = Point {
                                x: snap(mapped.x),
                                y: snap(mapped.y),
                            };
                        }
                    }
                }
                let (step, width, height) =
                    effective.step(upstream.width, upstream.height, upstream.original_aspect)?;
                if step == Homography::IDENTITY
                    && (width, height) == (upstream.width, upstream.height)
                {
                    active = false;
                } else {
                    let map = upstream.pixels_to_source()?.multiply(step);
                    let window = map.bounds(f64::from(width), f64::from(height))?;
                    stage.geometry = Geometry {
                        window,
                        width,
                        height,
                        source_transform: Some(map),
                        ..upstream
                    };
                    stage.step = Some(step);
                    let text = if let Some(lens) = upstream.lens {
                        format!("source-oriented-lens-v1/{map:?}/{width}/{height}/{lens:?}")
                    } else {
                        format!("source-oriented-projective-v1/{map:?}/{width}/{height}")
                    };
                    stage.transform_id = blake3::hash(text.as_bytes()).to_hex().to_string();
                }
            }
        }
        Adjustment::Retouch {
            parameters: crate::Retouch::Liquify { strokes, .. },
            ..
        } if active => {
            if strokes
                .iter()
                .any(|s| s.stroke.enabled && s.stroke.strength > 0.0)
            {
                let key =
                    serde_json::to_vec(&(&previous.transform_id, &op.adjustment, op.strength))?;
                stage.transform_id = blake3::hash(&key).to_hex().to_string();
                stage.deformation_key = Some(stage.transform_id.clone());
            }
        }
        Adjustment::Retouch { .. } | Adjustment::ExternalPatch { .. } => {}
        Adjustment::Photographic { parameters, .. } | Adjustment::Localized { parameters, .. } => {
            active &= !parameters.neutral()
        }
    }
    if active {
        let mut hash = blake3::Hasher::new();
        hash.update(previous.key.as_bytes());
        hash.update(&serde_json::to_vec(&(&op.adjustment, strength))?);
        if matches!(&op.adjustment, Adjustment::Retouch { parameters, .. }
            if parameters.harmonization().is_some())
        {
            hash.update(b"harmonize-v2-continuous-limit");
        }
        if let Some(step) = stage.step {
            // Old geometry caches could contain extra resampling across a neutral edit.
            hash.update(b"geometry-fusion-v2");
            hash.update(&serde_json::to_vec(&step)?);
        }
        stage.key = hash.finalize().to_hex().to_string();
    }
    Ok(stage)
}

pub(crate) fn stages(photo: &Photo, graph: &Graph) -> Result<Vec<Stage>> {
    if graph.version != GRAPH_VERSION {
        return Err(Error::new(
            ErrorCode::Unsupported,
            format!("graph version {} is unsupported", graph.version),
        ));
    }
    let mut stages = Vec::with_capacity(graph.operations.len() + 1);
    if let Some(development) = &graph.raw_develop {
        if photo.raw_baseline.is_none() {
            return Err(Error::new(
                ErrorCode::InvalidGraph,
                "RAW development requires a RAW source",
            ));
        }
        if development
            .source_format
            .as_deref()
            .is_some_and(|format| format != photo.source.format)
        {
            return Err(Error::new(
                ErrorCode::InvalidGraph,
                "RAW development identifies a different source format",
            ));
        }
        development.validate(&photo.asset_hash, photo.source.width, photo.source.height)?;
    }
    graph.validate_styles()?;
    let mut stage = base_stage(photo, graph.raw_develop.as_ref());
    stages.push(stage.clone());
    for op in &graph.operations {
        stage = operation_stage(&stage, op, graph.operation_strength(op))?;
        stages.push(stage.clone());
    }
    Ok(stages)
}

impl Graph {
    pub(crate) fn edit(&mut self, photo: &Photo, source_revision: Uuid, edit: Edit) -> Result<()> {
        let locate = |ops: &[Operation], id| {
            ops.iter().position(|op| op.id == id).ok_or_else(|| {
                Error::new(ErrorCode::NotFound, format!("operation {id} was not found"))
            })
        };
        let anchor = |ops: &[Operation],
                      index,
                      adjustment: &Adjustment|
         -> Result<Option<SpatialAnchor>> {
            if !matches!(
                adjustment,
                Adjustment::Crop { .. } | Adjustment::Geometry { .. } | Adjustment::Retouch { .. }
            ) {
                return Ok(None);
            }
            let stage = ops[..index]
                .iter()
                .try_fold(base_stage(photo, self.raw_develop.as_ref()), |stage, op| {
                    operation_stage(&stage, op, self.operation_strength(op))
                })?;
            let retouch = if let Adjustment::Retouch { parameters, .. } = adjustment {
                crate::retouch::check_grid(parameters, &stage)?;
                true
            } else {
                false
            };
            Ok(Some(SpatialAnchor {
                stage: index,
                source_revision: retouch.then_some(source_revision),
                input_stage_key: retouch.then_some(stage.key),
                transform_id: stage.transform_id,
                source_window: stage.geometry.window,
                stage_unit_to_source: stage
                    .geometry
                    .source_transform
                    .filter(|_| stage.geometry.lens.is_none())
                    .map(|_| stage.geometry.unit_to_source()),
                lens: stage.geometry.lens_mapping(stage.geometry.unit_to_source()),
            }))
        };
        match edit {
            Edit::Add {
                adjustment,
                strength,
                index,
            } => {
                let index = index.unwrap_or(self.operations.len());
                if index > self.operations.len() {
                    return Err(Error::new(
                        ErrorCode::InvalidArgument,
                        "insertion index is out of range",
                    ));
                }
                let op = Operation {
                    id: Uuid::new_v4(),
                    enabled: true,
                    preset: None,
                    strength,
                    anchor: anchor(&self.operations, index, &adjustment)?,
                    adjustment,
                };
                self.operations.insert(index, op);
            }
            Edit::Update {
                id,
                adjustment,
                strength,
                enabled,
            } => {
                let index = locate(&self.operations, id)?;
                let new_anchor = adjustment
                    .as_ref()
                    .map(|value| anchor(&self.operations, index, value))
                    .transpose()?;
                let op = &mut self.operations[index];
                if let Some(binding) = &mut op.preset {
                    binding.overridden = true;
                }
                if let Some(value) = adjustment {
                    op.adjustment = value;
                }
                if let Some(value) = new_anchor {
                    op.anchor = value;
                }
                if let Some(value) = strength {
                    op.strength = value;
                }
                if let Some(value) = enabled {
                    op.enabled = value;
                }
            }
            Edit::Move { id, index } => {
                let from = locate(&self.operations, id)?;
                if index >= self.operations.len() {
                    return Err(Error::new(
                        ErrorCode::InvalidArgument,
                        "destination index is out of range",
                    ));
                }
                let mut op = self.operations.remove(from);
                if let Some(binding) = &mut op.preset {
                    binding.overridden = true;
                }
                self.operations.insert(index, op);
            }
            Edit::Remove { id } => {
                let op = self.operations.remove(locate(&self.operations, id)?);
                if let Some(binding) = op.preset {
                    self.preset_removals.push(binding);
                }
            }
        }
        stages(photo, self)?;
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RenderInput {
    Single {
        photo: String,
        selection: Selection,
        roi: Option<PixelRegion>,
        max_edge: Option<u32>,
    },
    OperationComparison {
        photo: String,
        selection: Selection,
        operation: Uuid,
        max_edge: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        roi: Option<PixelRegion>,
    },
    Clipping {
        photo: String,
        selection: Selection,
        max_edge: u32,
    },
    Compare {
        photo: String,
        before: Selection,
        after: Selection,
        max_edge: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        roi: Option<PixelRegion>,
    },
    FlyawayEvidence {
        set: Uuid,
        roi: Option<PixelRegion>,
    },
    BlemishEvidence {
        set: Uuid,
        roi: Option<PixelRegion>,
    },
    RetouchEvidence {
        photo: String,
        selection: Selection,
        operation: Uuid,
        view: crate::RetouchView,
        roi: Option<PixelRegion>,
    },
    MaskEvidence {
        mask: Uuid,
        roi: Option<PixelRegion>,
        transparent: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        boundary: bool,
    },
    EffectiveMask {
        photo: String,
        selection: Selection,
        operation: Uuid,
        roi: Option<PixelRegion>,
        transparent: bool,
    },
    SubjectEvidence {
        analysis: Uuid,
        roi: Option<PixelRegion>,
        max_edge: Option<u32>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        semantic: bool,
    },
    MaskContact {
        masks: Vec<Uuid>,
        columns: u32,
        cell: u32,
    },
    Contact {
        photos: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sort: Option<Sort>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        descending: bool,
        selection: Selection,
        columns: u32,
        cell: u32,
    },
    StyleComparison {
        style: Uuid,
        targets: Vec<crate::StyleRenderTarget>,
        strengths: Vec<f64>,
        roi: Option<PixelRegion>,
        cell: u32,
    },
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct RenderRequest {
    pub input: RenderInput,
    pub path: PathBuf,
    pub format: OutputFormat,
    pub quality: u8,
    #[serde(default, skip_serializing_if = "crate::ExportOptions::is_default")]
    pub options: crate::ExportOptions,
}
