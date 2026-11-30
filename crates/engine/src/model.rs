use std::{collections::BTreeMap, path::PathBuf, str::FromStr};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Error, ErrorCode, Result};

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
}

impl Mapping {
    pub(crate) fn set_artifact_transform_id(&mut self) {
        let definition = format!(
            "source-oriented-affine-v1/{:?}/{:?}",
            self.artifact, self.source
        );
        self.transform_id = blake3::hash(definition.as_bytes()).to_hex().to_string();
    }

    pub fn map(&self, point: Point, to_source: bool) -> Result<Point> {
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

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct SourceInfo {
    pub format: String,
    pub encoded_width: u32,
    pub encoded_height: u32,
    pub width: u32,
    pub height: u32,
    pub exif_orientation: u8,
    pub bits_per_sample: u8,
    pub sample_type: String,
    pub alpha: String,

    pub icc_blake3: Option<String>,
    pub icc_description: Option<String>,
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
    pub initial_revision: Uuid,
    pub current_revision: Uuid,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Sort {
    #[default]
    Imported,
    Name,
    Rating,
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

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Adjustment {
    Exposure {
        #[schemars(range(min = -10.0, max = 10.0))]
        ev: f64,
    },
    Crop {
        rect: Rect,
    },
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct SpatialAnchor {
    pub stage: usize,
    pub transform_id: String,
    pub source_window: Rect,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct Operation {
    pub id: Uuid,
    pub enabled: bool,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub strength: f64,
    pub adjustment: Adjustment,
    pub anchor: Option<SpatialAnchor>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct Graph {
    pub version: u32,
    pub operations: Vec<Operation>,
}

impl Default for Graph {
    fn default() -> Self {
        Self {
            version: GRAPH_VERSION,
            operations: Vec::new(),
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
            } => (Some(*adjustment), Some(*strength)),
            Self::Update {
                adjustment,
                strength,
                ..
            } => (*adjustment, *strength),
            _ => return Ok(()),
        };
        let valid_adjustment = match adjustment {
            Some(Adjustment::Exposure { ev }) => ev.is_finite(),
            Some(Adjustment::Crop { rect }) => [rect.x, rect.y, rect.width, rect.height]
                .into_iter()
                .all(f64::is_finite),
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

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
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
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RenderKind {
    Single {
        target: RenderTarget,
        roi: Option<PixelRegion>,
        max_edge: Option<u32>,
    },
    Compare {
        before: RenderTarget,
        after: RenderTarget,
        max_edge: u32,
    },
    Contact {
        targets: Vec<RenderTarget>,
        columns: u32,
        cell: u32,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputFormat {
    Png,
    Jpeg,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct RenderPlan {
    pub kind: RenderKind,
    pub path: PathBuf,
    pub format: OutputFormat,
    pub quality: u8,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct Artifact {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub format: OutputFormat,
    pub bits_per_sample: u8,
    pub color_interpretation: String,
    pub mappings: Vec<Mapping>,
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
    pub checked_revisions: u64,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct Diagnostics {
    pub platform: String,
    pub sqlite: String,
    pub little_cms: String,
    pub render_threads: usize,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Geometry {
    pub(crate) window: Rect,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

#[derive(Clone, Debug)]
pub(crate) struct Stage {
    pub(crate) geometry: Geometry,
    pub(crate) key: String,
    pub(crate) transform_id: String,
}

pub(crate) fn base_stage(photo: &Photo) -> Stage {
    let (width, height) = (photo.source.width, photo.source.height);
    let key = format!("r1-linear-srgb-f32-v1-{}", photo.asset_hash);
    Stage {
        geometry: Geometry {
            window: Rect::image(width, height),
            width,
            height,
        },
        transform_id: geometry_key(Rect::image(width, height), width, height),
        key,
    }
}

fn geometry_key(window: Rect, width: u32, height: u32) -> String {
    let text = format!("source-oriented-v1/{window:?}/{width}/{height}");
    blake3::hash(text.as_bytes()).to_hex().to_string()
}

pub(crate) fn operation_stage(previous: &Stage, op: &Operation) -> Result<Stage> {
    if !op.strength.is_finite() || !(0.0..=1.0).contains(&op.strength) {
        return Err(Error::new(
            ErrorCode::InvalidGraph,
            "strength must be between 0 and 1",
        ));
    }
    let active = op.enabled && op.strength > 0.0;
    let mut stage = previous.clone();
    match op.adjustment {
        Adjustment::Exposure { ev } if !ev.is_finite() || !(-10.0..=10.0).contains(&ev) => {
            return Err(Error::new(
                ErrorCode::InvalidGraph,
                "exposure must be between -10 and 10 EV",
            ));
        }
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
                if !rect.fits(previous.geometry.window) {
                    return Err(Error::new(
                        ErrorCode::InvalidGraph,
                        format!("crop {} falls outside its upstream image", op.id),
                    ));
                }
                let window = previous.geometry.window.blend(rect, op.strength);
                let width = window.width.round() as u32;
                let height = window.height.round() as u32;
                stage.geometry = Geometry {
                    window,
                    width,
                    height,
                };
                stage.transform_id = geometry_key(window, width, height);
            }
        }
        Adjustment::Exposure { .. } => {}
    }
    if active {
        let mut hash = blake3::Hasher::new();
        hash.update(previous.key.as_bytes());
        hash.update(&serde_json::to_vec(&(op.adjustment, op.strength))?);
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
    let mut stage = base_stage(photo);
    stages.push(stage.clone());
    for op in &graph.operations {
        stage = operation_stage(&stage, op)?;
        stages.push(stage.clone());
    }
    Ok(stages)
}

impl Graph {
    pub(crate) fn edit(&mut self, photo: &Photo, edit: Edit) -> Result<()> {
        let locate = |ops: &[Operation], id| {
            ops.iter().position(|op| op.id == id).ok_or_else(|| {
                Error::new(ErrorCode::NotFound, format!("operation {id} was not found"))
            })
        };
        let anchor = |ops: &[Operation], index, adjustment| -> Result<Option<SpatialAnchor>> {
            if !matches!(adjustment, Adjustment::Crop { .. }) {
                return Ok(None);
            }
            let stage = ops[..index]
                .iter()
                .try_fold(base_stage(photo), |stage, op| operation_stage(&stage, op))?;
            Ok(Some(SpatialAnchor {
                stage: index,
                transform_id: stage.transform_id,
                source_window: stage.geometry.window,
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
                    strength,
                    adjustment,
                    anchor: anchor(&self.operations, index, adjustment)?,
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
                    .map(|value| anchor(&self.operations, index, value))
                    .transpose()?;
                let op = &mut self.operations[index];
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
                let op = self.operations.remove(from);
                self.operations.insert(index, op);
            }
            Edit::Remove { id } => {
                self.operations.remove(locate(&self.operations, id)?);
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
    Compare {
        photo: String,
        before: Selection,
        after: Selection,
        max_edge: u32,
    },
    Contact {
        photos: Vec<String>,
        selection: Selection,
        columns: u32,
        cell: u32,
    },
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct RenderRequest {
    pub input: RenderInput,
    pub path: PathBuf,
    pub format: OutputFormat,
    pub quality: u8,
}
