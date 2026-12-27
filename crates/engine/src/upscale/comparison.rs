use std::{
    borrow::Cow,
    path::{Path, PathBuf},
};

use schemars::JsonSchema;
use serde::Serialize;
use uuid::Uuid;

use crate::{
    Error, ErrorCode, ExportOptions, ExportUpscale, OutputFormat, PixelRegion, Project, Rect,
    Result, ReviewGrid, Selection, color::Raster, delivery, inspection, model, pipeline, resource,
};

#[derive(Debug, Serialize, JsonSchema)]
pub struct UpscaleComparison {
    pub revision_id: Uuid,
    pub grid: ReviewGrid,
    pub region: PixelRegion,
    pub cache_hit: bool,
    pub options: ExportOptions,
    pub variants: Vec<UpscaleVariant>,
    pub viewer: Option<PathBuf>,
    pub manifest: Option<PathBuf>,
    pub sheet: Option<PathBuf>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct UpscaleVariant {
    pub strength: f32,
    pub image: Option<String>,
    pub panel: Option<PixelRegion>,
}

fn cropped(raster: Raster, region: PixelRegion) -> Result<Raster> {
    if (region.width, region.height) == (raster.width, raster.height) {
        return Ok(raster);
    }
    resource::check_bytes(
        16 * (raster.pixels.len() as u64 + u64::from(region.width) * u64::from(region.height)),
    )?;
    Ok(pipeline::region(&raster, region))
}

impl Project {
    pub fn compare_upscale(
        &self,
        photo: &str,
        revision: &Selection,
        mut options: ExportOptions,
        strengths: &[f32],
        roi: Option<PixelRegion>,
        output: &Path,
    ) -> Result<UpscaleComparison> {
        if !(2..=8).contains(&strengths.len())
            || strengths
                .iter()
                .enumerate()
                .any(|(i, s)| !(0.0..=1.0).contains(s) || strengths[..i].contains(s))
        {
            return Err(Error::argument(
                "compare 2 to 8 distinct strengths from 0 to 1",
            ));
        }
        if options.upscale.get_or_insert(ExportUpscale::Quality) != &ExportUpscale::Quality {
            return Err(Error::argument("strength comparison requires Quality mode"));
        }
        let format = if options.jpeg_subsampling.is_some() {
            OutputFormat::Jpeg
        } else if options.tiff_compression.is_some() {
            OutputFormat::Tiff
        } else {
            OutputFormat::Png
        };
        options.validate(format)?;
        resource::cache_limit()?;
        let output = self.retained_review_directory(output)?;
        let sheet = output
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("png"));
        if output.symlink_metadata().is_ok() {
            return Err(Error::new(
                ErrorCode::OutputCollision,
                "comparison output already exists",
            ));
        }
        let package = (!sheet)
            .then(|| inspection::Package::new(self, &output))
            .transpose()?;
        let photo = self.photo(photo)?;
        let revision = self.revision(&photo.id.to_string(), revision)?;
        let stages = model::stages(&photo, &revision.graph)?;
        let stage = stages.last().unwrap();
        let (w, h) = (stage.geometry.width, stage.geometry.height);
        let plan = delivery::ResizePlan::new(w, h, &options)?;
        let target = plan.target;
        let worker = plan.inference.ok_or_else(|| {
            Error::argument(
                "this size skips inference; use Quality level 1 for enhancement at source size",
            )
        })?;
        let panel = Rect::image(target.0, target.1);
        let region = roi.unwrap_or(PixelRegion {
            x: 0,
            y: 0,
            width: target.0,
            height: target.1,
        });
        if !Rect::from(region).fits(panel) {
            return Err(Error::argument("ROI must fit the upscaled image"));
        }
        let (width, header) = if sheet {
            let width = region.width * strengths.len() as u32;
            let header = if region.width >= 64 { 24 } else { 0 };
            pipeline::check_size(width, region.height + header)?;
            (width, header)
        } else {
            (region.width, 0)
        };
        let (input, mut mapping) = self.render_revision(&photo, &revision, None, None, None)?;
        plan.map(&mut mapping)?;
        let grid = ReviewGrid::new(&photo, stage, &mapping, target);
        let (ai, cache_hit) =
            resource::with_retained_bytes(input.pixels.len() as u64 * 16, || {
                let (result, hit) = super::run(
                    self,
                    Cow::Borrowed(&input),
                    &plan,
                    worker,
                    super::Blend {
                        global: 1.,
                        regions: &[],
                    },
                )?;
                Ok((cropped(result, region)?, hit))
            })?;
        let bytes = ai.pixels.len() as u64 * 16;
        let base = resource::with_retained_bytes(bytes, || {
            let base = plan.ordinary(self, Cow::Owned(input))?.into_owned();
            cropped(base, region)
        })?;
        let mut report = UpscaleComparison {
            revision_id: revision.id,
            grid,
            region,
            cache_hit,
            options,
            viewer: package.as_ref().map(|p| p.path.join("index.html")),
            manifest: package.as_ref().map(|p| p.path.join("manifest.json")),
            sheet: sheet.then(|| output.clone()),
            variants: Vec::new(),
        };
        resource::with_retained_bytes(bytes * 2, || {
            let mut canvas = pipeline::canvas(width, region.height + header)?;
            for (i, &strength) in strengths.iter().enumerate() {
                let x0 = if sheet { i as u32 * region.width } else { 0 };
                if header > 0 {
                    pipeline::label(
                        &mut canvas,
                        &format!("{}%", (strength * 1000.).round() / 10.),
                        x0 + 4,
                        8,
                    );
                }
                let mix = super::Blend {
                    global: strength,
                    regions: &report.options.upscale_regions,
                };
                for (n, (&before, &enhanced)) in base.pixels.iter().zip(&ai.pixels).enumerate() {
                    let (x, y) = (n as u32 % region.width, n as u32 / region.width);
                    canvas.pixels[((header + y) * canvas.width + x0 + x) as usize] = mix.pixel(
                        before,
                        enhanced,
                        target,
                        (region.x + x) as usize,
                        (region.y + y) as usize,
                    );
                }
                let mut variant = UpscaleVariant {
                    strength,
                    image: None,
                    panel: None,
                };
                if let Some(p) = &package {
                    let name = format!("strength-{}", i + 1);
                    inspection::publish(self, p.directory(), &name, &canvas, Some(8))?;
                    variant.image = Some(format!("{name}.png"));
                } else {
                    variant.panel = Some(PixelRegion {
                        x: x0,
                        y: header,
                        ..region
                    });
                }
                report.variants.push(variant);
            }
            if sheet {
                let staged = inspection::stage_png(output.parent().unwrap(), &canvas, Some(8))?;
                staged.persist_noclobber(&output).map_err(|e| e.error)?;
            }
            Ok(())
        })?;
        if let Some(package) = package {
            package.finish(&report)?;
        }
        Ok(report)
    }
}
