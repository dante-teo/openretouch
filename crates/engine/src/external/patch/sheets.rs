use super::*;

#[derive(Debug, Serialize, JsonSchema)]
pub struct PatchReview {
    pub photo_id: Uuid,
    pub revision_id: Uuid,
    pub operation_id: Uuid,
    pub baseline_revision_id: Option<Uuid>,
    pub placement: PixelRegion,
    pub panels: [String; 3],
    pub sheets: Vec<PatchSheet>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PatchSheet {
    pub region: PixelRegion,
    pub artifact: super::super::ExternalAsset,
}

fn page_spans(start: u32, length: u32, limit: u32) -> impl Iterator<Item = (u32, u32)> {
    const EDGE: u32 = 1024;
    const PAD: u32 = 32;
    let end = limit.min((start + length).saturating_add(PAD));
    std::iter::successors(Some(start.saturating_sub(PAD)), move |&pos| {
        (end - pos > EDGE).then(|| pos + (EDGE - PAD * 2))
    })
    .map(move |pos| (pos, EDGE.min(end - pos)))
}

fn regions(area: PixelRegion, width: u32, height: u32) -> Vec<PixelRegion> {
    let mut pages = Vec::new();
    for (y, height) in page_spans(area.y, area.height, height) {
        for (x, width) in page_spans(area.x, area.width, width) {
            pages.push(PixelRegion {
                x,
                y,
                width,
                height,
            });
        }
    }
    pages
}

fn review_sheet(
    region: PixelRegion,
    before: &Raster,
    after: Option<&Raster>,
    patch: &PatchRender,
    hard: &[f32],
) -> Result<Raster> {
    let area = patch.area;
    let width = region.width as usize;
    let mut sheet = pipeline::canvas(region.width * 3, region.height)?;
    for (row, pixels) in sheet.pixels.chunks_exact_mut(width * 3).enumerate() {
        let (left, rest) = pixels.split_at_mut(width);
        let (middle, overlay) = rest.split_at_mut(width);
        let y = region.y + row as u32;
        let start = y as usize * before.width as usize + region.x as usize;
        left.copy_from_slice(&before.pixels[start..start + width]);
        middle.copy_from_slice(&after.unwrap_or(before).pixels[start..start + width]);
        for col in 0..width {
            let x = region.x + col as u32;
            let mut tint = [0.; 3];
            if (area.x..area.x + area.width).contains(&x)
                && (area.y..area.y + area.height).contains(&y)
            {
                let i = (y - area.y) as usize * area.width as usize + (x - area.x) as usize;
                if after.is_none() {
                    middle[col] = patch.image.pixels[i];
                }
                let restored = patch.restored[i];
                let external = patch.weights[i] - restored;
                let detail = patch.detail.get(i).copied().unwrap_or_default() * external;
                tint = [hard[i], external, restored + detail];
            }
            let [r, g, b, _] = middle[col];
            overlay[col] = [
                r * 0.35 + tint[0] * 0.65,
                g * 0.35 + tint[1] * 0.65,
                b * 0.35 + tint[2] * 0.65,
                1.,
            ];
        }
    }
    Ok(sheet)
}

impl Project {
    pub fn external_patch_review(
        &self,
        photo: &str,
        selection: &crate::Selection,
        operation: Uuid,
        baseline: Option<&crate::Selection>,
    ) -> Result<PatchReview> {
        let photo = self.photo(photo)?;
        let revision = self.revision(&photo.id.to_string(), selection)?;
        let (index, op, patch) = patch_operation(&revision, operation)?;
        let prefix = stages(&photo, &revision.graph)?;
        let stage = &prefix[index];
        check_dependencies(self, &photo, op, &prefix[..=index])?;
        let prepared = store::preparation_in(&self.db, patch.preparation)?;
        let base = baseline
            .map(|s| self.revision(&photo.id.to_string(), s))
            .transpose()?;
        if let Some(base) = &base {
            let aligned = |other: &Stage| {
                other.geometry == stage.geometry && other.deformation_key == stage.deformation_key
            };
            if !prefix[index..].iter().all(aligned)
                || !aligned(stages(&photo, &base.graph)?.last().unwrap())
            {
                return Err(invalid(
                    "review baseline and final revision must share the patch geometry. Omit --baseline for operation review",
                ));
            }
        }
        let (input, _) = self.render_prefix_scaled(&photo, revision.clone(), index, None)?;
        let strength = if op.enabled {
            revision.graph.operation_strength(op) as f32
        } else {
            0.
        };
        let rendered = render_patch(
            self,
            &input,
            stage,
            &prepared,
            patch,
            strength,
            RenderPatchMode::Sheet,
        )?;
        let area = rendered.area;
        let pages = regions(area, input.width, input.height);
        let retained = input.pixels.len() as u64 * 16;
        let patch_bytes = rendered.weights.len() as u64 * 28 + rendered.detail.len() as u64 * 4;
        let sheet_bytes = pages
            .iter()
            .map(|r| u64::from(r.width) * u64::from(r.height) * 96)
            .max()
            .unwrap();
        resource::check_bytes(
            retained * if base.is_some() { 2 } else { 1 } + patch_bytes + sheet_bytes,
        )?;
        let hard = hard_weights(self, &input, stage, patch.masks.as_ref(), area)?;
        let (before, after, labels) = if let Some(base) = &base {
            drop(input);
            let before = resource::with_retained_bytes(patch_bytes, || {
                self.render_revision(&photo, base, None, None, None)
            })?
            .0;
            let after = resource::with_retained_bytes(
                patch_bytes + before.pixels.len() as u64 * 16,
                || self.render_revision(&photo, &revision, None, None, None),
            )?
            .0;
            (before, Some(after), ["baseline", "revision"])
        } else {
            (input, None, ["operation input", "operation output"])
        };
        let mut sheets = Vec::with_capacity(pages.len());
        for region in pages {
            let sheet = review_sheet(region, &before, after.as_ref(), &rendered, &hard)?;
            let artifact = crate::inspection::external_evidence(self, "comparison", &sheet)?;
            sheets.push(PatchSheet { region, artifact });
        }
        if sheets.iter().any(|s| !s.artifact.path.is_file()) {
            return Err(Error::new(
                ErrorCode::Unsupported,
                "the review pages do not fit together in the inspection cache",
            ));
        }
        Ok(PatchReview {
            photo_id: photo.id,
            revision_id: revision.id,
            operation_id: operation,
            baseline_revision_id: base.map(|b| b.id),
            placement: area,
            panels: [
                labels[0].into(),
                labels[1].into(),
                "green: patch coverage, red: hard protection, blue: full pixel restoration, cyan: detail restoration".into(),
            ],
            sheets,
        })
    }
}

#[test]
fn native_pages_clip_padding_and_overlap() {
    let pages = regions(
        PixelRegion {
            x: 10,
            y: 40,
            width: 1100,
            height: 30,
        },
        1120,
        80,
    );
    assert_eq!(
        pages,
        [
            PixelRegion {
                x: 0,
                y: 8,
                width: 1024,
                height: 72
            },
            PixelRegion {
                x: 960,
                y: 8,
                width: 160,
                height: 72
            }
        ]
    );
}
