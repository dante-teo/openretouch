mod sam;
mod segment;

use std::{env, error::Error, fs, path::Path};

use image::{DynamicImage, ImageReader, RgbImage};

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn upright(path: impl AsRef<Path>) -> Result<RgbImage> {
    use image::ImageDecoder;
    let mut decoder = ImageReader::open(path)?
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut raster = DynamicImage::from_decoder(decoder)?;
    raster.apply_orientation(orientation);
    Ok(raster.into_rgb8())
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [mode, photo, model, output] if mode == "semantic" => {
            fs::create_dir(output)?;
            segment::run(&upright(photo)?, model, Path::new(output))
        }
        [mode, photo, encoder, decoder, prompts, output] if mode == "sam2" => {
            fs::create_dir(output)?;
            sam::run(&upright(photo)?, encoder, decoder, prompts, Path::new(output))
        }
        _ => Err("usage: vision-spike semantic UPRIGHT_OR_EXIF_PHOTO MODEL NEW_DIRECTORY | vision-spike sam2 PHOTO ENCODER DECODER PROMPTS_JSON NEW_DIRECTORY".into()),
    }
}

fn blend(pixel: &mut image::Rgb<u8>, tint: [u8; 3]) {
    for (channel, target) in pixel.0.iter_mut().zip(tint) {
        *channel = ((u16::from(*channel) * 3 + u16::from(target) * 2) / 5) as u8;
    }
}
