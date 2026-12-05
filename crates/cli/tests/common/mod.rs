#![allow(dead_code)]

use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

pub fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_openretouch"))
}

pub fn command(project: &Path) -> Command {
    let mut command = cli();
    command.env("OPENRETOUCH_CACHE_DIR", cache_dir(project));
    command.arg("--json").arg("--project").arg(project);
    command
}

pub fn decode(output: Output, status: i32) -> Value {
    assert_eq!(
        output.status.code(),
        Some(status),
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    serde_json::from_slice(&output.stdout).unwrap()
}

pub fn invoke(project: &Path, args: &[&str], status: i32) -> Value {
    decode(command(project).args(args).output().unwrap(), status)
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
