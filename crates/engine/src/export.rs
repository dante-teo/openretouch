use std::{
    borrow::Cow,
    fs::File,
    io::{self, BufRead, BufReader, BufWriter, Cursor, Read, Seek, SeekFrom, Write},
    path::Path,
};

use exif::{Context, Field, In, Tag, Value};
use image::{
    ExtendedColorType, ImageDecoder, ImageEncoder, ImageFormat, ImageReader,
    codecs::jpeg::JpegEncoder,
};
use lcms2::{
    ColorSpaceSignature, Flags, GlobalContext, Intent, Locale, MLU, PixelFormat, Profile,
    TagSignature, ToneCurve, Transform,
};
use rayon::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tiff::{
    decoder::{Decoder, IfdDecoder},
    encoder::{
        DirectoryEncoder, Rational, SRational, TiffEncoder, TiffKindStandard, TiffValue, colortype,
    },
    tags::{ByteOrder, Tag as TiffTag, Type, ValueBuffer},
};

use crate::{
    Error, ErrorCode, ExportResize, ExportUpscale, OutputFormat, ResizeMode, Result, Watermark,
    adjustment::{from_oklab, oklab},
    color::{self, CmsTransform, Pixel, Raster},
};

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExportProfile {
    #[default]
    Srgb,
    DisplayP3,
    AdobeRgb,
    ProPhotoRgb,
    Custom {
        icc: Vec<u8>,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MetadataField {
    Capture,
    Camera,
    Exposure,
    Copyright,
    Gps,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum MetadataPolicy {
    #[default]
    Strip,
    Copyright,
    Camera,
    Custom {
        #[serde(default)]
        fields: Vec<MetadataField>,
        #[serde(default)]
        tags: Vec<String>,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub enum JpegSubsampling {
    #[serde(rename = "4:4:4")]
    Full,
    #[serde(rename = "4:2:2")]
    Horizontal,
    #[serde(rename = "4:2:0")]
    Both,
}

impl JpegSubsampling {
    fn encoder(self) -> jpeg_encoder::SamplingFactor {
        match self {
            Self::Full => jpeg_encoder::SamplingFactor::F_1_1,
            Self::Horizontal => jpeg_encoder::SamplingFactor::F_2_1,
            Self::Both => jpeg_encoder::SamplingFactor::F_2_2,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PngCompression {
    Uncompressed,
    Fast,
    Default,
    Best,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TiffCompression {
    Uncompressed,
    Lzw,
    Deflate,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GamutMapping {
    #[default]
    Clip,
    Compress,
}

impl GamutMapping {
    fn is_clip(&self) -> bool {
        *self == Self::Clip
    }
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExportOptions {
    pub profile: ExportProfile,
    #[serde(skip_serializing_if = "GamutMapping::is_clip")]
    pub gamut_mapping: GamutMapping,
    #[schemars(description = "Defaults to 8 for JPEG and 16 for PNG and TIFF.")]
    pub bits: Option<u8>,
    pub metadata: MetadataPolicy,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resize: Option<ExportResize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upscale: Option<ExportUpscale>,
    #[schemars(description = "Kandinsky creativity (Quality only, default 4).")]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 8))]
    pub upscale_creativity: Option<u8>,
    #[schemars(
        description = "Quality only. 1 enhances at source resolution, 2 doubles, 4 quadruples (default)."
    )]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upscale_level: Option<u8>,
    #[schemars(
        description = "AI fraction, default 1. Zero uses ordinary resampling at the same dimensions."
    )]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub upscale_strength: Option<f32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = 64))]
    pub upscale_regions: Vec<crate::UpscaleRegion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jpeg_subsampling: Option<JpegSubsampling>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub png_compression: Option<PngCompression>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tiff_compression: Option<TiffCompression>,
    #[schemars(range(min = 0.0, max = 2.0))]
    #[serde(skip_serializing_if = "is_zero")]
    pub sharpening: f32,
    #[schemars(length(max = 16))]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub watermarks: Vec<Watermark>,
}

fn is_zero(value: &f32) -> bool {
    *value == 0.0
}

impl ExportOptions {
    pub(crate) fn needs_resize(&self) -> bool {
        self.resize.is_some() || self.upscale.is_some()
    }

    pub(crate) fn validate(&self, format: OutputFormat) -> Result<()> {
        self.bits(format)?;
        if (self.upscale_level.is_some() || self.upscale_creativity.is_some())
            && self.upscale != Some(ExportUpscale::Quality)
        {
            return Err(Error::argument(
                "upscale level and creativity require Quality mode",
            ));
        }
        if self.upscale_creativity.is_some_and(|v| v > 8) {
            return Err(Error::argument(
                "upscale creativity must be between 0 and 8",
            ));
        }
        if !matches!(self.upscale_level, None | Some(1 | 2 | 4)) {
            return Err(Error::argument("upscale level must be 1, 2 or 4"));
        }
        if self.upscale.is_none()
            && (self.upscale_strength.is_some() || !self.upscale_regions.is_empty())
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "upscale strength and regions require --upscale or an upscale setting",
            ));
        }
        if !(0.0..=1.0).contains(&self.upscale_strength.unwrap_or(1.)) {
            return Err(Error::argument("upscale strength must be between 0 and 1"));
        }
        if self.upscale_regions.len() > 64 || self.upscale_regions.iter().any(|r| !r.valid()) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "use up to 64 nonempty upscale regions inside 0..1 with strength 0..1 and feather 0..0.5",
            ));
        }
        if self.gamut_mapping == GamutMapping::Compress
            && matches!(self.profile, ExportProfile::Custom { .. })
        {
            return Err(Error::unsupported(
                "gamut compression requires a built-in output profile",
            ));
        }
        if self.png_compression.is_some() && format != OutputFormat::Png
            || self.tiff_compression.is_some() && format != OutputFormat::Tiff
            || self.jpeg_subsampling.is_some() && format != OutputFormat::Jpeg
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "compression and subsampling settings must match the output format",
            ));
        }
        if !(0.0..=2.0).contains(&self.sharpening) || self.watermarks.len() > 16 {
            return Err(Error::argument(
                "use sharpening from 0 to 2 and up to 16 watermarks",
            ));
        }
        if let Some(resize) = &self.resize {
            resize.validate()?;
            if self.upscale.is_some() && resize.mode != ResizeMode::Fit {
                return Err(Error::argument("AI upscaling requires fit resize mode"));
            }
        }
        self.watermarks.iter().try_for_each(Watermark::validate)
    }

    pub(crate) fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub(crate) fn bits(&self, format: OutputFormat) -> Result<u8> {
        match (format, self.bits) {
            (OutputFormat::Jpeg, None | Some(8)) => Ok(8),
            (OutputFormat::Png | OutputFormat::Tiff, None | Some(16)) => Ok(16),
            (OutputFormat::Png | OutputFormat::Tiff, Some(8)) => Ok(8),
            _ => Err(Error::new(
                ErrorCode::Unsupported,
                "JPEG supports 8-bit output; PNG and TIFF support 8- or 16-bit output",
            )),
        }
    }
}

fn named(profile: Profile, name: &str) -> Result<Vec<u8>> {
    let mut profile = profile;
    let mut description = MLU::new(1);
    if !description.set_text_ascii(name, Locale::new("en_US")) {
        return Err(Error::new(
            ErrorCode::Internal,
            "cannot encode output profile description",
        ));
    }
    if !profile.write_tag(
        TagSignature::ProfileDescriptionTag,
        lcms2::Tag::MLU(&description),
    ) {
        return Err(Error::new(
            ErrorCode::Internal,
            "cannot write output profile description",
        ));
    }
    let mut bytes = profile.icc().map_err(color::cms_error)?;
    color::fix_profile_date(&mut bytes);
    Ok(bytes)
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ProfileInfo {
    pub description: Option<String>,
    pub blake3: String,
    pub byte_length: usize,
    pub rendering_intent: String,
    pub gamut_mapping: String,
}

impl ExportProfile {
    pub fn info(&self) -> Result<ProfileInfo> {
        let bytes = self.icc()?;
        let profile = color::parse_icc(&bytes)?;
        Ok(ProfileInfo {
            description: color::profile_description(&profile),
            blake3: blake3::hash(&bytes).to_hex().to_string(),
            byte_length: bytes.len(),
            rendering_intent: "relative_colorimetric".into(),
            gamut_mapping: "output_channel_clip".into(),
        })
    }

    pub fn icc(&self) -> Result<Vec<u8>> {
        if *self == Self::Srgb {
            return color::srgb_profile();
        }
        if let Self::Custom { icc } = self {
            if !(128..=1024 * 1024).contains(&icc.len()) {
                return Err(Error::argument(
                    "custom ICC size must be 128 bytes to 1 MiB",
                ));
            }
            let profile = color::parse_icc(icc)?;
            if profile.color_space() != ColorSpaceSignature::RgbData {
                return Err(Error::unsupported("custom output ICC must describe RGB"));
            }
            output_transform(&profile)?;
            return Ok(icc.clone());
        }
        let (name, profile) = self.builtin_profile(false)?;
        named(profile, name)
    }

    fn builtin_profile(&self, linear: bool) -> Result<(&'static str, Profile)> {
        let identity = || ToneCurve::new(1.0);
        let (name, primaries, white, curve) = match self {
            Self::Srgb => (
                "sRGB",
                [(0.640, 0.330), (0.300, 0.600), (0.150, 0.060)],
                (0.3127, 0.3290),
                identity(),
            ),
            Self::DisplayP3 => (
                "Display P3",
                [(0.680, 0.320), (0.265, 0.690), (0.150, 0.060)],
                (0.3127, 0.3290),
                color::srgb_curve()?,
            ),
            Self::AdobeRgb => (
                "Adobe RGB (1998) primaries",
                [(0.640, 0.330), (0.210, 0.710), (0.150, 0.060)],
                (0.3127, 0.3290),
                ToneCurve::new(563.0 / 256.0),
            ),
            Self::ProPhotoRgb => (
                "ProPhoto RGB",
                [(0.7347, 0.2653), (0.1596, 0.8404), (0.0366, 0.0001)],
                (0.3457, 0.3585),
                ToneCurve::new_parametric(4, &[1.8, 1.0, 0.0, 1.0 / 16.0, 0.03125])
                    .map_err(color::cms_error)?,
            ),
            Self::Custom { .. } => {
                return Err(Error::unsupported(
                    "custom ICC has no built-in linear equivalent",
                ));
            }
        };
        let curve = if linear { identity() } else { curve };
        Ok((name, color::rgb_profile(white, primaries, &curve)?))
    }
}

fn output_transform(profile: &Profile) -> Result<CmsTransform<3>> {
    Transform::new_flags_context(
        GlobalContext::new(),
        &color::linear_rec2020()?,
        PixelFormat::RGB_FLT,
        profile,
        PixelFormat::RGB_FLT,
        Intent::RelativeColorimetric,
        Flags::NO_CACHE,
    )
    .map_err(color::cms_error)
}

pub(crate) struct Gamut {
    columns: [[f32; 3]; 3],
}

impl Gamut {
    pub(crate) fn new(profile: &ExportProfile) -> Result<Self> {
        let (_, linear) = profile.builtin_profile(true)?;
        let identity = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let mut columns = [[0.0; 3]; 3];
        output_transform(&linear)?.transform_pixels(&identity, &mut columns);
        Ok(Self { columns })
    }

    pub(crate) fn linear_rgb(&self, [r, g, b]: [f32; 3]) -> [f32; 3] {
        std::array::from_fn(|i| {
            r * self.columns[0][i] + g * self.columns[1][i] + b * self.columns[2][i]
        })
    }

    fn fits(&self, rgb: [f32; 3]) -> bool {
        self.linear_rgb(rgb)
            .iter()
            .all(|v| (-0.00002..=1.00002).contains(v))
    }

    fn compress(&self, rgb: [f32; 3]) -> [f32; 3] {
        let [l, a, b] = oklab(rgb);
        if !(0.0..1.0).contains(&l) {
            return [f32::from(l >= 1.0); 3];
        }
        if a.abs().max(b.abs()) < 0.00001 {
            return rgb;
        }
        let candidate = |scale| from_oklab([l, a * scale, b * scale]);
        const KNEE: f32 = 0.88;
        let mut upper = KNEE.recip();
        if self.fits(candidate(upper)) {
            return rgb;
        }
        let mut lower = 0.0;
        for _ in 0..15 {
            let middle = 0.5 * (lower + upper);
            if self.fits(candidate(middle)) {
                lower = middle;
            } else {
                upper = middle;
            }
        }
        let start = lower * KNEE;
        let headroom = lower - start;
        let excess = 1.0 - start;
        let scale = start + excess * headroom / (headroom + excess);
        candidate(scale)
    }
}

struct ColorSamples {
    gamut: Option<Gamut>,
    transform: Option<CmsTransform<3>>,
    composite: bool,
}

pub(crate) fn clipping_samples(
    pixels: &[Pixel],
    profile: &ExportProfile,
    gamut_mapping: GamutMapping,
) -> Result<Vec<(bool, bool)>> {
    let options = ExportOptions {
        profile: profile.clone(),
        gamut_mapping,
        ..Default::default()
    };
    ColorSamples::new(&options, &profile.icc()?, false)?.convert(pixels, |rgb, _| {
        (
            rgb.iter().all(|&v| v <= 0.0),
            rgb.iter().any(|&v| v >= 1.0 - f32::EPSILON),
        )
    })
}

impl ColorSamples {
    fn new(options: &ExportOptions, icc: &[u8], composite: bool) -> Result<Self> {
        Ok(Self {
            gamut: (options.gamut_mapping == GamutMapping::Compress)
                .then(|| Gamut::new(&options.profile))
                .transpose()?,
            transform: (options.profile != ExportProfile::Srgb)
                .then(|| output_transform(&color::parse_icc(icc)?))
                .transpose()?,
            composite,
        })
    }

    fn straight_rgb(&self, [r, g, b, a]: Pixel) -> [f32; 3] {
        let rgb = if self.composite {
            [r, g, b]
        } else if a > 0.0 {
            [r / a, g / a, b / a]
        } else {
            [0.0; 3]
        };
        self.gamut.as_ref().map_or(rgb, |gamut| gamut.compress(rgb))
    }

    fn convert<T: Send + Copy + Default>(
        &self,
        pixels: &[Pixel],
        quantize: impl Fn([f32; 3], f32) -> T + Sync,
    ) -> Result<Vec<T>> {
        let checked = |rgb: [f32; 3], alpha| {
            if rgb.iter().all(|value| value.is_finite()) {
                Ok(quantize(rgb.map(|v| v.clamp(0.0, 1.0)), alpha))
            } else {
                Err(Error::invalid_image(
                    "ICC conversion produced a non-finite sample",
                ))
            }
        };
        let Some(transform) = &self.transform else {
            return pixels
                .par_iter()
                .map(|&pixel| {
                    checked(
                        color::rec2020_to_srgb_linear(self.straight_rgb(pixel))
                            .map(color::linear_to_srgb),
                        pixel[3],
                    )
                })
                .collect();
        };
        const CHUNK: usize = 8192;
        let mut result = vec![T::default(); pixels.len()];
        pixels
            .par_chunks(CHUNK)
            .zip(result.par_chunks_mut(CHUNK))
            .try_for_each_init(
                || (Vec::with_capacity(CHUNK), vec![[0.0; 3]; CHUNK]),
                |(input, output), (chunk, target)| {
                    input.clear();
                    input.extend(chunk.iter().map(|&pixel| self.straight_rgb(pixel)));
                    transform.transform_pixels(input, &mut output[..chunk.len()]);
                    for ((dest, rgb), pixel) in target.iter_mut().zip(output).zip(chunk) {
                        *dest = checked(*rgb, pixel[3])?;
                    }
                    Ok::<(), Error>(())
                },
            )?;
        Ok(result)
    }
}

#[derive(Default)]
pub(crate) struct Metadata(Vec<Field>);

const METADATA_FIELDS: &[(MetadataField, &[Tag])] = &[
    (
        MetadataField::Capture,
        &[
            Tag::DateTimeOriginal,
            Tag::DateTimeDigitized,
            Tag::OffsetTimeOriginal,
            Tag::OffsetTimeDigitized,
            Tag::SubSecTimeOriginal,
            Tag::SubSecTimeDigitized,
        ],
    ),
    (
        MetadataField::Camera,
        &[
            Tag::Make,
            Tag::Model,
            Tag::LensMake,
            Tag::LensModel,
            Tag::LensSpecification,
        ],
    ),
    (
        MetadataField::Exposure,
        &[
            Tag::ExposureTime,
            Tag::FNumber,
            Tag::PhotographicSensitivity,
            Tag::ExposureBiasValue,
            Tag::FocalLength,
            Tag::FocalLengthIn35mmFilm,
            Tag::ExposureProgram,
            Tag::MeteringMode,
            Tag::Flash,
            Tag::ExposureMode,
            Tag::WhiteBalance,
        ],
    ),
    (MetadataField::Copyright, &[Tag::Artist, Tag::Copyright]),
    (
        MetadataField::Gps,
        &[
            Tag::GPSVersionID,
            Tag::GPSLatitudeRef,
            Tag::GPSLatitude,
            Tag::GPSLongitudeRef,
            Tag::GPSLongitude,
            Tag::GPSAltitudeRef,
            Tag::GPSAltitude,
            Tag::GPSTimeStamp,
            Tag::GPSDateStamp,
            Tag::GPSMapDatum,
        ],
    ),
];

fn category(tag: Tag) -> Option<MetadataField> {
    METADATA_FIELDS
        .iter()
        .find_map(|(field, tags)| tags.contains(&tag).then_some(*field))
}

fn standardize_field(mut field: Field) -> Result<Field> {
    if field.tag != Tag::PhotographicSensitivity || matches!(field.value, Value::Short(_)) {
        return Ok(field);
    }
    let converted: Option<Vec<u16>> = match &field.value {
        Value::Byte(values) => Some(values.iter().copied().map(u16::from).collect()),
        Value::Long(values) => values.iter().map(|v| u16::try_from(*v).ok()).collect(),
        Value::SByte(values) => values.iter().map(|v| u16::try_from(*v).ok()).collect(),
        Value::SShort(values) => values.iter().map(|v| u16::try_from(*v).ok()).collect(),
        Value::SLong(values) => values.iter().map(|v| u16::try_from(*v).ok()).collect(),
        _ => None,
    };
    field.value = Value::Short(converted.filter(|values| !values.is_empty()).ok_or_else(||
        Error::new(ErrorCode::Unsupported,"legacy ISO value cannot be represented in the EXIF PhotographicSensitivity field"))?);
    Ok(field)
}

fn read_metadata(
    reader: &mut (impl BufRead + Seek),
    primary_only: bool,
    select: impl Fn(Tag) -> bool,
) -> Result<Vec<Field>> {
    let tiff = matches!(
        reader.fill_buf()?.get(..4),
        Some(b"II\x2a\x00" | b"MM\x00\x2a" | b"II\x2b\x00" | b"MM\x00\x2b")
    );
    if !tiff {
        return match exif::Reader::new().read_from_container(reader) {
            Ok(exif) => Ok(exif
                .fields()
                .filter(|field| {
                    (!primary_only || field.ifd_num == In::PRIMARY) && select(field.tag)
                })
                .cloned()
                .collect()),
            Err(exif::Error::NotFound(_)) => Ok(Vec::new()),
            Err(error) => Err(Error::new(ErrorCode::InvalidImage, error.to_string())),
        };
    }

    let mut decoder = Decoder::new(reader).map_err(tiff_error)?;
    let mut result = Vec::new();
    let mut index = In::PRIMARY;
    loop {
        read_tiff_directory(
            decoder.image_ifd(),
            Context::Tiff,
            index,
            &select,
            &mut result,
        )?;
        for (context, pointer) in [
            (Context::Exif, TiffTag::ExifDirectory),
            (Context::Gps, TiffTag::GpsDirectory),
        ] {
            if let Some(offset) = decoder
                .find_tag_unsigned::<u64>(pointer)
                .map_err(tiff_error)?
            {
                let directory = decoder
                    .read_directory(tiff::tags::IfdPointer(offset))
                    .map_err(tiff_error)?;
                read_tiff_directory(
                    decoder.read_directory_tags(&directory),
                    context,
                    index,
                    &select,
                    &mut result,
                )?;
            }
        }
        if primary_only || !decoder.more_images() {
            break;
        }
        index = In(index
            .0
            .checked_add(1)
            .ok_or_else(|| Error::new(ErrorCode::InvalidImage, "too many TIFF directories"))?);
        decoder.next_image().map_err(tiff_error)?;
    }
    Ok(result)
}

fn read_tiff_directory(
    mut directory: IfdDecoder<'_>,
    context: Context,
    ifd_num: In,
    select: &impl Fn(Tag) -> bool,
    result: &mut Vec<Field>,
) -> Result<()> {
    let tags: Vec<_> = directory
        .directory()
        .iter()
        .filter_map(|(tag, _)| {
            let exif_tag = Tag(context, tag.to_u16());
            select(exif_tag).then_some((tag, exif_tag))
        })
        .collect();
    let mut value = ValueBuffer::empty(Type::BYTE);
    for (tiff_tag, tag) in tags {
        if directory
            .find_tag_buf(tiff_tag, &mut value)
            .map_err(tiff_error)?
            .is_some()
        {
            let value = exif_value(&mut value)?;
            result.push(Field {
                tag,
                ifd_num,
                value,
            });
        }
    }
    Ok(())
}

fn native_values<T: bytemuck::Pod>(bytes: &[u8]) -> impl Iterator<Item = T> {
    bytes
        .chunks_exact(std::mem::size_of::<T>())
        .map(bytemuck::pod_read_unaligned)
}

fn exif_value(buffer: &mut ValueBuffer) -> Result<Value> {
    buffer.set_byte_order(ByteOrder::native());
    let bytes = buffer.as_bytes();
    Ok(match buffer.data_type() {
        Type::BYTE => Value::Byte(bytes.to_vec()),
        Type::ASCII => {
            let mut strings: Vec<_> = bytes.split(|&byte| byte == 0).map(<[u8]>::to_vec).collect();
            if strings.last().is_some_and(Vec::is_empty) {
                strings.pop();
            }
            Value::Ascii(strings)
        }
        Type::SHORT => Value::Short(native_values(bytes).collect()),
        Type::LONG => Value::Long(native_values(bytes).collect()),
        Type::RATIONAL => Value::Rational(
            native_values::<[u32; 2]>(bytes)
                .map(|[num, denom]| exif::Rational { num, denom })
                .collect(),
        ),
        Type::SBYTE => Value::SByte(native_values(bytes).collect()),
        Type::UNDEFINED => Value::Undefined(bytes.to_vec(), 0),
        Type::SSHORT => Value::SShort(native_values(bytes).collect()),
        Type::SLONG => Value::SLong(native_values(bytes).collect()),
        Type::SRATIONAL => Value::SRational(
            native_values::<[i32; 2]>(bytes)
                .map(|[num, denom]| exif::SRational { num, denom })
                .collect(),
        ),
        Type::FLOAT => Value::Float(native_values(bytes).collect()),
        Type::DOUBLE => Value::Double(native_values(bytes).collect()),
        _ => {
            return Err(Error::unsupported(
                "TIFF metadata field has an unsupported value type",
            ));
        }
    })
}

struct TiffAscii<'a>(&'a [u8]);

impl TiffValue for TiffAscii<'_> {
    const BYTE_LEN: u8 = 1;
    const FIELD_TYPE: Type = Type::ASCII;

    fn count(&self) -> usize {
        self.0.len()
    }

    fn data(&self) -> Cow<'_, [u8]> {
        Cow::Borrowed(self.0)
    }
}

impl Metadata {
    pub(crate) fn from_file(file: &mut File, policy: &MetadataPolicy) -> Result<Self> {
        Self::from_reader(&mut BufReader::new(file), policy)
    }

    fn from_reader(reader: &mut (impl BufRead + Seek), policy: &MetadataPolicy) -> Result<Self> {
        let (categories, tags): (&[MetadataField], &[String]) = match policy {
            MetadataPolicy::Strip => return Ok(Self::default()),
            MetadataPolicy::Copyright => (&[MetadataField::Copyright], &[]),
            MetadataPolicy::Camera => (
                &[
                    MetadataField::Copyright,
                    MetadataField::Capture,
                    MetadataField::Camera,
                    MetadataField::Exposure,
                ],
                &[],
            ),
            MetadataPolicy::Custom { fields, tags } => (fields, tags),
        };
        for tag in tags {
            if !METADATA_FIELDS
                .iter()
                .flat_map(|(_, tags)| tags.iter())
                .any(|allowed| allowed.to_string() == *tag)
            {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    format!("unsupported metadata tag {tag}"),
                ));
            }
        }
        let fields = read_metadata(reader, true, |tag| {
            category(tag).is_some_and(|field| categories.contains(&field))
                || tags.contains(&tag.to_string())
        })
        .map_err(|error| Error::new(error.code, format!("cannot read source metadata: {error}")))?;
        let fields = fields
            .into_iter()
            .map(standardize_field)
            .collect::<Result<_>>()?;
        Ok(Self(fields))
    }

    fn exif(&self) -> Result<Option<Vec<u8>>> {
        if self.0.is_empty() {
            return Ok(None);
        }
        let mut writer = exif::experimental::Writer::new();
        for field in &self.0 {
            writer.push_field(field);
        }
        let mut dst = Cursor::new(Vec::new());
        writer.write(&mut dst, false).map_err(|error| {
            Error::new(
                ErrorCode::InvalidImage,
                format!("cannot encode selected Exif fields: {error}"),
            )
        })?;
        Ok(Some(dst.into_inner()))
    }

    fn tiff_fields<W: Write + std::io::Seek>(
        &self,
        directory: &mut DirectoryEncoder<'_, W, TiffKindStandard>,
        context: Context,
    ) -> Result<()> {
        for field in self.0.iter().filter(|field| field.tag.context() == context) {
            let tag = TiffTag::from_u16_exhaustive(field.tag.number());
            match &field.value {
                Value::Ascii(values) => {
                    let mut bytes = Vec::new();
                    for text in values {
                        if !text.is_ascii() || text.contains(&0) {
                            return Err(Error::unsupported("invalid TIFF metadata ASCII text"));
                        }
                        bytes.extend_from_slice(text);
                        bytes.push(0);
                    }
                    directory.write_tag(tag, TiffAscii(&bytes))
                }
                Value::Byte(values) => directory.write_tag(tag, values.as_slice()),
                Value::Short(values) => directory.write_tag(tag, values.as_slice()),
                Value::Long(values) => directory.write_tag(tag, values.as_slice()),
                Value::SByte(values) => directory.write_tag(tag, values.as_slice()),
                Value::SShort(values) => directory.write_tag(tag, values.as_slice()),
                Value::SLong(values) => directory.write_tag(tag, values.as_slice()),
                Value::Rational(values) => {
                    let values: Vec<_> = values
                        .iter()
                        .map(|v| Rational {
                            n: v.num,
                            d: v.denom,
                        })
                        .collect();
                    directory.write_tag(tag, values.as_slice())
                }
                Value::SRational(values) => {
                    let values: Vec<_> = values
                        .iter()
                        .map(|v| SRational {
                            n: v.num,
                            d: v.denom,
                        })
                        .collect();
                    directory.write_tag(tag, values.as_slice())
                }
                _ => {
                    return Err(Error::new(
                        ErrorCode::Unsupported,
                        format!(
                            "TIFF cannot preserve metadata tag {} with this value type",
                            field.tag
                        ),
                    ));
                }
            }
            .map_err(tiff_error)?;
        }
        Ok(())
    }

    pub(crate) fn verify(&self, path: &Path) -> Result<Vec<String>> {
        self.verify_reader(&mut BufReader::new(File::open(path)?))
    }

    fn verify_reader(&self, reader: &mut (impl BufRead + Seek)) -> Result<Vec<String>> {
        let data = read_metadata(reader, false, |tag| {
            tag == Tag::Orientation || category(tag).is_some() || tag.context() == Context::Gps
        })
        .map_err(|error| {
            Error::new(
                ErrorCode::InvalidImage,
                format!("cannot verify exported metadata: {error}"),
            )
        })?;
        let primary = |tag| {
            data.iter()
                .find(|field| field.tag == tag && field.ifd_num == In::PRIMARY)
        };
        if primary(Tag::Orientation).is_some_and(|field| field.value.get_uint(0) != Some(1)) {
            return Err(Error::invalid_image(
                "export has stale orientation metadata",
            ));
        }
        for field in data.iter().filter(|field| field.tag != Tag::Orientation) {
            if !self.0.iter().any(|expected| expected.tag == field.tag) {
                return Err(Error::invalid_image("export contains unrequested metadata"));
            }
        }
        let mut tags = Vec::with_capacity(self.0.len());
        for expected in &self.0 {
            let actual = primary(expected.tag);
            if !actual.is_some_and(|field| {
                format!("{:?}", field.value) == format!("{:?}", expected.value)
            }) {
                return Err(Error::new(
                    ErrorCode::InvalidImage,
                    format!("export metadata tag {} failed verification", expected.tag),
                ));
            }
            tags.push(expected.tag.to_string());
        }
        tags.sort();
        Ok(tags)
    }
}

fn tiff_error(err: tiff::TiffError) -> Error {
    Error::new(ErrorCode::InvalidImage, format!("TIFF: {err}"))
}

struct StagedOutput<'a, W> {
    file: &'a mut W,
    position: u64,
    limit: u64,
}

impl<W: Write> Write for StagedOutput<'_, W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.position.saturating_add(data.len() as u64) > self.limit {
            return Err(io::Error::other(format!(
                "staged output exceeds the configured budget of {} bytes",
                self.limit,
            )));
        }
        let size = self.file.write(data)?;
        self.position += size as u64;
        Ok(size)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl<W: Seek> Seek for StagedOutput<'_, W> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.position = self.file.seek(position)?;
        Ok(self.position)
    }
}

fn tiff<C: colortype::ColorType>(
    destination: &mut (impl Write + Seek),
    raster: &Raster,
    metadata: &Metadata,
    icc: &[u8],
    samples: impl Fn(&[Pixel]) -> Result<Vec<[C::Inner; 4]>>,
    compression: Option<TiffCompression>,
) -> Result<()>
where
    [C::Inner]: tiff::encoder::TiffValue,
{
    use tiff::encoder::{Compression, DeflateLevel};
    let compression = match compression.unwrap_or(TiffCompression::Uncompressed) {
        TiffCompression::Uncompressed => Compression::Uncompressed,
        TiffCompression::Lzw => Compression::Lzw,
        TiffCompression::Deflate => Compression::Deflate(DeflateLevel::Balanced),
    };
    let mut writer = TiffEncoder::new(destination)
        .map_err(tiff_error)?
        .with_compression(compression);
    let mut pointers = Vec::new();
    for (context, tag) in [
        (Context::Exif, TiffTag::ExifDirectory),
        (Context::Gps, TiffTag::GpsDirectory),
    ] {
        if metadata
            .0
            .iter()
            .any(|field| field.tag.context() == context)
        {
            let mut directory = writer.extra_directory().map_err(tiff_error)?;
            metadata.tiff_fields(&mut directory, context)?;
            pointers.push((
                tag,
                directory.finish_with_offsets().map_err(tiff_error)?.offset,
            ));
        }
    }
    let mut image = writer
        .new_image::<C>(raster.width, raster.height)
        .map_err(tiff_error)?;
    let directory = image.encoder();
    directory
        .write_tag(TiffTag::IccProfile, icc)
        .map_err(tiff_error)?;
    directory
        .write_tag(TiffTag::ExtraSamples, 2_u16)
        .map_err(tiff_error)?;
    for (tag, offset) in pointers {
        directory.write_tag(tag, offset).map_err(tiff_error)?;
    }
    metadata.tiff_fields(directory, Context::Tiff)?;
    if compression == Compression::Uncompressed {
        let mut rest = raster.pixels.as_slice();
        while image.next_strip_sample_count() != 0 {
            let pixels = image.next_strip_sample_count() as usize / 4;
            let (strip, tail) = rest.split_at(pixels);
            image
                .write_strip(samples(strip)?.as_flattened())
                .map_err(tiff_error)?;
            rest = tail;
        }
        image.finish().map_err(tiff_error)
    } else {
        image
            .write_data(samples(&raster.pixels)?.as_flattened())
            .map_err(tiff_error)
    }
}

const PNG_BLOCK_PIXELS: usize = 128 * 1024;

fn encode_png(
    writer: &mut impl Write,
    raster: &Raster,
    options: &ExportOptions,
    metadata: &Metadata,
    encoding: &Encoding,
    color: &ColorSamples,
) -> Result<()> {
    let icc = encoding.icc.as_slice();
    let bits = encoding.bits();
    let mut info = png::Info::with_size(raster.width, raster.height);
    info.color_type = if encoding.opaque_png() {
        png::ColorType::Rgb
    } else {
        png::ColorType::Rgba
    };
    info.bit_depth = if bits == 8 {
        png::BitDepth::Eight
    } else {
        png::BitDepth::Sixteen
    };
    info.icc_profile = (!icc.is_empty()).then_some(Cow::Borrowed(icc));
    info.exif_metadata = metadata.exif()?.map(Cow::Owned);
    let png_error = |err: png::EncodingError| Error::from(io::Error::from(err));
    let mut encoder = png::Encoder::with_info(writer, info).map_err(png_error)?;
    encoder.set_compression(
        match options.png_compression.unwrap_or(PngCompression::Fast) {
            PngCompression::Uncompressed => png::Compression::NoCompression,
            PngCompression::Fast => png::Compression::Fast,
            PngCompression::Default => png::Compression::Balanced,
            PngCompression::Best => png::Compression::High,
        },
    );
    encoder.set_filter(png::Filter::Adaptive);
    let mut png = encoder.write_header().map_err(png_error)?;
    let mut stream = png.stream_writer_with_size(128 * 1024).map_err(png_error)?;
    for pixels in raster.pixels.chunks(PNG_BLOCK_PIXELS) {
        if encoding.opaque_png() {
            let samples = color.convert(pixels, |rgb, _| rgb.map(sample8))?;
            stream.write_all(samples.as_flattened())?;
        } else if bits == 8 {
            let samples = color.convert(pixels, |[r, g, b], a| [r, g, b, a].map(sample8))?;
            stream.write_all(samples.as_flattened())?;
        } else {
            let samples = color.convert(pixels, |[r, g, b], a| {
                [r, g, b, a].map(|value| sample16(value).to_be())
            })?;
            stream.write_all(bytemuck::cast_slice(&samples))?;
        }
    }
    stream.finish().map_err(png_error)?;
    png.finish().map_err(png_error)
}

fn sample8(v: f32) -> u8 {
    (v * 255.0).round() as u8
}

fn sample16(v: f32) -> u16 {
    (v * 65535.0).round() as u16
}

pub(crate) fn workspace_bytes(
    raster: &Raster,
    format: OutputFormat,
    options: &ExportOptions,
) -> u64 {
    let streaming = format == OutputFormat::Png
        || format == OutputFormat::Tiff
            && options
                .tiff_compression
                .unwrap_or(TiffCompression::Uncompressed)
                == TiffCompression::Uncompressed;
    let pixels = raster.pixels.len() as u64;
    if streaming {
        pixels * 16 + pixels.min(PNG_BLOCK_PIXELS as u64) * 32
    } else {
        pixels * 32
    }
}

pub(crate) struct Encoding {
    format: OutputFormat,
    samples: image::ColorType,
    pub icc: Vec<u8>,
}

impl Encoding {
    pub fn new(format: OutputFormat, options: &ExportOptions) -> Result<Self> {
        let samples = match (format, options.bits(format)?) {
            (OutputFormat::Jpeg, _) => image::ColorType::Rgb8,
            (_, 8) => image::ColorType::Rgba8,
            _ => image::ColorType::Rgba16,
        };
        Ok(Self {
            format,
            samples,
            icc: options.profile.icc()?,
        })
    }

    pub fn portrait(icc: Vec<u8>) -> Self {
        Self {
            format: OutputFormat::Png,
            samples: image::ColorType::Rgb8,
            icc,
        }
    }

    pub fn bits(&self) -> u8 {
        if self.samples == image::ColorType::Rgba16 {
            16
        } else {
            8
        }
    }

    fn opaque_png(&self) -> bool {
        self.format == OutputFormat::Png && self.samples == image::ColorType::Rgb8
    }

    pub fn interpretation(&self, profile: &ExportProfile) -> Result<String> {
        if self.opaque_png() {
            return Ok(if self.icc.is_empty() {
                "untagged sRGB portrait"
            } else {
                "original sRGB ICC portrait"
            }
            .into());
        }
        let name = if *profile == ExportProfile::Srgb {
            "sRGB".into()
        } else {
            color::profile_description(&color::parse_icc(&self.icc)?)
                .unwrap_or_else(|| "RGB".into())
        };
        let alpha = if self.format == OutputFormat::Jpeg {
            "composited over black"
        } else {
            "straight alpha"
        };
        Ok(format!("embedded {name} ICC; {alpha}"))
    }
}

pub(crate) fn encode(
    raster: &Raster,
    encoding: &Encoding,
    quality: u8,
    options: &ExportOptions,
    metadata: &Metadata,
    file: &mut (impl Write + Seek),
) -> Result<()> {
    let format = encoding.format;
    let bits = encoding.bits();
    let icc = encoding.icc.as_slice();
    let opaque = encoding.opaque_png();
    crate::resource::check_bytes(workspace_bytes(raster, format, options))?;
    if raster
        .pixels
        .par_iter()
        .any(|p| (opaque && p[3] != 1.) || p.iter().any(|value| !value.is_finite()))
    {
        return Err(Error::invalid_image(if opaque {
            "Expected opaque finite portrait pixels"
        } else {
            "render contains a non-finite sample"
        }));
    }
    let position = file.stream_position()?;
    let mut writer = BufWriter::new(StagedOutput {
        file,
        position,
        limit: crate::resource::stage_limit()?.unwrap_or(u64::MAX),
    });
    let size = (raster.width, raster.height);
    let color = ColorSamples::new(options, icc, format == OutputFormat::Jpeg)?;
    if format == OutputFormat::Jpeg {
        let samples = color.convert(&raster.pixels, |rgb, _| rgb.map(sample8))?;
        if let Some(sampling) = options.jpeg_subsampling {
            let jpeg_error = |message: jpeg_encoder::EncodingError| {
                if let jpeg_encoder::EncodingError::IoError(err) = message {
                    err.into()
                } else {
                    Error::new(ErrorCode::InvalidImage, format!("JPEG: {message}"))
                }
            };
            let mut encoder = jpeg_encoder::Encoder::new(&mut writer, quality);
            encoder.set_sampling_factor(sampling.encoder());
            encoder.add_icc_profile(icc).map_err(jpeg_error)?;
            if let Some(exif) = metadata.exif()? {
                encoder.add_exif_metadata(&exif).map_err(jpeg_error)?;
            }
            encoder
                .encode(
                    bytemuck::cast_slice(&samples),
                    size.0 as u16,
                    size.1 as u16,
                    jpeg_encoder::ColorType::Rgb,
                )
                .map_err(jpeg_error)?;
        } else {
            let mut encoder = JpegEncoder::new_with_quality(&mut writer, quality);
            set_metadata(&mut encoder, metadata, icc)?;
            encoder.write_image(
                bytemuck::cast_slice(&samples),
                size.0,
                size.1,
                ExtendedColorType::Rgb8,
            )?;
        }
    } else if format == OutputFormat::Png {
        encode_png(&mut writer, raster, options, metadata, encoding, &color)?;
    } else if bits == 8 {
        tiff::<colortype::RGBA8>(
            &mut writer,
            raster,
            metadata,
            icc,
            |pixels| color.convert(pixels, |[r, g, b], a| [r, g, b, a].map(sample8)),
            options.tiff_compression,
        )?;
    } else {
        tiff::<colortype::RGBA16>(
            &mut writer,
            raster,
            metadata,
            icc,
            |pixels| color.convert(pixels, |[r, g, b], a| [r, g, b, a].map(sample16)),
            options.tiff_compression,
        )?;
    }
    writer.flush()?;
    Ok(())
}

fn set_metadata(encoder: &mut impl ImageEncoder, metadata: &Metadata, icc: &[u8]) -> Result<()> {
    encoder
        .set_icc_profile(icc.to_vec())
        .map_err(image::ImageError::Unsupported)?;
    if let Some(exif) = metadata.exif()? {
        encoder
            .set_exif_metadata(exif)
            .map_err(image::ImageError::Unsupported)?;
    }
    Ok(())
}

pub(crate) fn verify_subsampling(path: &Path, sampling: JpegSubsampling) -> Result<()> {
    let error = || Error::invalid_image("encoded JPEG chroma sampling does not match the request");
    let mut reader = BufReader::new(File::open(path)?);
    let mut marker = [0u8; 2];
    reader.read_exact(&mut marker)?;
    if marker != [0xff, 0xd8] {
        return Err(error());
    }
    loop {
        reader.read_exact(&mut marker)?;
        if marker[0] != 0xff || matches!(marker[1], 0xda | 0xd9) {
            return Err(error());
        }
        let mut length = [0u8; 2];
        reader.read_exact(&mut length)?;
        let payload = u16::from_be_bytes(length)
            .checked_sub(2)
            .ok_or_else(error)?;
        if marker[1] == 0xc0 {
            let mut frame = [0u8; 15];
            if payload != frame.len() as u16 {
                return Err(error());
            }
            reader.read_exact(&mut frame)?;
            if frame[5] != 3
                || [frame[7], frame[10], frame[13]] != [sampling.encoder() as u8, 0x11, 0x11]
            {
                return Err(error());
            }
            return Ok(());
        }
        reader.seek_relative(i64::from(payload))?;
    }
}

pub(crate) fn verify(path: &Path, encoding: &Encoding, dimensions: (u32, u32)) -> Result<()> {
    let format = encoding.format;
    let icc = encoding.icc.as_slice();
    let reader = ImageReader::new(BufReader::new(File::open(path)?)).with_guessed_format()?;
    let expected_format = match format {
        OutputFormat::Jpeg => ImageFormat::Jpeg,
        OutputFormat::Png => ImageFormat::Png,
        OutputFormat::Tiff => ImageFormat::Tiff,
    };
    let actual_format = reader.format();
    let mut decoder = reader.into_decoder()?;
    let actual_icc = if format == OutputFormat::Tiff {
        let mut tiff =
            tiff::decoder::Decoder::new(BufReader::new(File::open(path)?)).map_err(tiff_error)?;
        tiff.find_tag(TiffTag::IccProfile)
            .map_err(tiff_error)?
            .map(|value| value.into_u8_vec().map_err(tiff_error))
            .transpose()?
    } else {
        decoder.icc_profile()?
    };
    if actual_format != Some(expected_format)
        || decoder.dimensions() != dimensions
        || decoder.color_type() != encoding.samples
        || actual_icc.as_deref() != (!icc.is_empty()).then_some(icc)
    {
        return Err(Error::new(
            ErrorCode::InvalidImage,
            "encoded output failed format, dimensions, sample depth or ICC validation",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kandinsky_controls_require_quality_and_calibrated_values() {
        let mut options = ExportOptions {
            upscale: Some(ExportUpscale::Quality),
            upscale_level: Some(1),
            upscale_creativity: Some(8),
            ..Default::default()
        };
        options.validate(OutputFormat::Png).unwrap();
        options.upscale_level = Some(3);
        assert!(options.validate(OutputFormat::Png).is_err());
        options.upscale_level = None;
        options.upscale_creativity = Some(9);
        assert!(options.validate(OutputFormat::Png).is_err());
        options.upscale_creativity = Some(0);
        options.upscale = Some(ExportUpscale::NmkdSuperscale8x);
        assert!(options.validate(OutputFormat::Png).is_err());
        options.upscale = None;
        options.upscale_creativity = None;
        options.upscale_level = Some(2);
        assert!(options.validate(OutputFormat::Png).is_err());
    }

    #[test]
    fn builtin_icc_paths_preserve_in_gamut_color_and_map_high_chroma() {
        for (profile, reference) in [
            (ExportProfile::Srgb, [0.42269435, 0.62846065, 0.7118551]),
            (ExportProfile::DisplayP3, [0.4678167, 0.62297845, 0.7024848]),
            (ExportProfile::AdobeRgb, [0.48892644, 0.6226559, 0.7028141]),
            (
                ExportProfile::ProPhotoRgb,
                [0.47402737, 0.5455142, 0.6389494],
            ),
        ] {
            let gamut = Gamut::new(&profile).unwrap();
            let icc_data = profile.icc().unwrap();
            let swatch = Raster {
                width: 1,
                height: 1,
                pixels: vec![[0.23, 0.34, 0.45, 1.0]],
            };
            let encoding = ColorSamples::new(
                &ExportOptions {
                    profile: profile.clone(),
                    ..Default::default()
                },
                &icc_data,
                false,
            )
            .unwrap()
            .convert(&swatch.pixels, |rgb, _| rgb)
            .unwrap();
            for (actual, expected) in encoding[0].into_iter().zip(reference) {
                assert!(
                    (actual - expected).abs() < 0.0002,
                    "{profile:?}: {actual} vs {expected}"
                );
            }
            let icc = color::parse_icc(&icc_data).unwrap();
            let reverse = Transform::<[f32; 3], [f32; 3]>::new(
                &icc,
                PixelFormat::RGB_FLT,
                &color::linear_rec2020().unwrap(),
                PixelFormat::RGB_FLT,
                Intent::RelativeColorimetric,
            )
            .unwrap();
            let forward = output_transform(&icc).unwrap();
            let references = [
                [0.003; 3],
                [0.18; 3],
                [0.9; 3],
                [0.42, 0.24, 0.18],
                [0.22, 0.31, 0.34],
            ];
            let mut encoded = [[0.0; 3]; 5];
            let mut roundtrip = [[0.0; 3]; 5];
            forward.transform_pixels(&references, &mut encoded);
            reverse.transform_pixels(&encoded, &mut roundtrip);
            for (actual, expected) in roundtrip.into_iter().zip(references) {
                assert_eq!(gamut.compress(expected), expected);
                assert!(
                    actual
                        .into_iter()
                        .zip(expected)
                        .all(|(a, b)| (a - b).abs() < 8e-5)
                );
            }

            let input = from_oklab([0.66, -0.48, 0.21]);
            let mapped = gamut.compress(input);
            assert!(gamut.fits(mapped));
            let [l, a, b] = oklab(mapped);
            assert!((l - 0.66).abs() < 1e-5);
            assert!((b.atan2(a) - 0.21f32.atan2(-0.48)).abs() < 1e-4);
            assert!(a.hypot(b) < 0.48f32.hypot(0.21));
        }
    }

    #[test]
    fn display_p3_reference_red_round_trips_in_rec2020() {
        let srgb = ExportProfile::Srgb.icc().unwrap();
        let p3 = ExportProfile::DisplayP3.icc().unwrap();
        assert_ne!(srgb, p3);
        let mut pixels = [[1.0, 0.0, 0.0, 1.0]];
        let profile = color::parse_icc(&p3).unwrap();
        color::interpret_pixels(&mut pixels, false, Some(&profile), false).unwrap();
        for (actual, expected) in pixels[0].into_iter().zip([0.75383, 0.04574, -0.00121, 1.0]) {
            assert!((actual - expected).abs() < 0.0005, "{actual} vs {expected}");
        }
        let raster = Raster {
            width: 1,
            height: 1,
            pixels: pixels.to_vec(),
        };
        let encoded = ColorSamples::new(
            &ExportOptions {
                profile: ExportProfile::DisplayP3,
                ..Default::default()
            },
            &p3,
            false,
        )
        .unwrap()
        .convert(&raster.pixels, |rgb, _| rgb)
        .unwrap();
        assert!(encoded[0][0] > 0.9999);
        assert!(encoded[0][1] < 0.0002);
        assert!(encoded[0][2] < 0.0002);
    }

    #[test]
    #[ignore = "integration: export pipeline"]
    fn tiff_metadata_read_and_verification_do_not_read_the_full_file() {
        use std::io::{self, Read, SeekFrom};

        struct ReadBudget<R> {
            reader: R,
            remaining: usize,
        }

        impl<R: Read> Read for ReadBudget<R> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.remaining == 0 && !buf.is_empty() {
                    return Err(io::Error::other("metadata read exceeded its byte budget"));
                }
                let amount = buf.len().min(self.remaining);
                let read = self.reader.read(&mut buf[..amount])?;
                self.remaining -= read;
                Ok(read)
            }
        }

        impl<R: Seek> Seek for ReadBudget<R> {
            fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
                self.reader.seek(pos)
            }
        }

        let raster = Raster {
            width: 2,
            height: 2,
            pixels: vec![[0.1, 0.2, 0.3, 1.0]; 4],
        };
        let camera = Metadata(vec![
            Field {
                tag: Tag::Make,
                ifd_num: In::PRIMARY,
                value: Value::Ascii(vec![b"Camera maker".to_vec()]),
            },
            Field {
                tag: Tag::ExposureTime,
                ifd_num: In::PRIMARY,
                value: Value::Rational(vec![exif::Rational { num: 1, denom: 160 }]),
            },
        ]);
        let stripped = Metadata::default();
        for expected in [&camera, &stripped] {
            let mut file = tempfile::tempfile().unwrap();
            encode(
                &raster,
                &Encoding::new(OutputFormat::Tiff, &ExportOptions::default()).unwrap(),
                90,
                &ExportOptions::default(),
                expected,
                &mut file,
            )
            .unwrap();
            file.set_len(128 * 1024 * 1024).unwrap();
            let limited_reader = || {
                file.try_clone()
                    .and_then(|mut reader| {
                        reader.rewind()?;
                        Ok(BufReader::new(ReadBudget {
                            reader,
                            remaining: 64 * 1024,
                        }))
                    })
                    .unwrap()
            };
            let selected =
                Metadata::from_reader(&mut limited_reader(), &MetadataPolicy::Camera).unwrap();
            let tags = expected.verify_reader(&mut limited_reader()).unwrap();
            assert_eq!(selected.verify_reader(&mut limited_reader()).unwrap(), tags);
            assert_eq!(tags.len(), expected.0.len());
            if !expected.0.is_empty() {
                assert_eq!(
                    stripped
                        .verify_reader(&mut limited_reader())
                        .unwrap_err()
                        .message,
                    "export contains unrequested metadata"
                );
            }
        }
    }

    #[test]
    #[ignore = "integration: export pipeline"]
    fn exports_reopen_with_verified_gps_policy_metadata_dimensions_and_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.png");
        let r = |num| exif::Rational { num, denom: 1 };
        let field = |tag, value| Field {
            tag,
            ifd_num: In::PRIMARY,
            value,
        };
        let metadata = Metadata(vec![
            field(
                Tag::Artist,
                Value::Ascii(vec![b"Copyright author".to_vec()]),
            ),
            field(
                Tag::Copyright,
                Value::Ascii(vec![
                    b"Photographer credit".to_vec(),
                    b"Editor credit".to_vec(),
                ]),
            ),
            field(Tag::Orientation, Value::Short(vec![6])),
            field(
                Tag::DateTimeOriginal,
                Value::Ascii(vec![b"2020:01:02 12:34:56".to_vec()]),
            ),
            field(
                Tag::ExposureTime,
                Value::Rational(vec![exif::Rational { num: 1, denom: 160 }]),
            ),
            field(Tag::PhotographicSensitivity, Value::SLong(vec![100])),
            field(Tag::GPSLatitude, Value::Rational(vec![r(1), r(2), r(3)])),
            field(Tag::GPSLatitudeRef, Value::Ascii(vec![b"N".to_vec()])),
            field(Tag::MakerNote, Value::Undefined(vec![1, 2, 3], 0)),
        ]);
        let raster = Raster {
            width: 3,
            height: 2,
            pixels: vec![[0.12, 0.19, 0.3, 0.9]; 6],
        };
        encode(
            &raster,
            &Encoding::new(OutputFormat::Png, &ExportOptions::default()).unwrap(),
            90,
            &ExportOptions::default(),
            &metadata,
            &mut File::create(&source).unwrap(),
        )
        .unwrap();
        let cases = [
            (
                "out.jpg",
                OutputFormat::Jpeg,
                8,
                ExportProfile::Srgb,
                MetadataPolicy::Camera,
                vec![
                    "Artist",
                    "Copyright",
                    "DateTimeOriginal",
                    "ExposureTime",
                    "PhotographicSensitivity",
                ],
            ),
            (
                "out.png",
                OutputFormat::Png,
                8,
                ExportProfile::AdobeRgb,
                MetadataPolicy::Copyright,
                vec!["Artist", "Copyright"],
            ),
            (
                "out.tiff",
                OutputFormat::Tiff,
                16,
                ExportProfile::ProPhotoRgb,
                MetadataPolicy::Custom {
                    fields: vec![MetadataField::Copyright, MetadataField::Gps],
                    tags: vec!["DateTimeOriginal".into(), "PhotographicSensitivity".into()],
                },
                vec![
                    "Artist",
                    "Copyright",
                    "DateTimeOriginal",
                    "GPSLatitude",
                    "GPSLatitudeRef",
                    "PhotographicSensitivity",
                ],
            ),
        ];
        for (name, format, bits, profile, metadata, expected) in cases {
            let options = ExportOptions {
                profile,
                bits: Some(bits),
                metadata,
                ..Default::default()
            };
            let metadata =
                Metadata::from_file(&mut File::open(&source).unwrap(), &options.metadata).unwrap();
            let encoding = Encoding::new(format, &options).unwrap();
            let path = dir.path().join(name);
            encode(
                &raster,
                &encoding,
                95,
                &options,
                &metadata,
                &mut File::create(&path).unwrap(),
            )
            .unwrap();
            verify(&path, &encoding, (3, 2)).unwrap();
            assert_eq!(metadata.verify(&path).unwrap(), expected);
            let exif = exif::Reader::new()
                .read_from_container(&mut BufReader::new(File::open(path).unwrap()))
                .unwrap();
            if expected.contains(&"PhotographicSensitivity") {
                assert!(
                    matches!(exif.get_field(Tag::PhotographicSensitivity, In::PRIMARY).unwrap().value,
                    Value::Short(ref values) if values == &[100])
                );
            }
            assert!(matches!(
                &exif.get_field(Tag::Copyright, In::PRIMARY).unwrap().value,
                Value::Ascii(strings) if strings == &[b"Photographer credit".to_vec(), b"Editor credit".to_vec()]
            ));
            assert!(exif.get_field(Tag::MakerNote, In::PRIMARY).is_none());
            assert!(exif.get_field(Tag::Orientation, In::PRIMARY).is_none());
        }
    }
}
