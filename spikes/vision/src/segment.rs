use std::{path::Path, time::Instant};

use image::{
    GrayImage, RgbImage,
    imageops::{FilterType, resize},
};
use litert::{Accelerators, CompilationOptions, CompiledModel, Environment, Model, TensorBuffer};

use crate::{Result, blend};

const EDGE: u32 = 256;
const PALETTE: [[u8; 3]; 6] = [
    [0, 0, 0],
    [132, 68, 255],
    [255, 174, 55],
    [74, 223, 156],
    [49, 152, 255],
    [250, 71, 95],
];

pub fn run(photo: &RgbImage, path: &str, output: &Path) -> Result<()> {
    let environment = Environment::new()?;
    let model = Model::from_file(path)?;
    let signature = model.signature(0)?;
    let input_shape = signature.input_shape(0)?;
    let output_shape = signature.output_shape(0)?;
    if input_shape.dims != [1, 256, 256, 3] || output_shape.dims != [1, 256, 256, 6] {
        return Err(format!(
            "unexpected MediaPipe tensor shapes {input_shape:?}, {output_shape:?}"
        )
        .into());
    }
    let mut inputs = [TensorBuffer::managed_host(&environment, &input_shape)?];
    let mut outputs = [TensorBuffer::managed_host(&environment, &output_shape)?];
    let options = CompilationOptions::new()?.with_accelerators(Accelerators::CPU)?;
    let compiled = CompiledModel::new(environment, model, &options)?;
    let resized = resize(photo, EDGE, EDGE, FilterType::Triangle);
    for (into, from) in inputs[0]
        .lock_for_write::<f32>()?
        .iter_mut()
        .zip(resized.as_raw())
    {
        *into = (f32::from(*from) - 127.5) / 127.5;
    }
    let start = Instant::now();
    compiled.run(&mut inputs, &mut outputs)?;
    let inference_ms = start.elapsed().as_millis() as u64;
    let scores = outputs[0].lock_for_read::<f32>()?;
    if scores.iter().any(|score| !score.is_finite()) {
        return Err("non-finite segmentation score".into());
    }
    let categories: Vec<_> = scores
        .chunks_exact(6)
        .map(|classes| {
            classes
                .iter()
                .enumerate()
                .max_by(|(_, a), (_, b)| a.total_cmp(b))
                .unwrap()
                .0 as u8
        })
        .collect();
    let grid =
        GrayImage::from_raw(EDGE, EDGE, categories).ok_or("invalid semantic output shape")?;
    let mask = resize(&grid, photo.width(), photo.height(), FilterType::Nearest);
    let mut overlay = photo.clone();
    let mut counts = [0_u64; 6];
    for (pixel, category) in overlay.pixels_mut().zip(mask.pixels()) {
        let index = usize::from(category[0]);
        counts[index] += 1;
        if index != 0 {
            blend(pixel, PALETTE[index]);
        }
    }
    if counts[0] == 0 || counts[0] == u64::from(photo.width()) * u64::from(photo.height()) {
        return Err("test photo did not yield both foreground and background".into());
    }
    mask.save(output.join("semantic-classes.png"))?;
    overlay.save(output.join("semantic-overlay.png"))?;
    println!(
        "{}",
        serde_json::json!({"source_size": [photo.width(), photo.height()],
        "model_size": [EDGE, EDGE], "inference_ms": inference_ms,
        "classes": ["background", "hair", "body_skin", "face_skin", "clothes", "other"],
        "pixels": counts })
    );
    Ok(())
}
