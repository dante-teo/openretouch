use std::{
    cell::RefCell,
    collections::BTreeMap,
    io::{self, Write},
    time::{Duration, Instant},
};

use serde::Serialize;
use uuid::Uuid;

thread_local! {
    static ACTIVE: RefCell<Option<Profile>> = const { RefCell::new(None) };
}

#[derive(Default, Serialize)]
struct Timing {
    calls: u32,
    elapsed_ns: u64,
}

#[derive(Serialize)]
pub(crate) struct ScreenedSolve {
    pub(crate) active_pixels: usize,
    pub(crate) iterations: u32,
    pub(crate) maximum_update: f32,
    pub(crate) maximum_residual: f32,
    pub(crate) converged: bool,
}

impl Timing {
    fn record(&mut self, duration: Duration) {
        self.calls = self.calls.saturating_add(1);
        self.elapsed_ns = self
            .elapsed_ns
            .saturating_add(duration.as_nanos().try_into().unwrap_or(u64::MAX));
    }
}

#[derive(Serialize)]
struct Profile {
    job: Uuid,
    attempt: u32,
    elapsed_ns: u64,
    stages: BTreeMap<&'static str, Timing>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    bytes: BTreeMap<&'static str, u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    screened_solves: Vec<ScreenedSolve>,
}

pub(crate) struct RenderProfile {
    start: Option<Instant>,
    previous: Option<Profile>,
    json_lines: bool,
}

impl RenderProfile {
    pub(crate) fn begin(job: Uuid, attempt: u32, json_lines: bool) -> Self {
        if std::env::var_os("OPENRETOUCH_RENDER_PROFILE").as_deref()
            != Some(std::ffi::OsStr::new("1"))
        {
            return Self {
                json_lines,
                start: None,
                previous: None,
            };
        }
        Self {
            json_lines,
            start: Some(Instant::now()),
            previous: ACTIVE.replace(Some(Profile {
                job,
                attempt,
                elapsed_ns: 0,
                stages: BTreeMap::new(),
                bytes: BTreeMap::new(),
                screened_solves: Vec::new(),
            })),
        }
    }
}

impl Drop for RenderProfile {
    fn drop(&mut self) {
        if let Some(start) = self.start
            && let Some(mut profile) = ACTIVE.replace(self.previous.take())
        {
            profile.elapsed_ns = start.elapsed().as_nanos().try_into().unwrap_or(u64::MAX);
            if let Ok(json) = serde_json::to_string(&profile) {
                let mut stderr = io::stderr().lock();
                if self.json_lines {
                    let _ = writeln!(stderr, r#"{{"type":"render_profile","profile":{json}}}"#);
                } else {
                    let _ = writeln!(stderr, "openretouch.render_profile {json}");
                }
            }
        }
    }
}

pub(crate) fn measure<T>(name: &'static str, work: impl FnOnce() -> T) -> T {
    let start = ACTIVE
        .with_borrow(|active| active.is_some())
        .then(Instant::now);
    let result = work();
    if let Some(start) = start {
        let elapsed = start.elapsed();
        ACTIVE.with_borrow_mut(|active| {
            if let Some(profile) = active {
                profile.stages.entry(name).or_default().record(elapsed);
            }
        });
    }
    result
}

pub(crate) fn record_bytes(name: &'static str, count: usize) {
    ACTIVE.with_borrow_mut(|active| {
        if let Some(profile) = active {
            let bytes = profile.bytes.entry(name).or_default();
            *bytes = bytes.saturating_add(count.try_into().unwrap_or(u64::MAX));
        }
    });
}

pub(crate) fn record_screened_solve(solve: impl FnOnce() -> ScreenedSolve) {
    ACTIVE.with_borrow_mut(|active| {
        if let Some(profile) = active {
            profile.screened_solves.push(solve());
        }
    });
}
