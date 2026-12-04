use std::{
    io::{ErrorKind, Read},
    os::unix::process::CommandExt,
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};

use crate::{Error, ErrorCode, Result};

pub(crate) fn capture(
    command: &mut Command,
    name: &str,
    timeout: Duration,
    maximum_bytes: usize,
    mut check: impl FnMut(u32) -> Result<()>,
) -> Result<Output> {
    let start = Instant::now();
    let mut child = command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let result = (|| {
        fcntl_setfl(
            &stdout,
            fcntl_getfl(&stdout).map_err(std::io::Error::from)? | OFlags::NONBLOCK,
        )
        .map_err(std::io::Error::from)?;
        fcntl_setfl(
            &stderr,
            fcntl_getfl(&stderr).map_err(std::io::Error::from)? | OFlags::NONBLOCK,
        )
        .map_err(std::io::Error::from)?;
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut status = None;
        loop {
            let out_closed = drain(&mut stdout, &mut out, name, maximum_bytes)?;
            let err_closed = drain(&mut stderr, &mut err, name, maximum_bytes)?;
            if status.is_none() {
                status = child.try_wait()?;
            }
            if let Some(status) = status
                && out_closed
                && err_closed
            {
                return Ok(Output {
                    status,
                    stdout: out,
                    stderr: err,
                });
            }
            if start.elapsed() >= timeout {
                return Err(Error::new(
                    ErrorCode::Unsupported,
                    format!("{name} exceeded its time limit"),
                ));
            }
            check(child.id())?;
            thread::sleep(Duration::from_millis(10));
        }
    })();
    if result.is_err() {
        // The worker and launchers it starts share the isolated process group.
        unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
        let _ = child.wait();
    }
    result
}

fn drain(reader: &mut impl Read, output: &mut Vec<u8>, name: &str, limit: usize) -> Result<bool> {
    let mut buffer = [0; 8 * 1024];
    // Alternate streams and revisit the deadline even when one producer is noisy.
    for _ in 0..16 {
        match reader.read(&mut buffer) {
            Ok(0) => return Ok(true),
            Ok(bytes) if bytes > limit.saturating_sub(output.len()) => {
                return Err(Error::new(
                    ErrorCode::Unsupported,
                    format!("{name} exceeded its diagnostic output limit"),
                ));
            }
            Ok(bytes) => output.extend_from_slice(&buffer[..bytes]),
            Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(false),
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_both_streams() {
        let output = capture(
            Command::new("sh").args(["-c", "printf out; printf err >&2"]),
            "test worker",
            Duration::from_secs(2),
            128,
            |_| Ok(()),
        )
        .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"out");
        assert_eq!(output.stderr, b"err");
    }

    #[test]
    fn stops_native_work_when_canceled() {
        let started = Instant::now();
        let mut ticks = 0;
        let canceled = capture(
            Command::new("sh").args(["-c", "sleep 30 & wait"]),
            "test worker",
            Duration::from_secs(2),
            128,
            |_| {
                ticks += 1;
                if ticks == 3 {
                    Err(Error::new(ErrorCode::Canceled, "test cancellation"))
                } else {
                    Ok(())
                }
            },
        )
        .unwrap_err();
        assert_eq!(canceled.code, ErrorCode::Canceled);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn stops_on_deadline_and_excess_output() {
        let timeout = capture(
            Command::new("sh").args(["-c", "sleep 30 & wait"]),
            "test worker",
            Duration::from_millis(40),
            128,
            |_| Ok(()),
        )
        .unwrap_err();
        assert!(timeout.message.contains("time limit"));
        let overflow = capture(
            Command::new("sh").args(["-c", "printf '%0160d' 0"]),
            "test worker",
            Duration::from_secs(2),
            128,
            |_| Ok(()),
        )
        .unwrap_err();
        assert!(overflow.message.contains("output limit"));
    }
}
