use std::{
    ffi::{CStr, c_char, c_int, c_void},
    fs,
    path::{Path, PathBuf},
};

use libloading::Library;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Adjustment, Edit, Error, ErrorCode, Homography, Point, Project, Result, Revision, SourceInfo,
    project::{receipt, signature},
};

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Distortion {
    Poly3,
    Poly5,
    Ptlens,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LensProfile {
    pub camera_make: String,
    pub camera_model: String,
    pub lens_make: String,
    pub lens_model: String,
    pub focal_mm: f64,
    pub database_blake3: String,
    pub model: Distortion,
    /// Lensfun coefficient order for the selected distortion model.
    pub coefficients: [f64; 3],
    pub camera_crop_factor: f64,
    pub calibration_crop_factor: f64,
    pub calibration_aspect_ratio: f64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct LensSelection {
    pub database: Option<PathBuf>,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub lens_model: Option<String>,
    pub focal_mm: Option<f64>,
    pub replace: Option<Uuid>,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct RadialMap {
    pub center: Point,
    pub units_per_pixel: f64,
    /// Ascending powers of r in the multiplier from corrected to distorted radius.
    pub multiplier: [f64; 5],
    pub max_corrected_radius: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct LensMapping {
    /// Maps from a panel's unit rectangle to the full corrected lens grid.
    pub unit_to_corrected: Homography,
    pub corrected_to_source: RadialMap,
}

impl LensMapping {
    pub(crate) fn to_source(self, point: Point) -> Result<Point> {
        self.corrected_to_source
            .distort(self.unit_to_corrected.map(point)?)
    }

    pub(crate) fn source_to_unit(self, point: Point) -> Result<Point> {
        self.unit_to_corrected
            .inverse()?
            .map(self.corrected_to_source.correct(point)?)
    }
}

fn invalid(message: &str) -> Error {
    Error::new(ErrorCode::InvalidGraph, message)
}
fn outside() -> Error {
    Error::new(
        ErrorCode::InvalidArgument,
        "point is outside the calibrated lens map",
    )
}

impl LensProfile {
    pub(crate) fn validate(&self) -> Result<()> {
        let name = |name: &str| {
            !name.trim().is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
        };
        if ![
            &self.camera_make,
            &self.camera_model,
            &self.lens_make,
            &self.lens_model,
        ]
        .into_iter()
        .all(|value| name(value))
            || self.database_blake3.len() != 64
            || !self.database_blake3.bytes().all(|v| v.is_ascii_hexdigit())
            || !(0.5..=10_000.0).contains(&self.focal_mm)
            || ![self.camera_crop_factor, self.calibration_crop_factor]
                .into_iter()
                .all(|v| (0.1..=50.0).contains(&v))
            || !(1.0..=10.0).contains(&self.calibration_aspect_ratio)
            || !self.coefficients.iter().all(|v| (-2.0..=2.0).contains(v))
        {
            return Err(invalid("invalid calibrated lens profile"));
        }
        Ok(())
    }

    pub(crate) fn map(&self, width: u32, height: u32, strength: f64) -> Result<RadialMap> {
        self.validate()?;
        if width < 2 || height < 2 {
            return Err(invalid(
                "lens correction requires at least two source pixels per side",
            ));
        }
        let [a, b, c] = self.coefficients;
        let multiplier = match self.model {
            Distortion::Poly3 => [1.0 - a, 0.0, a, 0.0, 0.0],
            Distortion::Poly5 => [1.0, 0.0, a, 0.0, b],
            Distortion::Ptlens => [1.0 - a - b - c, c, b, a, 0.0],
        };
        let (w, h) = (f64::from(width), f64::from(height));
        // Lensfun 0.3 normalizes relative to the calibration sensor's short side,
        // using the diagonal between the image's corner pixel centers.
        let units_per_pixel =
            2.0 * self.calibration_aspect_ratio.hypot(1.0) * self.calibration_crop_factor
                / (self.camera_crop_factor * (w - 1.0).hypot(h - 1.0));
        let center = Point {
            x: w / 2.0,
            y: h / 2.0,
        };
        let mut multiplier = multiplier.map(|v| v * strength);
        multiplier[0] += 1.0 - strength;
        let radius = center.x.hypot(center.y) * units_per_pixel;
        let map = RadialMap {
            center,
            units_per_pixel,
            multiplier,
            max_corrected_radius: radius,
        };
        // A positive Bernstein basis for the derivative proves monotonicity on the
        // full source grid. Subdivide before rejecting a safe but strongly curved profile.
        let power: [f64; 5] =
            std::array::from_fn(|i| (i + 1) as f64 * multiplier[i] * radius.powi(i as i32));
        let bernstein = [
            power[0],
            power[0] + power[1] / 4.0,
            power[0] + power[1] / 2.0 + power[2] / 6.0,
            power[0] + 0.75 * power[1] + 0.5 * power[2] + power[3] / 4.0,
            power.iter().sum(),
        ];
        if !positive(bernstein, 8) {
            return Err(invalid(
                "lens correction folds over within the source image",
            ));
        }
        Ok(map)
    }
}

fn positive(mut values: [f64; 5], remaining: u8) -> bool {
    if values.iter().all(|v| *v > 1e-7) {
        return true;
    }
    if remaining == 0 || values[0] <= 1e-7 || values[4] <= 1e-7 {
        return false;
    }
    let mut left = values;
    let mut right = values;
    for level in 1..=4 {
        for i in 0..=4 - level {
            values[i] = (values[i] + values[i + 1]) / 2.0;
        }
        left[level] = values[0];
        right[4 - level] = values[4 - level];
    }
    positive(left, remaining - 1) && positive(right, remaining - 1)
}

impl RadialMap {
    fn factor(self, r: f64) -> f64 {
        self.multiplier
            .into_iter()
            .rev()
            .fold(0.0, |sum, c| sum * r + c)
    }

    pub(crate) fn distort(self, point: Point) -> Result<Point> {
        let (dx, dy) = (point.x - self.center.x, point.y - self.center.y);
        let r = dx.hypot(dy) * self.units_per_pixel;
        if !r.is_finite() || r > self.max_corrected_radius * (1.0 + 1e-12) {
            return Err(outside());
        }
        let f = self.factor(r);
        Ok(Point {
            x: self.center.x + dx * f,
            y: self.center.y + dy * f,
        })
    }

    pub(crate) fn correct(self, point: Point) -> Result<Point> {
        let (dx, dy) = (point.x - self.center.x, point.y - self.center.y);
        let r = dx.hypot(dy) * self.units_per_pixel;
        if !r.is_finite()
            || r > self.max_corrected_radius
                * self.factor(self.max_corrected_radius)
                * (1.0 + 1e-12)
        {
            return Err(outside());
        }
        if r == 0.0 {
            return Ok(self.center);
        }
        let (mut lo, mut hi) = (0.0, self.max_corrected_radius);
        for _ in 0..48 {
            let mid = (lo + hi) / 2.0;
            if mid * self.factor(mid) < r {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let f = (lo + hi) / (2.0 * r);
        Ok(Point {
            x: self.center.x + dx * f,
            y: self.center.y + dy * f,
        })
    }
}

// Public Lensfun 0.3.4 C layouts. Only the prefixes through the last accessed field are needed.
#[repr(C)]
struct Camera {
    maker: *const c_char,
    model: *const c_char,
    variant: *const c_char,
    mount: *const c_char,
    crop: f32,
}

#[repr(C)]
struct Lens {
    maker: *const c_char,
    model: *const c_char,
    range: [f32; 4],
    mounts: *const *const c_char,
    center_x: f32,
    center_y: f32,
    crop: f32,
    aspect: f32,
    projection: c_int,
    calibrations: *const *const Calibration,
}

#[repr(C)]
#[derive(Default)]
struct Calibration {
    model: c_int,
    focal: f32,
    terms: [f32; 3],
}

type Db = *mut c_void;

struct Lensfun {
    new: unsafe extern "C" fn() -> Db,
    destroy: unsafe extern "C" fn(Db),
    load: unsafe extern "C" fn(Db, *const c_char, *const c_char, usize) -> c_int,
    cameras: unsafe extern "C" fn(Db) -> *const *const Camera,
    lenses: unsafe extern "C" fn(Db) -> *const *const Lens,
    interpolate: unsafe extern "C" fn(*const Lens, f32, *mut Calibration) -> c_int,
    _library: Library,
}

impl Lensfun {
    fn load_library(bundle: Option<&Path>) -> Result<Self> {
        let configured = std::env::var_os("OPENRETOUCH_LENSFUN").map(PathBuf::from);
        let bundled = bundle.map(|bundle| bundle.join("Frameworks/liblensfun.1.dylib"));
        let default = if cfg!(target_os = "macos") {
            "/opt/homebrew/lib/liblensfun.1.dylib"
        } else {
            "liblensfun.so.1"
        };
        let locations: Vec<_> = if let Some(path) = configured {
            vec![path]
        } else {
            bundled
                .into_iter()
                .chain([PathBuf::from(default)])
                .collect()
        };
        let mut details = String::new();
        for location in locations {
            let result = (|| -> std::result::Result<_, libloading::Error> {
                // The SONAME and legacy modifier symbols identify the Lensfun 0.3 ABI.
                unsafe {
                    let library = Library::new(&location)?;
                    let _legacy =
                        library.get::<unsafe extern "C" fn()>(b"lf_modifier_initialize\0")?;
                    Ok(Self {
                        new: *library.get(b"lf_db_new\0")?,
                        destroy: *library.get(b"lf_db_destroy\0")?,
                        load: *library.get(b"lf_db_load_data\0")?,
                        cameras: *library.get(b"lf_db_get_cameras\0")?,
                        lenses: *library.get(b"lf_db_get_lenses\0")?,
                        interpolate: *library.get(b"lf_lens_interpolate_distortion\0")?,
                        _library: library,
                    })
                }
            })();
            match result {
                Ok(library) => return Ok(library),
                Err(error) => details = error.to_string(),
            }
        }
        Err(Error::new(
            ErrorCode::Unsupported,
            format!("Lensfun 0.3.4 is required to select a calibration: {details}"),
        ))
    }
}

struct Database<'a>(&'a Lensfun, Db);
impl Drop for Database<'_> {
    fn drop(&mut self) {
        unsafe { (self.0.destroy)(self.1) }
    }
}

fn bundle() -> Option<PathBuf> {
    let executable = std::env::var_os("OPENRETOUCH_RAWTHERAPEE")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from("/Applications/RawTherapee.app/Contents/MacOS/rawtherapee-cli")
        });
    let parent = executable.parent()?;
    (parent.file_name()? == "MacOS").then(|| {
        parent
            .parent()
            .expect("MacOS directory has parent")
            .to_path_buf()
    })
}

fn xml_files(path: &Path) -> Result<Vec<PathBuf>> {
    if path.is_file() {
        return Ok(vec![path.to_path_buf()]);
    }
    let mut files = fs::read_dir(path)?
        .map(|item| item.map(|v| v.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    files.retain(|file| file.extension().is_some_and(|ext| ext == "xml") && file.is_file());
    files.sort_unstable();
    if files.is_empty() {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            "lens database contains no XML files",
        ));
    }
    Ok(files)
}

fn native_name(pointer: *const c_char) -> Option<String> {
    if pointer.is_null() {
        return None;
    }
    // The multilingual string begins with its untranslated NUL-terminated value.
    unsafe { CStr::from_ptr(pointer) }
        .to_str()
        .ok()
        .map(str::to_owned)
}

fn normalize(value: &str) -> String {
    value
        .chars()
        .filter(|char| char.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn maker_key(value: &str) -> String {
    let name = normalize(value);
    name.strip_suffix("corporation").unwrap_or(&name).to_owned()
}

fn lens_name(maker: &str, model: &str) -> String {
    let maker = maker_key(maker);
    let model = normalize(model);
    model.strip_prefix(&maker).unwrap_or(&model).to_owned()
}

fn input_name(explicit: Option<&str>, source: &SourceInfo, tag: &str) -> Result<String> {
    explicit
        .map(str::to_owned)
        .or_else(|| {
            source.exif.get(tag).map(|value| {
                serde_json::from_str::<String>(value)
                    .unwrap_or_else(|_| value.trim_matches('"').to_owned())
            })
        })
        .filter(|v| !v.trim().is_empty() && v != "Unknown")
        .ok_or_else(|| {
            Error::new(
                ErrorCode::InvalidArgument,
                format!("lens selection needs explicit {tag} or usable photo EXIF"),
            )
        })
}

fn resolve(selection: &LensSelection, source: &SourceInfo) -> Result<LensProfile> {
    let camera_make = input_name(selection.camera_make.as_deref(), source, "Make")?;
    let camera_model = input_name(selection.camera_model.as_deref(), source, "Model")?;
    let requested_lens = input_name(selection.lens_model.as_deref(), source, "LensModel")?;
    let focal = selection
        .focal_mm
        .or_else(|| {
            source
                .exif
                .get("FocalLength")?
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
        .filter(|v| (0.5..=10_000.0).contains(v))
        .ok_or_else(|| {
            Error::new(
                ErrorCode::InvalidArgument,
                "lens selection needs a valid --focal-mm or EXIF focal length",
            )
        })?;
    let bundle = bundle();
    let path = selection
        .database
        .clone()
        .or_else(|| std::env::var_os("OPENRETOUCH_LENSFUN_DB").map(PathBuf::from))
        .or_else(|| {
            bundle
                .as_ref()
                .map(|bundle| bundle.join("Resources/share/lensfun"))
                .filter(|dir| dir.is_dir())
        })
        .ok_or_else(|| {
            Error::new(
                ErrorCode::Unsupported,
                "Lensfun XML database required; provide --database or OPENRETOUCH_LENSFUN_DB",
            )
        })?;
    let api = Lensfun::load_library(bundle.as_deref())?;
    let db = Database(&api, unsafe { (api.new)() });
    if db.1.is_null() {
        return Err(Error::new(
            ErrorCode::Internal,
            "Lensfun database allocation failed",
        ));
    }
    let mut digest = blake3::Hasher::new();
    for file in xml_files(&path)? {
        if fs::metadata(&file)?.len() > 16 * 1024 * 1024 {
            return Err(Error::new(
                ErrorCode::Unsupported,
                "Lensfun XML file exceeds 16 MiB",
            ));
        }
        let xml = fs::read(&file)?;
        digest.update(&(xml.len() as u64).to_le_bytes());
        digest.update(&xml);
        let code = unsafe {
            (api.load)(
                db.1,
                c"OpenRetouch lens profile".as_ptr(),
                xml.as_ptr().cast(),
                xml.len(),
            )
        };
        if code != 0 {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                format!("Lensfun rejected XML {} ({code})", file.display()),
            ));
        }
    }
    // The native arrays are null-terminated and all entries are borrowed from db.
    let cameras = unsafe { pointers((api.cameras)(db.1)) };
    let camera_maker_key = maker_key(&camera_make);
    let model_key = lens_name(&camera_make, &camera_model);
    let camera_matches: Vec<_> = cameras
        .into_iter()
        .filter(|camera| {
            native_name(camera.maker).is_some_and(|name| maker_key(&name) == camera_maker_key)
                && native_name(camera.model)
                    .is_some_and(|name| lens_name(&camera_make, &name) == model_key)
        })
        .collect();
    let Some(camera) = camera_matches.first() else {
        return Err(Error::new(
            ErrorCode::Unsupported,
            format!("no Lensfun camera calibration for {camera_make} {camera_model}"),
        ));
    };
    if camera_matches.iter().any(|other| {
        other.crop != camera.crop || native_name(other.mount) != native_name(camera.mount)
    }) {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "ambiguous Lensfun camera crop factor or mount",
        ));
    }
    let mount = native_name(camera.mount)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| {
            Error::new(
                ErrorCode::Unsupported,
                "Lensfun camera profile lacks a mount",
            )
        })?;
    let mut candidates = Vec::new();
    for lens in unsafe { pointers((api.lenses)(db.1)) } {
        let Some(maker) = native_name(lens.maker) else {
            continue;
        };
        let Some(model) = native_name(lens.model) else {
            continue;
        };
        if lens_name(&maker, &requested_lens) != lens_name(&maker, &model)
            || lens.crop > camera.crop * 1.01
        {
            continue;
        }
        if unsafe { char_pointers(lens.mounts) }
            .into_iter()
            .any(|entry| entry == mount)
        {
            candidates.push((lens, maker, model));
        }
    }
    candidates.sort_by(|a, b| b.0.crop.total_cmp(&a.0.crop));
    let Some((lens, lens_make, lens_model)) = candidates.first() else {
        return Err(Error::new(
            ErrorCode::Unsupported,
            format!("no exact Lensfun lens profile for {requested_lens} on {mount}"),
        ));
    };
    if candidates
        .get(1)
        .is_some_and(|other| (other.0.crop - lens.crop).abs() < 1e-5)
    {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "ambiguous Lensfun lens profile",
        ));
    }
    if lens.projection != 1 || lens.center_x != 0.0 || lens.center_y != 0.0 {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "lens correction requires a centered rectilinear calibration",
        ));
    }
    let calibrations = unsafe { pointers(lens.calibrations) };
    let (min, max) = calibrations
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(min, max), c| {
            (min.min(f64::from(c.focal)), max.max(f64::from(c.focal)))
        });
    if calibrations.is_empty() || focal < min - 0.05 || focal > max + 0.05 {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "shot focal length is outside the lens distortion calibration range",
        ));
    }
    let mut calibration = Calibration::default();
    if unsafe { (api.interpolate)(*lens, focal.clamp(min, max) as f32, &mut calibration) } == 0 {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "Lensfun found no usable distortion calibration",
        ));
    }
    let model = match calibration.model {
        1 => Distortion::Poly3,
        2 => Distortion::Poly5,
        3 => Distortion::Ptlens,
        _ => {
            return Err(Error::new(
                ErrorCode::Unsupported,
                "unsupported Lensfun distortion model",
            ));
        }
    };
    let profile = LensProfile {
        camera_make,
        camera_model,
        lens_make: lens_make.clone(),
        lens_model: lens_model.clone(),
        focal_mm: focal,
        database_blake3: digest.finalize().to_hex().to_string(),
        model,
        coefficients: calibration.terms.map(f64::from),
        camera_crop_factor: f64::from(camera.crop),
        calibration_crop_factor: f64::from(lens.crop),
        calibration_aspect_ratio: f64::from(lens.aspect),
    };
    profile.validate()?;
    Ok(profile)
}

// Callers keep the native owner alive throughout database lookup.
unsafe fn pointers<'a, T>(start: *const *const T) -> Vec<&'a T> {
    if start.is_null() {
        return Vec::new();
    }
    (0..)
        .map(|i| unsafe { *start.add(i) })
        .take_while(|p| !p.is_null())
        .map(|p| unsafe { &*p })
        .collect()
}

unsafe fn char_pointers(start: *const *const c_char) -> Vec<String> {
    if start.is_null() {
        return Vec::new();
    }
    (0..)
        .map(|i| unsafe { *start.add(i) })
        .take_while(|p| !p.is_null())
        .filter_map(native_name)
        .collect()
}

impl Project {
    pub fn correct_lens(
        &mut self,
        photo_id: &str,
        selection: LensSelection,
        strength: f64,
        index: Option<usize>,
        expected: Option<Uuid>,
        request: Option<&str>,
    ) -> Result<Revision> {
        if !strength.is_finite() || !(0.0..=1.0).contains(&strength) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "lens strength must be between 0 and 1",
            ));
        }
        let key = signature(
            "op lens-profile",
            &(photo_id, &selection, strength, index, expected),
        )?;
        if let Some(saved) = receipt(&self.db, request, &key)? {
            return Ok(saved);
        }
        let photo = self.photo(photo_id)?;
        crate::project::check_expected(&photo, expected)?;
        self.open_verified_source(&photo)?;
        let adjustment = Adjustment::LensProfile {
            version: 1,
            profile: resolve(&selection, &photo.source)?,
        };
        let edit =
            if let Some(id) = selection.replace {
                let revision = self.revision(
                    photo_id,
                    &crate::Selection::Revision(photo.current_revision),
                )?;
                if !revision.graph.operations.iter().any(|op| {
                    op.id == id && matches!(op.adjustment, Adjustment::LensProfile { .. })
                }) {
                    return Err(Error::new(
                        ErrorCode::NotFound,
                        "replacement lens operation was not found",
                    ));
                }
                Edit::Update {
                    id,
                    adjustment: Some(adjustment),
                    strength: Some(strength),
                    enabled: None,
                }
            } else {
                Edit::Add {
                    adjustment,
                    strength,
                    index: Some(index.unwrap_or(0)),
                }
            };
        self.edit_with_signature(photo_id, edit, Some(photo.current_revision), request, &key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lensfun_map_preserves_center_and_round_trips_profiles() {
        let mut profile = LensProfile {
            camera_make: "Test".into(),
            camera_model: "Body".into(),
            lens_make: "Test".into(),
            lens_model: "Lens".into(),
            focal_mm: 35.0,
            database_blake3: "0".repeat(64),
            model: Distortion::Ptlens,
            coefficients: [0.032, -0.114, 0.073],
            camera_crop_factor: 1.0,
            calibration_crop_factor: 1.0,
            calibration_aspect_ratio: 1.5,
        };
        let map = profile.map(6000, 4000, 1.0).unwrap();
        assert_eq!(map.distort(map.center).unwrap(), map.center);
        let edge = Point {
            x: 5700.0,
            y: 3500.0,
        };
        let raw = map.distort(edge).unwrap();
        assert!((raw.x - edge.x).abs() > 5.0);
        let back = map.correct(raw).unwrap();
        assert!((back.x - edge.x).abs() < 1e-9 && (back.y - edge.y).abs() < 1e-9);
        let neutral = profile.map(6000, 4000, 0.0).unwrap();
        assert_eq!(neutral.distort(edge).unwrap(), edge);
        profile.model = Distortion::Poly5;
        profile.coefficients = [-1.0, 0.0, 0.0];
        assert!(profile.map(6000, 4000, 1.0).is_err());
    }
}
