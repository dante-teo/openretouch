//! Small runtime binding to libheif's public C API. The core CLI also works on hosts without libheif.
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    fs::File,
    io::{Read, Seek},
    ptr::{self, NonNull},
    sync::OnceLock,
};

use image::{DynamicImage, ImageBuffer, metadata::Orientation};
use libloading::Library;
use rayon::prelude::*;

use crate::{
    ColorDomain, ColorSignal, ColorSignalKind, Error, ErrorCode, MAX_DIMENSION, MAX_PIXELS, Result,
    SourceInfo,
    color::{self, Pixel, Raster},
};

type Object = *mut c_void;
type Release = unsafe extern "C" fn(Object);

#[repr(C)]
#[derive(Clone, Copy)]
struct HeifError {
    code: c_int,
    subcode: c_int,
    message: *const c_char,
}

impl HeifError {
    fn check(self) -> Result<()> {
        if self.code == 0 {
            return Ok(());
        }
        // The library owns a null-terminated diagnostic for the lifetime of the call's objects.
        let details = if self.message.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(self.message) }
                .to_string_lossy()
                .into_owned()
        };
        let code = if matches!(self.code, 3 | 4 | 6 | 11) {
            ErrorCode::Unsupported
        } else {
            ErrorCode::InvalidImage
        };
        Err(Error::new(
            code,
            format!("libheif ({}/{}): {details}", self.code, self.subcode),
        ))
    }
}

#[repr(C)]
struct Nclx {
    version: u8,
    primaries: c_int,
    transfer: c_int,
    matrix: c_int,
    full_range: u8,
    coordinates: [f32; 8],
}

macro_rules! bind {
    ($($field:ident : $symbol:ident ($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        struct Heif {
            $($field: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
            _library: Library,
        }
        impl Heif {
            fn load(library: Library) -> std::result::Result<Self, libloading::Error> {
                // Every signature matches the public libheif headers. Keep the handle alive.
                unsafe {
                    Ok(Self {
                        $($field: *library.get(concat!(stringify!($symbol), "\0").as_bytes())?,)*
                        _library: library,
                    })
                }
            }
        }
    }
}

bind! {
    version: heif_get_version() -> *const c_char;
    sequences: heif_context_has_sequence(Object) -> c_int;
    properties: heif_item_get_properties_of_type(Object, u32, u32, *mut u32, c_int) -> c_int;
    alloc: heif_context_alloc() -> Object;
    free: heif_context_free(Object);
    limit: heif_context_set_maximum_image_size_limit(Object, c_int);
    threads: heif_context_set_max_decoding_threads(Object, c_int);
    read: heif_context_read_from_memory_without_copy(Object, *const u8, usize, Object) -> HeifError;
    primary: heif_context_get_primary_image_handle(Object, *mut Object) -> HeifError;
    primary_id: heif_context_get_primary_image_ID(Object, *mut u32) -> HeifError;
    item_count: heif_context_get_number_of_items(Object) -> c_int;
    items: heif_context_get_list_of_item_IDs(Object, *mut u32, c_int) -> c_int;
    item_type: heif_item_get_item_type(Object, u32) -> u32;
    release_handle: heif_image_handle_release(Object);
    luma_bits: heif_image_handle_get_luma_bits_per_pixel(Object) -> c_int;
    encoded_width: heif_image_handle_get_ispe_width(Object) -> c_int;
    encoded_height: heif_image_handle_get_ispe_height(Object) -> c_int;
    width: heif_image_handle_get_width(Object) -> c_int;
    height: heif_image_handle_get_height(Object) -> c_int;
    alpha: heif_image_handle_has_alpha_channel(Object) -> c_int;
    auxiliary: heif_image_handle_get_number_of_auxiliary_images(Object, c_int) -> c_int;
    icc_size: heif_image_handle_get_raw_color_profile_size(Object) -> usize;
    icc: heif_image_handle_get_raw_color_profile(Object, *mut u8) -> HeifError;
    nclx: heif_image_handle_get_nclx_color_profile(Object, *mut Object) -> HeifError;
    image_nclx: heif_image_get_nclx_color_profile(Object, *mut Object) -> HeifError;
    nclx_free: heif_nclx_color_profile_free(Object);
    metadata_count: heif_image_handle_get_number_of_metadata_blocks(Object, *const c_char) -> c_int;
    metadata_ids: heif_image_handle_get_list_of_metadata_block_IDs(Object, *const c_char, *mut u32, c_int) -> c_int;
    metadata_size: heif_image_handle_get_metadata_size(Object, u32) -> usize;
    metadata: heif_image_handle_get_metadata(Object, u32, *mut u8) -> HeifError;
    decode: heif_decode_image(Object, *mut Object, c_int, c_int, Object) -> HeifError;
    release_image: heif_image_release(Object);
    image_width: heif_image_get_width(Object, c_int) -> c_int;
    image_height: heif_image_get_height(Object, c_int) -> c_int;
    image_bits: heif_image_get_bits_per_pixel_range(Object, c_int) -> c_int;
    premultiplied: heif_image_is_premultiplied_alpha(Object) -> c_int;
    plane: heif_image_get_plane_readonly(Object, c_int, *mut c_int) -> *const u8;
}

struct Owned(NonNull<c_void>, Release);

impl Owned {
    fn new(object: Object, release: Release) -> Result<Self> {
        NonNull::new(object)
            .map(|object| Self(object, release))
            .ok_or_else(|| Error::new(ErrorCode::InvalidImage, "libheif returned an empty handle"))
    }

    fn ptr(&self) -> Object {
        self.0.as_ptr()
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // All handles have unique ownership and were created by the same loaded library.
        unsafe { (self.1)(self.ptr()) }
    }
}

fn api() -> Result<&'static Heif> {
    static API: OnceLock<Option<Heif>> = OnceLock::new();
    let library = API.get_or_init(|| {
        let system_paths: &[&str] = if cfg!(target_os = "macos") {
            &[
                "/opt/homebrew/lib/libheif.1.dylib",
                "/usr/local/lib/libheif.1.dylib",
            ]
        } else if cfg!(target_os = "windows") {
            &["heif.dll"]
        } else {
            &["libheif.so.1"]
        };
        for location in std::env::var_os("OPENRETOUCH_LIBHEIF")
            .into_iter()
            .chain(system_paths.iter().map(std::ffi::OsString::from))
        {
            // The optional absolute path is supplied by the operator, never taken from a project.
            if let Ok(library) = unsafe { Library::new(location) }
                && let Ok(api) = Heif::load(library)
            {
                return Some(api);
            }
        }
        None
    });
    library.as_ref().ok_or_else(|| Error::new(ErrorCode::Unsupported,
        "HEIC requires libheif with the item-property APIs; set OPENRETOUCH_LIBHEIF if installed in a nonstandard location"))
}

pub(crate) fn version() -> Option<String> {
    let api = api().ok()?;
    let pointer = unsafe { (api.version)() };
    (!pointer.is_null()).then(|| {
        unsafe { CStr::from_ptr(pointer) }
            .to_string_lossy()
            .into_owned()
    })
}

pub(crate) fn matches(file: &mut File) -> Result<bool> {
    let mut header = [0; 12];
    file.rewind()?;
    let length = file.read(&mut header)?;
    file.rewind()?;
    Ok(length == header.len()
        && &header[4..8] == b"ftyp"
        && matches!(
            &header[8..12],
            b"heic" | b"heix" | b"heim" | b"heis" | b"mif1" | b"miaf" | b"msf1" | b"hevc" | b"hevx"
        ))
}

fn dimensions(width: c_int, height: c_int) -> Result<(u32, u32)> {
    let (w, h) = (width as u32, height as u32);
    if w == 0
        || h == 0
        || w > MAX_DIMENSION
        || h > MAX_DIMENSION
        || u64::from(w) * u64::from(h) > MAX_PIXELS
    {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "HEIC dimensions exceed image limits",
        ));
    }
    crate::resource::check_pixels(w, h, 48)?;
    Ok((w, h))
}

fn nclx(
    api: &Heif,
    get: unsafe extern "C" fn(Object, *mut Object) -> HeifError,
    object: Object,
) -> Result<Option<Owned>> {
    let mut data = ptr::null_mut();
    let error = unsafe { get(object, &mut data) };
    if error.code == 10 {
        return Ok(None);
    }
    error.check()?;
    Ok(Some(Owned::new(data, api.nclx_free)?))
}

fn exif(api: &Heif, handle: Object) -> Result<Option<Vec<u8>>> {
    let kind = c"Exif".as_ptr();
    let count = unsafe { (api.metadata_count)(handle, kind) };
    if count == 0 {
        return Ok(None);
    }
    if count != 1 {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "HEIC contains multiple Exif blocks",
        ));
    }
    let mut id = 0;
    let found = unsafe { (api.metadata_ids)(handle, kind, &mut id, 1) };
    let length = unsafe { (api.metadata_size)(handle, id) };
    if found != 1 || !(4..=16 * 1024 * 1024).contains(&length) {
        return Err(Error::new(
            ErrorCode::InvalidImage,
            "invalid HEIC Exif block size",
        ));
    }
    let mut bytes = vec![0; length];
    unsafe { (api.metadata)(handle, id, bytes.as_mut_ptr()) }.check()?;
    let offset =
        u32::from_be_bytes(bytes[..4].try_into().expect("Exif offset has 4 bytes")) as usize;
    let metadata = bytes
        .get(4 + offset..)
        .filter(|data| data.len() >= 8)
        .ok_or_else(|| Error::new(ErrorCode::InvalidImage, "invalid HEIC Exif offset"))?;
    Ok(Some(metadata.to_vec()))
}

fn reject_hdr(profile: &Nclx) -> Result<()> {
    if matches!(profile.transfer, 16 | 18) {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "HDR HEIC PQ and HLG are unsupported",
        ));
    }
    Ok(())
}

pub(crate) fn decode(file: &mut File) -> Result<(SourceInfo, Raster)> {
    let api = api()?;
    let mut container = Vec::new();
    let length = file.metadata()?.len();
    if length > crate::resource::budget()? / 2 {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "HEIC container exceeds the configured memory budget",
        ));
    }
    file.rewind()?;
    file.take(length + 1).read_to_end(&mut container)?;
    let brand = container.get(8..12);
    if brand.is_some_and(|b| matches!(b, b"msf1" | b"hevc" | b"hevx")) {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "HEIC sequences are unsupported",
        ));
    }

    // The context borrows the container. Its handles and decoded image are released before the bytes drop.
    let context = Owned::new(unsafe { (api.alloc)() }, api.free)?;
    let ctx = context.ptr();
    unsafe {
        (api.limit)(ctx, MAX_DIMENSION as c_int);
        (api.threads)(ctx, 1);
        (api.read)(ctx, container.as_ptr(), container.len(), ptr::null_mut()).check()?;
    }
    if unsafe { (api.sequences)(ctx) } != 0 {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "HEIC sequences are unsupported",
        ));
    }
    let (mut handle_ptr, mut primary_id) = (ptr::null_mut(), 0);
    unsafe {
        (api.primary_id)(ctx, &mut primary_id).check()?;
        (api.primary)(ctx, &mut handle_ptr).check()?;
    }
    for kind in [*b"clli", *b"mdcv"] {
        if unsafe {
            (api.properties)(
                ctx,
                primary_id,
                u32::from_be_bytes(kind),
                ptr::null_mut(),
                0,
            )
        } != 0
        {
            return Err(Error::new(
                ErrorCode::Unsupported,
                "HEIC HDR mastering metadata is unsupported",
            ));
        }
    }
    let handle = Owned::new(handle_ptr, api.release_handle)?;
    let source = handle.ptr();
    let count = unsafe { (api.item_count)(ctx) };
    if !(1..=65_536).contains(&count) {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "unsupported HEIC item count",
        ));
    }
    let mut items = vec![0; count as usize];
    let returned = unsafe { (api.items)(ctx, items.as_mut_ptr(), count) };
    if returned != count
        || items
            .iter()
            .any(|&id| unsafe { (api.item_type)(ctx, id) } == u32::from_be_bytes(*b"tmap"))
        || unsafe { (api.auxiliary)(source, 2) } != 0
    {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "HEIC gain maps and non-alpha auxiliary images are unsupported",
        ));
    }
    let container_orientation = [*b"irot", *b"imir"].into_iter()
        .any(|kind| unsafe { (api.properties)(ctx, primary_id, u32::from_be_bytes(kind), ptr::null_mut(), 0) } > 0);
    let (encoded_width, encoded_height) =
        dimensions(unsafe { (api.encoded_width)(source) }, unsafe {
            (api.encoded_height)(source)
        })?;
    dimensions(unsafe { (api.width)(source) }, unsafe {
        (api.height)(source)
    })?;
    crate::resource::check_bytes(
        container.len() as u64 + 48 * u64::from(encoded_width) * u64::from(encoded_height),
    )?;
    let depth = unsafe { (api.luma_bits)(source) };
    if !matches!(depth, 8 | 10 | 12 | 16) {
        return Err(Error::new(
            ErrorCode::Unsupported,
            format!("unsupported HEIC sample depth {depth}"),
        ));
    }
    let tagged = nclx(api, api.nclx, source)?;
    if let Some(tagged) = &tagged {
        reject_hdr(unsafe { &*tagged.ptr().cast::<Nclx>() })?;
    }
    let icc_len = unsafe { (api.icc_size)(source) };
    if icc_len > 16 * 1024 * 1024 {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "HEIC ICC profile is too large",
        ));
    }
    let mut icc = vec![0; icc_len];
    if icc_len > 0 {
        unsafe { (api.icc)(source, icc.as_mut_ptr()) }.check()?;
    }
    let alpha = unsafe { (api.alpha)(source) } != 0;
    let wide = depth > 8;
    let chroma = match (wide, alpha) {
        (false, false) => 10, // RGB
        (false, true) => 11,  // RGBA
        (true, false) => 14,  // RRGGBB little-endian
        (true, true) => 15,   // RRGGBBAA little-endian
    };
    let mut image_ptr = ptr::null_mut();
    unsafe { (api.decode)(source, &mut image_ptr, 1, chroma, ptr::null_mut()) }.check()?;
    let image = Owned::new(image_ptr, api.release_image)?;
    let image = image.ptr();
    let decoded_profile = nclx(api, api.image_nclx, image)?;
    if let Some(decoded) = &decoded_profile {
        reject_hdr(unsafe { &*decoded.ptr().cast::<Nclx>() })?;
    }
    let profile = tagged
        .as_ref()
        .or(decoded_profile.as_ref())
        .map(|data| unsafe { &*data.ptr().cast::<Nclx>() });
    let color_signal = profile.map(|nclx| ColorSignal {
        kind: ColorSignalKind::HeifNclx,
        primaries: nclx.primaries,
        transfer: nclx.transfer,
        matrix: nclx.matrix,
        full_range: nclx.full_range != 0,
    });
    let (profile, nclx_description) = match (icc.is_empty(), profile) {
        (true, Some(nclx)) => (
            color::nclx_profile(nclx.primaries, nclx.transfer)?,
            Some(format!(
                "NCLX primaries={}, transfer={}, matrix={}, full_range={}",
                nclx.primaries, nclx.transfer, nclx.matrix, nclx.full_range
            )),
        ),
        (true, None) => (None, None),
        (false, _) => (Some(color::parse_icc(&icc)?), None),
    };
    const INTERLEAVED: c_int = 10;
    let (width, height) = dimensions(unsafe { (api.image_width)(image, INTERLEAVED) }, unsafe {
        (api.image_height)(image, INTERLEAVED)
    })?;
    let actual_depth = unsafe { (api.image_bits)(image, INTERLEAVED) };
    if actual_depth != depth {
        return Err(Error::new(
            ErrorCode::Unsupported,
            format!("HEIC RGB decoder changed sample depth from {depth} to {actual_depth}"),
        ));
    }
    let associated = unsafe { (api.premultiplied)(image) } != 0;
    let (mut stride, bytes_per_channel, channels) =
        (0, if wide { 2 } else { 1 }, if alpha { 4 } else { 3 });
    let data = unsafe { (api.plane)(image, INTERLEAVED, &mut stride) };
    let row_bytes = width as usize * bytes_per_channel * channels;
    if data.is_null() || (stride.max(0) as usize) < row_bytes {
        return Err(Error::new(
            ErrorCode::InvalidImage,
            "invalid HEIC RGB plane layout",
        ));
    }
    let stride = stride as usize;
    let length = (height as usize - 1) * stride + row_bytes;
    // The returned plane remains alive until we copy it. Read only the populated bytes of its last row.
    let bytes = unsafe { std::slice::from_raw_parts(data, length) };
    let max = ((1_u32 << actual_depth) - 1) as f32;
    let mut pixels: Vec<Pixel> = bytes
        .par_chunks(stride)
        .flat_map_iter(|row| {
            row[..row_bytes]
                .chunks_exact(bytes_per_channel * channels)
                .map(move |sample| {
                    let mut rgba = [1.0; 4];
                    for (i, item) in rgba.iter_mut().enumerate().take(channels) {
                        let offset = i * bytes_per_channel;
                        let value = if wide {
                            u16::from_le_bytes([sample[offset], sample[offset + 1]])
                        } else {
                            u16::from(sample[offset])
                        };
                        *item = f32::from(value) / max;
                    }
                    rgba
                })
        })
        .collect();
    color::interpret_pixels(&mut pixels, associated, profile.as_ref(), false)?;

    let exif_bytes = exif(api, source)?;
    let exif_orientation = exif_bytes
        .as_ref()
        .and_then(|bytes| exif::Reader::new().read_raw(bytes.clone()).ok())
        .and_then(|data| {
            data.get_field(exif::Tag::Orientation, exif::In::PRIMARY)
                .and_then(|value| value.value.get_uint(0))
        })
        .and_then(|value| u8::try_from(value).ok())
        .unwrap_or(1);
    let mut image = DynamicImage::ImageRgba32F(
        ImageBuffer::from_raw(width, height, bytemuck::allocation::cast_vec(pixels))
            .ok_or_else(|| Error::new(ErrorCode::InvalidImage, "invalid HEIC raster size"))?,
    );
    if !container_orientation && let Some(orientation) = Orientation::from_exif(exif_orientation) {
        image.apply_orientation(orientation);
    }
    let (width, height) = (image.width(), image.height());
    let description = profile.as_ref().and_then(color::profile_description);
    let interpretation = if !icc.is_empty() {
        "embedded ICC, relative colorimetric".into()
    } else {
        match nclx_description {
            Some(description) if profile.is_some() => description,
            Some(description) => format!("{description}; assumed sRGB transfer and primaries"),
            None => "assumed sRGB transfer and primaries".into(),
        }
    };
    Ok((
        SourceInfo {
            format: "heic".into(),
            encoded_width,
            encoded_height,
            width,
            height,
            exif_orientation,
            container_orientation,
            bits_per_sample: depth as u8,
            sample_type: "unsigned_integer".into(),
            alpha: if !alpha {
                "opaque"
            } else if associated {
                "associated"
            } else {
                "unassociated"
            }
            .into(),
            icc_blake3: (!icc.is_empty()).then(|| blake3::hash(&icc).to_hex().to_string()),
            icc_description: description,
            color_signal,
            color_domain: ColorDomain::DisplayReferred,
            interpretation,
            exif: color::exif_fields(exif_bytes.as_deref(), file, image::ImageFormat::Png),
        },
        Raster {
            width,
            height,
            pixels: bytemuck::allocation::cast_vec(image.into_rgba32f().into_raw()),
        },
    ))
}
