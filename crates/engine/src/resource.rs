use crate::{Error, ErrorCode, Result};

pub(crate) fn budget() -> Result<u64> {
    const MIB: u64 = 1024 * 1024;
    let Some(value) = std::env::var_os("OPENRETOUCH_MEMORY_MIB") else {
        return Ok(3072 * MIB);
    };
    value
        .to_str()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| (64..=65_536).contains(value))
        .map(|value| value * MIB)
        .ok_or_else(|| {
            Error::new(
                ErrorCode::InvalidArgument,
                "OPENRETOUCH_MEMORY_MIB must be 64–65536",
            )
        })
}

pub(crate) fn check_pixels(width: u32, height: u32, bytes_per_pixel: u64) -> Result<()> {
    check_bytes(u64::from(width) * u64::from(height) * bytes_per_pixel)
}

pub(crate) fn check_bytes(estimate: u64) -> Result<()> {
    let budget = budget()?;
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
