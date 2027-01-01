use super::{PortraitRefinement, invalid};
#[cfg(target_os = "macos")]
use crate::{Error, PixelRegion, SourceInfo, color, external::store, pipeline, resource};
use crate::{
    Project, Result,
    color::Raster,
    external::{ExternalCandidate, ExternalPreparation},
};
#[cfg(target_os = "macos")]
use image::RgbImage;
#[cfg(target_os = "macos")]
use std::io::{Cursor, Read};
use uuid::Uuid;

#[cfg(not(target_os = "macos"))]
pub(super) fn run(
    _: &Project,
    _: &ExternalPreparation,
    _: &ExternalCandidate,
    _: &mut Raster,
    _: Uuid,
) -> Result<PortraitRefinement> {
    Err(invalid("asdRefine Mini V5 requires Apple Vision on macOS"))
}

#[cfg(any(target_os = "macos", test))]
const WEIGHTS: &[u8] = include_bytes!("mini/asdrefine-mini-v5.asrf");

#[cfg(any(target_os = "macos", test))]
fn valid_model(bytes: &[u8]) -> bool {
    use sha2::{Digest, Sha256};
    let Some((payload, digest)) = bytes.split_last_chunk::<32>() else {
        return false;
    };
    bytes.len() == 3721
        && payload.starts_with(b"ASRF\x06\x03\x08")
        && Sha256::digest(payload).as_slice() == digest
        && format!("{:x}", Sha256::digest(bytes))
            == "5900f8f6560ed8fb2834f39f88651b2291e2bcb30e302805b63a2a30c84919bf"
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn mini_jpeg(data: *const u8, len: i32, out: *mut u8, width: i32, height: i32) -> bool;
    fn mini_run(
        weights: *const u8,
        length: usize,
        encoded: *const u8,
        bytes: usize,
        png: *const u8,
        png_len: usize,
        orientation: i32,
        rgb: *const u8,
        w: i32,
        h: i32,
        out: *mut u8,
        width: i32,
        height: i32,
        workspace: u64,
        span: *mut f64,
        message: *mut u8,
    ) -> i32;
}

#[cfg(target_os = "macos")]
fn read_rgb(data: &[u8], source: &SourceInfo, candidate: bool) -> Result<RgbImage> {
    use image::{ColorType, DynamicImage, ImageDecoder, ImageFormat, ImageReader};
    let reader = ImageReader::new(Cursor::new(data)).with_guessed_format()?;
    let png = reader.format() == Some(ImageFormat::Png);
    if !png && (candidate || reader.format() != Some(ImageFormat::Jpeg)) {
        return Err(invalid(
            "Use a JPEG or PNG original and an 8-bit RGB PNG candidate",
        ));
    }
    let mut decoder = reader.into_decoder()?;
    let (w, h) = decoder.dimensions();
    if (w, h) != (source.encoded_width, source.encoded_height)
        || !matches!(
            decoder.color_type(),
            ColorType::Rgb8
                | ColorType::Rgba8
                | ColorType::L8
                | ColorType::L16
                | ColorType::Rgb16
                | ColorType::Rgba16
        )
    {
        return Err(invalid("Unsupported portrait dimensions or color format"));
    }
    if png {
        let info = png::Decoder::new(Cursor::new(data))
            .read_info()
            .map_err(|_| invalid("Invalid portrait PNG"))?;
        let info = info.info();
        if info.animation_control.is_some()
            || !matches!(
                info.color_type,
                png::ColorType::Rgb | png::ColorType::Rgba | png::ColorType::Grayscale
            )
            || (candidate
                && (info.bit_depth != png::BitDepth::Eight
                    || info.color_type == png::ColorType::Grayscale))
        {
            return Err(invalid(
                "Expected one opaque photo and an 8-bit RGB or RGBA PNG candidate",
            ));
        }
    }
    let orientation = decoder.orientation()?;
    if candidate && orientation.to_exif() != 1 {
        return Err(invalid("Normalize candidate orientation before refinement"));
    }
    let profile = decoder.icc_profile()?;
    let gray = !decoder.color_type().has_color();
    let mut image = if png {
        let decoded = DynamicImage::from_decoder(decoder)?;
        if decoded.color().has_alpha() && decoded.to_rgba16().pixels().any(|p| p[3] != u16::MAX) {
            return Err(invalid("Transparent input requires compositing first"));
        }
        if matches!(
            decoded.color(),
            ColorType::L16 | ColorType::Rgb16 | ColorType::Rgba16
        ) {
            let raw = decoded
                .into_rgb16()
                .into_raw()
                .into_iter()
                .map(|x| (x >> 8) as u8)
                .collect();
            DynamicImage::ImageRgb8(
                RgbImage::from_raw(w, h, raw).ok_or_else(|| invalid("Invalid PNG dimensions"))?,
            )
        } else {
            decoded
        }
    } else {
        let mut buffer = RgbImage::new(w, h);
        let length = i32::try_from(data.len()).map_err(|_| invalid("Oversize JPEG"))?;
        if !unsafe {
            mini_jpeg(
                data.as_ptr(),
                length,
                buffer.as_mut_ptr(),
                w as i32,
                h as i32,
            )
        } {
            return Err(invalid("Cannot decode original JPEG"));
        }
        DynamicImage::ImageRgb8(buffer)
    };
    image.apply_orientation(orientation);
    let mut rgb = image.into_rgb8();
    if rgb.dimensions() != (source.width, source.height) {
        return Err(invalid("Unexpected display orientation"));
    }
    let signal = source.color_signal.as_ref();
    if candidate {
        if let Some(signal) = signal
            && (!matches!(signal.primaries, 1 | 2)
                || !matches!(signal.transfer, 2 | 13)
                || signal.matrix != 0
                || !signal.full_range)
        {
            return Err(invalid("Convert the candidate to sRGB before refinement"));
        }
        if let Some(bytes) = profile
            && !is_srgb(&color::parse_icc(&bytes)?)?
        {
            return Err(invalid("Convert the candidate to sRGB before refinement"));
        }
    } else if !gray {
        let profile = match (profile, signal) {
            (Some(bytes), _) => Some(color::parse_icc(&bytes)?),
            (None, Some(signal)) => color::nclx_profile(signal.primaries, signal.transfer)?,
            _ => None,
        };
        if let Some(profile) = profile {
            let transform = lcms2::Transform::<[u8; 3], [u8; 3]>::new(
                &profile,
                lcms2::PixelFormat::RGB_8,
                &lcms2::Profile::new_srgb(),
                lcms2::PixelFormat::RGB_8,
                lcms2::Intent::Perceptual,
            )
            .map_err(color::cms_error)?;
            transform.transform_in_place(bytemuck::cast_slice_mut(rgb.as_mut()));
        }
    }
    Ok(rgb)
}

#[cfg(target_os = "macos")]
fn is_srgb(profile: &lcms2::Profile) -> Result<bool> {
    let samples: Vec<_> = (0..=255u8)
        .flat_map(|v| [[v, v, v], [v, 128, 128], [128, v, 128], [128, 128, v]])
        .collect();
    let mut working: Vec<_> = samples
        .iter()
        .map(|&[r, g, b]| [r as f32 / 255., g as f32 / 255., b as f32 / 255., 1.])
        .collect();
    color::interpret_pixels(&mut working, false, Some(profile), false)?;
    Ok(working
        .into_iter()
        .zip(samples)
        .all(|([r, g, b, _], expected)| {
            color::rec2020_to_srgb_linear([r, g, b])
                .map(|c| (255. * color::linear_to_srgb(c)).round() as u8)
                == expected
        }))
}

#[cfg(target_os = "macos")]
fn infer(
    encoded: &[u8],
    png: &[u8],
    orientation: i32,
    reference: &RgbImage,
    out: &mut RgbImage,
    workspace: u64,
) -> Result<(f64, Option<String>)> {
    let (w, h) = reference.dimensions();
    let (width, height) = out.dimensions();
    if (h as f64 * width as f64 / (w as f64 * height as f64) - 1.).abs() > 0.005 {
        return Ok((0., Some("Different framing / aspect ratios".into())));
    }
    if reference == out {
        return Ok((0., Some("Identical pair".into())));
    }
    let mut span = 0.;
    let mut message = [0u8; 256];
    let status = unsafe {
        mini_run(
            WEIGHTS.as_ptr(),
            WEIGHTS.len(),
            encoded.as_ptr(),
            encoded.len(),
            png.as_ptr(),
            png.len(),
            orientation,
            reference.as_ptr(),
            w as i32,
            h as i32,
            out.as_mut_ptr(),
            width as i32,
            height as i32,
            workspace,
            &mut span,
            message.as_mut_ptr(),
        )
    };

    if status == 0 {
        return Ok((span, None));
    }
    let message = String::from_utf8_lossy(&message);
    let reason = message.trim_end_matches('\0');
    if status == 1 {
        Ok((span, Some(reason.into())))
    } else {
        Err(invalid(format!("asdRefine failed: {reason}")))
    }
}

#[cfg(target_os = "macos")]
fn apply_changes(
    image: &mut Raster,
    before: &RgbImage,
    out: &RgbImage,
) -> (Option<PixelRegion>, u64) {
    let mut area = None::<PixelRegion>;
    let mut changed = 0;
    for ((x, y, p), pixel) in out.enumerate_pixels().zip(&mut image.pixels) {
        if p != before.get_pixel(x, y) {
            let linear =
                color::srgb_linear_to_rec2020(p.0.map(|v| color::srgb_to_linear(v as f32 / 255.)));
            pixel[..3].copy_from_slice(&linear);
            changed += 1;
            let point = PixelRegion {
                x,
                y,
                width: 1,
                height: 1,
            };
            area = Some(area.map_or(point, |r| r.union(point)));
        }
    }
    (area, changed)
}

#[cfg(target_os = "macos")]
pub(super) fn run(
    project: &Project,
    prep: &ExternalPreparation,
    candidate: &ExternalCandidate,
    image: &mut Raster,
    id: Uuid,
) -> Result<PortraitRefinement> {
    static VALID: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !VALID.get_or_init(|| valid_model(WEIGHTS)) {
        return Err(invalid("Invalid embedded asdRefine Mini V5 checkpoint"));
    }
    let photo = project.photo(&prep.manifest.photo_id.to_string())?;
    let (w, h) = (photo.source.width, photo.source.height);
    let (width, height) = (image.width, image.height);
    if prep.manifest.stage != 0
        || prep.manifest.source_blake3 != photo.asset_hash
        || candidate.placement
            != (PixelRegion {
                x: 0,
                y: 0,
                width: w,
                height: h,
            })
    {
        return Err(invalid(
            "Refine requires the full original photograph at stage 0 and uncropped ImageGen candidate",
        ));
    }
    let asset = candidate
        .original
        .as_ref()
        .ok_or_else(|| invalid("Missing native candidate"))?;
    let camera = project.open_verified_source(&photo)?;
    let file = store::open_asset(project, prep.id, asset)?;
    let len = camera
        .metadata()?
        .len()
        .saturating_add(file.metadata()?.len());
    let retained = len.saturating_add(
        40 * u64::from(w) * u64::from(h) + 96 * u64::from(width) * u64::from(height),
    );
    resource::check_bytes(retained)?;
    let workspace = resource::budget()?.saturating_sub(retained);
    let read_verified = |f: std::fs::File, hash: &str| -> Result<Vec<u8>> {
        let mut data = Vec::new();
        f.take(len.saturating_add(1)).read_to_end(&mut data)?;
        if blake3::hash(&data).to_hex().as_str() != hash {
            return Err(Error::source_modified(
                "Portrait input changed during refinement",
            ));
        }
        Ok(data)
    };
    let encoded = read_verified(camera, &photo.asset_hash)?;
    let reference = read_rgb(&encoded, &photo.source, false)?;
    let png = read_verified(file, &candidate.source_blake3)?;
    let mut out = read_rgb(&png, &candidate.source, true)?;
    if out.dimensions() != (width, height) {
        return Err(invalid("Candidate dimensions differ from project"));
    }
    let before = out.clone();
    let (span, reason) = infer(
        &encoded,
        &png,
        photo.source.exif_orientation.into(),
        &reference,
        &mut out,
        workspace,
    )?;
    let (area, changed) = apply_changes(image, &before, &out);
    let correction = area
        .map(|rect| {
            store::raster_file(
                project,
                prep.id,
                &format!("portrait-{id}.rgba32f"),
                &pipeline::region(image, rect),
            )
        })
        .transpose()?;
    Ok(PortraitRefinement {
        accepted_revision: None,
        status: Some(
            if reason.is_some() {
                "unchanged"
            } else {
                "processed"
            }
            .into(),
        ),
        reason,
        area: area.unwrap_or(PixelRegion {
            x: 0,
            y: 0,
            width,
            height,
        }),
        detections: [usize::from(span > 0.), 0],
        outer_eye_distance: span,
        max_fine_fraction: None,
        structure_error: None,
        changed_pixels: changed,
        correction,
    })
}

#[test]
fn embedded_model_rejects_corruption_and_truncation() {
    assert!(valid_model(WEIGHTS));
    let mut data = WEIGHTS.to_vec();
    data[91] ^= 1;
    assert!(!valid_model(&data));
    assert!(!valid_model(&WEIGHTS[..WEIGHTS.len() - 1]));
    assert!(!valid_model(&[]));
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};

    fn png(
        samples: &[u8],
        format: ExtendedColorType,
        orientation: u8,
        profile: Option<Vec<u8>>,
    ) -> Vec<u8> {
        let mut data = Vec::new();
        let mut encoder = PngEncoder::new(&mut data);
        encoder
            .set_exif_metadata(vec![
                73,
                73,
                42,
                0,
                8,
                0,
                0,
                0,
                1,
                0,
                18,
                1,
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
        if let Some(profile) = profile {
            encoder.set_icc_profile(profile).unwrap();
        }
        encoder.write_image(samples, 3, 2, format).unwrap();
        data
    }

    fn source(data: &[u8]) -> SourceInfo {
        use std::io::Write;
        let mut file = tempfile::tempfile_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        file.write_all(data).unwrap();
        color::decode(&mut file).unwrap().0
    }

    #[test]
    fn grayscale_16_uses_the_high_byte_before_orientation() {
        let values = [0x00ffu16, 0x0100, 0x7fff, 0x8000, 0xff00, 0xffff];
        let data = png(
            bytemuck::cast_slice(&values),
            ExtendedColorType::L16,
            6,
            None,
        );
        let info = source(&data);
        let image = read_rgb(&data, &info, false).unwrap();
        assert_eq!(image.dimensions(), (2, 3));
        for (pixel, value) in image.pixels().zip([128, 0, 255, 1, 255, 127]) {
            assert_eq!(pixel.0, [value; 3]);
        }
        assert!(read_rgb(&data, &info, true).is_err());
    }

    #[test]
    fn jpeg_container_checks_use_markers_only() {
        let mut data = vec![];
        image::codecs::jpeg::JpegEncoder::new(&mut data)
            .write_image(&[128; 18], 3, 2, ExtendedColorType::Rgb8)
            .unwrap();
        data.splice(2..2, [0xff, 0xfe, 0, 6, b'M', b'P', b'F', 0]);
        let info = source(&data);
        assert_eq!(read_rgb(&data, &info, false).unwrap().dimensions(), (3, 2));
        data[3] = 0xe2;
        let mut file = tempfile::tempfile_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        std::io::Write::write_all(&mut file, &data).unwrap();
        assert!(color::decode(&mut file).is_err());
    }

    #[test]
    fn cicp_primaries_and_transfer_control_refinement() {
        for (primaries, transfer, srgb) in [(1, 13, true), (12, 13, false), (1, 8, false)] {
            let mut data = vec![];
            {
                let mut encoder = png::Encoder::new(&mut data, 1, 1);
                encoder.set_color(png::ColorType::Rgb);
                let mut writer = encoder.write_header().unwrap();
                writer
                    .write_chunk(
                        png::chunk::ChunkType(*b"cICP"),
                        &[primaries, transfer, 0, 1],
                    )
                    .unwrap();
                writer.write_image_data(&[160, 64, 32]).unwrap();
            }
            let info = source(&data);
            assert_eq!(read_rgb(&data, &info, true).is_ok(), srgb);
            let original = read_rgb(&data, &info, false).unwrap();
            assert_eq!(original[(0, 0)].0 == [160, 64, 32], srgb);
        }
    }

    #[test]
    fn linear_icc_named_srgb_is_not_encoded_srgb() {
        use lcms2::{Locale, MLU, Tag, TagSignature};
        let mut profile = color::nclx_profile(1, 8).unwrap().unwrap();
        let mut description = MLU::new(1);
        assert!(description.set_text_ascii("Linear sRGB", Locale::new("en_US")));
        assert!(profile.write_tag(TagSignature::ProfileDescriptionTag, Tag::MLU(&description)));
        let data = png(
            &[128; 18],
            ExtendedColorType::Rgb8,
            1,
            Some(profile.icc().unwrap()),
        );
        let info = source(&data);
        assert!(read_rgb(&data, &info, true).is_err());
        assert_eq!(read_rgb(&data, &info, false).unwrap()[(0, 0)].0, [188; 3]);
    }

    #[test]
    fn sparse_changes_preserve_working_pixels_inside_the_patch() {
        let original = [0.123, 0.234, 0.345, 1.];
        let mut image = Raster {
            width: 4,
            height: 2,
            pixels: vec![original; 8],
        };
        let before = RgbImage::new(4, 2);
        assert_eq!(apply_changes(&mut image, &before, &before), (None, 0));
        let mut out = before.clone();
        out[(1, 0)] = image::Rgb([255, 0, 0]);
        out[(3, 1)] = image::Rgb([0, 255, 0]);
        let (area, count) = apply_changes(&mut image, &before, &out);
        assert_eq!(count, 2);
        assert_eq!(
            area,
            Some(PixelRegion {
                x: 1,
                y: 0,
                width: 3,
                height: 2
            })
        );
        for (i, pixel) in image.pixels.iter().enumerate() {
            assert_eq!(*pixel != original, matches!(i, 1 | 7));
        }
    }

    #[test]
    fn normalized_grayscale_original_and_opaque_srgb_candidate() {
        let original = png(&[1, 2, 3, 4, 5, 6], ExtendedColorType::L8, 6, None);
        let gray = read_rgb(&original, &source(&original), false).unwrap();
        assert_eq!(gray.dimensions(), (2, 3));
        assert_eq!(gray[(0, 0)].0, [4; 3]);
        assert_eq!(gray[(1, 2)].0, [3; 3]);
        let rgb = png(
            &[255; 24],
            ExtendedColorType::Rgba8,
            1,
            Some(color::srgb_profile().unwrap()),
        );
        let info = source(&rgb);
        assert_eq!(read_rgb(&rgb, &info, true).unwrap().as_raw(), &[255; 18]);
        for data in [
            png(&[88; 24], ExtendedColorType::Rgba8, 1, None),
            png(&[255; 18], ExtendedColorType::Rgb8, 6, None),
            png(&[255; 36], ExtendedColorType::Rgb16, 1, None),
            png(
                &[0; 18],
                ExtendedColorType::Rgb8,
                1,
                Some(crate::ExportProfile::DisplayP3.icc().unwrap()),
            ),
            vec![0; 8],
        ] {
            assert!(read_rgb(&data, &info, true).is_err());
        }
    }
}
