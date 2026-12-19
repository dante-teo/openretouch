use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Adjustment, Edit, LocalMask, Point, Project, Result, Revision, Selection,
    model::stages,
    project::{check_expected, receipt, signature},
};

use super::{Retouch, Stroke, check_dependencies, invalid, make_patch, review, support, weights};

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExposureRepair {
    #[schemars(description = "The semantic liquify operation immediately before this repair.")]
    pub reshape: Uuid,
    pub strokes: Vec<Stroke>,
    pub masks: LocalMask,
}

impl Project {
    pub fn repair_reshape_exposure(
        &mut self,
        id: &str,
        request: ExposureRepair,
        expected: Option<Uuid>,
        request_id: Option<&str>,
    ) -> Result<Revision> {
        let key = signature("retouch repair-exposure", &(id, &request, expected))?;
        if let Some(saved) = receipt(&self.db, request_id, &key)? {
            return Ok(saved);
        }
        let photo = self.photo(id)?;
        check_expected(&photo, expected)?;
        let revision = self.revision(id, &Selection::Revision(photo.current_revision))?;
        let Some(previous) = revision
            .graph
            .operations
            .last()
            .filter(|op| op.id == request.reshape)
        else {
            return Err(invalid(
                "exposure repair must follow the selected reshape on the native grid",
            ));
        };
        let Adjustment::Retouch {
            parameters:
                Retouch::Liquify {
                    anatomy: Some(anatomy),
                    ..
                },
            ..
        } = &previous.adjustment
        else {
            return Err(invalid(
                "exposure repair needs a reshape with saved subject evidence",
            ));
        };
        let (subject, _) = anatomy.identity();
        let (analysis, index) = crate::vision::subject_in(&self.db, photo.id, subject)?;
        let size = (photo.source.width, photo.source.height);
        let silhouette = crate::vision::subject_silhouette(self, &analysis.subjects[index], size)?;
        let parameters = Retouch::Inpaint {
            mode: super::RepairMode::Patch,
            strokes: request.strokes,
        };
        parameters.validate(Some(&request.masks))?;
        let prefix = stages(&photo, &revision.graph)?;
        super::check_masks(&self.db, &photo, &request.masks, &prefix)?;
        let area = support(self, &parameters, Some(&request.masks), size)?
            .ok_or_else(|| review("exposure repair has no active masked brush support"))?;
        let coverage = weights(self, Some(&request.masks), area, size)?;
        let stage = revision.graph.operations.len() - 1;
        check_dependencies(self, &photo, previous, &prefix[..=stage])?;
        let (mut raster, _) = self.render_prefix_scaled(&photo, revision.clone(), stage, None)?;
        let (patch, _, _) = make_patch(self, &photo, &raster, previous, previous.strength)?;
        let patch = patch.ok_or_else(|| review("the reshape has no effective displacement"))?;
        let field = patch
            .field
            .as_ref()
            .expect("liquify patch has a displacement field");
        let mut tested = 0_u64;
        let mut outside = 0_u64;
        for stroke in parameters.strokes().filter(|stroke| stroke.active()) {
            let Some(part) = stroke.area(size).and_then(|part| part.intersection(area)) else {
                continue;
            };
            for (i, ink) in stroke.rasterize(part, size).into_iter().enumerate() {
                let (x, y) = part.xy(i);
                if ink == 0.0 || coverage.at(x, y) == 0.0 {
                    continue;
                }
                let p = part.point(i);
                let [dx, dy] = super::warp::field_sample(field, patch.area, p);
                let q = Point {
                    x: p.x + f64::from(dx),
                    y: p.y + f64::from(dy),
                };
                tested += 1;
                outside += u64::from(silhouette(p) <= 0.0 || silhouette(q) > 0.0);
            }
        }
        if tested == 0 || outside > 0 {
            return Err(review(format!(
                "exposure repair found {outside} of {tested} brush samples outside the estimated exposed silhouette; refine the repair mask after reviewing the native overlay",
            )));
        }
        patch.publish(&mut raster);
        drop(coverage);
        let edit = Edit::Add {
            adjustment: Adjustment::Retouch {
                parameters,
                masks: Some(request.masks),
                group: None,
            },
            strength: 1.0,
            index: None,
        };
        let mut prepared = revision.clone();
        prepared.graph.edit(&photo, revision.id, edit.clone())?;
        let operation = prepared.graph.operations.last().unwrap();
        let (repair, _, _) = make_patch(self, &photo, &raster, operation, operation.strength)?;
        if repair.is_none_or(|patch| patch.ink.iter().all(|&weight| weight == 0.0)) {
            return Err(review(
                "R13 reconstruction could not qualify visible background samples in the requested region",
            ));
        }
        self.edit_with_signature(id, edit, Some(revision.id), request_id, &key)
    }
}
