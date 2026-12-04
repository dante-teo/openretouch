use image::{ImageEncoder, codecs::png::PngEncoder};
use std::{fs, path::Path};

pub fn png_orientation(path: &Path, orientation: u8) {
    let mut encoder = PngEncoder::new(fs::File::create(path).unwrap());
    encoder
        .set_exif_metadata(vec![
            b'I',
            b'I',
            42,
            0,
            8,
            0,
            0,
            0,
            1,
            0,
            0x12,
            0x01,
            3,
            0,
            1,
            0,
            0,
            0,
            orientation,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ])
        .unwrap();
    encoder
        .write_image(
            &[12, 28, 42, 88, 101, 241],
            3,
            2,
            image::ExtendedColorType::L8,
        )
        .unwrap();
}
