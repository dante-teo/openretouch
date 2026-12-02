use std::collections::HashSet;

use rayon::prelude::*;
use rusqlite::{Connection, OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Adjustment, Edit, Error, ErrorCode, LocalMask, Mapping, PixelRegion, Point, Project, Rect,
    RenderTarget, Result, Revision, Selection,
    adjustment::oklab,
    color::Raster,
    model::stages,
    project::{check_expected, commit_revision, photo_in, receipt, revision_in, signature},
    selection::mask_in,
};

use super::{
    Area, BlemishRepairMethod, BlemishStatus, Brush, BrushPoint, Coverage, Donor, DonorSource,
    RepairStroke, Retouch, Stroke, brush::distance, invalid, mix, one, pixel, review, rgb, weights,
};

mod detect;
mod reconstruct;
pub use reconstruct::HairQuality;
pub(super) use reconstruct::reconstruct;
pub(super) use reconstruct::{diagnostic, quality};
pub(crate) use reconstruct::{is_residual, ridge_diagnostic};

const DETECTOR_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DetectFlyaways {
    pub masks: LocalMask,
    pub roi: Option<PixelRegion>,
    pub hair: Option<Uuid>,
    pub face: Option<Uuid>,
    pub clothing: Option<Uuid>,
    #[schemars(range(min = 4, max = 96))]
    pub min_length: u32,
    #[schemars(range(min = 0.004, max = 0.18))]
    pub threshold: f32,
    #[schemars(range(min = 1, max = 200))]
    pub limit: usize,
}

impl DetectFlyaways {
    pub(crate) fn context_masks(&self) -> impl Iterator<Item = Uuid> {
        [self.hair, self.face, self.clothing].into_iter().flatten()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FlyawayContext {
    Background,
    Face,
    Clothing,
    Silhouette,
    Hairline,
    HairTexture,
    Unclassified,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StrandPoint {
    #[serde(flatten)]
    pub point: Point,
    /// Estimated or manually specified diameter in native pixels.
    #[schemars(range(min = 1.0, max = 14.0))]
    pub width: f32,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct StrandEvidence {
    pub arc_length_px: f64,
    pub mean_contrast_oklab: f32,
    pub mean_width_px: f32,
    pub direction_agreement: f32,
    pub possible_intentional_strand: bool,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct FlyawayCandidate {
    pub id: Uuid,
    pub status: BlemishStatus,
    pub context: FlyawayContext,
    pub path: Vec<StrandPoint>,
    pub bounds: PixelRegion,
    pub evidence: Option<StrandEvidence>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct FlyawaySet {
    pub id: Uuid,
    pub version: u32,
    pub photo_id: Uuid,
    pub revision_id: Uuid,
    pub stage_key: String,
    pub parameters: DetectFlyaways,
    pub candidates: Vec<FlyawayCandidate>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FlyawayDecision {
    pub candidate: Uuid,
    pub status: BlemishStatus,
    #[schemars(length(min = 2, max = 1024))]
    pub path: Option<Vec<StrandPoint>>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FlyawayRepair {
    pub candidate: Uuid,
    #[serde(default = "reconstruct_method")]
    pub method: BlemishRepairMethod,
    pub donor: Option<Donor>,
    pub masks: Option<LocalMask>,
    pub donor_masks: Option<LocalMask>,
    #[serde(default = "one")]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub strength: f32,
    #[serde(default = "softness")]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub softness: f32,
}

fn reconstruct_method() -> BlemishRepairMethod {
    BlemishRepairMethod::Inpaint
}

fn softness() -> f32 {
    0.25
}

fn bounds(path: &[StrandPoint], size: (u32, u32)) -> Result<PixelRegion> {
    if !(2..=1024).contains(&path.len())
        || path
            .iter()
            .any(|p| !super::in_frame(p.point, size.0, size.1) || !(1.0..=14.0).contains(&p.width))
        || !path
            .windows(2)
            .any(|p| distance(p[0].point, p[1].point) >= 0.25)
    {
        return Err(invalid(
            "strand path requires 2–1024 source points and widths of 1–14 px",
        ));
    }
    let footprint = path
        .iter()
        .filter_map(|p| {
            Area::bounds(
                [p.point].into_iter(),
                f64::from(radius(p.width)) + 0.5,
                size,
            )
        })
        .reduce(Area::union);
    footprint
        .map(Into::into)
        .ok_or_else(|| invalid("empty strand bounds"))
}

fn radius(width: f32) -> f32 {
    // A one-pixel skirt gives partially covered fringe pixels room to blend.
    width * 0.5 + 1.0
}

fn load(db: &Connection, id: Uuid) -> Result<FlyawaySet> {
    let json: String = db
        .query_row(
            "SELECT record FROM flyaway_sets WHERE id=?1",
            [id.to_string()],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| {
            Error::new(
                ErrorCode::NotFound,
                format!("flyaway set {id} was not found"),
            )
        })?;
    Ok(serde_json::from_str(&json)?)
}

impl Project {
    pub fn detect_flyaways(
        &mut self,
        photo: &str,
        selection: &Selection,
        settings: DetectFlyaways,
        request: Option<&str>,
    ) -> Result<FlyawaySet> {
        let key = signature("retouch.hair.detect", &(photo, selection, &settings))?;
        if let Some(saved) = receipt(&self.db, request, &key)? {
            return Ok(saved);
        }
        if !(4..=96).contains(&settings.min_length)
            || !(0.004..=0.18).contains(&settings.threshold)
            || !(1..=200).contains(&settings.limit)
        {
            return Err(invalid(
                "invalid flyaway contrast, minimum length or candidate limit",
            ));
        }
        let photo = self.photo(photo)?;
        let revision = self.revision(&photo.id.to_string(), selection)?;
        let stages = stages(&photo, &revision.graph)?;
        let stage = stages.last().unwrap();
        if !super::native(stage.geometry) || stage.deformation_key.is_some() {
            return Err(invalid(
                "flyaway detection requires the native source grid before nonlinear warps",
            ));
        }
        let size = stage.geometry.source_size;
        settings.masks.validate()?;
        super::check_masks(&self.db, &photo, &settings.masks, &stages)?;
        if settings
            .roi
            .is_some_and(|r| !Rect::from(r).fits(Rect::image(size.0, size.1)))
        {
            return Err(invalid("flyaway ROI must fit the source grid"));
        }
        let local = |id| LocalMask {
            target: id,
            exclusions: vec![],
            protections: vec![],
            use_frozen: false,
            accept_review: false,
        };
        for id in settings.context_masks() {
            super::check_masks(&self.db, &photo, &local(id), &stages)?;
        }
        let area = mask_in(&self.db, settings.masks.target)?
            .bounds
            .map(Area::from)
            .and_then(|mask| {
                settings
                    .roi
                    .map_or(Some(mask), |roi| mask.intersection(roi.into()))
            });
        let id = super::blemish::id(&serde_json::to_vec(&(
            "flyaway",
            DETECTOR_VERSION,
            photo.id,
            revision.id,
            &settings,
        ))?);
        match load(&self.db, id) {
            Ok(_) => return self.mutation(request, &key, |tx| load(tx, id)),
            Err(error) if error.code == ErrorCode::NotFound => {}
            Err(error) => return Err(error),
        }
        let candidates = if let Some(area) = area {
            if area.len() > 4_194_304 {
                return Err(invalid(
                    "flyaway detection supports up to 4194304 search pixels per ROI; select smaller native regions",
                ));
            }
            let sample = area.grow(8, size);
            let frame = u64::from(size.0) * u64::from(size.1);
            crate::resource::check_bytes(24 * frame + 80 * sample.len() as u64)?;
            let coverage = weights(self, Some(&settings.masks), area, size)?;
            let context = [settings.hair, settings.face, settings.clothing].map(|id| {
                id.map(|id| weights(self, Some(&local(id)), sample, size))
                    .transpose()
            });
            let [hair, face, clothing] = context;
            let (input, _) = self.render_prefix_scaled(
                &photo,
                revision.clone(),
                revision.graph.operations.len(),
                None,
            )?;
            detect::select(
                &input,
                &coverage,
                [hair?.as_ref(), face?.as_ref(), clothing?.as_ref()],
                &settings,
                id,
            )?
        } else {
            Vec::new()
        };
        let set = FlyawaySet {
            id,
            version: DETECTOR_VERSION,
            photo_id: photo.id,
            revision_id: revision.id,
            stage_key: stage.key.clone(),
            parameters: settings,
            candidates,
        };
        self.mutation(request, &key, |tx| {
            tx.execute("INSERT OR IGNORE INTO flyaway_sets(id,photo_id,revision_id,record) VALUES (?1,?2,?3,?4)",
                params![id.to_string(), photo.id.to_string(), revision.id.to_string(), serde_json::to_string(&set)?])?;
            load(tx, id)
        })
    }

    pub fn flyaways(&self, set: Uuid) -> Result<FlyawaySet> {
        load(&self.db, set)
    }

    pub fn review_flyaways(
        &mut self,
        id: Uuid,
        decisions: Vec<FlyawayDecision>,
        request: Option<&str>,
    ) -> Result<FlyawaySet> {
        let key = signature("retouch.hair.review", &(id, &decisions))?;
        self.mutation(request, &key, |tx| {
            let mut set = load(tx, id)?;
            let photo = photo_in(tx, &set.photo_id.to_string())?;
            let size = (photo.source.width, photo.source.height);
            let mut seen = HashSet::new();
            if !(1..=200).contains(&decisions.len()) {
                return Err(invalid("provide 1–200 flyaway decisions"));
            }
            for decision in decisions {
                if !seen.insert(decision.candidate) {
                    return Err(invalid("duplicate flyaway decision"));
                }
                let c = set
                    .candidates
                    .iter_mut()
                    .find(|c| c.id == decision.candidate)
                    .ok_or_else(|| {
                        Error::new(
                            ErrorCode::NotFound,
                            format!("unknown flyaway {}", decision.candidate),
                        )
                    })?;
                if let Some(path) = decision.path {
                    c.bounds = bounds(&path, size)?;
                    c.path = path;
                    c.evidence = None;
                }
                c.status = decision.status;
            }
            tx.execute(
                "UPDATE flyaway_sets SET record=?2 WHERE id=?1",
                params![id.to_string(), serde_json::to_string(&set)?],
            )?;
            Ok(set)
        })
    }

    pub fn repair_flyaways(
        &mut self,
        id: Uuid,
        items: Vec<FlyawayRepair>,
        expected: Uuid,
        request: Option<&str>,
    ) -> Result<Revision> {
        let key = signature("retouch.hair.repair", &(id, &items, expected))?;
        self.mutation(request, &key, |tx| {
            let set = load(tx, id)?;
            let photo = photo_in(tx, &set.photo_id.to_string())?;
            check_expected(&photo, Some(expected))?;
            let mut revision = revision_in(tx, photo.id, expected)?;
            if stages(&photo, &revision.graph)?.last().unwrap().key != set.stage_key {
                return Err(Error::new(ErrorCode::StaleRetouch, "review flyaways on the current photo stage"));
            }
            if !(1..=128).contains(&items.len()) {
                return Err(invalid("select 1–128 accepted flyaways"));
            }
            let mut seen = HashSet::new();
            for item in items {
                if !seen.insert(item.candidate) || !(0.0..=1.0).contains(&item.softness) {
                    return Err(invalid("use unique flyaway IDs and softness between 0 and 1"));
                }
                let candidate = set.candidates.iter().find(|c| c.id == item.candidate)
                    .ok_or_else(|| Error::new(ErrorCode::NotFound, format!("unknown flyaway {}", item.candidate)))?;
                if candidate.status != BlemishStatus::Accepted {
                    return Err(review(format!("flyaway {} requires explicit acceptance", candidate.id)));
                }
                let stroke = Stroke {
                    id: candidate.id, enabled: true, strength: item.strength,
                    brush: Brush {
                        radius: candidate.path.iter().map(|p| radius(p.width)).fold(0.5, f32::max),
                        hardness: 1.0 - item.softness, opacity: 1.0, flow: 1.0, spacing: 0.25,
                    },
                    path: candidate.path.iter().map(|p| BrushPoint {
                        point: p.point, pressure: 1.0, radius: Some(radius(p.width)),
                    }).collect(),
                };
                let parameters = match (item.method, item.donor) {
                    (BlemishRepairMethod::Inpaint, None) if item.donor_masks.is_none() => Retouch::Inpaint { mode: super::RepairMode::Strand, strokes: vec![stroke] },
                    (BlemishRepairMethod::Heal, Some(donor)) => Retouch::Heal {
                        mode: super::RepairMode::Strand,
                        source: DonorSource::Input, strokes: vec![RepairStroke { stroke, donor }], donor_masks: item.donor_masks,
                    },
                    (BlemishRepairMethod::Clone, Some(donor @ Donor::Point { .. })) => Retouch::Clone {
                        mode: super::RepairMode::Strand,
                        source: DonorSource::Input, strokes: vec![RepairStroke { stroke, donor }], donor_masks: item.donor_masks,
                    },
                    _ => return Err(invalid("choose point or auto donor for heal, point donor for clone, or no donor or donor masks for inpaint")),
                };
                let masks = item.masks.unwrap_or_else(|| set.parameters.masks.clone());
                let prefix = stages(&photo, &revision.graph)?;
                super::check_masks(tx, &photo, &masks, &prefix)?;
                if let Some(donor_masks) = parameters.donor_masks() {
                    super::check_masks(tx, &photo, donor_masks, &prefix)?;
                }
                let adjustment = Adjustment::Retouch {
                parameters, masks: Some(masks), group: Some(id),
                };
                adjustment.validate_parameters(1.0)?;
                revision.graph.edit(&photo, revision.id, Edit::Add { adjustment, strength: 1.0, index: None })?;
            }
            commit_revision(tx, revision)
        })
    }

    pub(crate) fn flyaway_evidence(
        &self,
        target: &RenderTarget,
        candidates: &[FlyawayCandidate],
        roi: Option<PixelRegion>,
    ) -> Result<(Raster, Vec<Mapping>)> {
        let (mut raster, mapping) = self.render_target(target, roi, None)?;
        let area = roi.map_or(
            Area {
                x: 0,
                y: 0,
                width: raster.width,
                height: raster.height,
            },
            Area::from,
        );
        let size = (area.x + area.width, area.y + area.height);
        for c in candidates {
            let color = match c.status {
                BlemishStatus::Accepted => [0.02, 0.9, 0.15, 1.0],
                BlemishStatus::Rejected => [0.8, 0.1, 0.05, 1.0],
                BlemishStatus::Unreviewed => [0.98, 0.68, 0.02, 1.0],
            };
            let PixelRegion {
                x,
                y,
                width,
                height,
            } = c.bounds;
            let edges = [
                Area {
                    x,
                    y,
                    width,
                    height: 1,
                },
                Area {
                    x,
                    y: y + height - 1,
                    width,
                    height: 1,
                },
                Area {
                    x,
                    y,
                    width: 1,
                    height,
                },
                Area {
                    x: x + width - 1,
                    y,
                    width: 1,
                    height,
                },
            ];
            for edge in edges.into_iter().filter_map(|edge| area.intersection(edge)) {
                for i in 0..edge.len() {
                    let (x, y) = edge.xy(i);
                    let j = area.index(x, y).unwrap();
                    raster.pixels[j] = mix(raster.pixels[j], color, 0.28);
                }
            }
            for segment in c.path.windows(2) {
                let p = segment[0].point;
                let q = segment[1].point;
                let Some(part) =
                    Area::bounds([p, q].into_iter(), 1.5, size).and_then(|s| area.intersection(s))
                else {
                    continue;
                };
                for i in 0..part.len() {
                    let at = part.point(i);
                    let t = (((at.x - p.x) * (q.x - p.x) + (at.y - p.y) * (q.y - p.y))
                        / distance(p, q).powi(2).max(1e-12))
                    .clamp(0.0, 1.0);
                    let center = Point {
                        x: p.x + t * (q.x - p.x),
                        y: p.y + t * (q.y - p.y),
                    };
                    let blend = (1.35 - distance(center, at)).clamp(0.0, 0.8) as f32;
                    let (x, y) = part.xy(i);
                    let k = area.index(x, y).unwrap();
                    raster.pixels[k] = mix(raster.pixels[k], color, blend);
                }
            }
        }
        Ok((raster, vec![mapping]))
    }
}
