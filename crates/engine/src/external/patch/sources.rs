use std::collections::{BTreeMap, HashSet};

use rusqlite::OptionalExtension;

use super::*;
use crate::{PortraitReview, PortraitStatus, external::PatchTransform};

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PatchSources {
    #[schemars(
        description = "Optional geometry evidence for the primary candidate. Uses its reviewed alignment without applying Liquify strokes."
    )]
    pub portrait_review: Option<Uuid>,
    #[schemars(
        length(min = 1, max = 16),
        description = "Ordered overrides. Later entries take priority inside the patch."
    )]
    pub regions: Vec<SourceRegion>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SourceRegion {
    pub name: String,
    pub area: SourceArea,
    pub source: PixelSource,
    #[serde(default = "full")]
    #[schemars(range(min = 0., max = 1.))]
    pub strength: f64,
    #[serde(default)]
    #[schemars(range(min = 0., max = 512.))]
    pub feather_pixels: f32,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum PixelSource {
    Pinned,
    Candidate {
        candidate: Uuid,
        alignment: Option<PatchTransform>,
    },
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceArea {
    Mask {
        masks: LocalMask,
    },
    #[schemars(description = "Patch-local rectangle, in placement pixels.")]
    Rectangle {
        rect: PixelRegion,
    },
    #[schemars(description = "Patch-local ellipse, in placement pixels.")]
    Ellipse {
        rect: PixelRegion,
    },
    #[schemars(
        description = "Bounds of the supplied source points plus padding. Requires portrait_review."
    )]
    Landmarks {
        feature: FaceFeature,
        #[schemars(range(min = 1, max = 512))]
        padding_pixels: u32,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FaceFeature {
    LeftEye,
    RightEye,
    Lips,
    Jaw,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SourceIdentity {
    pub candidate: Option<Uuid>,
    pub label: Option<String>,
    pub raster_blake3: String,
    pub source_blake3: String,
    #[schemars(description = "A completed project export with identical file bytes, if present.")]
    pub matching_export: Option<Uuid>,
    pub upscale: Option<crate::ExportUpscale>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SourceContribution {
    pub name: String,
    pub source: SourceIdentity,
    pub full_pixels: u64,
    pub blended_pixels: u64,
    pub weighted_pixels: f64,
    pub bounds: Option<PixelRegion>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SourceSupport {
    pub feature: String,
    pub status: PortraitStatus,
    pub attempted: usize,
    pub matched: usize,
    pub sampled: usize,
    #[schemars(description = "Bounds of the marked source points in operation-input pixels.")]
    pub bounds: Option<PixelRegion>,
    #[schemars(
        description = "Mean contribution at the supplied source landmark pixels, not the entire feature."
    )]
    pub landmark_weights: BTreeMap<String, f64>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SourceReport {
    pub primary: SourceIdentity,
    pub regions: Vec<SourceContribution>,
    pub portrait_review: Option<Uuid>,
    pub geometry: Vec<SourceSupport>,
    pub notes: Vec<String>,
}

impl PatchSources {
    pub(super) fn workspace(
        &self,
        project: &Project,
        prepared: &ExternalPreparation,
        pixels: u64,
        capture: bool,
    ) -> Result<u64> {
        let retained = pixels * if capture { 72 } else { 60 };
        let mut peak = 24 * pixels;
        for region in &self.regions {
            if let SourceArea::Mask { masks } = &region.area {
                for id in masks.ids() {
                    let mask = selection::mask_in(&project.db, id)?;
                    pipeline::check_size(mask.width, mask.height)?;
                    peak =
                        peak.max(52 * pixels + 4 * u64::from(mask.width) * u64::from(mask.height));
                }
            }
            let bytes = match region.source {
                PixelSource::Candidate {
                    candidate,
                    alignment,
                } => {
                    let c = store::candidate(prepared, candidate)?;
                    let asset = &c.asset;
                    pipeline::check_size(asset.width, asset.height)?;
                    if !Rect::from(c.content).fits(Rect::image(asset.width, asset.height)) {
                        return Err(Error::invalid_project("invalid regional candidate content"));
                    }
                    let input = u64::from(asset.width) * u64::from(asset.height);
                    let content = u64::from(c.content.width) * u64::from(c.content.height);
                    let crop = if content == input {
                        input
                    } else {
                        input + content
                    };
                    let resample = if alignment.is_none()
                        && content == pixels
                        && c.content.width == c.placement.width
                        && c.content.height == c.placement.height
                    {
                        content
                    } else {
                        content + pixels
                    };
                    16 * crop.max(resample)
                }
                PixelSource::Pinned => {
                    let pinned = &prepared.pinned_input;
                    pipeline::check_size(pinned.width, pinned.height)?;
                    16 * (u64::from(pinned.width) * u64::from(pinned.height) + pixels)
                }
            };
            peak = peak.max(4 * pixels + bytes);
        }
        Ok(retained + peak)
    }

    pub(super) fn validate(&self) -> Result<()> {
        if !(1..=16).contains(&self.regions.len()) {
            return Err(invalid("provide 1 to 16 regional pixel sources"));
        }
        for (index, region) in self.regions.iter().enumerate() {
            if region.name.trim().is_empty()
                || region.name.len() > 128
                || ["primary", "input", "restoration"].contains(&region.name.as_str())
                || self.regions[..index].iter().any(|r| r.name == region.name)
                || !(0.0..=1.0).contains(&region.strength)
                || !(0.0..=512.0).contains(&region.feather_pixels)
            {
                return Err(invalid(
                    "use distinct region names, strength 0–1 and feather 0–512. Names input, primary and restoration are reserved",
                ));
            }
            if let PixelSource::Candidate {
                alignment: Some(transform),
                ..
            } = region.source
            {
                transform.validate()?;
            }
            match &region.area {
                SourceArea::Mask { masks } => masks.validate()?,
                SourceArea::Landmarks { padding_pixels, .. }
                    if self.portrait_review.is_none() || !(1..=512).contains(padding_pixels) =>
                {
                    return Err(invalid(
                        "landmark areas require a portrait review and padding of 1–512 pixels",
                    ));
                }
                _ => (),
            }
        }
        Ok(())
    }

    fn portrait<'a>(&self, job: &'a ExternalPreparation) -> Result<Option<&'a PortraitReview>> {
        self.portrait_review
            .map(|id| {
                job.portraits
                    .iter()
                    .find(|p| p.id == id)
                    .ok_or_else(|| invalid("portrait review must belong to this preparation"))
            })
            .transpose()
    }
}

impl PatchBlend {
    pub(in crate::external) fn candidates(&self, primary: Uuid) -> impl Iterator<Item = Uuid> + '_ {
        let regions = self.sources.iter().flat_map(|s| &s.regions);
        std::iter::once(primary).chain(regions.filter_map(|r| match r.source {
            PixelSource::Candidate { candidate, .. } => Some(candidate),
            PixelSource::Pinned => None,
        }))
    }
}

impl ExternalPatch {
    pub(in crate::external) fn check_sources(&self, prepared: &ExternalPreparation) -> Result<()> {
        let Some(sources) = &self.blend.sources else {
            return Ok(());
        };
        sources.validate()?;
        let main = store::candidate(prepared, self.candidate)?;
        let area = self.placement.unwrap_or(main.placement);
        if let Some(portrait) = sources.portrait(prepared)? {
            if portrait.request.preparation != prepared.id
                || portrait.request.candidate != main.id
                || area != main.placement
                || self.blend.offset != (0, 0)
                || self
                    .blend
                    .alignment
                    .is_some_and(|t| t != portrait.transform)
            {
                return Err(invalid(
                    "use the reviewed candidate, placement and transform for portrait evidence",
                ));
            }
            transform::check_resampling(
                (main.content.width, main.content.height),
                Some(portrait.transform),
                area.width,
                area.height,
            )?;
        }
        for region in &sources.regions {
            if let SourceArea::Rectangle { rect } | SourceArea::Ellipse { rect } = region.area
                && !Rect::from(rect).fits(Rect::image(area.width, area.height))
            {
                return Err(invalid("source region must fit the patch placement"));
            }
            if let PixelSource::Candidate {
                candidate,
                alignment,
            } = region.source
            {
                let selected = store::candidate(prepared, candidate)?;
                if selected.placement != area && alignment.is_none() {
                    return Err(invalid(
                        "align each regional source with the patch placement",
                    ));
                }
                transform::check_resampling(
                    (selected.content.width, selected.content.height),
                    alignment,
                    area.width,
                    area.height,
                )?;
            }
        }
        Ok(())
    }

    pub(in crate::external) fn verify_inputs(
        &self,
        project: &Project,
        prepared: &ExternalPreparation,
        require_pinned: bool,
    ) -> Result<()> {
        let sources = self.blend.sources.as_ref();
        let mut verified = HashSet::new();
        for id in self.blend.candidates(self.candidate) {
            if verified.insert(id) {
                store::verify(project, prepared.id, &store::candidate(prepared, id)?.asset)?;
            }
        }
        if require_pinned
            || self.restorations().next().is_some()
            || sources.is_some_and(|s| {
                s.regions
                    .iter()
                    .any(|r| matches!(r.source, PixelSource::Pinned))
            })
        {
            store::verify(project, prepared.id, &prepared.pinned_input)?;
        }
        if let Some(sources) = sources
            && let Some(review) = sources.portrait(prepared)?
        {
            store::verify(project, prepared.id, &review.sheet)?;
            let placement = store::candidate(prepared, self.candidate)?.placement;
            let groups = review.request.points(project, prepared, placement)?;
            for region in &sources.regions {
                if let SourceArea::Landmarks { feature, .. } = region.area
                    && groups[feature as usize].is_empty()
                {
                    return Err(invalid("no visible source points for the selected feature"));
                }
            }
        }
        Ok(())
    }

    pub(in crate::external) fn primary_transform(
        &self,
        prepared: &ExternalPreparation,
    ) -> Result<Option<PatchTransform>> {
        if let Some(sources) = &self.blend.sources
            && let Some(review) = sources.portrait(prepared)?
        {
            return Ok(Some(review.transform));
        }
        Ok(self.blend.alignment)
    }
}

fn identity(
    project: &Project,
    prep: &ExternalPreparation,
    id: Option<Uuid>,
) -> Result<SourceIdentity> {
    let Some(id) = id else {
        return Ok(SourceIdentity {
            candidate: None,
            label: Some("Pinned input".into()),
            raster_blake3: prep.pinned_input.blake3.clone(),
            source_blake3: prep.manifest.source_blake3.clone(),
            matching_export: None,
            upscale: None,
        });
    };
    let c = store::candidate(prep, id)?;
    let record: Option<String> = project
        .db
        .query_row(
            "SELECT record FROM jobs WHERE json_extract(record, '$.artifact.blake3') = ?1
         AND json_extract(record, '$.status') = 'succeeded' ORDER BY seq DESC LIMIT 1",
            [&c.source_blake3],
            |row| row.get(0),
        )
        .optional()?;
    let job = record
        .map(|s| serde_json::from_str::<crate::Job>(&s))
        .transpose()?;
    Ok(SourceIdentity {
        candidate: Some(id),
        label: c.label.clone(),
        raster_blake3: c.asset.blake3.clone(),
        source_blake3: c.source_blake3.clone(),
        matching_export: job.as_ref().map(|j| j.id),
        upscale: job.and_then(|j| j.plan.options.upscale),
    })
}

type Groups = [Vec<[f64; 2]>; 4];

fn landmark_bounds(group: &[[f64; 2]], area: PixelRegion, padding: u32) -> Option<PixelRegion> {
    let axis = |i: usize, limit: u32| {
        let start = group
            .iter()
            .map(|p| p[i] as u32)
            .min()?
            .saturating_sub(padding);
        let end = (group.iter().map(|p| p[i] as u32).max()? + 1 + padding).min(limit);
        Some((start, end - start))
    };
    let (x, width) = axis(0, area.width)?;
    let (y, height) = axis(1, area.height)?;
    Some(PixelRegion {
        x,
        y,
        width,
        height,
    })
}

fn input_bounds(mut local: PixelRegion, area: PixelRegion) -> PixelRegion {
    local.x += area.x;
    local.y += area.y;
    local
}

impl SourceArea {
    fn weights(
        &self,
        project: &Project,
        stage: &Stage,
        area: PixelRegion,
        points: &Groups,
    ) -> Result<Vec<f32>> {
        let rect = match self {
            Self::Mask { masks } => {
                return selection::sample_local_region(project, stage.geometry, masks, area);
            }
            Self::Rectangle { rect } | Self::Ellipse { rect } => *rect,
            Self::Landmarks {
                feature,
                padding_pixels,
            } => landmark_bounds(&points[*feature as usize], area, *padding_pixels)
                .ok_or_else(|| invalid("no visible source points for the selected feature"))?,
        };
        let mut weights = vec![0.; area.width as usize * area.height as usize];
        for y in 0..rect.height {
            for x in 0..rect.width {
                if matches!(self, Self::Ellipse { .. }) {
                    let dx = (2. * x as f64 + 1.) / rect.width as f64 - 1.;
                    let dy = (2. * y as f64 + 1.) / rect.height as f64 - 1.;
                    if dx * dx + dy * dy > 1. {
                        continue;
                    }
                }
                weights[((rect.y + y) * area.width + rect.x + x) as usize] = 1.;
            }
        }
        Ok(weights)
    }
}

struct Evidence {
    report: SourceReport,
    samples: Vec<Vec<usize>>,
}

impl Evidence {
    fn record(&mut self, name: &str, at: impl Fn(usize) -> f32) {
        for (row, indices) in self.report.geometry.iter_mut().zip(&self.samples) {
            if !indices.is_empty() {
                let mean =
                    indices.iter().map(|&i| f64::from(at(i))).sum::<f64>() / indices.len() as f64;
                row.landmark_weights.insert(name.to_owned(), mean);
            }
        }
    }

    fn contribution(
        &mut self,
        name: &str,
        source: SourceIdentity,
        weights: &[f32],
        area: PixelRegion,
    ) {
        self.record(name, |i| weights[i]);
        let (bounds, count, mean) = selection::statistics(weights, area.width);
        let full_pixels = weights.iter().filter(|&&w| w >= 1.).count() as u64;
        self.report.regions.push(SourceContribution {
            name: name.into(),
            source,
            bounds: bounds.map(|r| input_bounds(r, area)),
            full_pixels,
            blended_pixels: count - full_pixels,
            weighted_pixels: mean * weights.len() as f64,
        });
    }
}

pub(super) struct RegionalBlend<'a> {
    pub project: &'a Project,
    pub stage: &'a Stage,
    pub prepared: &'a ExternalPreparation,
    pub patch: &'a ExternalPatch,
    pub source: &'a Raster,
    pub coverage: Vec<f32>,
}

impl RegionalBlend<'_> {
    pub(super) fn apply(self, render: &mut PatchRender, report_sources: bool) -> Result<()> {
        let Self {
            project,
            stage,
            prepared,
            patch,
            source,
            coverage,
        } = self;
        let sources = patch.blend.sources.as_ref().expect("regional blend");
        let area = render.area;
        let main = store::candidate(prepared, patch.candidate)?;
        let review = sources.portrait(prepared)?;
        let points = match review {
            Some(r) => r.request.points(project, prepared, main.placement)?,
            None => Default::default(),
        };
        let capture = !render.restored.is_empty();
        let mut evidence = if report_sources {
            let mut report = SourceReport {
                primary: identity(project, prepared, Some(main.id))?,
                regions: vec![],
                portrait_review: sources.portrait_review,
                geometry: vec![],
                notes: vec![
                    "Geometric matches refer to the primary candidate. Proposed portrait strokes are not applied. Check expression and details visually.".into(),
                    "Weights describe source selection on this operation's grid. Later edits, restoration of detail and export processing can change the pixels.".into(),
                ],
            };
            let mut samples = Vec::new();
            if let Some(r) = review {
                for (region, group) in r.regions.iter().zip(&points) {
                    let indices: Vec<_> = group
                        .iter()
                        .map(|&[x, y]| (y as u32 * area.width + x as u32) as usize)
                        .collect();
                    report.geometry.push(SourceSupport {
                        feature: region.region.clone(),
                        status: region.status,
                        attempted: region.attempted,
                        matched: region.matched,
                        sampled: indices.len(),
                        bounds: landmark_bounds(group, area, 0).map(|r| input_bounds(r, area)),
                        landmark_weights: BTreeMap::new(),
                    });
                    samples.push(indices);
                }
            }
            Some(Evidence { report, samples })
        } else {
            None
        };
        let mut remaining = vec![1_f32; coverage.len()];
        let mut overlay = vec![[0_f32; 4]; coverage.len()];
        let mut pinned = if capture {
            vec![0.; coverage.len()]
        } else {
            vec![]
        };
        let mut last: Option<(&PixelSource, Raster)> = None;
        for region in sources.regions.iter().rev() {
            project.check_render_cancellation()?;
            let mut mask = region.area.weights(project, stage, area, &points)?;
            feather(&mut mask, area.width as usize, region.feather_pixels);
            let reuse = last.take().filter(|(source, _)| **source == region.source);
            let (pixels, id) = match region.source {
                PixelSource::Pinned => (
                    restoration_pixels(
                        project,
                        prepared,
                        stage,
                        patch,
                        main.placement,
                        area,
                        &mut mask,
                    )?,
                    None,
                ),
                PixelSource::Candidate {
                    candidate,
                    alignment,
                } => {
                    if let Some((_, pixels)) = reuse {
                        (pixels, Some(candidate))
                    } else {
                        let candidate = store::candidate(prepared, candidate)?;
                        let input = candidate_content(project, prepared, candidate)?;
                        let matrix = alignment.unwrap_or_else(|| {
                            transform::nominal((input.width, input.height), area.width, area.height)
                        });
                        (
                            transform::resample(input, matrix, area.width, area.height)?,
                            Some(candidate.id),
                        )
                    }
                }
            };
            for (i, weight) in mask.iter_mut().enumerate() {
                let mut pixel = pixels.pixels[i];
                let alpha = if id.is_some() {
                    pixel[3].clamp(0., 1.)
                } else {
                    1.
                };
                let share = remaining[i] * (*weight * region.strength as f32 * alpha).clamp(0., 1.);
                *weight = share * coverage[i];
                if share == 0. || coverage[i] == 0. {
                    continue;
                }
                remaining[i] -= share;
                if id.is_some() {
                    for v in &mut pixel {
                        *v /= alpha;
                    }
                } else if capture {
                    pinned[i] += *weight;
                }
                for (c, out) in overlay[i].iter_mut().enumerate() {
                    *out +=
                        share * ((1. - coverage[i]) * source.pixels[i][c] + coverage[i] * pixel[c]);
                }
            }
            if let Some(e) = &mut evidence {
                e.contribution(&region.name, identity(project, prepared, id)?, &mask, area);
            }
            if id.is_some() {
                last = Some((&region.source, pixels));
            }
        }
        drop(last);
        if let Some(mut e) = evidence {
            e.report.regions.reverse();
            e.record("primary", |i| {
                (render.weights[i] - render.restored[i]) * remaining[i]
            });
            e.record("restoration", |i| render.restored[i] * remaining[i]);
            e.record("input", |i| {
                1. - (render.weights[i] * remaining[i] + coverage[i] * (1. - remaining[i]))
            });
            render.sources = Some(e.report);
        }
        if capture {
            render.selected = vec![0.; coverage.len()];
        }
        for (i, out) in render.image.pixels.iter_mut().enumerate() {
            let keep = remaining[i];
            if keep == 1. {
                continue;
            }
            for (v, add) in out.iter_mut().zip(overlay[i]) {
                *v = *v * keep + add;
            }
            let selected = coverage[i] * (1. - keep);
            render.weights[i] = render.weights[i] * keep + selected;
            if capture {
                render.restored[i] = render.restored[i] * keep + pinned[i];
                render.selected[i] = (selected - pinned[i]).max(0.);
            }
        }
        Ok(())
    }
}
