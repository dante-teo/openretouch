mod landmarks;
mod sam;
mod semantic;

use std::{
    fs::{self, File},
    io::{BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    time::Instant,
};

use openretouch_vision::{Prompt, auto_box, semantic_prompts};
use serde::{Deserialize, Serialize};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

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

fn pose_prompt(body: &[landmarks::Landmark], margins: &[f32]) -> Option<Prompt> {
    let visible = |landmark: &landmarks::Landmark| {
        landmark.visibility.unwrap_or(0.0) >= 0.55
            && landmark.presence.unwrap_or(0.0) >= 0.55
            && (0.0..1.0).contains(&landmark.x)
            && (0.0..1.0).contains(&landmark.y)
    };
    let mut prompt = auto_box(body.iter().filter(|p| visible(p)).map(|p| [p.x, p.y]), 0.25)?;
    let [l, t, r, b] = prompt.bounds?;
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
    let (faces, poses) =
        landmarks::Detector::open(&request.mediapipe)?.run(&request.models, photo_path, true)?;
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
            if prompts.iter().any(|(p, _)| p.contains(nose.x, nose.y)) {
                continue;
            }
            if let Some(prompt) = auto_box(face.iter().map(|p| [p.x, p.y]), 0.8) {
                prompts.push((prompt, Some("face")));
            }
        }
        let existing: Vec<_> = prompts.iter().map(|(p, _)| p).collect();
        let extra = semantic_prompts(&classes, &existing);
        prompts.extend(extra.into_iter().map(|p| (p, Some("semantic"))));
    }
    let start = Instant::now();
    let results = if prompts.is_empty() {
        None
    } else {
        Some(sam::run(
            &photo,
            &request.onnx,
            &request.models.join("vision_encoder.onnx"),
            &request.models.join("prompt_encoder_mask_decoder.onnx"),
            prompts.iter().map(|(prompt, _)| prompt),
            automatic.then_some(classes.as_slice()),
        )?)
    };
    let sam_ms = start.elapsed().as_millis() as u64;
    let mut proposals = Vec::with_capacity(prompts.len());
    let mut sam_encoder_ms = None;
    if let Some(results) = results {
        sam_encoder_ms = Some(results.encoder_ms);
        for (i, ((prompt, auto), proposal)) in prompts.into_iter().zip(results.outputs).enumerate()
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
