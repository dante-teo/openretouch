use std::collections::{HashMap, HashSet};

use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Adjustment, BodySide, ContourReshape, Error, ErrorCode, Graph, Laterality, LocalMask, Photo,
    Point, Preset, PresetBinding, PresetCategory, Project, ReshapeRegion, Result, Retouch,
    Revision, UpperArmReshape,
};

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum RecipeReshapeArea {
    UpperArm { side: BodySide },
    Contour { region: ReshapeRegion },
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RecipeReshapeSlot {
    pub slot_id: Uuid,
    pub area: RecipeReshapeArea,
}

/// Reviewed, source-oriented coordinates and transition masks for exactly one photo.
#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RecipeReshapeMapping {
    pub photo: Uuid,
    pub slot: Uuid,
    pub subject: Uuid,
    #[schemars(length(min = 1, max = 5))]
    pub contour: Vec<Point>,
    #[schemars(range(min = 0.5, max = 40.0))]
    pub inward_pixels: f32,
    #[schemars(range(min = 8.0, max = 512.0))]
    pub radius: f32,
    pub masks: LocalMask,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct ReshapeDependencies {
    pub subject: Uuid,
    pub analysis: Uuid,
    pub laterality: Laterality,
    pub masks: Vec<ReshapeMaskDependency>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct ReshapeMaskDependency {
    pub mask: Uuid,
    pub asset_blake3: String,
}

impl RecipeReshapeMapping {
    pub(crate) fn dependencies(
        &self,
        db: &Connection,
        photo: &Photo,
    ) -> Result<ReshapeDependencies> {
        if self.photo != photo.id
            || !(1..=5).contains(&self.contour.len())
            || self
                .contour
                .iter()
                .any(|point| !point.x.is_finite() || !point.y.is_finite())
            || !(0.5..=40.0).contains(&self.inward_pixels)
            || !(8.0..=512.0).contains(&self.radius)
            || self.inward_pixels > self.radius * 0.18
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "invalid photo or contour measurements for reshape mapping",
            ));
        }
        self.masks.validate()?;
        let (analysis, _) = crate::vision::subject_in(db, photo.id, self.subject)?;
        let laterality = crate::vision::subject_laterality(db, self.subject)?;
        let masks = self
            .masks
            .ids()
            .map(|id| {
                let mask = crate::selection::mask_in(db, id)?;
                crate::selection::check_photo(&mask, photo)?;
                Ok(ReshapeMaskDependency {
                    mask: id,
                    asset_blake3: mask.asset_blake3,
                })
            })
            .collect::<Result<_>>()?;
        Ok(ReshapeDependencies {
            subject: self.subject,
            analysis: analysis.id,
            laterality,
            masks,
        })
    }
}

pub(crate) type ReshapeMappings<'a> = HashMap<(Uuid, Uuid), &'a RecipeReshapeMapping>;

pub(crate) fn index_mappings<'a>(
    preset: &Preset,
    mappings: &'a [RecipeReshapeMapping],
) -> Result<ReshapeMappings<'a>> {
    let slots: HashSet<_> = preset.reshapes.iter().map(|shape| shape.slot_id).collect();
    let mut index = HashMap::with_capacity(mappings.len());
    for mapping in mappings {
        if mapping.photo.is_nil()
            || !slots.contains(&mapping.slot)
            || index
                .insert((mapping.photo, mapping.slot), mapping)
                .is_some()
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "supply one mapping per photo UUID and declared reshape slot",
            ));
        }
    }
    Ok(index)
}

pub(crate) fn missing_mapping() -> Error {
    Error::new(
        ErrorCode::RetouchNeedsReview,
        "this photo needs an explicit mapping for the reshape slot",
    )
}

pub(crate) fn reshape_slot_index(graph: &Graph, preset: Uuid, slot: Uuid) -> Option<usize> {
    graph.operations.iter().position(|op| {
        op.preset
            .as_ref()
            .is_some_and(|binding| binding.matches_slot(preset, slot))
    })
}

pub(crate) fn reshape_insertion_index(graph: &Graph) -> usize {
    graph
        .operations
        .iter()
        .position(|op| {
            op.enabled
                && op.strength > 0.0
                && matches!(
                    op.adjustment,
                    Adjustment::Crop { .. }
                        | Adjustment::Geometry { .. }
                        | Adjustment::LensProfile { .. }
                )
        })
        .unwrap_or(graph.operations.len())
}

impl Project {
    pub(crate) fn synchronize_reshape(
        &self,
        photo: &Photo,
        revision: &mut Revision,
        preset: &Preset,
        slot: &RecipeReshapeSlot,
        mapping: &RecipeReshapeMapping,
    ) -> Result<ReshapeDependencies> {
        let dependencies = mapping.dependencies(&self.db, photo)?;
        let index = reshape_slot_index(&revision.graph, preset.id, slot.slot_id);
        let position = index.unwrap_or_else(|| reshape_insertion_index(&revision.graph));
        let mut prefix = revision.clone();
        prefix.graph.operations.truncate(position);
        let (mut operation, laterality) = match slot.area {
            RecipeReshapeArea::UpperArm { side } => self.qualify_upper_arm(
                photo,
                &prefix,
                UpperArmReshape {
                    subject: mapping.subject,
                    side,
                    contour: mapping.contour.clone(),
                    inward_pixels: mapping.inward_pixels,
                    radius: mapping.radius,
                    masks: mapping.masks.clone(),
                },
            )?,
            RecipeReshapeArea::Contour { region } => self.qualify_contour(
                photo,
                &prefix,
                ContourReshape {
                    subject: mapping.subject,
                    region,
                    contour: mapping.contour.clone(),
                    inward_pixels: mapping.inward_pixels,
                    radius: mapping.radius,
                    masks: mapping.masks.clone(),
                },
            )?,
        };
        if dependencies.laterality != laterality {
            return Err(Error::new(
                ErrorCode::RevisionConflict,
                "subject laterality changed during reshape qualification",
            ));
        }
        operation.preset = Some(PresetBinding {
            preset_id: preset.id,
            slot_id: slot.slot_id,
            edition: preset.edition,
            category: PresetCategory::Retouch,
            overridden: false,
        });

        if let Some(index) = index {
            let existing = &revision.graph.operations[index];
            operation.id = existing.id;
            if let (
                Adjustment::Retouch {
                    parameters: Retouch::Liquify { strokes: after, .. },
                    ..
                },
                Adjustment::Retouch {
                    parameters:
                        Retouch::Liquify {
                            strokes: before, ..
                        },
                    ..
                },
            ) = (&mut operation.adjustment, &existing.adjustment)
            {
                for (new, old) in after.iter_mut().zip(before) {
                    new.stroke.id = old.stroke.id;
                }
            }
            if let (Some(after), Some(before)) = (&mut operation.anchor, &existing.anchor)
                && after.stage == before.stage
                && after.input_stage_key == before.input_stage_key
                && after.transform_id == before.transform_id
            {
                after.source_revision = before.source_revision;
            }
            revision.graph.operations[index] = operation;
        } else {
            revision.graph.operations.insert(position, operation);
        }
        Ok(dependencies)
    }
}
