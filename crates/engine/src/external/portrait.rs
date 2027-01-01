mod matching;
mod mesh;
mod refine;

use super::{
    AlignmentMode, AlignmentStatus, ExternalAlignmentRequest, ExternalAsset, ExternalPreparation,
    PatchTransform, invalid, store, transform,
};
use crate::{
    Adjustment, Edit, Error, ExportOptions, ImportMode, LiquifyStroke, Operation, OutputFormat,
    Photo, PixelRegion, Project, Rect, Result, Retouch, color::Raster, pipeline, project, resource,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

type XY = [f64; 2];

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PortraitRequest {
    pub preparation: Uuid,
    pub candidate: Uuid,
    #[schemars(
        description = "Review crop in placement-local source pixels. For refine this affects only the preview."
    )]
    pub face: Option<PixelRegion>,
    #[serde(default)]
    pub mode: AlignmentMode,
    #[serde(default)]
    pub landmarks: PortraitLandmarks,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum PortraitLandmarks {
    #[default]
    Automatic,
    #[schemars(
        description = "asdRefine Mini V5 on the original photograph and unrefined candidate (macOS)."
    )]
    Refine,
    Vision {
        analysis: Uuid,
        subject: Uuid,
    },
    Manual {
        #[serde(default)]
        left_eye: Vec<XY>,
        #[serde(default)]
        right_eye: Vec<XY>,
        #[serde(default)]
        lips: Vec<XY>,
        #[serde(default)]
        jaw: Vec<XY>,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct PortraitRegion {
    pub region: String,
    pub attempted: usize,
    pub matched: usize,
    pub status: PortraitStatus,
    pub strokes: Vec<LiquifyStroke>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PortraitStatus {
    Corrected,
    Aligned,
    InsufficientEvidence,
    ReviewAlignment,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct PortraitReview {
    pub id: Uuid,
    pub request: PortraitRequest,
    pub alignment: AlignmentStatus,
    pub transform: PatchTransform,
    pub regions: Vec<PortraitRegion>,
    pub sheet: ExternalAsset,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refinement: Option<PortraitRefinement>,
    pub review_notes: Vec<String>,
    pub accepted_photo: Option<Uuid>,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct PortraitRefinement {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_revision: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub area: PixelRegion,
    pub detections: [usize; 2],
    pub outer_eye_distance: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_fine_fraction: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structure_error: Option<[f32; 3]>,
    pub changed_pixels: u64,
    pub correction: Option<ExternalAsset>,
}

fn translate(x: f64, y: f64) -> PatchTransform {
    PatchTransform {
        matrix: [[1., 0., x], [0., 1., y]],
    }
}

impl PortraitRequest {
    pub(super) fn points(
        &self,
        project: &Project,
        prep: &ExternalPreparation,
        placement: PixelRegion,
    ) -> Result<[Vec<XY>; 4]> {
        let groups = match &self.landmarks {
            PortraitLandmarks::Refine => {
                return Err(invalid("frame refinement has no facial regions"));
            }
            PortraitLandmarks::Automatic => {
                return Err(invalid("unresolved portrait landmarks"));
            }
            PortraitLandmarks::Manual {
                left_eye,
                right_eye,
                lips,
                jaw,
            } => [
                left_eye.clone(),
                right_eye.clone(),
                lips.clone(),
                jaw.clone(),
            ],
            PortraitLandmarks::Vision { analysis, subject } => {
                let data = project.vision_analysis(*analysis)?;
                if data.photo_id != prep.manifest.photo_id
                    || data.source_blake3 != prep.manifest.source_blake3
                    || data.input.stage_key != prep.stage_key()
                    || (data.width, data.height) != prep.manifest.stage_size
                {
                    return Err(invalid(
                        "use vision landmarks from the prepared source stage",
                    ));
                }
                let mesh = &data
                    .subjects
                    .iter()
                    .find(|s| s.id == *subject && s.face_landmarks.len() == 478)
                    .ok_or_else(|| invalid("select a single subject with an assigned face mesh"))?
                    .face_landmarks;
                let indices: [&[usize]; 4] = [
                    &[33, 160, 159, 158, 133, 153, 145, 144],
                    &[362, 385, 386, 387, 263, 373, 374, 380],
                    &[
                        61, 37, 0, 267, 291, 314, 17, 84, 78, 82, 13, 312, 308, 317, 14, 87,
                    ],
                    &[
                        234, 93, 132, 58, 172, 136, 150, 149, 176, 148, 152, 377, 400, 378, 379,
                        365, 397, 288, 361, 323, 454,
                    ],
                ];
                indices.map(|ids| {
                    ids.iter()
                        .filter_map(|&i| {
                            let p = &mesh[i];
                            (p.visibility.unwrap_or(1.) >= 0.6 && p.presence.unwrap_or(1.) >= 0.6)
                                .then_some([
                                    p.x as f64 - placement.x as f64,
                                    p.y as f64 - placement.y as f64,
                                ])
                        })
                        .collect()
                })
            }
        };
        let f = self.face.ok_or_else(|| invalid("missing portrait crop"))?;
        if !Rect::from(f).fits(Rect::image(placement.width, placement.height))
            || groups.iter().map(Vec::len).sum::<usize>() > 128
            || groups.iter().flatten().any(|&[x, y]| {
                !(f.x as f64..(f.x + f.width) as f64).contains(&x)
                    || !(f.y as f64..(f.y + f.height) as f64).contains(&y)
            })
        {
            return Err(invalid(
                "provide at most 128 source landmarks inside the face crop",
            ));
        }
        Ok(groups)
    }
}

fn correction(regions: &[PortraitRegion]) -> Result<Option<Adjustment>> {
    let strokes: Vec<_> = regions
        .iter()
        .flat_map(|r| r.strokes.iter().cloned())
        .collect();
    if strokes.is_empty() {
        return Ok(None);
    }
    let parameters = Retouch::Liquify {
        strokes,
        max_displacement: 64.,
        anatomy: None,
        constraints: None,
    };
    parameters.validate(None)?;
    Ok(Some(Adjustment::Retouch {
        parameters,
        masks: None,
        group: None,
    }))
}

fn review_sheet(
    source: Raster,
    before: Raster,
    after: Raster,
    regions: &[PortraitRegion],
) -> Result<Raster> {
    const HEADER: u32 = 24;
    let footer = 12 + 16 * regions.len().div_ceil(2) as u32;
    let (w, h) = (source.width, source.height);
    let mut sheet = pipeline::canvas(w * 3, h + HEADER + footer)?;
    for (i, (label, raster)) in [("Source", source), ("Candidate", before), ("Result", after)]
        .into_iter()
        .enumerate()
    {
        pipeline::label(&mut sheet, label, i as u32 * w + 2, 8);
        pipeline::blit(&mut sheet, &raster, i as u32 * w, HEADER);
    }
    for (index, region) in regions.iter().enumerate() {
        let status = match region.status {
            PortraitStatus::Corrected => "corrected",
            PortraitStatus::InsufficientEvidence => "weak",
            PortraitStatus::ReviewAlignment => "review",
            PortraitStatus::Aligned => "aligned",
        };
        let x = (index % 2) as u32 * w * 3 / 2 + 2;
        let y = h + HEADER + 8 + (index / 2) as u32 * 16;
        pipeline::label(
            &mut sheet,
            &format!("{}  {status}", region.region.replace('_', " ")),
            x,
            y,
        );
    }
    Ok(sheet)
}

impl Project {
    pub fn preview_portrait(
        &mut self,
        mut request: PortraitRequest,
        receipt: Option<&str>,
    ) -> Result<PortraitReview> {
        let frame = matches!(request.landmarks, PortraitLandmarks::Refine);
        let key = project::signature(
            if frame {
                "portrait-mini-v5"
            } else {
                "portrait-points-v2"
            },
            &request,
        )?;
        if let Some(saved) = project::receipt(&self.db, receipt, &key)? {
            return Ok(saved);
        }
        let prep = self.external_preparation(request.preparation)?;
        let candidate = store::candidate(&prep, request.candidate)?;
        let original = candidate
            .original
            .as_ref()
            .ok_or_else(|| invalid("import with portrait:true to retain the native file"))?;
        if !frame {
            store::verify(self, prep.id, original)?;
        } else if original.blake3 != candidate.source_blake3 {
            return Err(Error::source_modified(
                "Native candidate hash differs from its import",
            ));
        }
        if prep.masks.is_some()
            || candidate.content
                != (PixelRegion {
                    x: 0,
                    y: 0,
                    width: candidate.asset.width,
                    height: candidate.asset.height,
                })
        {
            return Err(invalid(
                "portrait correction requires an unmasked preparation and full candidate content",
            ));
        }
        let place = candidate.placement;
        let full_frame = PixelRegion {
            x: 0,
            y: 0,
            ..place
        };
        if frame {
            if !matches!(
                request.mode,
                AlignmentMode::Automatic | AlignmentMode::Original
            ) {
                return Err(invalid("refine requires original framing"));
            }
            request.mode = AlignmentMode::Original;
        }
        let alignment = self.align_external(ExternalAlignmentRequest {
            preparation: prep.id,
            candidate: candidate.id,
            placement: None,
            mode: request.mode.clone(),
            stable_regions: vec![],
            evidence: false,
            overlay_opacity: 0.5,
        })?;
        let qualified = matches!(
            alignment.status,
            AlignmentStatus::Qualified
                | AlignmentStatus::LocalInconsistency
                | AlignmentStatus::UserSpecified
        );
        let matrix = if qualified {
            alignment.proposals[0].transform
        } else {
            alignment.nominal_transform
        };
        let crop = prep.manifest.crop;
        let area = |a: &ExternalAsset| u64::from(a.width) * u64::from(a.height);
        resource::check_bytes(
            32 * area(&prep.pinned_input) + 48 * area(&candidate.asset) + 80_000_000,
        )?;
        let reference = pipeline::region(
            &store::pixels(self, prep.id, &prep.pinned_input)?,
            PixelRegion {
                x: place.x - crop.x,
                y: place.y - crop.y,
                ..place
            },
        );
        let mut image = store::pixels(self, prep.id, &candidate.asset)?;
        let automatic = matches!(request.landmarks, PortraitLandmarks::Automatic);
        if frame {
            request.face.get_or_insert(full_frame);
        } else if automatic {
            let detector = crate::vision::PortraitDetector::locate(self)?;
            let (face, landmarks) = mesh::automatic(&detector, &reference, &image, matrix, place)?;
            if let Some(crop) = request.face
                && !Rect::from(face).fits(Rect::from(crop))
            {
                return Err(invalid(
                    "the supplied crop excludes part of the detected face; omit face for automatic framing",
                ));
            }
            request.face.get_or_insert(face);
            request.landmarks = landmarks;
        }
        let face = request
            .face
            .ok_or_else(|| invalid("provide a face crop with explicit landmarks"))?;
        let short = face.width.min(face.height);
        let manual_crop = !frame && !automatic;
        if !Rect::from(face).fits(Rect::image(place.width, place.height)) {
            return Err(invalid("use a nonempty review crop within the placement"));
        }
        if (manual_crop && (face.width < 112 || face.height < 48))
            || (!frame && face.width.max(face.height) > short * 3)
        {
            return Err(invalid(
                "use a face crop of at least 112 by 48 pixels within the placement",
            ));
        }
        let groups = if frame {
            Default::default()
        } else {
            request.points(self, &prep, place)?
        };
        let source = pipeline::region(&reference, face);
        drop(reference);
        let scale = (candidate.content.width as f64 / place.width as f64)
            .max(1.)
            .min(720. / face.width.max(face.height) as f64);
        let w = (face.width as f64 * scale).round().max(1.) as u32;
        let h = (face.height as f64 * scale).round().max(1.) as u32;
        let zoom =
            PatchTransform::scale(w as f64 / face.width as f64, h as f64 / face.height as f64);
        let panel = translate(-(face.x as f64), -(face.y as f64)).then(zoom);
        let view = matrix.then(panel);
        let before = transform::resample(image.clone(), view, w, h)?;
        let source = transform::resample(source, zoom, w, h)?;
        let id = Uuid::new_v4();
        let (regions, refinement) = if frame {
            let result = refine::run(self, &prep, candidate, &mut image, id)?;
            (
                vec![PortraitRegion {
                    region: "face".into(),
                    attempted: 1,
                    matched: usize::from(result.reason.is_none()),
                    status: if result.changed_pixels > 0 {
                        PortraitStatus::Corrected
                    } else if result.reason.is_some() {
                        PortraitStatus::InsufficientEvidence
                    } else {
                        PortraitStatus::Aligned
                    },
                    strokes: vec![],
                }],
                Some(result),
            )
        } else {
            let regions = matching::regions(&source, &before, face, panel, view, groups, qualified);
            if let Some(adjustment) = correction(&regions)? {
                let op = Operation {
                    id: Uuid::new_v4(),
                    enabled: true,
                    strength: 1.,
                    adjustment,
                    anchor: None,
                    preset: None,
                };
                resource::with_retained_bytes(32 * u64::from(w) * u64::from(h), || {
                    crate::retouch::apply(
                        self,
                        &self.photo(&prep.manifest.photo_id.to_string())?,
                        &mut image,
                        &op,
                        1.,
                        false,
                    )
                })?;
            }
            (regions, None)
        };

        let after = transform::resample(image, view, w, h)?;
        let sheet = review_sheet(source, before, after, &regions)?;
        let sheet = store::encode(
            self,
            prep.id,
            &format!("portrait-{id}.png"),
            &sheet,
            OutputFormat::Png,
            &ExportOptions {
                bits: Some(8),
                ..Default::default()
            },
            &Default::default(),
        )?;
        let review = PortraitReview {
            id,
            request,
            alignment: alignment.status,
            transform: matrix,
            regions,
            refinement,
            sheet,
            review_notes: if frame {
                vec![
                    "Check identity, eyes, lips and expression against the original photograph."
                        .into(),
                ]
            } else {
                vec![
                    "Check pose, expression, occlusions and the face outline before accepting."
                        .into(),
                    "Geometry cannot verify invented details such as teeth or jewelry.".into(),
                ]
            },
            accepted_photo: None,
        };
        self.mutation(receipt, &key, |tx| {
            let mut prepared = store::preparation_in(tx, prep.id)?;
            prepared.portraits.push(review.clone());
            store::save(tx, &prepared)?;
            Ok(review)
        })
    }

    pub fn accept_portrait(
        &mut self,
        preparation: Uuid,
        id: Uuid,
        receipt: Option<&str>,
    ) -> Result<Photo> {
        let key = project::signature("accept-portrait", &(preparation, id))?;
        if let Some(saved) = project::receipt(&self.db, receipt, &key)? {
            return Ok(saved);
        }
        let prep = self.external_preparation(preparation)?;
        let review = prep
            .portraits
            .iter()
            .find(|r| r.id == id)
            .ok_or_else(|| invalid("unknown portrait review"))?;

        let candidate = store::candidate(&prep, review.request.candidate)?;
        let original = candidate
            .original
            .as_ref()
            .ok_or_else(|| invalid("missing native candidate"))?;
        store::verify(self, preparation, original)?;
        store::verify(self, preparation, &review.sheet)?;
        let mut photo = self.prepare_import(self.root.join(&original.path), ImportMode::Copy)?;
        photo.name = format!(
            "Portrait {}",
            candidate.label.as_deref().unwrap_or("restoration")
        );
        if photo.asset_hash != candidate.source_blake3 {
            return Err(Error::source_modified(
                "portrait differs from reviewed input",
            ));
        }
        self.mutation(receipt, &key, |tx| {
            let mut prep = store::preparation_in(tx, preparation)?;
            let review = prep
                .portraits
                .iter_mut()
                .find(|r| r.id == id)
                .ok_or_else(|| invalid("unknown portrait review"))?;
            if let Some(photo) = review.accepted_photo {
                return project::photo_in(tx, &photo.to_string());
            }
            project::insert_photo(tx, &photo)?;
            let mut revision = project::revision_in(tx, photo.id, photo.initial_revision)?;
            let adjustment = match &review.refinement {
                Some(r) if r.status.is_some() && r.changed_pixels == 0 => None,
                Some(r) => Some(store::portrait_patch(
                    self,
                    tx,
                    &photo,
                    &revision,
                    preparation,
                    r,
                )?),
                None => Some(
                    correction(&review.regions)?
                        .ok_or_else(|| invalid("no supported correction to accept"))?,
                ),
            };
            if let Some(adjustment) = adjustment {
                project::prepare_edit(
                    tx,
                    &photo,
                    &mut revision,
                    Edit::Add {
                        adjustment,
                        strength: 1.,
                        index: None,
                    },
                )?;
                photo.current_revision = project::commit_revision(tx, revision)?.id;
            }
            review.accepted_photo = Some(photo.id);
            if let Some(r) = &mut review.refinement
                && r.status.is_some()
            {
                r.accepted_revision = Some(photo.current_revision);
            }
            store::save(tx, &prep)?;
            Ok(photo)
        })
    }
}
