mod landmarks;
mod sam;
mod semantic;

use std::{
    fs::{self, File},
    io::{BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    time::Instant,
};

use serde::{Deserialize, Serialize};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Deserialize, Serialize)]
struct Prompt {
    bounds: Option<[f32; 4]>,
    positive: Vec<[f32; 2]>,
    negative: Vec<[f32; 2]>,
}

#[derive(Deserialize)]
struct Request {
    models: PathBuf,
    onnx: PathBuf,
    mediapipe: PathBuf,
    prompts: Vec<Prompt>,
}

#[derive(Serialize)]
struct Response {
    protocol: u32,
    faces: Vec<Vec<landmarks::Landmark>>,
    poses: Vec<Vec<landmarks::Landmark>>,
    proposals: Vec<Proposal>,
    landmark_ms: u64,
    semantic_ms: u64,
    sam_ms: u64,
    sam_encoder_ms: Option<u64>,
}

#[derive(Serialize)]
struct Proposal {
    auto: Option<&'static str>,
    prompt: Prompt,
    predicted_iou: f32,
    decoder_ms: u64,
}

fn auto_box(points: impl Iterator<Item = [f32; 2]>, padding: f32) -> Option<Prompt> {
    let [mut x0, mut y0, mut x1, mut y1] = [1.0_f32, 1.0, 0.0, 0.0];
    for [x, y] in points {
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    if x1 - x0 < 0.01 || y1 - y0 < 0.01 {
        return None;
    }
    let (wx, wy) = ((x1 - x0) * padding, (y1 - y0) * padding);
    Some(Prompt {
        bounds: Some([
            (x0 - wx).max(0.0),
            (y0 - wy).max(0.0),
            (x1 + wx).min(1.0),
            (y1 + wy).min(1.0),
        ]),
        positive: vec![],
        negative: vec![],
    })
}

fn pose_prompt(body: &[landmarks::Landmark], margins: &[f32]) -> Option<Prompt> {
    let visible = |landmark: &landmarks::Landmark| {
        landmark.visibility.unwrap_or(0.0) >= 0.55
            && landmark.presence.unwrap_or(0.0) >= 0.55
            && (0.0..1.0).contains(&landmark.x)
            && (0.0..1.0).contains(&landmark.y)
    };
    let mut prompt = auto_box(body.iter().filter(|p| visible(p)).map(|p| [p.x, p.y]), 0.25)?;
    let [l, t, r, b] = prompt.bounds?;
    // A nearly full-frame box can make the decoder prefer the surrounding
    // backdrop. Add independent anchors within the body and clear background.
    if (r - l) * (b - t) < 0.8 {
        return Some(prompt);
    }
    let point = |i: usize| body.get(i).filter(|p| visible(p)).map(|p| [p.x, p.y]);
    let blend =
        |a: [f32; 2], b: [f32; 2], t: f32| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
    if let Some(nose) = point(0) {
        prompt.positive.push(nose);
    }
    if let (Some(l), Some(r), Some(hl), Some(hr)) = (point(11), point(12), point(23), point(24)) {
        prompt
            .positive
            .push(blend(blend(l, r, 0.5), blend(hl, hr, 0.5), 0.34));
        prompt
            .positive
            .push(blend(blend(r, l, 0.22), blend(hr, hl, 0.22), 0.32));
    }
    for [x, y] in [[0.05_f32, 0.05_f32], [0.95, 0.05]] {
        let i = ((y * 256.0) as usize * 256 + (x * 256.0) as usize) * 6;
        if margins[i] > 0.45 {
            prompt.negative.push([x, y]);
        }
    }
    if prompt.positive.is_empty() {
        prompt.negative.clear();
    }
    Some(prompt)
}

fn semantic_prompts(values: &[f32], existing: &[Prompt]) -> Vec<Prompt> {
    const EDGE: usize = 256;
    let mut foreground: Vec<bool> = values
        .chunks_exact(6)
        .map(|classes| classes[1..5].iter().any(|&score| score >= 0.15))
        .collect();
    let mut proposals = Vec::new();
    let mut pending = Vec::new();
    for start in 0..foreground.len() {
        if !foreground[start] {
            continue;
        }
        pending.clear();
        pending.push(start);
        foreground[start] = false;
        let mut i = 0;
        let mut overlaps = 0;
        while i < pending.len() {
            let at = pending[i];
            let (x, y) = (at % EDGE, at / EDGE);
            let xy = [
                (x as f32 + 0.5) / EDGE as f32,
                (y as f32 + 0.5) / EDGE as f32,
            ];
            overlaps += usize::from(existing.iter().any(|prompt| {
                prompt.bounds.is_some_and(|[x0, y0, x1, y1]| {
                    (x0..=x1).contains(&xy[0]) && (y0..=y1).contains(&xy[1])
                })
            }));
            for next in [
                (x > 0).then(|| at - 1),
                (x + 1 < EDGE).then(|| at + 1),
                (y > 0).then(|| at - EDGE),
                (y + 1 < EDGE).then(|| at + EDGE),
            ]
            .into_iter()
            .flatten()
            {
                if foreground[next] {
                    foreground[next] = false;
                    pending.push(next);
                }
            }
            i += 1;
        }
        // A coherent region of hair, skin or clothing can rescue an instance missed by
        // pose detection. Treat it as evidence to review because it can be a fragment.
        if pending.len() >= 950
            && overlaps * 3 < pending.len()
            && let Some(p) = auto_box(
                pending.iter().map(|&at| {
                    [
                        (at % EDGE) as f32 / EDGE as f32,
                        (at / EDGE) as f32 / EDGE as f32,
                    ]
                }),
                0.15,
            )
        {
            proposals.push((pending.len(), p));
        }
    }
    proposals.sort_by_key(|proposal| std::cmp::Reverse(proposal.0));
    proposals
        .into_iter()
        .take(12_usize.saturating_sub(existing.len()))
        .map(|(_, p)| p)
        .collect()
}

fn write_plane(path: &Path, values: &[f32]) -> Result<()> {
    let mut writer = BufWriter::new(File::create(path)?);
    for v in values {
        writer.write_all(&v.to_le_bytes())?;
    }
    writer.flush()?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args == ["--protocol"] {
        println!("1");
        return Ok(());
    }
    let [input, photo, out] = args.as_slice() else {
        return Err("expected REQUEST PHOTO WORKDIR".into());
    };
    let request: Request = serde_json::from_reader(BufReader::new(File::open(input)?))?;
    if request.prompts.len() > 12 {
        return Err("too many prompts".into());
    }
    let photo_path = Path::new(photo);
    let photo = image::open(photo_path)?.into_rgb8();
    if photo.width().max(photo.height()) > 1280 {
        return Err("worker input exceeds 1280 pixels".into());
    }
    let start = Instant::now();
    let (faces, poses) = landmarks::run(&request.mediapipe, &request.models, photo_path)?;
    let landmark_ms = start.elapsed().as_millis() as u64;
    let start = Instant::now();
    let semantic_model = request.models.join("selfie-multiclass.tflite");
    let classes = semantic::run(
        &photo,
        semantic_model.to_str().ok_or("model path must be UTF-8")?,
    )?;
    let semantic_ms = start.elapsed().as_millis() as u64;
    let out = Path::new(out);
    write_plane(&out.join("classes.f32"), &classes)?;
    let automatic = request.prompts.is_empty();
    let mut prompts: Vec<_> = request.prompts.into_iter().map(|p| (p, None)).collect();
    if prompts.is_empty() {
        for body in &poses {
            if let Some(prompt) = pose_prompt(body, &classes) {
                prompts.push((prompt, Some("pose")));
            }
        }
        for face in &faces {
            let nose = &face[1];
            if prompts.iter().any(|(p, _)| {
                p.bounds.is_some_and(|[x0, y0, x1, y1]| {
                    (x0..=x1).contains(&nose.x) && (y0..=y1).contains(&nose.y)
                })
            }) {
                continue;
            }
            if let Some(prompt) = auto_box(face.iter().map(|p| [p.x, p.y]), 0.8) {
                prompts.push((prompt, Some("face")));
            }
        }
        let existing: Vec<_> = prompts.iter().map(|(p, _)| p.clone()).collect();
        prompts.extend(
            semantic_prompts(&classes, &existing)
                .into_iter()
                .map(|p| (p, Some("semantic"))),
        );
    }
    let (prompts, origins): (Vec<_>, Vec<_>) = prompts.into_iter().unzip();
    let start = Instant::now();
    let results = if prompts.is_empty() {
        None
    } else {
        Some(sam::run(
            &photo,
            &request.onnx,
            &request.models.join("vision_encoder.onnx"),
            &request.models.join("prompt_encoder_mask_decoder.onnx"),
            &prompts,
            automatic.then_some(classes.as_slice()),
        )?)
    };
    let sam_ms = start.elapsed().as_millis() as u64;
    let mut proposals = Vec::with_capacity(prompts.len());
    let mut sam_encoder_ms = None;
    if let Some(results) = results {
        sam_encoder_ms = Some(results.encoder_ms);
        for (i, ((prompt, auto), proposal)) in prompts
            .into_iter()
            .zip(origins)
            .zip(results.outputs)
            .enumerate()
        {
            write_plane(&out.join(format!("subject-{i}.f32")), &proposal.values)?;
            proposals.push(Proposal {
                auto,
                prompt,
                predicted_iou: proposal.predicted_iou,
                decoder_ms: proposal.decoder_ms,
            });
        }
    }
    let response = Response {
        protocol: 1,
        faces,
        poses,
        proposals,
        landmark_ms,
        semantic_ms,
        sam_ms,
        sam_encoder_ms,
    };
    fs::write(out.join("results.json"), serde_json::to_vec(&response)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separated_human_class_components_add_only_uncovered_prompts() {
        let mut values = vec![-1.0; 256 * 256 * 6];
        for y in 80..170 {
            for x in (20..60).chain(140..190) {
                values[(y * 256 + x) * 6 + 4] = 1.0;
            }
        }
        let existing = [Prompt {
            bounds: Some([0.05, 0.25, 0.27, 0.75]),
            positive: vec![],
            negative: vec![],
        }];
        let result = semantic_prompts(&values, &existing);
        assert_eq!(result.len(), 1);
        assert!(result[0].bounds.unwrap()[0] > 0.5);
    }
}
