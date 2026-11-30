use std::{env, fs::File, path::Path, time::Instant};

use image::{
    GrayImage, Luma, RgbImage,
    imageops::{FilterType, resize},
};
use ort::{session::Session, value::Tensor};
use serde::Deserialize;

use crate::{Result, blend};

const MODEL_EDGE: u32 = 1024;
const MASK_EDGE: usize = 256;
const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const STD: [f32; 3] = [0.229, 0.224, 0.225];
const COLORS: [[u8; 3]; 4] = [
    [62, 207, 255],
    [255, 103, 108],
    [116, 240, 152],
    [230, 147, 255],
];

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Prompt {
    Point { x: f32, y: f32 },
    Box { x0: f32, y0: f32, x1: f32, y1: f32 },
}

fn source_axis(index: u32, extent: u32) -> (usize, usize, f32) {
    let value = (((f64::from(index) + 0.5) / f64::from(extent)) * MASK_EDGE as f64 - 0.5)
        .clamp(0.0, (MASK_EDGE - 1) as f64);
    let first = value as usize;
    (first, (first + 1).min(MASK_EDGE - 1), value.fract() as f32)
}

fn source_mask(logits: &[f32], width: u32, height: u32) -> GrayImage {
    GrayImage::from_fn(width, height, |x, y| {
        let (x0, x1, dx) = source_axis(x, width);
        let (y0, y1, dy) = source_axis(y, height);
        let at = |x, y| logits[y * MASK_EDGE + x];
        let a = at(x0, y0) * (1.0 - dx) + at(x1, y0) * dx;
        let b = at(x0, y1) * (1.0 - dx) + at(x1, y1) * dx;
        Luma([if a * (1.0 - dy) + b * dy > 0.0 {
            255
        } else {
            0
        }])
    })
}

pub fn run(
    photo: &RgbImage,
    encoder: &str,
    decoder: &str,
    prompts: &str,
    output: &Path,
) -> Result<()> {
    let prompts: Vec<Prompt> = serde_json::from_reader(File::open(prompts)?)?;
    if prompts.is_empty() {
        return Err("provide at least one source-coordinate person prompt".into());
    }
    ort::init_from(env::var("ORT_DYLIB_PATH")?)?.commit();
    let mut encoder = Session::builder()?
        .with_intra_threads(4)?
        .commit_from_file(encoder)?;
    let mut decoder = Session::builder()?
        .with_intra_threads(4)?
        .commit_from_file(decoder)?;
    let resized = resize(photo, MODEL_EDGE, MODEL_EDGE, FilterType::Triangle);
    let size = (MODEL_EDGE * MODEL_EDGE) as usize;
    let mut values = vec![0.0_f32; size * 3];
    for (i, pixel) in resized.pixels().enumerate() {
        for c in 0..3 {
            values[c * size + i] = (f32::from(pixel[c]) / 255.0 - MEAN[c]) / STD[c];
        }
    }
    let start = Instant::now();
    let embeddings = encoder.run(ort::inputs!["pixel_values" => Tensor::from_array(([1, 3, MODEL_EDGE as i64, MODEL_EDGE as i64], values))?])?;
    let encoder_ms = start.elapsed().as_millis() as u64;
    let mut overlay = photo.clone();
    let mut union = GrayImage::new(photo.width(), photo.height());
    let mut instance_data = Vec::new();
    let model_point = |x: f32, y: f32| -> Result<[f32; 2]> {
        let w = photo.width() as f32;
        let h = photo.height() as f32;
        if !(0.0..=w).contains(&x) || !(0.0..=h).contains(&y) {
            return Err("person prompt is outside the source image".into());
        }
        Ok([x / w * MODEL_EDGE as f32, y / h * MODEL_EDGE as f32])
    };
    for (index, prompt) in prompts.into_iter().enumerate() {
        const POINT_COUNT: usize = 2;
        let (points, labels, kind) = match prompt {
            Prompt::Point { x, y } => ([model_point(x, y)?, [0.0, 0.0]], [1.0_f32, -1.0], "point"),
            Prompt::Box { x0, y0, x1, y1 } if x0 < x1 && y0 < y1 => (
                [model_point(x0, y0)?, model_point(x1, y1)?],
                [2.0_f32, 3.0],
                "box",
            ),
            Prompt::Box { .. } => return Err("invalid person box".into()),
        };
        let started = Instant::now();
        let outputs = decoder.run(ort::inputs![
            "image_embeddings" => &embeddings["image_embeddings"],
            "high_res_feats_0" => &embeddings["high_res_feats_0"],
            "high_res_feats_1" => &embeddings["high_res_feats_1"],
            "input_points" => Tensor::from_array(([1, POINT_COUNT, 2], points.concat()))?,
            "input_labels" => Tensor::from_array(([1, POINT_COUNT], labels.to_vec()))?,
            "input_masks" => Tensor::from_array(([1, 1, MASK_EDGE, MASK_EDGE], vec![0.0_f32; MASK_EDGE * MASK_EDGE]))?,
            "has_input_masks" => Tensor::from_array(([1], vec![0.0_f32]))?
        ])?;
        let decoder_ms = started.elapsed().as_millis() as u64;
        let (score_shape, scores) = outputs["iou_scores"].try_extract_tensor::<f32>()?;
        let (mask_shape, logits) = outputs["pred_masks"].try_extract_tensor::<f32>()?;
        if **score_shape != [1, 3]
            || **mask_shape != [1, 3, MASK_EDGE as i64, MASK_EDGE as i64]
            || scores.iter().chain(logits).any(|value| !value.is_finite())
        {
            return Err(format!(
                "unexpected/non-finite SAM 2 results {score_shape:?}, {mask_shape:?}"
            )
            .into());
        }
        let (best, score) = scores
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.total_cmp(b))
            .ok_or("no SAM 2 candidates")?;
        let mask = source_mask(
            &logits[best * MASK_EDGE * MASK_EDGE..][..MASK_EDGE * MASK_EDGE],
            photo.width(),
            photo.height(),
        );
        let mut changed = 0_u64;
        let mut overlap = 0_u64;
        for ((pixel, mask), seen) in overlay
            .pixels_mut()
            .zip(mask.pixels())
            .zip(union.pixels_mut())
        {
            if mask[0] != 0 {
                changed += 1;
                overlap += u64::from(seen[0] != 0);
                seen[0] = 255;
                blend(pixel, COLORS[index % COLORS.len()]);
            }
        }
        if changed == 0 || changed == u64::from(photo.width()) * u64::from(photo.height()) {
            return Err("degenerate SAM 2 mask".into());
        }
        if overlap * 2 > changed {
            return Err(
                "a prompted instance overlaps a previous mask by more than half its area".into(),
            );
        }
        mask.save(output.join(format!("person-{}.png", index + 1)))?;
        instance_data.push(
            serde_json::json!({"type": kind, "model_points": points, "iou_prediction": score,
            "mask_pixels": changed, "overlap_previous_pixels": overlap, "decoder_ms": decoder_ms }),
        );
    }
    overlay.save(output.join("instances-overlay.png"))?;
    println!(
        "{}",
        serde_json::json!({"source_size": [photo.width(), photo.height()], "model_size": [MODEL_EDGE, MODEL_EDGE],
        "encoder_ms": encoder_ms, "instances": instance_data})
    );
    Ok(())
}
