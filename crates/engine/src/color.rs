use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
};

use image::{ColorType, DynamicImage, ExtendedColorType, ImageDecoder, ImageFormat, ImageReader};
use lcms2::{
    CIExyY, CIExyYTRIPLE, ColorSpaceSignature, DisallowCache, Flags, GlobalContext, InfoType,
    Intent, Locale, PixelFormat, Profile, ToneCurve, Transform,
};
use rayon::prelude::*;

use crate::{
    ColorDomain, ColorSignal, ColorSignalKind, Error, ErrorCode, MAX_DIMENSION, MAX_PIXELS,
    PixelRegion, Result, SourceInfo,
};

pub(crate) type Pixel = [f32; 4];
pub(crate) type CmsTransform<const N: usize> =
    Transform<[f32; N], [f32; 3], GlobalContext, DisallowCache>;

#[derive(Clone)]
pub(crate) struct Raster {
    pub width: u32,
    pub height: u32,
    // Linear-light Rec.2020 primaries, D65. Associated alpha; RGB retains finite out-of-range values.
    pub pixels: Vec<Pixel>,
}

pub(crate) fn cms_error(error: impl std::fmt::Display) -> Error {
    Error::new(ErrorCode::InvalidImage, format!("Little CMS: {error}"))
}

pub(crate) fn srgb_profile() -> Result<Vec<u8>> {
    let mut profile = Profile::new_srgb().icc().map_err(cms_error)?;
    fix_profile_date(&mut profile);
    Ok(profile)
}

pub(crate) fn fix_profile_date(profile: &mut [u8]) {
    // The generated profile has no profile ID. Fix its creation timestamp for reproducible output bytes.
    profile[24..36].copy_from_slice(&[0x07, 0xe8, 0, 1, 0, 1, 0, 0, 0, 0, 0, 0]);
}

pub(crate) fn linear_rec2020() -> Result<Profile> {
    let point = |x, y| CIExyY { x, y, Y: 1.0 };
    let primaries = CIExyYTRIPLE {
        Red: point(0.708, 0.292),
        Green: point(0.170, 0.797),
        Blue: point(0.131, 0.046),
    };
    let linear = ToneCurve::new(1.0);
    Profile::new_rgb(
        &point(0.3127, 0.3290),
        &primaries,
        &[&linear, &linear, &linear],
    )
    .map_err(cms_error)
}

pub(crate) fn exif_fields(
    bytes: Option<&[u8]>,
    file: &mut File,
    format: ImageFormat,
) -> BTreeMap<String, String> {
    let reader = exif::Reader::new();
    let data = match bytes {
        Some(bytes) => reader.read_raw(bytes.to_vec()),
        None if format == ImageFormat::Tiff => {
            reader.read_from_container(&mut BufReader::new(file))
        }
        None => return BTreeMap::new(),
    };
    data.map(|data| {
        data.fields()
            .filter(|f| f.ifd_num == exif::In::PRIMARY)
            .filter(|f| f.tag.description().is_some())
            .filter(|f| {
                !matches!(
                    f.tag,
                    exif::Tag::StripOffsets
                        | exif::Tag::StripByteCounts
                        | exif::Tag::TileOffsets
                        | exif::Tag::TileByteCounts
                        | exif::Tag::MakerNote
                )
            })
            .filter_map(|f| {
                let value = f.display_value().with_unit(&data).to_string();
                (value.len() <= 1024).then(|| (f.tag.to_string(), value))
            })
            .collect()
    })
    .unwrap_or_default()
}

fn tiff_metadata(file: &mut File, has_alpha: bool) -> Result<(bool, Option<Vec<u8>>)> {
    use tiff::tags::Tag;
    file.rewind()?;
    let mut decoder = tiff::decoder::Decoder::new(BufReader::new(file)).map_err(cms_error)?;
    if decoder.more_images() || decoder.find_tag(Tag::SubIfd).map_err(cms_error)?.is_some() {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "multi-image and SubIFD TIFF variants are unsupported",
        ));
    }
    let icc = decoder
        .find_tag(Tag::IccProfile)
        .map_err(cms_error)?
        .map(|value| value.into_u8_vec().map_err(cms_error))
        .transpose()?;
    let associated = has_alpha
        && decoder
            .find_tag_unsigned_vec::<u16>(Tag::ExtraSamples)
            .map_err(cms_error)?
            .and_then(|values| values.first().copied())
            == Some(1);
    Ok((associated, icc))
}

fn png_signaling(file: &mut File) -> Result<Option<[u8; 4]>> {
    let unsupported =
        |feature: &str| Error::new(ErrorCode::Unsupported, format!("unsupported PNG {feature}"));
    file.seek(SeekFrom::Start(8))?;
    let mut cicp = None;
    let file_length = file.metadata()?.len();
    loop {
        let mut header = [0; 8];
        file.read_exact(&mut header)?;
        let length = u64::from(u32::from_be_bytes(
            header[..4].try_into().expect("length has four bytes"),
        ));
        let end = file
            .stream_position()?
            .saturating_add(length)
            .saturating_add(4);
        if end > file_length {
            return Err(Error::new(
                ErrorCode::InvalidImage,
                "PNG chunk exceeds source length",
            ));
        }
        match &header[4..] {
            b"cICP" if length == 4 && cicp.is_none() => {
                let mut codes = [0; 4];
                file.read_exact(&mut codes)?;
                if matches!(codes[1], 16 | 18) || codes[2] != 0 || codes[3] != 1 {
                    return Err(unsupported("HDR or non-RGB cICP signaling"));
                }
                cicp = Some(codes);
            }
            b"cICP" => return Err(Error::new(ErrorCode::InvalidImage, "malformed PNG cICP")),
            b"mDCv" | b"cLLi" | b"gmAP" => return Err(unsupported("HDR metadata or gain map")),
            b"acTL" => return Err(unsupported("animation")),
            b"IEND" => return Ok(cicp),
            _ => {}
        }
        file.seek(SeekFrom::Start(end))?;
    }
}

fn jpeg_signaling(file: &mut File) -> Result<()> {
    file.seek(SeekFrom::Start(2))?;
    loop {
        let mut marker = [0; 2];
        file.read_exact(&mut marker)?;
        while marker == [0xff, 0xff] {
            file.read_exact(&mut marker[1..])?;
        }
        if matches!(marker, [0xff, 0xda | 0xd9]) {
            return Ok(());
        }
        if marker[0] != 0xff {
            return Err(Error::new(ErrorCode::InvalidImage, "malformed JPEG marker"));
        }
        let mut length = [0; 2];
        file.read_exact(&mut length)?;
        let size = u16::from_be_bytes(length)
            .checked_sub(2)
            .ok_or_else(|| Error::new(ErrorCode::InvalidImage, "invalid JPEG segment size"))?;
        if matches!(marker[1], 0xe1 | 0xe2) {
            let mut bytes = vec![0; usize::from(size)];
            file.read_exact(&mut bytes)?;
            if bytes.starts_with(b"MPF\0")
                || [
                    b"hdrgm:".as_slice(),
                    b"hdr-gain-map",
                    b"urn:com:apple:photo:2020:aux:hdrgainmap",
                ]
                .into_iter()
                .any(|text| bytes.windows(text.len()).any(|bytes| bytes == text))
            {
                return Err(Error::new(
                    ErrorCode::Unsupported,
                    "JPEG gain maps and multi-picture containers are unsupported",
                ));
            }
        } else {
            file.seek(SeekFrom::Current(i64::from(size)))?;
        }
    }
}

pub(crate) fn decode(file: &mut File) -> Result<(SourceInfo, Raster)> {
    decode_with_region(file, None)
}

pub(crate) fn decode_jpeg_region(file: &mut File, roi: PixelRegion) -> Result<Raster> {
    let (source, raster) = decode_with_region(file, Some(roi))?;
    if source.format == "jpeg" {
        Ok(raster)
    } else {
        Ok(crate::pipeline::region(&raster, roi))
    }
}

fn decode_with_region(file: &mut File, roi: Option<PixelRegion>) -> Result<(SourceInfo, Raster)> {
    if crate::heif::matches(file)? {
        return crate::render_profile::measure("decode_heif", || crate::heif::decode(file));
    }
    file.rewind()?;
    let reader = ImageReader::new(BufReader::new(file.try_clone()?)).with_guessed_format()?;
    let format = reader
        .format()
        .filter(|format| {
            matches!(
                format,
                ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::Tiff
            )
        })
        .ok_or_else(|| {
            Error::new(
                ErrorCode::Unsupported,
                "supported source formats are JPEG, PNG, TIFF and HEIC",
            )
        })?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(crate::resource::budget()?.min(MAX_PIXELS * 32));
    let signaling = match format {
        ImageFormat::Png => png_signaling(file)?,
        ImageFormat::Jpeg => {
            jpeg_signaling(file)?;
            None
        }
        _ => None,
    };
    file.rewind()?;
    let mut reader = ImageReader::with_format(BufReader::new(file.try_clone()?), format);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    let (encoded_width, encoded_height) = decoder.dimensions();
    if encoded_width == 0
        || encoded_height == 0
        || u64::from(encoded_width) * u64::from(encoded_height) > MAX_PIXELS
    {
        return Err(Error::new(
            ErrorCode::Unsupported,
            format!("image must contain between 1 and {MAX_PIXELS} pixels"),
        ));
    }
    let roi = roi.filter(|_| format == ImageFormat::Jpeg);
    if let Some(roi) = roi {
        crate::resource::check_bytes(
            8 * u64::from(encoded_width) * u64::from(encoded_height)
                + 20 * u64::from(roi.width) * u64::from(roi.height),
        )?;
    } else {
        crate::resource::check_pixels(encoded_width, encoded_height, 40)?;
    }
    let orientation = decoder.orientation()?;
    let exif_bytes = decoder.exif_metadata()?;
    let icc = if format == ImageFormat::Tiff {
        None
    } else {
        decoder.icc_profile()?
    };
    let color = decoder.color_type();
    let original_color = decoder.original_color_type();
    if matches!(
        original_color,
        ExtendedColorType::Cmyk8 | ExtendedColorType::Cmyk16
    ) {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "CMYK TIFF is unsupported",
        ));
    }
    let mut image =
        crate::render_profile::measure("decode_samples", || DynamicImage::from_decoder(decoder))?;
    image.apply_orientation(orientation);
    let (width, height) = (image.width(), image.height());
    let (associated, icc) = if format == ImageFormat::Tiff {
        tiff_metadata(file, color.has_alpha())?
    } else {
        (false, icc)
    };
    let float = matches!(color, ColorType::Rgb32F | ColorType::Rgba32F);
    let bits_per_sample = match format {
        ImageFormat::Png => {
            file.seek(SeekFrom::Start(24))?;
            let mut depth = [0_u8];
            file.read_exact(&mut depth)?;
            depth[0]
        }
        _ => match original_color {
            ExtendedColorType::L1 => 1,
            _ => (color.bits_per_pixel() / u16::from(color.channel_count())) as u8,
        },
    };
    file.rewind()?;
    let exif = exif_fields(exif_bytes.as_deref(), file, format);
    let profile = icc.as_ref().map(|bytes| parse_icc(bytes)).transpose()?;
    let from_icc = profile.is_some();
    let profile = match (profile, signaling) {
        (Some(profile), _) => Some(profile),
        (None, Some([p, t, _, _])) => nclx_profile(i32::from(p), i32::from(t))?,
        (None, None) => None,
    };
    // JPEG still requires a complete decode, but only the requested samples
    // need expansion to working floats and ICC conversion.
    if let Some(roi) = roi {
        image = image.crop_imm(roi.x, roi.y, roi.width, roi.height);
    }
    let (raster_width, raster_height) = (image.width(), image.height());
    let pixels = crate::render_profile::measure("input_color", || {
        let mut pixels: Vec<Pixel> =
            bytemuck::allocation::cast_vec(image.into_rgba32f().into_raw());
        interpret_pixels(
            &mut pixels,
            associated,
            profile.as_ref(),
            !color.has_color(),
        )?;
        Ok::<_, Error>(pixels)
    })?;
    let description = profile.as_ref().and_then(profile_description);
    Ok((
        SourceInfo {
            format: match format {
                ImageFormat::Jpeg => "jpeg",
                ImageFormat::Png => "png",
                _ => "tiff",
            }
            .into(),
            encoded_width,
            encoded_height,
            width,
            height,
            exif_orientation: orientation.to_exif(),
            container_orientation: false,
            bits_per_sample,
            sample_type: if float { "float" } else { "unsigned_integer" }.into(),
            alpha: if !color.has_alpha() {
                "opaque"
            } else if associated {
                "associated"
            } else {
                "unassociated"
            }
            .into(),
            icc_blake3: icc
                .as_ref()
                .map(|bytes| blake3::hash(bytes).to_hex().to_string()),
            icc_description: description,
            color_domain: ColorDomain::DisplayReferred,
            color_signal: signaling.map(|[p, t, m, r]| ColorSignal {
                kind: ColorSignalKind::PngCicp,
                primaries: i32::from(p),
                transfer: i32::from(t),
                matrix: i32::from(m),
                full_range: r == 1,
            }),
            interpretation: if from_icc {
                "embedded ICC, relative colorimetric".into()
            } else if let Some([p, t, matrix, range]) = signaling {
                format!("PNG cICP primaries={p}, transfer={t}, matrix={matrix}, full_range={range}")
            } else {
                "assumed sRGB transfer and primaries".into()
            },
            exif,
        },
        Raster {
            width: raster_width,
            height: raster_height,
            pixels,
        },
    ))
}

pub(crate) fn interpret_pixels(
    pixels: &mut [Pixel],
    associated: bool,
    profile: Option<&Profile>,
    grayscale: bool,
) -> Result<()> {
    // TIFF may store associated samples in its own transfer function. Untie alpha before interpreting color.
    let invalid = pixels.par_iter_mut().any(|pixel| {
        let [r, g, b, alpha] = *pixel;
        if ![r, g, b, alpha].into_iter().all(f32::is_finite) || !(0.0..=1.0).contains(&alpha) {
            return true;
        }
        if associated {
            *pixel = if alpha == 0.0 {
                [0.0; 4]
            } else {
                [r / alpha, g / alpha, b / alpha, alpha]
            };
        }
        false
    });
    if invalid {
        return Err(Error::new(
            ErrorCode::InvalidImage,
            "non-finite color or invalid alpha in source",
        ));
    }
    if let Some(profile) = profile {
        transform_input(profile, grayscale, pixels)?;
    } else {
        pixels.par_iter_mut().for_each(|[r, g, b, a]| {
            let rgb = srgb_linear_to_rec2020([*r, *g, *b].map(srgb_to_linear));
            [*r, *g, *b] = rgb.map(|value| value * *a);
        });
    }
    if pixels
        .par_iter()
        .any(|p| p.iter().any(|channel| !channel.is_finite()))
    {
        return Err(Error::new(
            ErrorCode::InvalidImage,
            "color conversion produced a non-finite sample",
        ));
    }
    Ok(())
}

pub(crate) fn parse_icc(bytes: &[u8]) -> Result<Profile> {
    let profile = Profile::new_icc(bytes).map_err(cms_error)?;
    if let lcms2::Tag::VideoSignal(signal) = profile.read_tag(lcms2::TagSignature::CicpTag)
        && matches!(signal.TransferCharacteristics, 16 | 18)
    {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "HDR ICC profiles using PQ or HLG are unsupported",
        ));
    }
    Ok(profile)
}

pub(crate) fn profile_description(profile: &Profile) -> Option<String> {
    profile.info(InfoType::Description, Locale::none())
}

pub(crate) fn rgb_profile(
    white: (f64, f64),
    primaries: [(f64, f64); 3],
    curve: &ToneCurve,
) -> Result<Profile> {
    let point = |(x, y)| CIExyY { x, y, Y: 1.0 };
    Profile::new_rgb(
        &point(white),
        &CIExyYTRIPLE {
            Red: point(primaries[0]),
            Green: point(primaries[1]),
            Blue: point(primaries[2]),
        },
        &[curve, curve, curve],
    )
    .map_err(cms_error)
}

pub(crate) fn srgb_curve() -> Result<ToneCurve> {
    ToneCurve::new_parametric(4, &[2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045])
        .map_err(cms_error)
}

pub(crate) fn nclx_profile(primaries: i32, transfer: i32) -> Result<Option<Profile>> {
    if (primaries, transfer) == (2, 2) {
        return Ok(None);
    }
    let colors = match primaries {
        1 | 2 => [(0.64, 0.33), (0.30, 0.60), (0.15, 0.06)],
        9 => [(0.708, 0.292), (0.170, 0.797), (0.131, 0.046)],
        12 => [(0.680, 0.320), (0.265, 0.690), (0.150, 0.060)],
        _ => {
            return Err(Error::new(
                ErrorCode::Unsupported,
                format!("unsupported HEIC NCLX primaries {primaries}"),
            ));
        }
    };
    let curve = match transfer {
        2 | 13 => srgb_curve()?,
        8 => ToneCurve::new(1.0),
        1 | 6 | 14 | 15 => {
            let (alpha, beta) = if transfer == 15 {
                (1.0993, 0.0181)
            } else {
                (1.099, 0.018)
            };
            ToneCurve::new_parametric(
                4,
                &[
                    1.0 / 0.45,
                    1.0 / alpha,
                    (alpha - 1.0) / alpha,
                    1.0 / 4.5,
                    4.5 * beta,
                ],
            )
            .map_err(cms_error)?
        }
        _ => {
            return Err(Error::new(
                ErrorCode::Unsupported,
                format!("unsupported HEIC NCLX transfer {transfer}"),
            ));
        }
    };
    rgb_profile((0.3127, 0.3290), colors, &curve).map(Some)
}

fn transform_input(profile: &Profile, grayscale: bool, pixels: &mut [Pixel]) -> Result<()> {
    let output = linear_rec2020()?;
    match profile.color_space() {
        ColorSpaceSignature::RgbData => {
            let transform: CmsTransform<3> = Transform::new_flags_context(
                GlobalContext::new(),
                profile,
                PixelFormat::RGB_FLT,
                &output,
                PixelFormat::RGB_FLT,
                Intent::RelativeColorimetric,
                Flags::NO_CACHE,
            )
            .map_err(cms_error)?;
            convert(pixels, |p| [p[0], p[1], p[2]], &transform);
        }
        ColorSpaceSignature::GrayData if grayscale => {
            let transform: CmsTransform<1> = Transform::new_flags_context(
                GlobalContext::new(),
                profile,
                PixelFormat::GRAY_FLT,
                &output,
                PixelFormat::RGB_FLT,
                Intent::RelativeColorimetric,
                Flags::NO_CACHE,
            )
            .map_err(cms_error)?;
            convert(pixels, |p| [p[0]], &transform);
        }
        _ => {
            return Err(Error::new(
                ErrorCode::Unsupported,
                "embedded ICC profile does not describe compatible RGB or grayscale samples",
            ));
        }
    }
    Ok(())
}

fn convert<const N: usize>(
    pixels: &mut [Pixel],
    input: impl Fn(&Pixel) -> [f32; N] + Sync,
    transform: &CmsTransform<N>,
) where
    [f32; N]: bytemuck::Pod,
{
    const CHUNK: usize = 8192;
    pixels.par_chunks_mut(CHUNK).for_each_init(
        || (Vec::with_capacity(CHUNK), vec![[0.0; 3]; CHUNK]),
        |(src, dst), chunk| {
            src.clear();
            src.extend(chunk.iter().map(&input));
            transform.transform_pixels(src, &mut dst[..src.len()]);
            for (p, rgb) in chunk.iter_mut().zip(dst) {
                for channel in 0..3 {
                    p[channel] = rgb[channel] * p[3];
                }
            }
        },
    );
}

pub(crate) fn srgb_to_linear(value: f32) -> f32 {
    if value < 0.0 {
        return -srgb_to_linear(-value);
    }
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

pub(crate) fn srgb_linear_to_rec2020([r, g, b]: [f32; 3]) -> [f32; 3] {
    [
        0.6274039 * r + 0.329_283 * g + 0.0433131 * b,
        0.0690973 * r + 0.9195404 * g + 0.0113623 * b,
        0.0163914 * r + 0.0880133 * g + 0.8955953 * b,
    ]
}

pub(crate) fn rec2020_to_srgb_linear([r, g, b]: [f32; 3]) -> [f32; 3] {
    [
        1.660491 * r - 0.5876411 * g - 0.0728499 * b,
        -0.1245505 * r + 1.1328999 * g - 0.0083494 * b,
        -0.0181508 * r - 0.1005789 * g + 1.1187297 * b,
    ]
}

pub(crate) fn linear_to_srgb(value: f32) -> f32 {
    let value = value.clamp(0.0, 1.0);
    if value <= 0.0031308 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_round_trip_preserves_16_bit_steps() {
        for sample in 0..=65535 {
            let linear = srgb_to_linear(sample as f32 / 65535.0);
            assert_eq!((linear_to_srgb(linear) * 65535.0).round() as u32, sample);
        }
    }
    #[test]
    #[ignore = "integration: TIFF round trip"]
    fn tagged_float_tiff_keeps_linear_samples_above_one() {
        use image::{ExtendedColorType, ImageEncoder, codecs::tiff::TiffEncoder};
        let mut file = tempfile::tempfile().unwrap();
        let mut encoder = TiffEncoder::new(&mut file);
        encoder
            .set_icc_profile(linear_rec2020().unwrap().icc().unwrap())
            .unwrap();
        let samples = [0.25_f32, 0.4, 1.2, -0.08, 0.7, 0.9];
        encoder
            .write_image(
                bytemuck::cast_slice(&samples),
                2,
                1,
                ExtendedColorType::Rgb32F,
            )
            .unwrap();
        let (info, raster) = decode(&mut file).unwrap();
        assert_eq!(
            (info.bits_per_sample, info.sample_type.as_str()),
            (32, "float")
        );
        assert!(info.icc_blake3.is_some());
        for (actual, expected) in raster
            .pixels
            .iter()
            .flat_map(|pixel| &pixel[..3])
            .zip(samples)
        {
            assert!(
                (actual - expected).abs() < 0.001,
                "got {actual}, expected {expected}"
            );
        }
    }
}
