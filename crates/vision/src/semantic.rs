use image::{
    RgbImage,
    imageops::{FilterType, resize},
};
use litert::{Accelerators, CompilationOptions, CompiledModel, Environment, Model, TensorBuffer};

use crate::Result;
const EDGE: u32 = 256;

pub fn run(photo: &RgbImage, path: &str) -> Result<Vec<f32>> {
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
    compiled.run(&mut inputs, &mut outputs)?;
    let scores = outputs[0].lock_for_read::<f32>()?;
    if scores.iter().any(|score| !score.is_finite()) {
        return Err("non-finite segmentation score".into());
    }
    // Save signed class margins rather than pretending they are calibrated probabilities.
    let margins = scores
        .chunks_exact(6)
        .flat_map(|classes| {
            (0..6).map(move |class| {
                let alternative = (0..6)
                    .filter(|&i| i != class)
                    .map(|i| classes[i])
                    .fold(f32::NEG_INFINITY, f32::max);
                classes[class] - alternative
            })
        })
        .collect();
    Ok(margins)
}
