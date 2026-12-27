use crate::{Error, ErrorCode, Result};

#[cfg(test)]
fn setting(_: &str) -> Option<std::ffi::OsString> {
    None
}

#[cfg(not(test))]
fn setting(name: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(name)
}

thread_local! {
    static RETAINED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub(crate) fn with_retained_bytes<T>(bytes: u64, render: impl FnOnce() -> Result<T>) -> Result<T> {
    struct Restore(u64);
    impl Drop for Restore {
        fn drop(&mut self) {
            RETAINED.set(self.0);
        }
    }
    check_bytes(bytes)?;
    let previous = RETAINED.get();
    let _restore = Restore(previous);
    RETAINED.set(previous + bytes);
    render()
}

pub(crate) fn budget() -> Result<u64> {
    Ok(configured_budget()?.saturating_sub(RETAINED.get()))
}

fn configured_budget() -> Result<u64> {
    const MIB: u64 = 1024 * 1024;
    let Some(value) = setting("OPENRETOUCH_MEMORY_MIB") else {
        return Ok(3072 * MIB);
    };
    value
        .to_str()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| (64..=65_536).contains(value))
        .map(|value| value * MIB)
        .ok_or_else(|| Error::argument("OPENRETOUCH_MEMORY_MIB must be 64–65536"))
}

pub(crate) fn cache_limit() -> Result<Option<u64>> {
    Ok(Some(
        storage_limit("OPENRETOUCH_CACHE_MIB")?
            .unwrap_or(crate::cache::CACHE_LIMIT)
            .min(crate::cache::CACHE_LIMIT),
    ))
}

pub(crate) fn review_cache_limit() -> Result<u64> {
    if cache_limit()? == Some(0) {
        return Ok(0);
    }
    Ok(storage_limit("OPENRETOUCH_REVIEW_CACHE_MIB")?.unwrap_or(crate::cache::CACHE_LIMIT))
}

pub(crate) fn inspection_limit() -> Result<u64> {
    Ok(storage_limit("OPENRETOUCH_INSPECTION_MIB")?.unwrap_or(crate::cache::CACHE_LIMIT))
}

pub(crate) fn stage_limit() -> Result<Option<u64>> {
    storage_limit("OPENRETOUCH_STAGE_MIB")
}

fn storage_limit(name: &str) -> Result<Option<u64>> {
    setting(name)
        .map(|value| {
            value
                .to_str()
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|v| *v <= 1_048_576)
                .map(|v| v * 1024 * 1024)
                .ok_or_else(|| {
                    Error::new(
                        ErrorCode::InvalidArgument,
                        format!("{name} must be 0–1048576"),
                    )
                })
        })
        .transpose()
}

pub(crate) fn check_pixels(width: u32, height: u32, bytes_per_pixel: u64) -> Result<()> {
    check_bytes((u64::from(width) * u64::from(height)).saturating_mul(bytes_per_pixel))
}

pub(crate) fn check_bytes(estimate: u64) -> Result<()> {
    check_budget(estimate, budget()?)
}

pub(crate) fn check_budget(estimate: u64, budget: u64) -> Result<()> {
    if estimate > budget {
        return Err(Error::new(
            ErrorCode::Unsupported,
            format!(
                "estimated raster memory {estimate} bytes exceeds the configured budget of {budget} bytes"
            ),
        ));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub(crate) fn resident_process_group(group: u32) -> u64 {
    const PROC_PGRP_ONLY: u32 = 2;
    let mut pids = [0_i32; 32];
    let available = unsafe {
        libc::proc_listpids(
            PROC_PGRP_ONLY,
            group,
            pids.as_mut_ptr().cast(),
            std::mem::size_of_val(&pids) as i32,
        )
    };
    let count = (available.max(0) as usize / std::mem::size_of::<i32>()).min(pids.len());
    pids[..count]
        .iter()
        .filter(|&&pid| pid > 0)
        .fold(0_u64, |total, &pid| {
            let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::uninit();
            let success = unsafe {
                libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, info.as_mut_ptr().cast())
            } == 0;
            if success {
                total.saturating_add(unsafe { info.assume_init() }.ri_resident_size)
            } else {
                total
            }
        })
}

#[cfg(target_os = "macos")]
pub(crate) fn stop_process_group(group: u32, child: &mut std::process::Child) {
    unsafe {
        libc::kill(-(group as i32), libc::SIGKILL);
    }
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixtures_start_with_default_resource_limits() {
        assert_eq!(budget().unwrap(), 3072 * 1024 * 1024);
        assert_eq!(cache_limit().unwrap(), Some(crate::cache::CACHE_LIMIT));
        assert_eq!(review_cache_limit().unwrap(), crate::cache::CACHE_LIMIT);
        assert_eq!(inspection_limit().unwrap(), crate::cache::CACHE_LIMIT);
        assert_eq!(stage_limit().unwrap(), None);
    }
}
