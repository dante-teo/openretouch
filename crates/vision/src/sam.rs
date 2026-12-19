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

fn session(model: &Path) -> Result<Session> {
    Ok(Session::builder()?
        .with_intra_threads(4)?
        .with_inter_threads(1)?
        .commit_from_file(model)?)
}

pub fn run<'a>(
    photo: &RgbImage,
    runtime: &Path,
    encoder: &Path,
    decoder: &Path,
    prompts: impl ExactSizeIterator<Item = &'a Prompt>,
    coarse_evidence: Option<&[f32]>,
) -> Result<SamInference> {
    ort::init_from(runtime)?.commit();
    let mut encoder = session(encoder)?;
    let mut decoder = session(decoder)?;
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
        let best = candidate(scores, logits, prompt, coarse_evidence);
        let score = scores[best];
        outputs.push(Segmentation {
            predicted_iou: score,
            values: logits[best * MASK_EDGE * MASK_EDGE..][..MASK_EDGE * MASK_EDGE].to_vec(),
            decoder_ms: start.elapsed().as_millis() as u64,
        });
    }
    Ok(SamInference {
        encoder_ms,
        outputs,
    })
}

fn candidate(
    scores: &[f32],
    logits: &[f32],
    prompt: &Prompt,
    coarse_evidence: Option<&[f32]>,
) -> usize {
    let best = scores
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.total_cmp(b))
        .expect("validated candidates")
        .0;
    let (Some(values), Some([left, top, right, bottom])) = (coarse_evidence, prompt.bounds) else {
        return best;
    };
    let reference: Vec<_> = values
        .chunks_exact(6)
        .enumerate()
        .map(|(i, cls)| {
            let (x, y) = (
                ((i % MASK_EDGE) as f32 + 0.5) / MASK_EDGE as f32,
                ((i / MASK_EDGE) as f32 + 0.5) / MASK_EDGE as f32,
            );
            (left..=right).contains(&x)
                && (top..=bottom).contains(&y)
                && cls[1..5].iter().any(|&v| v >= 0.15)
        })
        .collect();
    if reference.iter().filter(|&&v| v).count() < 950 {
        return best;
    }
    let mut ranked = [0.0; 3];
    for (i, mask) in logits.chunks_exact(MASK_EDGE * MASK_EDGE).enumerate() {
        let (mut common, mut union) = (0_u32, 0_u32);
        for (&prediction, &expected) in mask.iter().zip(&reference) {
            let inside = prediction > 0.0;
            common += u32::from(inside && expected);
            union += u32::from(inside || expected);
        }
        ranked[i] = common as f32 / union as f32;
    }
    if ranked[best] >= 0.45 {
        return best;
    }
    // Only reconsider a weak automatic proposal. Preserve the raw predicted IoU in
    // metadata; agreement with another model is not a measured confidence score.
    (0..scores.len())
        .max_by(|&a, &b| (ranked[a] + 0.2 * scores[a]).total_cmp(&(ranked[b] + 0.2 * scores[b])))
        .expect("validated candidates")
}

fn push_padding(points: &mut Vec<f32>, labels: &mut Vec<f32>) {
    points.extend([0.0, 0.0]);
    labels.push(-1.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semantic_evidence_recovers_a_low_agreement_automatic_candidate() {
        let n = MASK_EDGE * MASK_EDGE;
        let mut coarse = vec![-1.0; n * 6];
        let mut logits = vec![-1.0; n * 3];
        for y in 50..100 {
            for x in 80..145 {
                let i = y * MASK_EDGE + x;
                coarse[i * 6 + 4] = 1.0;
                logits[i + n] = 1.0;
            }
        }
        let prompt = Prompt {
            bounds: Some([0.0, 0.0, 1.0, 1.0]),
            positive: vec![],
            negative: vec![],
        };
        assert_eq!(
            candidate(&[0.99, 0.75, 0.3], &logits, &prompt, Some(&coarse)),
            1
        );
        assert_eq!(candidate(&[0.99, 0.75, 0.3], &logits, &prompt, None), 0);
    }
}
