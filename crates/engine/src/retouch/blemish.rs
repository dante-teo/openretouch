use rayon::prelude::*;
use rusqlite::{Connection, OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Adjustment, Edit, Error, ErrorCode, LocalMask, Photo, PixelRegion, Point, Project, Rect,
    Result, Revision, Selection,
    adjustment::oklab,
    color::Raster,
    model::stages,
    project::{check_expected, commit_revision, photo_in, receipt, revision_in, signature},
};

use super::{
    Area, Brush, BrushPoint, Coverage, Donor, DonorSource, RepairStroke, Retouch, Stroke, pixel,
    rgb, weights,
};

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DetectBlemishes {
    pub masks: LocalMask,
    pub roi: Option<PixelRegion>,
    #[schemars(range(min = 2, max = 32))]
    pub max_radius: u32,
    /// Minimum local Oklab contrast. Candidate scores are heuristic.
    #[schemars(range(min = 0.003, max = 0.2))]
    pub threshold: f32,
    #[schemars(range(min = 1, max = 200))]
    pub limit: usize,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BlemishStatus {
    #[default]
    Unreviewed,
    Accepted,
    Rejected,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BlemishCategory {
    LocalRedness,
    DarkSpot,
    BrightSpot,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct BlemishCandidate {
    pub id: Uuid,
    pub point: Point,
    pub bounds: PixelRegion,
    pub radius: u32,
    pub category: BlemishCategory,
    pub score: f32,
    pub proposed_tool: String,
    pub status: BlemishStatus,
    pub group: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<BlemishEvidence>,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
pub struct BlemishEvidence {
    pub lightness_delta: f32,
    pub redness_delta: f32,
    pub boundary_variation: f32,
    pub compactness: f32,
    pub possible_natural_feature: bool,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct BlemishSet {
    pub id: Uuid,
    pub version: u32,
    pub photo_id: Uuid,
    pub revision_id: Uuid,
    pub stage_key: String,
    pub parameters: DetectBlemishes,
    pub candidates: Vec<BlemishCandidate>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BlemishDecision {
    pub candidate: Uuid,
    pub status: BlemishStatus,
    pub group: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point: Option<Point>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 32))]
    pub radius: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BlemishRepairMethod {
    #[default]
    Heal,
    Clone,
    Inpaint,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BlemishRepair {
    pub candidate: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub donor: Option<Donor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<BlemishRepairMethod>,
}

pub(super) fn id(value: &[u8]) -> Uuid {
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&blake3::hash(value).as_bytes()[..16]);
    // UUID v8 accommodates content-derived identifiers.
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

pub(super) fn load(db: &Connection, set: Uuid) -> Result<BlemishSet> {
    let text: String = db
        .query_row(
            "SELECT record FROM blemish_sets WHERE id=?1",
            [set.to_string()],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| {
            Error::new(
                ErrorCode::NotFound,
                format!("blemish set {set} was not found"),
            )
        })?;
    Ok(serde_json::from_str(&text)?)
}

fn select(
    input: &Raster,
    area: Area,
    coverage: &Coverage,
    settings: &DetectBlemishes,
    set: Uuid,
) -> Result<Vec<BlemishCandidate>> {
    const RING: [(i32, i32); 8] = [
        (0, 10),
        (7, 7),
        (10, 0),
        (7, -7),
        (0, -10),
        (-7, -7),
        (-10, 0),
        (-7, 7),
    ];
    let band = coverage.area;
    crate::resource::check_bytes(
        16 * input.pixels.len() as u64 + 20 * band.len() as u64 + 24 * area.len() as u64,
    )?;
    let lab: Vec<_> = (0..band.len())
        .into_par_iter()
        .map(|i| {
            let (x, y) = band.xy(i);
            oklab(rgb(pixel(input, x, y)))
        })
        .collect();
    let sample = |x, y| -> Option<[f32; 3]> {
        let i = band.index(x, y)?;
        (coverage.weights[i] >= 0.9 && pixel(input, x, y)[3] >= 0.95).then(|| lab[i])
    };
    let mut sizes = vec![2];
    while sizes[sizes.len() - 1] < settings.max_radius {
        sizes.push((sizes[sizes.len() - 1] * 2).min(settings.max_radius));
    }
    let stride = if area.len() > 1_000_000 { 2 } else { 1 };
    let mut features: Vec<_> = (0..area.height)
        .into_par_iter()
        .step_by(stride)
        .flat_map_iter(|dy| {
            let sizes = &sizes;
            (0..area.width).step_by(stride).filter_map(move |dx| {
                let x = area.x + dx;
                let y = area.y + dy;
                let current = sample(x, y)?;
                sizes
                    .iter()
                    .copied()
                    .filter_map(|radius| {
                        let r = radius as i32;
                        let mut sides = [[0.0_f32; 3]; 8];
                        for (i, (vx, vy)) in RING.into_iter().enumerate() {
                            sides[i] = sample(
                                (x as i32 + vx * r / 10) as u32,
                                (y as i32 + vy * r / 10) as u32,
                            )?;
                        }
                        let mean: [f32; 3] =
                            std::array::from_fn(|c| sides.iter().map(|p| p[c]).sum::<f32>() / 8.0);
                        let edge = sides
                            .iter()
                            .map(|p| (p[0] - mean[0]).abs() + 2.0 * (p[1] - mean[1]).abs())
                            .sum::<f32>()
                            / 8.0;
                        let difference = current[0] - mean[0];
                        let red = (current[1] - mean[1]).max(0.0) * 1.7;
                        let contrast = difference.abs().max(red);
                        let mut inner = [0.0; 8];
                        let half = (r / 2).max(1);
                        for (i, (vx, vy)) in RING.into_iter().enumerate() {
                            // Round diagonal samples away from the center, including at radius 2.
                            let offset = |v: i32| (v * half + v.signum() * 5) / 10;
                            let p = sample(
                                (x as i32 + offset(vx)) as u32,
                                (y as i32 + offset(vy)) as u32,
                            )?;
                            inner[i] = if red > difference.abs() {
                                (p[1] - mean[1]).max(0.0) * 1.7
                            } else {
                                (p[0] - mean[0]) * difference.signum()
                            };
                        }
                        let support = inner.iter().filter(|&&v| v > 0.3 * contrast).count();
                        let ridge = (0..4)
                            .filter(|&i| inner[i].min(inner[i + 4]) > 0.55 * contrast)
                            .count();
                        if support <= 4 && (1..=2).contains(&ridge) {
                            return None;
                        }
                        let compactness = support as f32 / 8.0;
                        let score = contrast * (0.76 + 0.24 * compactness) - 1.55 * edge;
                        if score < settings.threshold {
                            return None;
                        }
                        let category = if red > difference.abs() {
                            BlemishCategory::LocalRedness
                        } else if difference < 0.0 {
                            BlemishCategory::DarkSpot
                        } else {
                            BlemishCategory::BrightSpot
                        };
                        let evidence = BlemishEvidence {
                            lightness_delta: difference,
                            redness_delta: red / 1.7,
                            boundary_variation: edge,
                            compactness,
                            possible_natural_feature: !matches!(
                                category,
                                BlemishCategory::LocalRedness
                            ) || compactness < 0.5,
                        };
                        Some((score, x, y, radius, category, evidence))
                    })
                    .max_by(|a, b| a.0.total_cmp(&b.0))
            })
        })
        .collect();
    features.sort_unstable_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| (a.2, a.1).cmp(&(b.2, b.1)))
    });
    let mut candidates: Vec<BlemishCandidate> = Vec::new();
    for (score, x, y, radius, category, evidence) in features {
        let point = Point {
            x: f64::from(x) + 0.5,
            y: f64::from(y) + 0.5,
        };
        if candidates
            .iter()
            .any(|c| super::brush::distance(c.point, point) <= f64::from(radius + c.radius))
        {
            continue;
        }
        let bounds = Area::bounds(
            std::iter::once(point),
            f64::from(radius),
            (input.width, input.height),
        )
        .unwrap()
        .into();
        candidates.push(BlemishCandidate {
            id: id(format!("{set}/{x}/{y}/{radius}").as_bytes()),
            point,
            bounds,
            radius,
            category,
            score,
            proposed_tool: "heal".into(),
            status: BlemishStatus::Unreviewed,
            group: None,
            evidence: Some(evidence),
        });
        if candidates.len() == settings.limit {
            break;
        }
    }
    Ok(candidates)
}

impl Project {
    pub fn detect_blemishes(
        &mut self,
        photo: &str,
        selection: &Selection,
        settings: DetectBlemishes,
        request: Option<&str>,
    ) -> Result<BlemishSet> {
        let key = signature("retouch.detect", &(photo, selection, &settings))?;
        if let Some(saved) = receipt(&self.db, request, &key)? {
            return Ok(saved);
        }
        settings.masks.validate()?;
        if !(2..=32).contains(&settings.max_radius)
            || !(0.003..=0.2).contains(&settings.threshold)
            || !(1..=200).contains(&settings.limit)
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "invalid blemish radius, contrast threshold or candidate limit",
            ));
        }
        let photo = self.photo(photo)?;
        let revision = self.revision(&photo.id.to_string(), selection)?;
        let stages = stages(&photo, &revision.graph)?;
        let stage = stages.last().unwrap();
        if !super::native(stage.geometry) {
            return Err(super::invalid(
                "blemish detection requires a native source-grid revision",
            ));
        }
        let size = stage.geometry.source_size;
        if settings
            .roi
            .is_some_and(|roi| !Rect::from(roi).fits(Rect::image(size.0, size.1)))
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "blemish ROI must fit the source",
            ));
        }
        crate::selection::check_local(&self.db, &photo, &settings.masks, &stages)?;
        let record = crate::selection::mask_in(&self.db, settings.masks.target)?;
        let area = record.bounds.map(Area::from).and_then(|mask| {
            settings
                .roi
                .map_or(Some(mask), |roi| mask.intersection(roi.into()))
        });
        let identity = id(&serde_json::to_vec(&(2, photo.id, revision.id, &settings))?);
        match load(&self.db, identity) {
            Ok(_) => return self.mutation(request, &key, |tx| load(tx, identity)),
            Err(error) if error.code == ErrorCode::NotFound => {}
            Err(error) => return Err(error),
        }
        let candidates = if let Some(area) = area {
            let coverage = weights(
                self,
                Some(&settings.masks),
                area.grow(settings.max_radius, size),
                size,
            )?;
            let (input, _) = self.render_prefix_scaled(
                &photo,
                revision.clone(),
                revision.graph.operations.len(),
                None,
            )?;
            select(&input, area, &coverage, &settings, identity)?
        } else {
            vec![]
        };
        let set = BlemishSet {
            id: identity,
            version: 2,
            photo_id: photo.id,
            revision_id: revision.id,
            stage_key: stage.key.clone(),
            parameters: settings,
            candidates,
        };
        self.mutation(request,&key,|tx| {
            tx.execute("INSERT OR IGNORE INTO blemish_sets(id,photo_id,revision_id,record) VALUES (?1,?2,?3,?4)",
                params![identity.to_string(),photo.id.to_string(),revision.id.to_string(),serde_json::to_string(&set)?])?;
            load(tx,identity)
        })
    }

    pub fn blemishes(&self, set: Uuid) -> Result<BlemishSet> {
        load(&self.db, set)
    }

    pub fn review_blemishes(
        &mut self,
        id: Uuid,
        decisions: Vec<BlemishDecision>,
        request: Option<&str>,
    ) -> Result<BlemishSet> {
        let key = signature("retouch.review", &(id, &decisions))?;
        self.mutation(request, &key, |tx| {
            let mut set = load(tx, id)?;
            let photo = photo_in(tx, &set.photo_id.to_string())?;
            let size = (photo.source.width, photo.source.height);
            let mut seen = std::collections::HashSet::new();
            for decision in decisions {
                if !seen.insert(decision.candidate) {
                    return Err(Error::new(
                        ErrorCode::InvalidArgument,
                        "duplicate blemish decision",
                    ));
                }
                let candidate = set
                    .candidates
                    .iter_mut()
                    .find(|c| c.id == decision.candidate)
                    .ok_or_else(|| {
                        Error::new(
                            ErrorCode::NotFound,
                            format!("candidate {} was not found", decision.candidate),
                        )
                    })?;
                if decision.point.is_some() || decision.radius.is_some() {
                    let point = decision.point.unwrap_or(candidate.point);
                    let radius = decision.radius.unwrap_or(candidate.radius);
                    if !super::in_frame(point, size.0, size.1) || !(1..=32).contains(&radius) {
                        return Err(super::invalid(
                            "blemish position and radius must fit the photo grid",
                        ));
                    }
                    candidate.point = point;
                    candidate.radius = radius;
                    candidate.bounds =
                        Area::bounds(std::iter::once(point), f64::from(radius), size)
                            .expect("an in-frame point has a valid footprint")
                            .into();
                    candidate.evidence = None;
                }
                candidate.status = decision.status;
                candidate.group = decision.group;
            }
            tx.execute(
                "UPDATE blemish_sets SET record=?2 WHERE id=?1",
                params![id.to_string(), serde_json::to_string(&set)?],
            )?;
            Ok(set)
        })
    }

    pub fn repair_blemishes(
        &mut self,
        set_id: Uuid,
        items: Vec<BlemishRepair>,
        expected: Uuid,
        request: Option<&str>,
    ) -> Result<Revision> {
        let key = signature("retouch.repair", &(set_id, &items, expected))?;
        self.mutation(request, &key, |tx| {
            let set = load(tx, set_id)?;
            let photo: Photo = photo_in(tx, &set.photo_id.to_string())?;
            check_expected(&photo, Some(expected))?;
            let mut revision = revision_in(tx, photo.id, expected)?;
            if stages(&photo, &revision.graph)?.last().unwrap().key != set.stage_key {
                return Err(Error::new(
                    ErrorCode::StaleRetouch,
                    "blemish candidates need review on the current photo stage",
                ));
            }
            if !(1..=128).contains(&items.len()) {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "select 1–128 accepted blemishes",
                ));
            }
            let mut groups = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for item in items {
                if !seen.insert(item.candidate) {
                    return Err(super::invalid("duplicate blemish repair"));
                }
                let candidate = set
                    .candidates
                    .iter()
                    .find(|c| c.id == item.candidate)
                    .ok_or_else(|| {
                        Error::new(
                            ErrorCode::NotFound,
                            format!("candidate {} was not found", item.candidate),
                        )
                    })?;
                if candidate.status != BlemishStatus::Accepted {
                    return Err(super::review(format!(
                        "candidate {} must be accepted before repair",
                        item.candidate
                    )));
                }
                let method = item.method.unwrap_or_default();
                match (method, &item.donor) {
                    (BlemishRepairMethod::Inpaint, None)
                    | (BlemishRepairMethod::Clone, Some(Donor::Point { .. }))
                    | (BlemishRepairMethod::Heal, Some(_)) => {}
                    _ => return Err(super::invalid("choose a point donor for clone, a point or auto donor for heal, or omit the donor for inpaint")),
                }
                let stroke = Stroke {
                        id: candidate.id,
                        enabled: true,
                        strength: 1.0,
                        brush: Brush {
                            radius: candidate.radius as f32,
                            hardness: 0.5,
                            opacity: 1.0,
                            flow: 1.0,
                            spacing: 0.25,
                        },
                        path: vec![BrushPoint {
                            point: candidate.point,
                            pressure: 1.0,
                            radius: None,
                        }],
                };
                if groups.last().is_none_or(|(previous, _)| *previous != method) {
                    groups.push((method, vec![]));
                }
                groups.last_mut().unwrap().1.push((stroke, item.donor));
            }
            for (method, strokes) in groups {
                let repair_strokes = |strokes: Vec<(Stroke, Option<Donor>)>| {
                    strokes.into_iter().map(|(stroke, donor)| RepairStroke {
                        stroke, donor: donor.expect("repair method validated the donor"),
                    }).collect()
                };
                let parameters = match method {
                    BlemishRepairMethod::Heal => Retouch::Heal {
            mode: super::RepairMode::Patch,
                        source: DonorSource::Input, strokes: repair_strokes(strokes), donor_masks: None,
                    },
                    BlemishRepairMethod::Clone => Retouch::Clone {
            mode: super::RepairMode::Patch,
                        source: DonorSource::Input, strokes: repair_strokes(strokes), donor_masks: None,
                    },
                    BlemishRepairMethod::Inpaint => Retouch::Inpaint {
            mode: super::RepairMode::Patch,
                        strokes: strokes.into_iter().map(|(stroke, _)| stroke).collect(),
                    },
                };
                let adjustment = Adjustment::Retouch {
                parameters,
                    masks: Some(set.parameters.masks.clone()),
                    group: Some(set.id),
                };
                adjustment.validate_parameters(1.0)?;
                revision.graph.edit(
                    &photo,
                    revision.id,
                    Edit::Add { adjustment, strength: 1.0, index: None },
                )?;
            }
            commit_revision(tx, revision)
        })
    }
}

impl Project {
    pub(crate) fn blemish_evidence(
        &self,
        target: &crate::RenderTarget,
        spots: &[BlemishCandidate],
        roi: Option<PixelRegion>,
    ) -> Result<(Raster, Vec<crate::Mapping>)> {
        let (mut raster, mapping) = self.render_target(target, roi, None)?;
        let area = Area::from(roi.unwrap_or(PixelRegion {
            x: 0,
            y: 0,
            width: raster.width,
            height: raster.height,
        }));
        for candidate in spots {
            let region = Area::from(candidate.bounds).grow(3, (u32::MAX, u32::MAX));
            let Some(visible) = area.intersection(region) else {
                continue;
            };
            let color = match candidate.status {
                BlemishStatus::Accepted => [0.02, 0.9, 0.15, 1.0],
                BlemishStatus::Rejected => [0.8, 0.1, 0.05, 1.0],
                BlemishStatus::Unreviewed => [0.98, 0.68, 0.02, 1.0],
            };
            for i in 0..visible.len() {
                let point = visible.point(i);
                if (super::brush::distance(point, candidate.point)
                    - f64::from(candidate.radius)
                    - 1.0)
                    .abs()
                    <= 1.2
                {
                    let (x, y) = visible.xy(i);
                    let index = area.index(x, y).unwrap();
                    raster.pixels[index] = super::mix(raster.pixels[index], color, 0.9);
                }
            }
        }
        Ok((raster, vec![mapping]))
    }
}
