use std::{
    collections::BTreeMap,
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
};

use image::{Rgba, RgbaImage};
use schemars::JsonSchema;
use serde::Serialize;

use super::{ExportReview, ReviewLocation};
use crate::{Error, PixelRegion, Result, resource};

#[derive(Debug, Serialize, JsonSchema)]
pub struct ExportReviewSheet {
    pub path: PathBuf,
    pub region: PixelRegion,
    pub location_index: usize,
    pub panels: Vec<String>,
}

fn window(location: &ReviewLocation) -> PixelRegion {
    let [x, y] = location.focus();
    let r = location.region;
    let width = r.width.min(1024);
    let height = r.height.min(1024);
    PixelRegion {
        x: x.saturating_sub(width / 2)
            .clamp(r.x, r.x + r.width - width),
        y: y.saturating_sub(height / 2)
            .clamp(r.y, r.y + r.height - height),
        width,
        height,
    }
}

pub(super) fn write(
    directory: &Path,
    review: &ExportReview,
    limit: u8,
) -> Result<Vec<ExportReviewSheet>> {
    let mut sources = BTreeMap::<&str, Vec<(usize, u32)>>::new();
    let mut sheets = Vec::new();
    let mut bytes = 0;
    for (index, location) in review
        .inspection
        .locations
        .iter()
        .take(limit.into())
        .enumerate()
    {
        let patch = review
            .patches
            .iter()
            .find(|p| Some(p.operation_id) == location.operation_id);
        let region = window(location);
        let mut panels = Vec::new();
        let mut add = |name: &str, file| {
            let offset = panels.len() as u32 * region.width;
            sources.entry(file).or_default().push((index, offset));
            panels.push(name.to_owned());
        };
        if let Some(file) = &review.previous_export {
            add("Previous export", file.as_str());
        }
        if let Some(input) = patch.and_then(|p| p.input.as_deref()) {
            add("Operation input", input);
        } else if review.previous_export.is_none() {
            add("Rendered revision", &review.rendered_revision);
        }
        add("Final export", &review.final_image);
        if let Some(mask) = patch.and_then(|p| p.mask.as_deref()) {
            add("Mask", mask);
        }
        bytes += u64::from(region.width) * u64::from(region.height) * panels.len() as u64 * 4;
        sheets.push(ExportReviewSheet {
            path: review
                .manifest
                .with_file_name(format!("location-{:02}.png", index + 1)),
            region,
            location_index: index,
            panels,
        });
    }
    if sheets.is_empty() {
        return Ok(sheets);
    }
    resource::check_bytes(bytes + 2 * 1024 * 1024)?;
    let mut canvases: Vec<_> = sheets
        .iter()
        .map(|s| RgbaImage::new(s.region.width * s.panels.len() as u32, s.region.height))
        .collect();
    for (name, destinations) in sources {
        let decoder = png::Decoder::new(BufReader::new(File::open(directory.join(name))?));
        let mut input = decoder.read_info().map_err(std::io::Error::from)?;
        let channels = match input.output_color_type() {
            (png::ColorType::Rgba, png::BitDepth::Eight) => 4,
            (png::ColorType::Rgb, png::BitDepth::Eight) => 3,
            _ => return Err(Error::argument("unexpected inspection panel format")),
        };
        let bottom = destinations
            .iter()
            .map(|&(i, _)| {
                let r = sheets[i].region;
                r.y + r.height
            })
            .max()
            .unwrap();
        for y in 0..bottom {
            let row = input
                .next_row()
                .map_err(std::io::Error::from)?
                .ok_or_else(|| Error::argument("incomplete inspection panel"))?;
            for &(i, offset) in &destinations {
                let r = sheets[i].region;
                if (r.y..r.y + r.height).contains(&y) {
                    let start = r.x as usize * channels;
                    let pixels = row
                        .data()
                        .get(start..start + r.width as usize * channels)
                        .ok_or_else(|| Error::argument("inspection row is too short"))?;
                    for (x, p) in pixels.chunks_exact(channels).enumerate() {
                        canvases[i].put_pixel(
                            offset + x as u32,
                            y - r.y,
                            Rgba([p[0], p[1], p[2], p.get(3).copied().unwrap_or(255)]),
                        );
                    }
                }
            }
        }
    }
    for (canvas, sheet) in canvases.into_iter().zip(&sheets) {
        canvas.save(directory.join(sheet.path.file_name().unwrap()))?;
    }
    Ok(sheets)
}
