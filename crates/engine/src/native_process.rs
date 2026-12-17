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
    check: impl FnMut(u32) -> Result<()>,
) -> Result<Output> {
    let start = Instant::now();
    capture_with_elapsed(command, name, timeout, maximum_bytes, check, || {
        start.elapsed()
    })
}

fn capture_with_elapsed(
    command: &mut Command,
    name: &str,
    timeout: Duration,
    maximum_bytes: usize,
    mut check: impl FnMut(u32) -> Result<()>,
    elapsed: impl Fn() -> Duration,
) -> Result<Output> {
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
            if elapsed() >= timeout {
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

    // Hang guard only; elapsed wall time is not a correctness assertion.
    const WATCHDOG: Duration = Duration::from_secs(60);

    #[test]
    #[ignore = "integration: native process groups"]
    fn captures_both_streams() {
        let output = capture(
            Command::new("sh").args(["-c", "printf out; printf err >&2"]),
            "test worker",
            WATCHDOG,
            128,
            |_| Ok(()),
        )
        .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"out");
        assert_eq!(output.stderr, b"err");
    }

    #[test]
    #[ignore = "integration: native process groups"]
    fn stops_native_work_when_canceled() {
        let error = stop_blocked_worker(true);
        assert_eq!(error.code, ErrorCode::Canceled, "{error}");
    }

    #[test]
    #[ignore = "integration: native process groups"]
    fn stops_at_controlled_deadline() {
        let error = stop_blocked_worker(false);
        assert_eq!(error.code, ErrorCode::Unsupported, "{error}");
        assert_eq!(error.message, "test worker exceeded its time limit");
    }

    fn stop_blocked_worker(cancel: bool) -> Error {
        use std::{
            cell::Cell,
            io::Write,
            net::Shutdown,
            os::{fd::AsRawFd, unix::net::UnixStream},
            sync::mpsc,
        };

        let (mut controller, worker) = UnixStream::pair().unwrap();
        controller.set_read_timeout(Some(WATCHDOG)).unwrap();
        let mut command = Command::new("sh");
        // Start the descendant only after the controller releases startup.
        // Both shells retain the socket; closing the controller also unblocks
        // the descendant if a termination assertion fails.
        command.args([
            "-c",
            "exec 3<&0; read -r start || exit 1; (printf R >&3; read -r release <&3) & wait",
        ]);
        unsafe {
            command.pre_exec(move || {
                if libc::dup2(worker.as_raw_fd(), 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let deadline = Duration::from_secs(1);
        let now = Cell::new(Duration::ZERO);
        // Independent of capture polling: EOF releases either shell read, even
        // if capture never calls check or advances the simulated clock.
        let release = controller.try_clone().unwrap();
        let (done, finished) = mpsc::channel::<()>();
        let guard = thread::spawn(move || {
            if finished.recv_timeout(WATCHDOG) == Err(mpsc::RecvTimeoutError::Timeout) {
                release.shutdown(Shutdown::Write).unwrap();
                return false;
            }
            true
        });
        let mut started = false;
        let mut ready = false;
        let result = capture_with_elapsed(
            &mut command,
            "test worker",
            deadline,
            128,
            |_| {
                if ready {
                    return Err(Error::new(
                        ErrorCode::Internal,
                        "missed controlled deadline",
                    ));
                }
                if !started {
                    // Cancellation is clear. Allow work to continue; only the
                    // descendant's readiness signal requests a later stop.
                    controller.write_all(b"start\n")?;
                    started = true;
                    return Ok(());
                }
                let mut signal = [0];
                controller.read_exact(&mut signal).map_err(|e| {
                    Error::new(
                        ErrorCode::Io,
                        format!("waiting for descendant readiness: {e}"),
                    )
                })?;
                if &signal != b"R" {
                    return Err(Error::new(
                        ErrorCode::Internal,
                        "unexpected descendant readiness byte",
                    ));
                }
                ready = true;
                if cancel {
                    Err(Error::new(ErrorCode::Canceled, "test cancellation"))
                } else {
                    now.set(deadline);
                    Ok(())
                }
            },
            || now.get(),
        );
        drop(command); // release the pre_exec closure's copy of the worker socket
        drop(done);
        assert!(guard.join().unwrap(), "watchdog released blocked worker");
        let error = result.unwrap_err();
        assert!(ready, "worker failed before descendant readiness: {error}");
        assert_eq!(
            controller
                .read(&mut [0])
                .expect("waiting for worker and descendant to close their socket"),
            0
        );
        error
    }

    #[test]
    #[ignore = "integration: native process groups"]
    fn stops_on_excess_output() {
        let overflow = capture(
            Command::new("sh").args(["-c", "printf '%0160d' 0"]),
            "test worker",
            WATCHDOG,
            128,
            |_| Ok(()),
        )
        .unwrap_err();
        assert!(overflow.message.contains("output limit"));
    }
}
