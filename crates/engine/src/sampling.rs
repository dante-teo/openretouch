use std::path::Path;

use rayon::prelude::*;
use rusqlite::{Connection, OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Adjustment, Edit, Error, ErrorCode, ImportMode, Photo, Photographic, PixelRegion, Point,
    Project, Rect, Result, Revision, Selection, SkinDistribution,
    adjustment::{HueRange, MatchRefinement, ToneZone, luminance, oklab},
    color::{Raster, linear_to_srgb, rec2020_to_srgb_linear},
    project::{receipt, signature},
    retouch::harmonize::skin_color,
};

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Mask {
    Rectangle {
        rect: Rect,
    },
    Polygon {
        points: Vec<Point>,
    },
    /// Row-major coverage values on a normalized grid over the entire input.
    Raster {
        width: u32,
        height: u32,
        values: Vec<f32>,
    },
}

impl Mask {
    pub(crate) fn validate(&self) -> Result<()> {
        let valid = match self {
            Self::Rectangle { rect } => {
                [rect.x, rect.y, rect.width, rect.height]
                    .iter()
                    .all(|v| v.is_finite())
                    && rect.width > 0.0
                    && rect.height > 0.0
            }
            Self::Polygon { points } => {
                (3..=1024).contains(&points.len())
                    && points.iter().all(|p| p.x.is_finite() && p.y.is_finite())
                    && points
                        .iter()
                        .zip(points.iter().cycle().skip(1))
                        .map(|(a, b)| a.x * b.y - a.y * b.x)
                        .sum::<f64>()
                        .abs()
                        > 1e-10
            }
            Self::Raster {
                width,
                height,
                values,
            } => {
                *width > 0
                    && *height > 0
                    && values.len() <= 1_048_576
                    && u64::from(*width) * u64::from(*height) == values.len() as u64
                    && values.iter().all(|v| (0.0..=1.0).contains(v))
            }
        };
        if !valid {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "invalid rectangle, polygon or raster mask",
            ));
        }
        Ok(())
    }

    pub(crate) fn coverage(&self, point: Point, source: Rect) -> f32 {
        let contains = |r: Rect| {
            point.x >= r.x && point.x < r.x + r.width && point.y >= r.y && point.y < r.y + r.height
        };
        if !contains(source) {
            return 0.0;
        }
        match self {
            Self::Rectangle { rect } => f32::from(contains(*rect)),
            Self::Polygon { points } => {
                let inside = points.iter().zip(points.iter().cycle().skip(1)).fold(
                    false,
                    |inside, (a, b)| {
                        inside
                            ^ ((a.y > point.y) != (b.y > point.y)
                                && point.x < (b.x - a.x) * (point.y - a.y) / (b.y - a.y) + a.x)
                    },
                );
                f32::from(inside)
            }
            Self::Raster {
                width,
                height,
                values,
            } => {
                let x = ((point.x - source.x) / source.width * f64::from(*width) - 0.5)
                    .clamp(0.0, f64::from(width - 1));
                let y = ((point.y - source.y) / source.height * f64::from(*height) - 0.5)
                    .clamp(0.0, f64::from(height - 1));
                let (x0, y0) = (x as usize, y as usize);
                let (x1, y1) = (
                    (x0 + 1).min(*width as usize - 1),
                    (y0 + 1).min(*height as usize - 1),
                );
                let at = |x, y: usize| values[y * *width as usize + x];
                let blend = |a: f32, b: f32, t: f64| a + (b - a) * t as f32;
                blend(
                    blend(at(x0, y0), at(x1, y0), x.fract()),
                    blend(at(x0, y1), at(x1, y1), x.fract()),
                    y.fract(),
                )
            }
        }
    }

    pub(crate) fn weights(
        &self,
        raster: &Raster,
        source_rect: Rect,
        transform: impl Fn(Point) -> Result<Point> + Sync,
    ) -> Result<Vec<f32>> {
        crate::resource::check_pixels(raster.width, raster.height, 36)?;
        Ok((0..raster.pixels.len())
            .into_par_iter()
            .map(|index| {
                let point = Point {
                    x: (index % raster.width as usize) as f64 + 0.5,
                    y: (index / raster.width as usize) as f64 + 0.5,
                };
                transform(point).map_or(0.0, |p| self.coverage(p, source_rect))
            })
            .collect())
    }
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SampleRegion {
    #[default]
    Full,
    Pixel {
        x: u32,
        y: u32,
    },
    Rectangle {
        rect: PixelRegion,
    },
    Mask {
        mask: Mask,
    },
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SampleSpace {
    #[default]
    LinearRec2020,
    Srgb,
    Oklab,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct Distribution {
    pub mean: f64,
    pub p05: f32,
    pub median: f32,
    pub p95: f32,
    pub standard_deviation: f64,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ColorStatistics {
    pub width: u32,
    pub height: u32,
    pub space: SampleSpace,
    pub channels: [Distribution; 3],
    pub luminance: Distribution,
    pub luminance_histogram: Vec<u64>,
    pub below_black: u64,
    pub above_white: u64,
    pub shadow_clipped: u64,
    pub highlight_clipped: u64,
    pub selected_pixels: u64,
    pub opaque_or_translucent_pixels: u64,
    pub coverage: f64,
    pub average_oklab: [f64; 3],
    pub hue_degrees: Option<f64>,
    pub chroma: f64,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ReferenceImage {
    pub id: Uuid,
    pub photo: Photo,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SampleInput {
    Photo {
        photo: String,
        #[serde(default)]
        revision: Selection,
    },
    Reference {
        id: Uuid,
    },
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct NamedSample {
    pub id: Uuid,
    pub name: String,
    pub input: SampleInput,
    pub revision_id: Option<Uuid>,
    pub source_interpretation: String,
    pub source_icc_blake3: Option<String>,
    pub region: SampleRegion,
    pub statistics: ColorStatistics,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin_profile: Option<SkinSampleProfile>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct SkinSampleProfile {
    pub distribution: Option<SkinDistribution>,
}

pub(crate) fn clipping(rgb: [f32; 3]) -> (bool, bool) {
    let rgb = rec2020_to_srgb_linear(rgb);
    (
        rgb.into_iter().all(|v| v <= 0.0),
        rgb.into_iter().any(|v| v >= 1.0),
    )
}

fn distribution(values: &mut [f32]) -> Distribution {
    let (mean, squares) = values.iter().fold((0.0, 0.0), |(sum, squares), &v| {
        let v = f64::from(v);
        (sum + v, squares + v * v)
    });
    let mean = mean / values.len() as f64;
    let standard_deviation = (squares / values.len() as f64 - mean * mean)
        .max(0.0)
        .sqrt();
    let indices = [0.05, 0.5, 0.95].map(|q| q * (values.len() - 1) as f64);
    let mut ranks = [0; 6];
    for (pair, index) in ranks.as_chunks_mut::<2>().0.iter_mut().zip(indices) {
        *pair = [index.floor() as usize, index.ceil() as usize];
    }
    ranks.sort_unstable();

    // Each selection leaves larger ranks in the remaining tail. Small populations can
    // request the same rank for several quantiles, so retain the last selected value.
    let mut tail = values;
    let mut first_rank = 0;
    let mut last = 0.0;
    let selected = ranks.map(|rank| {
        if rank >= first_rank {
            let (_, value, rest) =
                std::mem::take(&mut tail).select_nth_unstable_by(rank - first_rank, f32::total_cmp);
            last = *value;
            tail = rest;
            first_rank = rank + 1;
        }
        last
    });
    let at = |rank| selected[ranks.partition_point(|&candidate| candidate < rank)];
    let [p05, median, p95] = indices.map(|index| {
        let (a, b) = (at(index.floor() as usize), at(index.ceil() as usize));
        (f64::from(a) + f64::from(b - a) * index.fract()) as f32
    });
    Distribution {
        mean,
        p05,
        median,
        p95,
        standard_deviation,
    }
}

#[cfg(test)]
mod statistics_tests {
    use super::*;

    #[test]
    fn exact_quantiles_keep_the_sort_based_order_and_interpolation() {
        let mut many: Vec<_> = (0..129).map(|i| ((i * 53) % 37) as f32 - 20.0).collect();
        many.extend([0.0, -0.0, f32::MAX, f32::MIN]);
        for mut sample in [
            vec![-0.0],
            vec![0.0, -0.0],
            vec![f32::MIN, f32::MAX],
            vec![3.0, 2.0, 2.0, 1.0],
            vec![2.0, 3.0, -4.0, 0.0, -0.0],
            many,
        ] {
            let measured = distribution(&mut sample);
            sample.sort_unstable_by(f32::total_cmp);
            let reference = [0.05, 0.5, 0.95].map(|quantile| {
                let rank = quantile * (sample.len() - 1) as f64;
                let a = sample[rank.floor() as usize];
                let b = sample[rank.ceil() as usize];
                ((f64::from(a) + f64::from(b - a) * rank.fract()) as f32).to_bits()
            });
            assert_eq!(
                [measured.p05, measured.median, measured.p95].map(f32::to_bits),
                reference
            );
        }
    }

    #[test]
    fn masked_statistics_only_use_selected_nontransparent_samples() {
        let raster = Raster {
            width: 4,
            height: 1,
            pixels: [
                [0.0, 0.0, 0.0, 0.0],
                [0.25, 0.5, 1.0, 0.5],
                [-1.0, 1.0, 3.0, 1.0],
                [3.0, 3.0, 3.0, 1.0],
            ]
            .to_vec(),
        };
        let region = SampleRegion::Mask {
            mask: Mask::Raster {
                width: 4,
                height: 1,
                values: vec![1.0, 1.0, 1.0, 0.0],
            },
        };
        let statistics = stats(&raster, &region, SampleSpace::LinearRec2020, None).unwrap();
        assert_eq!(statistics.selected_pixels, 3);
        assert_eq!(statistics.opaque_or_translucent_pixels, 2);
        assert_eq!(
            statistics.channels.map(|channel| channel.median),
            [-0.25, 1.0, 2.5]
        );
    }
}

const MAX_MASKED_SKIN_SAMPLES: usize = 128 * 1024;

#[derive(Default)]
struct MaskedSkinSamples {
    values: Vec<[f32; 3]>,
    seen: usize,
    skip_bits: usize,
}

impl MaskedSkinSamples {
    fn push(&mut self, color: [f32; 3]) {
        // Thin by eligible-pixel order so narrow or sparse coverage still supplies samples.
        if self.values.len() == MAX_MASKED_SKIN_SAMPLES {
            let mut index = 0;
            self.values.retain(|_| {
                index += 1;
                index % 2 == 1
            });
            self.skip_bits = (self.skip_bits << 1) | 1;
        }
        if self.seen & self.skip_bits == 0 {
            self.values.push(color);
        }
        self.seen += 1;
    }
}

fn stats(
    raster: &Raster,
    region: &SampleRegion,
    space: SampleSpace,
    mut skin: Option<&mut MaskedSkinSamples>,
) -> Result<ColorStatistics> {
    let bounds = Rect::image(raster.width, raster.height);
    let (window, mask) = match region {
        SampleRegion::Full => (bounds, None),
        SampleRegion::Pixel { x, y } => (
            Rect::from(PixelRegion {
                x: *x,
                y: *y,
                width: 1,
                height: 1,
            }),
            None,
        ),
        SampleRegion::Rectangle { rect } => (Rect::from(*rect), None),
        SampleRegion::Mask { mask } => {
            mask.validate()?;
            (bounds, Some(mask))
        }
    };
    if !window.fits(bounds) {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            "sample region must fit the native image grid",
        ));
    }
    let count = window.width as u64 * window.height as u64;
    let skin_bytes = skin
        .as_ref()
        .map_or(0, |_| 12 * count.min(MAX_MASKED_SKIN_SAMPLES as u64));
    crate::resource::check_bytes(16 * raster.pixels.len() as u64 + 16 * count + skin_bytes)?;
    let mut values: [Vec<f32>; 4] = std::array::from_fn(|_| Vec::new());
    for channel in &mut values {
        channel.try_reserve_exact(count as usize).map_err(|_| {
            Error::new(
                ErrorCode::Unsupported,
                "could not allocate exact color statistics workspace",
            )
        })?;
    }
    let mut histogram = vec![0; 256];
    let (mut selected, mut shadow, mut highlight, mut below, mut above) = (0, 0, 0, 0, 0);
    let mut lab_sum = [0.0; 3];
    for y in window.y as usize..(window.y + window.height) as usize {
        for x in window.x as usize..(window.x + window.width) as usize {
            let point = Point {
                x: x as f64 + 0.5,
                y: y as f64 + 0.5,
            };
            let coverage = mask.map_or(1.0, |mask| mask.coverage(point, bounds));
            if coverage < 0.5 {
                continue;
            }
            selected += 1;
            let [r, g, b, a] = raster.pixels[y * raster.width as usize + x];
            if a <= 0.0 {
                continue;
            }
            let rgb = [r / a, g / a, b / a];
            let y = luminance(rgb);
            let lab = oklab(rgb);
            if coverage >= 0.72
                && a >= 0.95
                && let Some(samples) = &mut skin
                && let Some(color) = skin_color(rgb, y, || lab)
            {
                samples.push(color);
            }
            let channels = match space {
                SampleSpace::LinearRec2020 => rgb,
                SampleSpace::Srgb => rec2020_to_srgb_linear(rgb).map(linear_to_srgb),
                SampleSpace::Oklab => lab,
            };
            if !channels.into_iter().chain([y]).all(f32::is_finite) {
                return Err(Error::new(
                    ErrorCode::InvalidImage,
                    "non-finite sample in statistics",
                ));
            }
            for i in 0..3 {
                lab_sum[i] += f64::from(lab[i]);
            }
            histogram[((y.clamp(0.0, 1.0) * 256.0) as usize).min(255)] += 1;
            below += u64::from(y < 0.0);
            above += u64::from(y > 1.0);
            let (s, h) = clipping(rgb);
            shadow += u64::from(s);
            highlight += u64::from(h);
            for (axis, value) in values.iter_mut().zip(channels.into_iter().chain([y])) {
                axis.push(value);
            }
        }
    }
    if values[0].is_empty() {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            "sample has no covered nontransparent pixels",
        ));
    }
    let included = values[0].len() as u64;
    let [red, green, blue, luminance] = values.each_mut().map(|axis| distribution(axis));
    let channels = [red, green, blue];
    let average_oklab = lab_sum.map(|sum| sum / included as f64);
    let [_, a, b] = average_oklab;
    let chroma = a.hypot(b);
    let hue_degrees = (chroma > 0.0001).then(|| b.atan2(a).to_degrees().rem_euclid(360.0));
    Ok(ColorStatistics {
        width: raster.width,
        height: raster.height,
        space,
        channels,
        luminance,
        luminance_histogram: histogram,
        below_black: below,
        above_white: above,
        shadow_clipped: shadow,
        highlight_clipped: highlight,
        selected_pixels: selected,
        opaque_or_translucent_pixels: included,
        coverage: included as f64 / count as f64,
        average_oklab,
        hue_degrees,
        chroma,
    })
}

fn skin_distribution(raster: &Raster, region: &SampleRegion) -> Option<SkinDistribution> {
    use crate::retouch::harmonize::{distribution, sample_grid, swatch_stride};
    let window = match region {
        SampleRegion::Rectangle { rect } => *rect,
        SampleRegion::Full => PixelRegion {
            x: 0,
            y: 0,
            width: raster.width,
            height: raster.height,
        },
        SampleRegion::Pixel { .. } | SampleRegion::Mask { .. } => return None,
    };
    distribution(sample_grid(
        raster,
        window,
        swatch_stride(window),
        |_, _| 1.0,
    ))
}

pub(crate) fn named_sample_in(db: &Connection, id: Uuid) -> Result<NamedSample> {
    load(
        db,
        "SELECT record FROM color_samples WHERE id = ?1",
        id,
        "sample",
    )
}

fn load<T: serde::de::DeserializeOwned>(
    db: &Connection,
    sql: &str,
    id: Uuid,
    kind: &str,
) -> Result<T> {
    let value: String = db
        .query_row(sql, [id.to_string()], |row| row.get(0))
        .optional()?
        .ok_or_else(|| Error::new(ErrorCode::NotFound, format!("{kind} {id} was not found")))?;
    Ok(serde_json::from_str(&value)?)
}

fn list<T: serde::de::DeserializeOwned>(db: &Connection, sql: &str) -> Result<Vec<T>> {
    let mut query = db.prepare(sql)?;
    query
        .query_map([], |row| row.get::<_, String>(0))?
        .map(|row| serde_json::from_str(&row?).map_err(Into::into))
        .collect()
}

impl Project {
    pub fn reference_import(
        &mut self,
        path: &Path,
        request: Option<&str>,
    ) -> Result<ReferenceImage> {
        let absolute = std::path::absolute(path)?;
        let key = signature("references import", &absolute)?;
        if let Some(saved) = receipt(&self.db, request, &key)? {
            return Ok(saved);
        }
        let source = absolute.canonicalize()?;
        if !source.is_file() {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "reference import requires a single photo file",
            ));
        }
        let photo = self.prepare_import(source, ImportMode::Copy)?;
        let reference = ReferenceImage {
            id: photo.id,
            photo,
        };
        self.mutation(request, &key, |tx| {
            tx.execute(
                "INSERT INTO reference_images(id, record) VALUES (?1,?2)",
                params![reference.id.to_string(), serde_json::to_string(&reference)?],
            )?;
            Ok(reference)
        })
    }

    pub fn references(&self) -> Result<Vec<ReferenceImage>> {
        list(&self.db, "SELECT record FROM reference_images ORDER BY seq")
    }

    pub fn reference(&self, id: Uuid) -> Result<ReferenceImage> {
        load(
            &self.db,
            "SELECT record FROM reference_images WHERE id = ?1",
            id,
            "reference",
        )
    }

    pub fn reference_remove(&mut self, id: Uuid, request: Option<&str>) -> Result<ReferenceImage> {
        self.mutation(request, &signature("references remove", &id)?, |tx| {
            let reference = load(
                tx,
                "SELECT record FROM reference_images WHERE id = ?1",
                id,
                "reference",
            )?;
            let retained: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM revisions r, json_each(r.graph, '$.operations') o
                 WHERE json_extract(o.value, '$.adjustment.type')='retouch'
                   AND json_extract(o.value, '$.adjustment.parameters.source.type')='reference'
                   AND json_extract(o.value, '$.adjustment.parameters.source.id')=?1)",
                [id.to_string()],
                |row| row.get(0),
            )?;
            if retained {
                return Err(Error::new(
                    ErrorCode::RevisionConflict,
                    "reference is used by a retained retouch revision",
                ));
            }
            tx.execute(
                "DELETE FROM reference_images WHERE id = ?1",
                [id.to_string()],
            )?;
            Ok(reference)
        })
    }

    fn sample_raster(&self, input: &SampleInput) -> Result<(Raster, Photo, Option<Uuid>)> {
        match input {
            SampleInput::Photo { photo, revision } => {
                let photo = self.photo(photo)?;
                let target = self.target(&photo.id.to_string(), revision)?;
                let (raster, _) = self.render_target(&target, None, None)?;
                Ok((raster, photo, Some(target.revision_id)))
            }
            SampleInput::Reference { id } => {
                let photo = self.reference(*id)?.photo;
                let mut original = self.open_verified_source(&photo)?;
                let raster = self.read_photo_source(
                    &photo,
                    &mut original,
                    photo.development(None),
                    |file| Ok(crate::color::decode(file)?.1),
                )?;
                Ok((raster, photo, None))
            }
        }
    }

    pub fn sample(
        &self,
        input: &SampleInput,
        region: &SampleRegion,
        space: SampleSpace,
    ) -> Result<ColorStatistics> {
        stats(&self.sample_raster(input)?.0, region, space, None)
    }

    pub fn samples(&self) -> Result<Vec<NamedSample>> {
        list(&self.db, "SELECT record FROM color_samples ORDER BY seq")
    }

    pub fn named_sample(&self, id: Uuid) -> Result<NamedSample> {
        named_sample_in(&self.db, id)
    }

    pub fn sample_save(
        &mut self,
        name: String,
        input: SampleInput,
        region: SampleRegion,
        space: SampleSpace,
        request: Option<&str>,
    ) -> Result<NamedSample> {
        if name.trim().is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "sample name must be 1–128 bytes without control characters",
            ));
        }
        let key = signature("samples save", &(&name, &input, &region, space))?;
        if let Some(saved) = receipt(&self.db, request, &key)? {
            return Ok(saved);
        }
        let (raster, photo, revision_id) = self.sample_raster(&input)?;
        let mut masked_samples =
            matches!(region, SampleRegion::Mask { .. }).then(MaskedSkinSamples::default);
        let statistics = stats(&raster, &region, space, masked_samples.as_mut())?;
        let skin_profile = Some(SkinSampleProfile {
            distribution: match masked_samples {
                Some(samples) => crate::retouch::harmonize::distribution(samples.values),
                None => skin_distribution(&raster, &region),
            },
        });
        let sample = NamedSample {
            id: Uuid::new_v4(),
            name,
            input,
            revision_id,
            region,
            statistics,
            skin_profile,
            source_interpretation: photo.source.interpretation,
            source_icc_blake3: photo.source.icc_blake3,
        };
        self.mutation(request, &key, |tx| {
            tx.execute(
                "INSERT INTO color_samples(id, record) VALUES (?1,?2)",
                params![sample.id.to_string(), serde_json::to_string(&sample)?],
            )?;
            Ok(sample)
        })
    }

    pub fn match_sample(
        &mut self,
        photo: &str,
        settings: MatchSettings,
        expected: Option<Uuid>,
        request: Option<&str>,
    ) -> Result<Revision> {
        if !(0.0..=1.0).contains(&settings.tone) || !(0.0..=1.0).contains(&settings.chroma) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "tone and chroma matching strengths must be between 0 and 1",
            ));
        }
        if !(0.0..=1.0).contains(&settings.contrast)
            || settings.range.is_some_and(|range| !range.valid())
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "invalid contrast or hue range for reference matching",
            ));
        }
        let key = signature("samples match", &(photo, &settings, expected))?;
        if let Some(saved) = receipt(&self.db, request, &key)? {
            return Ok(saved);
        }
        let reference = self.named_sample(settings.reference)?;
        let current = self.photo(photo)?;
        crate::project::check_expected(&current, expected)?;
        let subject = self.sample(
            &SampleInput::Photo {
                photo: current.id.to_string(),
                revision: Selection::Revision(current.current_revision),
            },
            &settings.region,
            SampleSpace::Oklab,
        )?;
        let reference = reference.statistics;
        let exposure = if settings.tone == 0.0 {
            0.0
        } else {
            if reference.luminance.median <= 0.000001 || subject.luminance.median <= 0.000001 {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "tone matching needs positive reference and subject median luminance",
                ));
            }
            (reference.luminance.median / subject.luminance.median)
                .log2()
                .clamp(-4.0, 4.0)
                * settings.tone
        };
        // The p05/p95 span is measured in stops around the sampled median.
        // Suppress contrast estimates from nearly flat or degenerate swatches.
        let span = |d: &Distribution| (d.p95.max(0.002) / d.p05.max(0.002)).log2().max(0.0);
        let before = span(&subject.luminance);
        let after = span(&reference.luminance);
        let contrast = if before.min(after) >= 0.35 {
            (after / before - 1.0).clamp(-0.65, 0.65) * settings.contrast
        } else {
            0.0
        };
        let refinement = MatchRefinement {
            pivot: subject.luminance.median.clamp(0.000001, 64.0),
            contrast,
            range: settings.range,
            zone: settings.zone,
        };
        // Normalized chromaticity keeps chromatic matching independent
        // from the requested tone and contrast strengths.
        let chromaticity = |sample: &ColorStatistics| {
            let [l, a, b] = if matches!(sample.space, SampleSpace::Oklab) {
                sample
                    .channels
                    .each_ref()
                    .map(|channel| f64::from(channel.median))
            } else {
                sample.average_oklab
            };
            [a / l.max(0.08), b / l.max(0.08)]
        };
        let first = chromaticity(&subject);
        let second = chromaticity(&reference);
        let chroma_delta = std::array::from_fn(|i| {
            ((second[i] - first[i]) as f32).clamp(-0.25, 0.25) * settings.chroma
        });
        self.edit_with_signature(
            photo,
            Edit::Add {
                adjustment: Adjustment::Photographic {
                    parameters: Photographic::Match {
                        tone_ev: exposure,
                        chroma_delta,
                        refinement,
                        provenance: Some(crate::MatchProvenance {
                            reference_sample: settings.reference,
                            subject_revision: current.current_revision,
                            subject_region: settings.region,
                            subject_median_luminance: subject.luminance.median,
                            subject_average_oklab: subject.average_oklab,
                            tone_strength: settings.tone,
                            chroma_strength: settings.chroma,
                        }),
                    },
                    mask: None,
                },
                strength: 1.0,
                index: None,
            },
            Some(current.current_revision),
            request,
            &key,
        )
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MatchProvenance {
    pub reference_sample: Uuid,
    pub subject_revision: Uuid,
    pub subject_region: SampleRegion,
    pub subject_median_luminance: f32,
    pub subject_average_oklab: [f64; 3],
    pub tone_strength: f32,
    pub chroma_strength: f32,
}

impl MatchProvenance {
    pub(crate) fn valid(&self) -> bool {
        (0.0..=1.0).contains(&self.tone_strength)
            && (0.0..=1.0).contains(&self.chroma_strength)
            && self.subject_median_luminance.is_finite()
            && self
                .subject_average_oklab
                .iter()
                .all(|value| value.is_finite())
            && match &self.subject_region {
                SampleRegion::Mask { mask } => mask.validate().is_ok(),
                _ => true,
            }
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MatchSettings {
    pub reference: Uuid,
    #[serde(default, skip_serializing_if = "zero_strength")]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub contrast: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<HueRange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<ToneZone>,
    #[serde(default)]
    pub region: SampleRegion,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub tone: f32,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub chroma: f32,
}

fn zero_strength(value: &f32) -> bool {
    *value == 0.0
}
