//! MediaPipe Tasks C ABI for the pinned 0.10.35 Apple Silicon CPU library.
//! Layouts mirror the SDK's normalized landmark, task options and result structs.

use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    path::Path,
    ptr, slice,
};

use libloading::Library;
use serde::Serialize;

use crate::Result;

type Handle = *mut c_void;
type ErrorPtr = *mut c_char;
type Close = unsafe extern "C" fn(Handle, *mut ErrorPtr) -> c_int;
type ResultClose = unsafe extern "C" fn(*mut TaskResult);

#[repr(C)]
struct BaseOptions {
    model_buffer: *const c_char,
    buffer_size: u32,
    model_path: *const c_char,
    delegate: c_int,
    host_environment: c_int,
    host_system: c_int,
    host_version: *const c_char,
    ca_bundle_path: *const c_char,
}

#[repr(C)]
struct TaskOptions<const FLAGS: usize> {
    base: BaseOptions,
    mode: c_int,
    maximum: c_int,
    detection: f32,
    presence: f32,
    tracking: f32,
    output_flags: [bool; FLAGS],
    callback: Option<unsafe extern "C" fn(c_int, *mut TaskResult, Handle, i64)>,
}

#[repr(C)]
struct RawLandmark {
    x: f32,
    y: f32,
    z: f32,
    has_visibility: bool,
    visibility: f32,
    has_presence: bool,
    presence: f32,
    name: *const c_char,
}

#[repr(C)]
struct Group<T> {
    items: *const T,
    count: u32,
}

type TaskResult = [Group<c_void>; 3];
type CreateImage = unsafe extern "C" fn(*const c_char, *mut Handle, *mut ErrorPtr) -> c_int;
type FreeImage = unsafe extern "C" fn(Handle);
type Detect =
    unsafe extern "C" fn(Handle, Handle, *const c_void, *mut TaskResult, *mut ErrorPtr) -> c_int;
type CreateTask<const FLAGS: usize> =
    unsafe extern "C" fn(*const TaskOptions<FLAGS>, *mut Handle, *mut ErrorPtr) -> c_int;

#[derive(Serialize)]
pub struct Landmark {
    pub x: f32,
    pub y: f32,
    z: f32,
    pub visibility: Option<f32>,
    pub presence: Option<f32>,
}

struct Task<'a> {
    library: &'a Library,
    handle: Handle,
    close: Close,
}

impl Drop for Task<'_> {
    fn drop(&mut self) {
        let mut error = ptr::null_mut();
        // The handle was created by this library and is closed exactly once.
        let code = unsafe { (self.close)(self.handle, &mut error) };
        let _ = check(self.library, code, error);
    }
}

struct Image(Handle, FreeImage);

impl Drop for Image {
    fn drop(&mut self) {
        // The library outlives the image in run().
        unsafe { (self.1)(self.0) };
    }
}

struct Detection(TaskResult, ResultClose);

impl Drop for Detection {
    fn drop(&mut self) {
        // CloseResult releases the SDK-owned arrays after copying the points.
        unsafe { (self.1)(&mut self.0) };
    }
}

fn check(library: &Library, code: c_int, error: ErrorPtr) -> Result<()> {
    let message = if error.is_null() {
        None
    } else {
        // MediaPipe owns this NUL-terminated error until MpErrorFree.
        unsafe {
            let text = CStr::from_ptr(error).to_string_lossy().into_owned();
            library.get::<unsafe extern "C" fn(ErrorPtr)>(b"MpErrorFree")?(error);
            Some(text)
        }
    };
    if code == 0 {
        Ok(())
    } else {
        Err(format!(
            "MediaPipe status {code}: {}",
            message.as_deref().unwrap_or("no message")
        )
        .into())
    }
}

fn path_c(path: &Path) -> Result<CString> {
    Ok(CString::new(
        path.to_str().ok_or("path needs UTF-8")?.as_bytes(),
    )?)
}

fn detect<const FLAGS: usize>(
    library: &Library,
    image: &Image,
    model: &Path,
    name: &str,
    slot: usize,
    landmark_count: u32,
) -> Result<Vec<Vec<Landmark>>> {
    let path = path_c(model)?;
    let options = TaskOptions::<FLAGS> {
        base: BaseOptions {
            model_buffer: ptr::null(),
            buffer_size: 0,
            model_path: path.as_ptr(),
            delegate: 0,
            host_environment: 0,
            host_system: 0,
            host_version: ptr::null(),
            ca_bundle_path: ptr::null(),
        },
        mode: 1,
        maximum: 6,
        detection: 0.5,
        presence: 0.5,
        tracking: 0.5,
        output_flags: [false; FLAGS],
        callback: None,
    };
    let (mut handle, mut error) = (ptr::null_mut(), ptr::null_mut());
    // These symbols, option layouts and result layouts are pinned to the exact SDK library.
    let (create, run, close, close_result) = unsafe {
        (
            *library.get::<CreateTask<FLAGS>>(format!("Mp{name}LandmarkerCreate").as_bytes())?,
            *library.get::<Detect>(format!("Mp{name}LandmarkerDetectImage").as_bytes())?,
            *library.get::<Close>(format!("Mp{name}LandmarkerClose").as_bytes())?,
            *library.get::<ResultClose>(format!("Mp{name}LandmarkerCloseResult").as_bytes())?,
        )
    };
    let code = unsafe { create(&options, &mut handle, &mut error) };
    check(library, code, error)?;
    if handle.is_null() {
        return Err("MediaPipe returned a null task".into());
    }
    let task = Task {
        library,
        handle,
        close,
    };
    let mut result = std::array::from_fn(|_| Group {
        items: ptr::null(),
        count: 0,
    });
    error = ptr::null_mut();
    let code = unsafe { run(task.handle, image.0, ptr::null(), &mut result, &mut error) };
    check(library, code, error)?;
    let result = Detection(result, close_result);
    let group = &result.0[slot];
    if group.count == 0 {
        return Ok(vec![]);
    }
    if group.count > 6 || group.items.is_null() {
        return Err("invalid MediaPipe landmark group".into());
    }
    // SDK-owned arrays are initialized on success and live until Detection drops.
    let groups = unsafe {
        slice::from_raw_parts(
            group.items.cast::<Group<RawLandmark>>(),
            group.count as usize,
        )
    };
    groups
        .iter()
        .map(|group| {
            if group.count != landmark_count || group.items.is_null() {
                return Err("unexpected landmark count".into());
            }
            let landmarks = unsafe { slice::from_raw_parts(group.items, group.count as usize) };
            landmarks
                .iter()
                .map(|p| {
                    if ![p.x, p.y, p.z].into_iter().all(f32::is_finite)
                        || p.has_visibility && !(0.0..=1.0).contains(&p.visibility)
                        || p.has_presence && !(0.0..=1.0).contains(&p.presence)
                    {
                        return Err("invalid MediaPipe landmark values".into());
                    }
                    Ok(Landmark {
                        x: p.x,
                        y: p.y,
                        z: p.z,
                        visibility: p.has_visibility.then_some(p.visibility),
                        presence: p.has_presence.then_some(p.presence),
                    })
                })
                .collect()
        })
        .collect()
}

type LandmarkGroups = Vec<Vec<Landmark>>;

pub fn run(
    runtime: &Path,
    models: &Path,
    photo: &Path,
) -> Result<(LandmarkGroups, LandmarkGroups)> {
    // The parent verifies the absolute library path and SHA-256 before launch.
    let library = unsafe { Library::new(runtime)? };
    let path = path_c(photo)?;
    let (mut handle, mut error) = (ptr::null_mut(), ptr::null_mut());
    let (create, free) = unsafe {
        (
            *library.get::<CreateImage>(b"MpImageCreateFromFile")?,
            *library.get::<FreeImage>(b"MpImageFree")?,
        )
    };
    let code = unsafe { create(path.as_ptr(), &mut handle, &mut error) };
    check(&library, code, error)?;
    if handle.is_null() {
        return Err("MediaPipe returned a null image".into());
    }
    let image = Image(handle, free);
    let faces = detect::<2>(&library, &image, &models.join("face.task"), "Face", 0, 478)?;
    let poses = detect::<1>(&library, &image, &models.join("pose.task"), "Pose", 1, 33)?;
    Ok((faces, poses))
}
