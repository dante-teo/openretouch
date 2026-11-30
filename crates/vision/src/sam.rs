use image::{
    RgbImage,
    imageops::{FilterType, resize},
};
use ort::{session::Session, value::Tensor};
use std::{path::Path, time::Instant};

use crate::{Prompt, Result};

const MODEL_EDGE: u32 = 1024;
const MASK_EDGE: usize = 256;
const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const STD: [f32; 3] = [0.229, 0.224, 0.225];

pub struct SamInference {
    pub encoder_ms: u64,
    pub outputs: Vec<Segmentation>,
}
pub struct Segmentation {
    pub predicted_iou: f32,
    pub values: Vec<f32>,
    pub decoder_ms: u64,
}

pub fn run(
    photo: &RgbImage,
    runtime: &Path,
    encoder: &Path,
    decoder: &Path,
    prompts: &[Prompt],
) -> Result<SamInference> {
    ort::init_from(runtime)?.commit();
    let mut encoder = Session::builder()?
        .with_intra_threads(4)?
        .with_inter_threads(1)?
        .commit_from_file(encoder)?;
    let mut decoder = Session::builder()?
        .with_intra_threads(4)?
        .with_inter_threads(1)?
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
    let mut outputs = Vec::with_capacity(prompts.len());
    for prompt in prompts {
        let mut points = Vec::new();
        let mut labels = Vec::new();
        let mut push = |x: f32, y: f32, label| {
            points.extend([x * MODEL_EDGE as f32, y * MODEL_EDGE as f32]);
            labels.push(label);
        };
        if let Some([x0, y0, x1, y1]) = prompt.bounds {
            push(x0, y0, 2.0);
            push(x1, y1, 3.0);
        }
        for p in &prompt.positive {
            push(p[0], p[1], 1.0);
        }
        for p in &prompt.negative {
            push(p[0], p[1], 0.0);
        }
        if labels.len() == 1 {
            push_padding(&mut points, &mut labels);
        }
        let count = labels.len();
        let start = Instant::now();
        let output = decoder.run(ort::inputs![
            "image_embeddings" => embeddings.get("image_embeddings").ok_or("missing encoder output image_embeddings")?,
            "high_res_feats_0" => embeddings.get("high_res_feats_0").ok_or("missing encoder output high_res_feats_0")?,
            "high_res_feats_1" => embeddings.get("high_res_feats_1").ok_or("missing encoder output high_res_feats_1")?,
            "input_points" => Tensor::from_array(([1, count, 2], points))?,
            "input_labels" => Tensor::from_array(([1, count], labels))?,
            "input_masks" => Tensor::from_array(([1, 1, MASK_EDGE, MASK_EDGE], vec![0.0_f32; MASK_EDGE * MASK_EDGE]))?,
            "has_input_masks" => Tensor::from_array(([1], vec![0.0_f32]))?
        ])?;
        let (score_shape, scores) = output
            .get("iou_scores")
            .ok_or("missing decoder output iou_scores")?
            .try_extract_tensor::<f32>()?;
        let (mask_shape, logits) = output
            .get("pred_masks")
            .ok_or("missing decoder output pred_masks")?
            .try_extract_tensor::<f32>()?;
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
        outputs.push(Segmentation {
            predicted_iou: *score,
            values: logits[best * MASK_EDGE * MASK_EDGE..][..MASK_EDGE * MASK_EDGE].to_vec(),
            decoder_ms: start.elapsed().as_millis() as u64,
        });
    }
    Ok(SamInference {
        encoder_ms,
        outputs,
    })
}

fn push_padding(points: &mut Vec<f32>, labels: &mut Vec<f32>) {
    points.extend([0.0, 0.0]);
    labels.push(-1.0);
}
