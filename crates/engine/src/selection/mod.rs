mod boundary;
mod evaluate;
mod storage;

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{CoordinateSystem, Error, ErrorCode, PixelRegion, Point, Rect, Result, Selection};

pub(crate) use storage::{
    MaskSnapshot, boundary_signal, check_local, check_photo, load, mask_in, mask_mapping,
    recipe_in, sample, sample_local, sample_local_at, sample_local_region, statistics,
    validate_local_refs, verify_asset,
};
pub(crate) use storage::{named_mask_in, store_selection};

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SelectionDefinition {
    Rectangle {
        rect: Rect,
    },
    Ellipse {
        rect: Rect,
        #[schemars(
            description = "Clockwise degrees about the rectangle center in the oriented source grid."
        )]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rotation_degrees: Option<f64>,
        #[schemars(
            description = "Outward transition from full coverage at the ellipse to zero this many source pixels away."
        )]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(range(min = 0.0))]
        feather_px: Option<f64>,
    },
    Polygon {
        points: Vec<Point>,
    },
    Bezier {
        start: Point,
        segments: Vec<Cubic>,
    },
    Brush {
        points: Vec<StrokePoint>,
        settings: BrushSettings,
        base: Option<Uuid>,
        erase: bool,
    },
    Import {
        path: PathBuf,
        channel: MaskChannel,
    },
    Patch {
        #[schemars(description = "Omit to set the coverage outside the imported crop to zero.")]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<Uuid>,
        path: PathBuf,
        channel: MaskChannel,
        roi: PixelRegion,
    },
    Combine {
        operator: MaskOperator,
        inputs: Vec<Uuid>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        preserve: Vec<Uuid>,
    },
    Refine {
        input: Uuid,
        refinement: Refinement,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        replace_manual: bool,
    },
    Color {
        range: ColorRange,
    },
    Flood {
        seed: Point,
        tolerance: f32,
        transition: f32,
    },
    SubjectRegion {
        subject: Uuid,
        region: crate::Region,
        #[serde(default)]
        accept_proposal: bool,
    },
    SceneRegion {
        analysis: Uuid,
        region: crate::Region,
        #[serde(default)]
        accept_proposal: bool,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Cubic {
    pub control1: Point,
    pub control2: Point,
    pub end: Point,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StrokePoint {
    pub x: f64,
    pub y: f64,
    #[serde(default = "full")]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub pressure: f32,
}

const fn full() -> f32 {
    1.0
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BrushSettings {
    #[schemars(range(min = 0.5, max = 4096.0))]
    pub radius: f64,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub hardness: f32,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub opacity: f32,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub flow: f32,
    #[schemars(range(min = 0.05, max = 1.0))]
    pub spacing: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MaskChannel {
    Gray,
    Alpha,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MaskOperator {
    Union,
    Intersection,
    Subtract,
    Exclusive,
    Invert,
}

impl MaskOperator {
    fn blend(self, a: f32, b: f32) -> f32 {
        match self {
            Self::Union => a.max(b),
            Self::Intersection => a.min(b),
            Self::Subtract => (a - b).max(0.0),
            Self::Exclusive => (a - b).abs(),
            Self::Invert => 1.0 - a,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Refinement {
    Dilate {
        #[schemars(range(min = 1, max = 128))]
        radius: u32,
    },
    Erode {
        #[schemars(range(min = 1, max = 128))]
        radius: u32,
    },
    Open {
        #[schemars(range(min = 1, max = 128))]
        radius: u32,
    },
    Close {
        #[schemars(range(min = 1, max = 128))]
        radius: u32,
    },
    Feather {
        #[schemars(range(min = 1, max = 128))]
        radius: u32,
    },
    Smooth {
        #[schemars(range(min = 1, max = 128))]
        radius: u32,
    },
    Components {
        #[schemars(range(min = 0.0, max = 1.0))]
        threshold: f32,
        min_area: u32,
        largest_only: bool,
    },
    FillHoles {
        #[schemars(range(min = 0.0, max = 1.0))]
        threshold: f32,
        max_area: u32,
    },
    Guided {
        #[schemars(range(min = 1, max = 128))]
        radius: u32,
        #[schemars(range(min = 0.000001, max = 1.0))]
        epsilon: f32,
    },
    Boundary {
        profile: BoundaryProfile,
        #[schemars(range(min = 1, max = 64))]
        radius: Option<u32>,
        roi: Option<PixelRegion>,
        preserve: Option<Uuid>,
    },
    EdgeAware {
        #[schemars(range(min = 1, max = 8))]
        radius: u32,
        #[schemars(range(min = 0.001, max = 1.0))]
        color_sigma: f32,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BoundaryProfile {
    Silhouette,
    Skin,
    Clothing,
    Hair,
    Detail,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ColorRange {
    Luminance {
        min: f32,
        max: f32,
        transition: f32,
    },
    Chroma {
        min: f32,
        max: f32,
        transition: f32,
    },
    Hue {
        start: f32,
        end: f32,
        transition: f32,
        min_chroma: f32,
    },
    Samples {
        space: ColorMatchSpace,
        include: Vec<ColorSample>,
        #[serde(default)]
        exclude: Vec<ColorSample>,
        tolerance: f32,
        transition: f32,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorMatchSpace {
    Oklab,
    Srgb,
    LinearRec2020,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ColorSample {
    Point { point: Point },
    Mean { rect: PixelRegion },
    Value { value: [f32; 3] },
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResolveSelection {
    pub definition: SelectionDefinition,
    #[schemars(
        description = "Optional unique name on this photo. An amended selection inherits its name by default."
    )]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub revision: Selection,
    pub stage: Option<usize>,
    pub amend: Option<SelectionVersion>,
    pub expect_revision: Option<Uuid>,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SelectionVersion {
    pub id: Uuid,
    pub version: u32,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct SelectionRecipe {
    pub id: Uuid,
    pub version: u32,
    pub photo_id: Uuid,
    pub definition: SelectionDefinition,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MaskStatus {
    Ready,
    NeedsReview,
    Empty,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
pub struct MaskStage {
    pub revision_id: Uuid,
    pub stage: usize,
    pub stage_key: String,
    pub transform_id: String,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ResolvedMask {
    pub id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub recipe: SelectionVersion,
    pub photo_id: Uuid,
    pub source_blake3: String,
    pub anchor: MaskStage,
    pub color_dependencies: Vec<MaskStage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub semantic_dependencies: Vec<MaskStage>,
    pub dependencies: Vec<Uuid>,
    pub model_analysis: Vec<Uuid>,
    pub coordinate_system: CoordinateSystem,
    pub width: u32,
    pub height: u32,
    pub bounds: Option<PixelRegion>,
    pub nonzero_pixels: u64,
    pub mean_coverage: f64,
    pub asset_blake3: String,
    pub status: MaskStatus,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct MaskInspection {
    pub mask: ResolvedMask,
    pub recipe: SelectionRecipe,
    pub stale_dependencies: Vec<MaskStage>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields, bound(deserialize = "I: Deserialize<'de>"))]
pub struct LocalMask<I = Uuid> {
    pub target: I,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclusions: Vec<I>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protections: Vec<Protection<I>>,
    #[serde(default)]
    pub use_frozen: bool,
    #[serde(default)]
    pub accept_review: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Protection<I = Uuid> {
    pub mask: I,
    pub mode: ProtectionMode,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub strength: f32,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtectionMode {
    Hard,
    Soft,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct MaskExport {
    pub path: PathBuf,
    pub blake3: String,
    pub bit_depth: u8,
    pub mapping: crate::Mapping,
    pub mask: ResolvedMask,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct MaskBoundary {
    pub mask: Uuid,
    pub status: MaskStatus,
    pub mapping: crate::Mapping,
    pub bounds: Option<PixelRegion>,
    pub transition_pixels: u64,
    pub edge_pixels: u64,
    pub tiles: Vec<MaskBoundaryTile>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct MaskBoundaryTile {
    pub roi: PixelRegion,
    pub transition_pixels: u64,
    pub edge_pixels: u64,
}

impl LocalMask {
    pub(crate) fn validate(&self) -> Result<()> {
        if self.exclusions.len() + self.protections.len() > 32
            || self.protections.iter().any(|p| {
                !(0.0..=1.0).contains(&p.strength)
                    || p.mode == ProtectionMode::Hard && p.strength != 1.0
            })
        {
            return Err(argument(
                "local mask supports up to 32 exclusions and protections; hard protection strength must be 1",
            ));
        }
        Ok(())
    }

    pub(crate) fn ids(&self) -> impl Iterator<Item = Uuid> + '_ {
        std::iter::once(self.target)
            .chain(self.exclusions.iter().copied())
            .chain(self.protections.iter().map(|p| p.mask))
    }
}

fn argument(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}
