use super::*;

#[derive(Clone, Copy, Debug, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FinalFindingStatus {
    StillPresent,
    Resolved,
    NotVerified,
}

#[derive(Clone, Debug, JsonSchema, Serialize)]
pub struct FinalFindingAssessment {
    pub status: FinalFindingStatus,
    pub detail: String,
    pub final_region: Option<PixelRegion>,
    pub matching_samples: u64,
    pub clipped_samples: u64,
}

impl FinalFindingAssessment {
    pub(super) fn unverified(detail: impl Into<String>) -> Self {
        Self {
            status: FinalFindingStatus::NotVerified,
            detail: detail.into(),
            final_region: None,
            matching_samples: 0,
            clipped_samples: 0,
        }
    }
}

fn corresponding_region(from: &Stage, to: &Stage, region: PixelRegion) -> Option<PixelRegion> {
    let (a, b) = (from.geometry, to.geometry);
    let (dx, dy) = if a == b
        && from.transform_id == to.transform_id
        && from.deformation_key == to.deformation_key
    {
        (0.0, 0.0)
    } else {
        // Integer crops preserve exact pixel correspondence. Other transforms
        // can resample or move the observations within their original bounds.
        if from.deformation_key.is_some()
            || to.deformation_key.is_some()
            || a.lens.is_some()
            || b.lens.is_some()
            || a.source_transform.is_some()
            || b.source_transform.is_some()
            || a.window.width != f64::from(a.width)
            || a.window.height != f64::from(a.height)
            || b.window.width != f64::from(b.width)
            || b.window.height != f64::from(b.height)
        {
            return None;
        }
        (a.window.x - b.window.x, a.window.y - b.window.y)
    };
    let x = f64::from(region.x) + dx;
    let y = f64::from(region.y) + dy;
    (x.fract() == 0.0
        && y.fract() == 0.0
        && x >= 0.0
        && y >= 0.0
        && x + f64::from(region.width) <= f64::from(b.width)
        && y + f64::from(region.height) <= f64::from(b.height))
    .then_some(PixelRegion {
        x: x as u32,
        y: y as u32,
        ..region
    })
}

pub(super) fn assess(
    project: &Project,
    photo: &Photo,
    revision: &Revision,
    finding: &ReviewFinding,
    profile: &ExportProfile,
    gamut: GamutMapping,
) -> FinalFindingAssessment {
    if finding.issue != ReviewIssue::Clipping {
        return FinalFindingAssessment::unverified(
            "This operation-level check has no equivalent final-image measurement.",
        );
    }
    measure(project, photo, revision, finding, profile, gamut)
        .unwrap_or_else(|error| FinalFindingAssessment::unverified(error.message))
}

fn measure(
    project: &Project,
    photo: &Photo,
    revision: &Revision,
    finding: &ReviewFinding,
    profile: &ExportProfile,
    gamut: GamutMapping,
) -> Result<FinalFindingAssessment> {
    let graph = stages(photo, &revision.graph)?;
    let index = finding.input_stage;
    let region = finding.operation_region;
    let Some(final_region) = corresponding_region(&graph[index + 1], graph.last().unwrap(), region)
        .filter(|_| graph[index].geometry == graph[index + 1].geometry)
    else {
        return Ok(FinalFindingAssessment::unverified(
            "The complete finding has no verified pixel correspondence on the final canvas.",
        ));
    };
    if u64::from(region.width) * u64::from(region.height) > 1_048_576 {
        return Ok(FinalFindingAssessment::unverified(
            "The finding exceeds the native-pixel reassessment budget.",
        ));
    }
    let before = project.render_prefix_region(photo, revision.clone(), index, region)?;
    let after = project.render_prefix_region(photo, revision.clone(), index + 1, region)?;
    let final_raster = project
        .render_revision(photo, revision, None, Some(final_region), None)?
        .0;
    let mut evidence = Vec::new();
    let mut missing = 0;
    let reported = |name: &str| {
        finding
            .evidence
            .details
            .get(name)
            .is_some_and(|&fraction| fraction > 0.0)
    };
    let (reported_black, reported_white) = (
        reported("fraction_new_black_clipping"),
        reported("fraction_new_highlight_clipping"),
    );
    for ((before, after), final_pixel) in before
        .pixels
        .into_iter()
        .zip(after.pixels)
        .zip(final_raster.pixels)
    {
        let (black, white) = detection::new_clipping(before, after);
        let kind = (black && reported_black, white && reported_white);
        if kind.0 || kind.1 {
            if final_pixel[3] >= 0.99 {
                evidence.push((final_pixel, kind));
            } else {
                missing += 1;
            }
        }
    }
    let pixels: Vec<_> = evidence.iter().map(|&(pixel, _)| pixel).collect();
    let clipped = crate::export::clipping_samples(&pixels, profile, gamut)?;
    let clipped_samples = clipped
        .into_iter()
        .zip(&evidence)
        .filter(|&((black, white), &(_, (old_black, old_white)))| {
            (black && old_black) || (white && old_white)
        })
        .count() as u64;
    let (status, detail) = if clipped_samples > 0 {
        (
            FinalFindingStatus::StillPresent,
            "Corresponding pixels still reach the same clipping endpoint in the output profile.",
        )
    } else if evidence.is_empty() || missing > 0 {
        (
            FinalFindingStatus::NotVerified,
            "There is insufficient opaque, matching pixel evidence to verify resolution.",
        )
    } else {
        (
            FinalFindingStatus::Resolved,
            "The matching pixels have headroom in the final render in the output profile.",
        )
    };
    Ok(FinalFindingAssessment {
        status,
        detail: detail.into(),
        final_region: Some(final_region),
        matching_samples: evidence.len() as u64,
        clipped_samples,
    })
}
