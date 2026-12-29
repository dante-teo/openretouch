use std::{
    fs::{File, OpenOptions},
    io::{BufReader, BufWriter, Read, Write},
    path::PathBuf,
};

use ort::{
    ep::{self, ExecutionProvider},
    session::Session,
    value::Tensor,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Pixel = [f32; 4];
const SCALE: usize = 8;
const MAX_EDGE: usize = 7_680;
const TILE: usize = 64;
const CONTEXT: usize = 16;

#[derive(Clone, Copy)]
struct Axis {
    source: usize,
    target: usize,
}

impl Axis {
    fn tile(self, start: usize) -> TileAxis {
        let end = (start + TILE).min(self.source);
        let to_target = |edge| (edge * self.target + self.source / 2) / self.source;
        TileAxis {
            start: start.saturating_sub(CONTEXT),
            end: (end + CONTEXT).min(self.source),
            first_output: to_target(start),
            end_output: to_target(end),
        }
    }

    fn model_taps(self, tile: TileAxis) -> Vec<Vec<(usize, f32)>> {
        let step = (self.source * SCALE) as f64 / self.target as f64;
        let origin = (tile.start * SCALE) as f64;
        let limit = ((tile.end - tile.start) * SCALE) as f64;
        (tile.first_output..tile.end_output)
            .map(|output| {
                let first = (output as f64 * step - origin).max(0.0);
                let end = ((output + 1) as f64 * step - origin).min(limit);
                (first.floor() as usize..end.ceil() as usize)
                    .map(|sample| {
                        let overlap = end.min((sample + 1) as f64) - first.max(sample as f64);
                        (sample, (overlap / (end - first)) as f32)
                    })
                    .collect()
            })
            .collect()
    }

    fn alpha_taps(self, output: usize) -> (usize, usize, f32) {
        let center = ((output as f64 + 0.5) * self.source as f64 / self.target as f64 - 0.5)
            .clamp(0.0, (self.source - 1) as f64);
        (
            center.floor() as usize,
            center.ceil() as usize,
            center.fract() as f32,
        )
    }
}

#[derive(Clone, Copy)]
struct TileAxis {
    start: usize,
    end: usize,
    first_output: usize,
    end_output: usize,
}

struct Image {
    x: Axis,
    y: Axis,
    source: Vec<Pixel>,
}

impl Image {
    fn input(&self, x: TileAxis, y: TileAxis) -> Vec<f32> {
        let width = x.end - x.start;
        let height = y.end - y.start;
        let area = width * height;
        let mut values = vec![0.0; 3 * area];
        for (row, input) in self
            .source
            .chunks_exact(self.x.source)
            .enumerate()
            .take(y.end)
            .skip(y.start)
        {
            for (column, pixel) in input[x.start..x.end].iter().enumerate() {
                let offset = (row - y.start) * width + column;
                for c in 0..3 {
                    values[c * area + offset] = pixel[c];
                }
            }
        }
        values
    }

    fn alpha(&self, x: usize, y: usize) -> f32 {
        let (left, right, horizontal) = self.x.alpha_taps(x);
        let (top, bottom, vertical) = self.y.alpha_taps(y);
        let at = |x: usize, y: usize| self.source[y * self.x.source + x][3];
        let mix = |a: f32, b: f32, t| a + (b - a) * t;
        let top = mix(at(left, top), at(right, top), horizontal);
        let bottom = mix(at(left, bottom), at(right, bottom), horizontal);
        mix(top, bottom, vertical).clamp(0.0, 1.0)
    }

    fn infer(
        &self,
        session: &mut Session,
        x: TileAxis,
        y: TileAxis,
        band: &mut [Pixel],
    ) -> Result<()> {
        let width = x.end - x.start;
        let height = y.end - y.start;
        let tensor = Tensor::from_array(([1, 3, height, width], self.input(x, y)))?;
        let output = session.run(ort::inputs!["rgb" => tensor])?;
        let (shape, samples) = output
            .get("upscaled")
            .ok_or("missing NMKD RGB output")?
            .try_extract_tensor::<f32>()?;
        let (native_width, native_height) = (width * SCALE, height * SCALE);
        if **shape != [1, 3, native_height as i64, native_width as i64]
            || !samples.iter().all(|sample| sample.is_finite())
        {
            return Err(format!("invalid NMKD output {shape:?}").into());
        }

        let x_taps = self.x.model_taps(x);
        let y_taps = self.y.model_taps(y);
        let first_row = y_taps[0][0].0;
        let end_row = y_taps.last().unwrap().last().unwrap().0 + 1;
        let native_area = native_width * native_height;
        let mut horizontal = vec![[0.0; 3]; (end_row - first_row) * x_taps.len()];
        for (row, filtered) in horizontal.chunks_exact_mut(x_taps.len()).enumerate() {
            let offset = (row + first_row) * native_width;
            for (pixel, taps) in filtered.iter_mut().zip(&x_taps) {
                for &(column, weight) in taps {
                    for (channel, sum) in pixel.iter_mut().enumerate() {
                        *sum += weight * samples[channel * native_area + offset + column];
                    }
                }
            }
        }
        for (row, taps) in y_taps.iter().enumerate() {
            let offset = row * self.x.target + x.first_output;
            for (column, pixel) in band[offset..offset + x_taps.len()].iter_mut().enumerate() {
                for &(sample, weight) in taps {
                    let rgb = horizontal[(sample - first_row) * x_taps.len() + column];
                    for (sum, value) in pixel[..3].iter_mut().zip(rgb) {
                        *sum += weight * value;
                    }
                }
                pixel[3] = self.alpha(x.first_output + column, y.first_output + row);
            }
        }
        Ok(())
    }

    fn write(
        &self,
        output: &mut impl Write,
        mut infer: impl FnMut(TileAxis, TileAxis, &mut [Pixel]) -> Result<()>,
        mut report: impl FnMut(usize, usize),
    ) -> Result<()> {
        let rows = (0..self.y.source).step_by(TILE);
        let columns = (0..self.x.source).step_by(TILE);
        let total = rows.len() * columns.len();
        let mut done = 0;
        report(done, total);
        let mut band = Vec::new();
        for row in rows {
            let y = self.y.tile(row);
            band.clear();
            band.resize((y.end_output - y.first_output) * self.x.target, [0.0; 4]);
            for column in columns.clone() {
                infer(self.x.tile(column), y, &mut band)?;
                done += 1;
                report(done, total);
            }
            output.write_all(bytemuck::cast_slice(&band))?;
        }
        Ok(())
    }
}

fn publish_progress(path: &std::path::Path, done: usize, total: usize) -> std::io::Result<()> {
    let temporary = path.with_extension("tmp");
    let mut file = File::create_new(&temporary)?;
    write!(file, "[{done},{total}]")?;
    std::fs::rename(temporary, path)
}

fn initialize_runtime(path: &std::path::Path) -> Result<()> {
    let library = unsafe { libloading::Library::new(path) }
        .map_err(|e| format!("Cannot load ONNX Runtime {}: {e}", path.display()))?;
    type GetBase = unsafe extern "system" fn() -> *const ort::sys::OrtApiBase;
    let get_base = unsafe { library.get::<GetBase>(b"OrtGetApiBase") }
        .map_err(|_| format!("Missing OrtGetApiBase in {}", path.display()))?;
    let base = unsafe { get_base().as_ref() }.ok_or("Missing ONNX Runtime API base")?;
    let version = unsafe { (base.GetVersionString)() };
    if version.is_null() {
        return Err("Missing ONNX Runtime version".into());
    }
    let version = unsafe { std::ffi::CStr::from_ptr(version) }.to_string_lossy();
    let minor = version
        .split('.')
        .nth(1)
        .and_then(|v| v.parse::<u32>().ok());
    if minor.is_none_or(|v| v < ort::MINOR_VERSION)
        || unsafe { (base.GetApi)(ort::MINOR_VERSION) }.is_null()
    {
        return Err(format!(
            "ONNX Runtime {version} is incompatible. Expected API {} or newer",
            ort::MINOR_VERSION
        )
        .into());
    }
    ort::init_from(path)?.commit();
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [
        runtime,
        model,
        input,
        output,
        width,
        height,
        target_width,
        target_height,
    ] = args.as_slice()
    else {
        return Err(
            "expected ONNX_RUNTIME MODEL INPUT OUTPUT WIDTH HEIGHT TARGET_WIDTH TARGET_HEIGHT"
                .into(),
        );
    };
    let parse = |arg: &std::ffi::OsStr| -> Result<usize> {
        Ok(arg.to_str().ok_or("invalid dimension")?.parse()?)
    };
    let x = Axis {
        source: parse(width)?,
        target: parse(target_width)?,
    };
    let y = Axis {
        source: parse(height)?,
        target: parse(target_height)?,
    };
    for axis in [x, y] {
        if axis.source == 0
            || axis.target > MAX_EDGE
            || axis.target < axis.source
            || axis.target > axis.source * SCALE
        {
            return Err("invalid NMKD upscale dimensions".into());
        }
    }
    let input = File::open(input)?;
    let count = x.source * y.source;
    if input.metadata()?.len() != (count * size_of::<Pixel>()) as u64 {
        return Err("unexpected NMKD input length".into());
    }
    let mut source = vec![[0.0; 4]; count];
    BufReader::new(input).read_exact(bytemuck::cast_slice_mut(&mut source))?;
    let probe = std::env::var("OPENRETOUCH_FAST_PROBE").as_deref() == Ok("1");
    if probe {
        println!("fast: ONNX Runtime initialization");
    }
    initialize_runtime(std::path::Path::new(runtime))?;
    let gpu = if cfg!(target_os = "macos") {
        let coreml = ep::CoreML::default()
            .with_model_format(ep::coreml::ModelFormat::MLProgram)
            .with_compute_units(ep::coreml::ComputeUnits::CPUAndGPU);
        coreml.is_available()?.then(|| ("Core ML", coreml.build()))
    } else {
        let cuda = ep::CUDA::default();
        cuda.is_available()?.then(|| ("CUDA", cuda.build()))
    };
    let provider_name = gpu.as_ref().map_or("CPU", |(name, _)| *name);
    if probe {
        println!("provider: {provider_name}");
        println!("fast: {provider_name} provider setup");
    }
    let mut providers = Vec::new();
    if let Some((_, provider)) = gpu {
        providers.push(provider.error_on_failure());
    } else if std::env::var("OPENRETOUCH_REQUIRE_GPU").as_deref() == Ok("1") {
        return Err("Fast needs an ONNX Runtime with CoreML on macOS or CUDA on Linux".into());
    }
    providers.push(ep::CPU::default().with_arena_allocator(false).build());
    let mut builder = Session::builder()?
        .with_intra_threads(4)?
        .with_inter_threads(1)?
        .with_memory_pattern(false)?
        .with_execution_providers(providers)?;
    if probe {
        println!("fast: ONNX model loading ({provider_name})");
    }
    let mut session = builder.commit_from_file(model)?;
    if probe {
        println!("fast: inference ({provider_name})");
    }
    let mut output = BufWriter::new(
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(output)?,
    );
    let image = Image { x, y, source };
    let progress = std::env::var_os("OPENRETOUCH_UPSCALE_PROGRESS").map(PathBuf::from);
    image.write(
        &mut output,
        |x, y, band| image.infer(&mut session, x, y, band),
        |done, total| {
            if let Some(path) = &progress {
                let _ = publish_progress(path, done, total);
            }
        },
    )?;
    output.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_runtime_is_rejected_before_ort_initialization() {
        let error = initialize_runtime(std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/Cargo.toml"
        )))
        .unwrap_err();
        assert!(error.to_string().contains("Cannot load ONNX Runtime"));
    }

    #[test]
    fn progress_counts_partial_edge_tiles_and_stops_before_a_failed_tile() {
        let axis = Axis {
            source: 65,
            target: 130,
        };
        let image = Image {
            x: axis,
            y: axis,
            source: vec![],
        };
        let mut updates = Vec::new();
        let result = image.write(
            &mut std::io::sink(),
            |x, y, _| {
                if x.first_output > 0 && y.first_output > 0 {
                    return Err("last tile failed".into());
                }
                Ok(())
            },
            |done, total| updates.push((done, total)),
        );
        assert!(result.is_err());
        assert_eq!(updates, [(0, 4), (1, 4), (2, 4), (3, 4)]);
    }

    #[test]
    fn tiled_resampling_covers_the_capped_grid_without_gaps() {
        for (source, target) in [(1, 8), (65, 520), (1001, 7680), (1920, 7680), (7679, 7680)] {
            let axis = Axis { source, target };
            let mut offset = 0;
            for start in (0..source).step_by(TILE) {
                let tile = axis.tile(start);
                assert_eq!(tile.first_output, offset);
                let taps = axis.model_taps(tile);
                assert_eq!(taps.len(), tile.end_output - tile.first_output);
                for samples in taps {
                    let weight: f32 = samples.iter().map(|&(_, weight)| weight).sum();
                    assert!((weight - 1.0).abs() < 1e-6);
                    for (sample, weight) in samples {
                        assert!(sample < (tile.end - tile.start) * SCALE);
                        assert!((0.0..=1.0).contains(&weight));
                    }
                }
                offset = tile.end_output;
            }
            assert_eq!(offset, target);
        }
    }
}
