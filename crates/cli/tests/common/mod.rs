#![allow(dead_code)]

use serde_json::Value;
use std::{
    fs,
    io::{self, Read, Seek},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::Duration,
};
use wait_timeout::ChildExt;

pub fn cli(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_openretouch"));
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("OPENRETOUCH_")
        {
            cmd.env_remove(key);
        }
    }
    // Workers start fresh process groups, but remain in the CLI session.
    #[cfg(unix)]
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(&mut cmd, || {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    // An explicit non-file also disables installed sibling/default worker discovery.
    cmd.current_dir(root)
        .env("OPENRETOUCH_CACHE_DIR", root.join(".openretouch-cache"))
        .env("RAYON_NUM_THREADS", "2")
        .env("OPENRETOUCH_UPSCALE_WORKER", root)
        .env("OPENRETOUCH_RAWTHERAPEE", root);
    cmd
}

pub fn command(project: &Path) -> Command {
    let mut command = cli(project.parent().unwrap());
    command.arg("--json").arg("--project").arg(project);
    command
}

// Files cannot fill a pipe while the parent is starting or waiting for the peer.
pub(crate) struct Running {
    child: Option<Child>,
    temp: tempfile::TempDir,
    stdout: fs::File,
    stderr: fs::File,
    label: String,
}
impl Running {
    pub(crate) fn start(cmd: &mut Command) -> io::Result<Self> {
        let stdout = tempfile::tempfile()?;
        let stderr = tempfile::tempfile()?;
        let label = format!(
            "{:?} {:?}",
            cmd.get_program(),
            cmd.get_args().collect::<Vec<_>>()
        );
        let temp = tempfile::tempdir_in(cmd.get_current_dir().expect("fixture root"))?;
        for key in ["TMPDIR", "TMP", "TEMP"] {
            cmd.env(key, temp.path());
        }
        let child = cmd
            .stdin(Stdio::null())
            .stdout(stdout.try_clone()?)
            .stderr(stderr.try_clone()?)
            .spawn()?;
        Ok(Self {
            child: Some(child),
            temp,
            stdout,
            stderr,
            label,
        })
    }
    pub(crate) fn id(&self) -> u32 {
        self.child.as_ref().unwrap().id()
    }
    pub fn temp_path(&self) -> &Path {
        self.temp.path()
    }
    pub fn wait_until(
        &mut self,
        state: &str,
        mut ready: impl FnMut(&Path) -> bool,
    ) -> io::Result<()> {
        let start = std::time::Instant::now();
        while !ready(self.temp.path()) {
            if let Some(status) = self.child.as_mut().unwrap().try_wait()? {
                return Err(io::Error::other(format!(
                    "{} exited {status} before {state}",
                    self.label
                )));
            }
            if start.elapsed() >= HANG_GUARD {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("{} never reached {state}", self.label),
                ));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }
    pub(crate) fn finish(mut self, limit: Duration) -> io::Result<Output> {
        let child = self.child.as_mut().unwrap();
        let status = child.wait_timeout(limit)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "{} (pid {}) did not exit within {limit:?}",
                    self.label,
                    child.id()
                ),
            )
        })?;
        self.child.take();
        fn bytes(mut f: &fs::File) -> io::Result<Vec<u8>> {
            f.rewind()?;
            let mut b = Vec::new();
            f.read_to_end(&mut b)?;
            Ok(b)
        }
        Ok(Output {
            status,
            stdout: bytes(&self.stdout)?,
            stderr: bytes(&self.stderr)?,
        })
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            #[cfg(unix)]
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            let _ = child.kill();
            let _ = child.wait();
            #[cfg(unix)]
            {
                // The CLI can no longer launch new workers. Look up members of
                // its private session rather than trusting worker-provided PIDs.
                let session = child.id() as i32;
                let list = Command::new("/bin/ps")
                    .args(["-A", "-o", "pid="])
                    .output()
                    .expect("list fixture processes");
                assert!(list.status.success(), "list fixture processes");
                for pid in String::from_utf8_lossy(&list.stdout)
                    .split_whitespace()
                    .filter_map(|p| p.parse::<i32>().ok())
                {
                    unsafe {
                        if libc::getsid(pid) == session {
                            let group = libc::getpgid(pid);
                            if group > 0 && libc::getsid(group) == session {
                                libc::kill(-group, libc::SIGKILL);
                            } else {
                                libc::kill(pid, libc::SIGKILL);
                            }
                        }
                    }
                }
            }
        }
    }
}
const HANG_GUARD: Duration = Duration::from_secs(180);
pub trait BoundedOutput {
    fn bounded_output(&mut self) -> io::Result<Output>;
}
impl BoundedOutput for Command {
    fn bounded_output(&mut self) -> io::Result<Output> {
        Running::start(self)?.finish(HANG_GUARD)
    }
}

pub fn competing(
    project: &Path,
    a: &mut Command,
    b: &mut Command,
    asset_dir: &str,
) -> io::Result<[Output; 2]> {
    // The JSON writer locks this inode before it can commit. Neither child
    // can publish its revision until both private workspaces contain the
    // expected published asset (not just an in-progress staging file).
    let gate = fs::File::open(project)?;
    gate.try_lock().map_err(io::Error::from)?;
    let mut first = Running::start(a)?;
    let mut second = Running::start(b)?;
    for child in [&mut first, &mut second] {
        child.wait_until(asset_dir, |root| {
            fs::read_dir(root).unwrap().flatten().any(|workspace| {
                fs::read_dir(workspace.path().join(asset_dir))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .any(|file| {
                        let name = file.file_name();
                        let name = name.to_string_lossy();
                        name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit())
                    })
            })
        })?;
    }
    drop(gate);
    let second = second.finish(HANG_GUARD)?;
    Ok([first.finish(HANG_GUARD)?, second])
}

pub fn decode(output: Output, status: i32) -> Value {
    assert_eq!(
        output.status.code(),
        Some(status),
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "unexpected CLI stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

pub fn invoke(project: &Path, args: &[&str], status: i32) -> Value {
    decode(
        command(project).args(args).bounded_output().unwrap(),
        status,
    )
}

pub fn ok(project: &Path, args: &[&str]) -> Value {
    invoke(project, args, 0)["result"]["data"].clone()
}
pub fn as_str(value: &Value) -> &str {
    value.as_str().unwrap()
}
pub fn as_path(value: &Path) -> &str {
    value.to_str().unwrap()
}

pub fn json_file(path: &Path, value: Value) {
    fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
}

pub fn cache_dir(project: &Path) -> PathBuf {
    project.parent().unwrap().join(".openretouch-cache")
}

pub fn extract_asset(project: &Path, asset: &str) -> PathBuf {
    let target = project.parent().unwrap().join("extracted").join(asset);
    if !target.exists() {
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        ok(
            project,
            &["project", "extract-asset", asset, as_path(&target)],
        );
    }
    target
}

pub fn set_asset(project: &Path, asset: &str, value: Option<Value>) -> Option<Value> {
    let mut document: Value = serde_json::from_slice(&fs::read(project).unwrap()).unwrap();
    let assets = document["assets"].as_object_mut().unwrap();
    let original = match value {
        Some(value) => assets.insert(asset.to_owned(), value),
        None => assets.remove(asset),
    };
    json_file(project, document);
    original
}
