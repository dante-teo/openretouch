use rayon::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Adjustment, Error, ErrorCode, Mapping, PixelRegion, Project, Rect, RenderTarget, Result,
    color::{Pixel, Raster},
    model::stages,
    pipeline::{blit, canvas},
    project::revision_in,
};

use super::{
    Area, Retouch, SkinCorrection, check_dependencies, make_patch, pixel, rgb, support, texture,
    tone, weights,
};

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RetouchView {
    Compare,
    Effect,
    Difference,
    Displacement,
    Grid,
    Protection,
    Constraints,
    Silhouette,
    ExposedBackground,
    UnresolvedRepair,
    Donors,
    RepairBoundary,
    RepairSeams,
    HairResidual,
    HairDirection,
    Landmarks,
    LowFrequency,
    HighFrequency,
    ChromaDifference,
    LuminanceDifference,
    SmoothingMask,
    TextureLoss,
    OverRetouch,
    DodgeProposal,
    BurnProposal,
}

impl Project {
    pub(crate) fn retouch_evidence(
        &self,
        target: &RenderTarget,
        operation: Uuid,
        view: RetouchView,
        roi: Option<PixelRegion>,
    ) -> Result<(Raster, Vec<Mapping>)> {
        let photo = self.photo(&target.photo_id.to_string())?;
        let revision = revision_in(&self.db, photo.id, target.revision_id)?;
        let index = revision
            .graph
            .operations
            .iter()
            .position(|op| op.id == operation)
            .ok_or_else(|| {
                Error::new(
                    ErrorCode::NotFound,
                    format!("operation {operation} was not found"),
                )
            })?;
        let op = &revision.graph.operations[index];
        let Adjustment::Retouch {
            version,
            parameters,
            masks,
            ..
        } = &op.adjustment
        else {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "retouch evidence needs a retouch operation",
            ));
        };
        let prefix = stages(&photo, &revision.graph)?;
        check_dependencies(self, &photo, op, &prefix[..=index])?;
        let (input, mut mapping) =
            self.render_prefix_scaled(&photo, revision.clone(), index, None)?;
        let size = (input.width, input.height);
        let bounds = Rect::image(size.0, size.1);
        let mut donor_points = vec![];
        let mut donor_strokes = vec![];
        if matches!(view, RetouchView::HairResidual | RetouchView::HairDirection) && *version != 3 {
            return Err(super::invalid("hair evidence requires a version 3 repair"));
        }
        if matches!(
            view,
            RetouchView::RepairBoundary | RetouchView::RepairSeams | RetouchView::UnresolvedRepair
        ) && !parameters.is_repair()
        {
            return Err(super::invalid(
                "repair boundary views require a clone, heal or inpaint operation",
            ));
        }
        let mut geometry = None;
        let texture_view = texture::EvidenceView::from_retouch(view);
        let adaptive = match (parameters.texture(), texture_view) {
            (Some(settings), Some(view)) => Some((settings, view)),
            (None, Some(view)) if !view.is_frequency() => {
                return Err(super::invalid(
                    "this view requires an adaptive texture operation",
                ));
            }
            _ => None,
        };
        let adaptive_support = if adaptive.is_some() {
            support(self, parameters, masks.as_ref(), size)?
        } else {
            None
        };
        let bands = match view {
            RetouchView::LowFrequency | RetouchView::HighFrequency if adaptive.is_none() => {
                let radius = match parameters {
                    Retouch::Frequency { settings } => settings.radius,
                    Retouch::Skin {
                        correction:
                            SkinCorrection::Smooth { radius, .. }
                            | SkinCorrection::ToneEven { radius, .. }
                            | SkinCorrection::TextureRecover { radius, .. },
                    } => *radius,
                    _ => {
                        return Err(Error::new(
                            ErrorCode::InvalidArgument,
                            "frequency views require a frequency or texture operation",
                        ));
                    }
                };
                Some(radius)
            }
            _ => None,
        };
        if matches!(
            view,
            RetouchView::Grid
                | RetouchView::Displacement
                | RetouchView::Constraints
                | RetouchView::Silhouette
                | RetouchView::ExposedBackground
        ) && !parameters.is_liquify()
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "deformation views require liquify",
            ));
        }
        let (anchors, lines, subject_record) = match parameters {
            Retouch::Liquify {
                anatomy,
                constraints,
                ..
            } => {
                let anchors = anatomy
                    .iter()
                    .flat_map(super::AnatomyGeometry::anchors)
                    .chain(constraints.iter().flat_map(|c| c.anchors.iter().copied()))
                    .collect::<Vec<_>>();
                let lines = constraints.as_ref().map_or(&[][..], |c| c.lines.as_slice());
                let subject = if matches!(
                    view,
                    RetouchView::Silhouette | RetouchView::ExposedBackground
                ) {
                    let (subject, _) = anatomy.as_ref().ok_or_else(|| super::invalid("silhouette evidence needs an anatomical reshape with saved subject evidence"))?.identity();
                    Some(crate::vision::subject_in(&self.db, photo.id, subject)?)
                } else {
                    None
                };
                (anchors, lines, subject)
            }
            _ => (vec![], &[][..], None),
        };
        let silhouette = subject_record
            .as_ref()
            .map(|(analysis, index)| {
                crate::vision::subject_silhouette(self, &analysis.subjects[*index], size)
            })
            .transpose()?;
        let patch = if bands.is_none() && adaptive.is_none() {
            let (patch, candidates, warp) = make_patch(
                self,
                &photo,
                &input,
                op,
                revision.graph.operation_strength(op),
            )?;
            geometry = warp.and_then(|result| result.anatomy);
            if view == RetouchView::Landmarks && geometry.is_none() {
                return Err(Error::new(
                    ErrorCode::Unsupported,
                    "landmark evidence requires a measured anatomical reshape",
                ));
            }
            if matches!(view, RetouchView::Donors) {
                let strokes = match parameters {
                    Retouch::Clone {
                        source, strokes, ..
                    }
                    | Retouch::Heal {
                        source, strokes, ..
                    } if matches!(
                        source,
                        super::DonorSource::Input | super::DonorSource::Original
                    ) || matches!(source, super::DonorSource::Revision { photo_id, .. } if *photo_id == photo.id) =>
                    {
                        strokes
                    }
                    _ => {
                        return Err(Error::new(
                            ErrorCode::Unsupported,
                            "donor overlays require coordinates on the target photo's source grid",
                        ));
                    }
                };
                for entry in strokes.iter().filter(|s| s.stroke.active()) {
                    let point = match entry.donor {
                        super::Donor::Point { point, .. } => Some(point),
                        super::Donor::Auto { .. } => candidates
                            .iter()
                            .find(|c| c.stroke_id == entry.stroke.id && c.selected != Some(false))
                            .map(|c| c.point),
                    };
                    if let Some(point) = point {
                        if *version == 3 {
                            donor_strokes.push(super::repair_v2::donor_footprint(entry, point));
                            continue;
                        }
                        let scale = match entry.donor {
                            super::Donor::Point { scale, .. } if *version == 2 => scale,
                            _ => 1.0,
                        };
                        donor_points.push((point, f64::from(entry.stroke.brush.radius * scale)));
                    }
                }
            }
            patch
        } else {
            None
        };
        let region = roi
            .or_else(|| {
                if view == RetouchView::Donors {
                    return None;
                }
                adaptive_support
                    .or_else(|| patch.as_ref().map(|p| p.area))
                    .map(|area| area.grow(12, size).into())
            })
            .unwrap_or(PixelRegion {
                x: 0,
                y: 0,
                width: size.0,
                height: size.1,
            });
        if !Rect::from(region).fits(bounds) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "evidence ROI must fit the source grid",
            ));
        }
        let area = Area::from(region);
        let mut donor_ink = Vec::<f32>::new();
        if !donor_strokes.is_empty() {
            crate::resource::check_bytes(16 * input.pixels.len() as u64 + 32 * area.len() as u64)?;
            donor_ink.resize(area.len(), 0.0);
            for stroke in donor_strokes {
                if let Some(part) = stroke.area(size).and_then(|part| part.intersection(area)) {
                    for (i, weight) in stroke.rasterize(part, size).into_iter().enumerate() {
                        let (x, y) = part.xy(i);
                        let j = area.index(x, y).unwrap();
                        donor_ink[j] = donor_ink[j].max(weight);
                    }
                }
            }
        }
        mapping.artifact = Rect::image(area.width, area.height);
        mapping.source = region.into();
        mapping.set_artifact_transform_id();
        if let Some((settings, view)) = adaptive {
            let scales = texture::Scales::new(settings, adaptive_support.unwrap_or(area), size);
            let coverage = weights(self, masks.as_ref(), area.grow(scales.halo(), size), size)?;
            let strength =
                parameters.render_strength(op, revision.graph.operation_strength(op)) as f32;
            let pixels = texture::render_evidence(
                &input, &coverage, settings, strength, scales, area, view,
            )?;
            return Ok((
                Raster {
                    width: area.width,
                    height: area.height,
                    pixels,
                },
                vec![mapping],
            ));
        }
        let memory = if bands.is_some() {
            64
        } else if view == RetouchView::Compare {
            65
        } else {
            17
        };
        crate::resource::check_bytes(
            16 * input.pixels.len() as u64
                + patch.as_ref().map_or(0, |p| 28 * p.area.len() as u64)
                + memory * area.len() as u64,
        )?;
        let coverage = if view == RetouchView::Protection {
            Some(weights(self, masks.as_ref(), area, size)?)
        } else {
            None
        };
        let bands = bands
            .map(|radius| -> Result<_> {
                let expanded = area.grow(radius, size);
                crate::resource::check_bytes(
                    16 * input.pixels.len() as u64
                        + 48 * expanded.len() as u64
                        + 16 * area.len() as u64,
                )?;
                let coverage = weights(self, masks.as_ref(), expanded, size)?;
                Ok((
                    tone::low_band(&input, &coverage, expanded, radius),
                    expanded,
                ))
            })
            .transpose()?;
        let grayscale = |v| [v, v, v, 1.0];
        let output_pixels: Vec<Pixel> = (0..area.len())
            .into_par_iter()
            .map(|i| {
                let (x, y) = area.xy(i);
                let before = pixel(&input, x, y);
                let entry = patch
                    .as_ref()
                    .and_then(|patch| patch.area.index(x, y).map(|i| (patch, i)));
                let after = entry.map_or(before, |(p, i)| p.pixels[i]);
                let delta = entry
                    .and_then(|(p, i)| p.field.as_ref().map(|f| f[i]))
                    .unwrap_or([0.0; 2]);
                match view {
                    RetouchView::Compare => after,
                    RetouchView::Effect => grayscale(entry.map_or(0.0, |(p, i)| p.ink[i])),
                    RetouchView::Difference => {
                        let amount = before
                            .into_iter()
                            .zip(after)
                            .map(|(a, b)| (b - a).abs())
                            .fold(0.0, f32::max);
                        let intensity = (8.0 * amount).clamp(0.0, 1.0);
                        [intensity, intensity * intensity * 0.4, 0.0, 1.0]
                    }
                    RetouchView::RepairBoundary | RetouchView::RepairSeams => {
                        let magnitude =
                            entry.map_or(0.0, |(p, i)| super::repair_v2::seam_at(&input, p, i));
                        if view == RetouchView::RepairBoundary {
                            grayscale((magnitude * 14.0).min(1.0))
                        } else if magnitude > super::repair_v2::SEAM_THRESHOLD {
                            super::mix(after, [1.0, 0.2, 0.01, 1.0], 0.85)
                        } else {
                            after
                        }
                    }
                    RetouchView::HairResidual | RetouchView::HairDirection => {
                        let result = patch
                            .as_ref()
                            .and_then(|p| super::hair::diagnostic(&input, p, x, y));
                        let Some((before, residual, gradient)) = result else {
                            return if view == RetouchView::HairResidual {
                                after
                            } else {
                                grayscale(0.0)
                            };
                        };
                        if view == RetouchView::HairDirection {
                            grayscale((gradient * 14.0).min(1.0))
                        } else if super::hair::is_residual(before, residual) {
                            super::mix(after, [1.0, 0.55, 0.02, 1.0], 0.82)
                        } else {
                            after
                        }
                    }
                    RetouchView::ChromaDifference => {
                        let [_, a, b] = crate::adjustment::oklab(rgb(before));
                        let [_, c, d] = crate::adjustment::oklab(rgb(after));
                        grayscale(((a - c).hypot(b - d) * 20.0).min(1.0))
                    }
                    RetouchView::LuminanceDifference => {
                        let delta = (crate::adjustment::luminance(rgb(after))
                            - crate::adjustment::luminance(rgb(before)))
                            * 12.0;
                        [delta.clamp(0.0, 1.0), 0.0, (-delta).clamp(0.0, 1.0), 1.0]
                    }
                    RetouchView::TextureLoss | RetouchView::OverRetouch => {
                        if entry.is_none_or(|(p, i)| p.ink[i] == 0.0)
                            || x < 3
                            || y < 3
                            || x + 3 >= size.0
                            || y + 3 >= size.1
                        {
                            return grayscale(0.0);
                        }
                        let luma = |p| crate::adjustment::luminance(rgb(p));
                        let old = crate::review::texture_amplitude(x, y, |x, y| {
                            luma(pixel(&input, x, y))
                        });
                        let new = crate::review::texture_amplitude(x, y, |x, y| {
                            patch
                                .as_ref()
                                .and_then(|p| p.area.index(x, y).map(|i| p.pixels[i]))
                                .map_or_else(|| luma(pixel(&input, x, y)), luma)
                        });
                        let loss = ((old - new) / old.max(1e-6)).clamp(0.0, 1.0);
                        if view == RetouchView::TextureLoss {
                            grayscale(loss * super::smooth(old / 0.008))
                        } else if old > 0.008 && loss > 0.28 {
                            [loss, loss * 0.22, 0.0, 1.0]
                        } else {
                            grayscale(0.0)
                        }
                    }
                    RetouchView::SmoothingMask
                    | RetouchView::DodgeProposal
                    | RetouchView::BurnProposal => unreachable!("adaptive evidence returned above"),
                    RetouchView::Displacement => {
                        let scale = match parameters {
                            Retouch::Liquify {
                                max_displacement, ..
                            } => *max_displacement,
                            _ => unreachable!(),
                        };
                        let level = (delta[0].hypot(delta[1]) / scale).clamp(0.0, 1.0);
                        [
                            level,
                            level * 0.5,
                            level * (0.5 - 0.5 * delta[0].signum()),
                            1.0,
                        ]
                    }
                    RetouchView::Protection => {
                        let value = coverage.as_ref().unwrap().at(x, y);
                        grayscale(value)
                    }
                    RetouchView::Constraints => {
                        let point = area.point(i);
                        if anchors
                            .iter()
                            .any(|&p| super::brush::distance(p, point) <= 3.0)
                        {
                            super::mix(after, [0.04, 0.55, 1.0, 1.0], 0.9)
                        } else if lines
                            .iter()
                            .any(|&line| super::contour::segment_distance(point, line) <= 1.0)
                        {
                            super::mix(after, [1.0, 0.66, 0.02, 1.0], 0.85)
                        } else {
                            after
                        }
                    }
                    RetouchView::Silhouette | RetouchView::ExposedBackground => {
                        let mask = silhouette.as_ref().expect("anatomical silhouette evidence");
                        let point = area.point(i);
                        let warped = |p: crate::Point| {
                            let [dx, dy] = patch
                                .as_ref()
                                .and_then(|p| p.field.as_ref().map(|f| (p.area, f)))
                                .map_or([0.0; 2], |(area, f)| {
                                    super::warp::field_sample(f, area, p)
                                });
                            mask(crate::Point {
                                x: p.x + f64::from(dx),
                                y: p.y + f64::from(dy),
                            }) > 0.0
                        };
                        let original = mask(point) > 0.0;
                        let modified = warped(point);
                        if view == RetouchView::ExposedBackground {
                            if original && !modified {
                                super::mix(after, [0.98, 0.48, 0.0, 1.0], 0.8)
                            } else {
                                after
                            }
                        } else {
                            let neighbors = [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)].map(
                                |(dx, dy)| crate::Point {
                                    x: point.x + dx,
                                    y: point.y + dy,
                                },
                            );
                            let old = neighbors.iter().any(|&p| (mask(p) > 0.0) != original);
                            let new = neighbors.iter().any(|&p| warped(p) != modified);
                            let tint = match (old, new) {
                                (true, true) => [0.95, 0.9, 0.04, 1.0],
                                (true, false) => [1.0, 0.08, 0.02, 1.0],
                                (false, true) => [0.02, 1.0, 0.22, 1.0],
                                (false, false) => after,
                            };
                            super::mix(after, tint, 0.8)
                        }
                    }
                    RetouchView::UnresolvedRepair => {
                        let failed = entry.is_some_and(|(patch, j)| {
                            patch.unresolved_repair.as_ref().map_or_else(
                                || {
                                    patch
                                        .repair_issues
                                        .iter()
                                        .any(|issue| Area::from(issue.bounds).index(x, y).is_some())
                                },
                                |pixels| pixels[j],
                            )
                        });
                        if failed {
                            super::mix(after, [0.95, 0.11, 0.02, 1.0], 0.75)
                        } else {
                            after
                        }
                    }
                    RetouchView::Grid => {
                        let edge = |xy: f32| {
                            let t = xy.rem_euclid(16.0);
                            t.min(16.0 - t)
                        };
                        let w = (1.0 - edge(x as f32 + delta[0]).min(edge(y as f32 + delta[1])))
                            .clamp(0.0, 0.8);
                        super::mix(after, [0.05, 0.9, 0.5, 1.0], w)
                    }
                    RetouchView::Landmarks => {
                        let point = area.point(i);
                        let (before, after_points) = geometry.as_ref().unwrap().contours();
                        let cross = |points: &[crate::Point]| {
                            points.iter().any(|p| {
                                let x = (p.x - point.x).abs();
                                let y = (p.y - point.y).abs();
                                x.max(y) <= 8.0 && x.min(y) <= 0.9
                            })
                        };
                        if cross(after_points) {
                            super::mix(after, [0.02, 1.0, 0.25, 1.0], 0.9)
                        } else if cross(before) {
                            super::mix(after, [1.0, 0.1, 0.05, 1.0], 0.85)
                        } else if cross(&anchors) {
                            super::mix(after, [0.04, 0.55, 1.0, 1.0], 0.9)
                        } else {
                            after
                        }
                    }
                    RetouchView::Donors => {
                        let p = area.point(i);
                        let footprint = donor_ink.get(i).copied().unwrap_or(0.0);
                        if footprint > 0.0 {
                            super::mix(before, [0.05, 0.9, 0.5, 1.0], 0.85 * footprint)
                        } else if donor_points
                            .iter()
                            .any(|&(center, r)| (super::brush::distance(center, p) - r).abs() < 1.3)
                        {
                            super::mix(before, [0.05, 0.9, 0.5, 1.0], 0.85)
                        } else if *version >= 2 {
                            super::mix(
                                before,
                                [0.05, 0.42, 1.0, 1.0],
                                entry.map_or(0.0, |(patch, i)| 0.65 * patch.ink[i]),
                            )
                        } else {
                            before
                        }
                    }
                    RetouchView::LowFrequency | RetouchView::HighFrequency => {
                        let (low, expanded) = bands.as_ref().unwrap();
                        let base = low[expanded.index(x, y).unwrap()];
                        let value = if view == RetouchView::LowFrequency {
                            base
                        } else {
                            let original = rgb(before);
                            std::array::from_fn(|c| 0.18 + 2.0 * (original[c] - base[c]))
                        };
                        [value[0], value[1], value[2], 1.0]
                    }
                }
            })
            .collect();
        let output = Raster {
            width: area.width,
            height: area.height,
            pixels: output_pixels,
        };
        if view == RetouchView::Compare {
            let width = 2 * area.width + 4;
            let mut pair = canvas(width, area.height)?;
            for (i, row) in pair.pixels.chunks_exact_mut(width as usize).enumerate() {
                let start = (area.y as usize + i) * size.0 as usize + area.x as usize;
                row[..area.width as usize]
                    .copy_from_slice(&input.pixels[start..start + area.width as usize]);
            }
            blit(&mut pair, &output, area.width + 4, 0);
            let mut after = mapping.clone();
            after.artifact.x = f64::from(area.width + 4);
            Ok((pair, vec![mapping, after]))
        } else {
            Ok((output, vec![mapping]))
        }
    }
}
