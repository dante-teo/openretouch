mod common;
use common::{BoundedOutput, as_path, as_str, cache_dir, cli, command, decode, invoke, ok};
use std::{fs, path::Path};

#[test]
fn skill_show_matches_repeatable_install_in_the_current_directory() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let project = root.join("working folder");
    fs::create_dir(&project).unwrap();
    let mut command = cli(&project);
    command.args(["skill", "show"]);

    let output = command.bounded_output().unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let markdown = String::from_utf8(output.stdout).unwrap();
    assert!(markdown.starts_with("---\nname: photo-retoucher\n"));

    let response = decode(command.arg("--json").bounded_output().unwrap(), 0);
    assert_eq!(response["result"]["kind"], "skill");
    assert_eq!(response["result"]["data"], markdown);
    assert_eq!(fs::read_dir(&project).unwrap().count(), 0);

    let destination = project.join(".agents/skills/photo-retoucher/SKILL.md");
    let index = ok(&project.join("unused.json"), &["capabilities"]);

    for _ in 0..2 {
        let response = decode(
            cli(&project)
                .args(["--json", "skill", "install"])
                .bounded_output()
                .unwrap(),
            0,
        );
        assert_eq!(response["result"]["kind"], "saved_path");
        assert_eq!(response["result"]["data"], as_path(&destination));
        assert_eq!(fs::read_to_string(&destination).unwrap(), markdown);
    }
    assert!(markdown.starts_with("---\nname: photo-retoucher\ndescription: "));
    assert!(markdown.contains("\n# Photo Retoucher\n\n```sh\nopenretouch --help\n"));
    for shortcut in ["category_query", "schema_query"] {
        let query = index[shortcut].as_str().unwrap();
        assert!(
            markdown
                .lines()
                .any(|line| line == format!("openretouch {query}"))
        );
    }
    assert!(!root.join(".agents").exists());
}

#[test]
fn skill_install_for_claude_preserves_a_custom_skill_until_forced() {
    let folder = tempfile::tempdir().unwrap();
    let destination = folder
        .path()
        .join(".claude/skills/photo-retoucher/SKILL.md");
    let mut install = cli(folder.path());
    install.args(["--json", "skill", "install", "--agent", "claude"]);

    decode(install.bounded_output().unwrap(), 0);
    let generated = fs::read_to_string(&destination).unwrap();
    assert!(!folder.path().join(".agents").exists());
    fs::write(&destination, "custom skill").unwrap();

    let collision = decode(install.bounded_output().unwrap(), 4);
    assert_eq!(collision["error"]["code"], "output_collision");
    assert_eq!(fs::read_to_string(&destination).unwrap(), "custom skill");

    decode(install.arg("--force").bounded_output().unwrap(), 0);
    assert_eq!(fs::read_to_string(&destination).unwrap(), generated);
}

#[cfg(unix)]
#[test]
fn skill_install_rejects_a_symlinked_agent_directory() {
    let project = tempfile::tempdir().unwrap();
    let external = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(external.path(), project.path().join(".agents")).unwrap();

    let collision = decode(
        cli(project.path())
            .args(["--json", "skill", "install"])
            .bounded_output()
            .unwrap(),
        4,
    );
    assert_eq!(collision["error"]["code"], "output_collision");
    assert!(!external.path().join("skills").exists());
}

#[test]
fn json_help_version_and_parse_errors_use_one_envelope() {
    let dir = tempfile::tempdir().unwrap();
    for (arguments, kind) in [
        (vec!["--help", "--json"], "help"),
        (vec!["inspect", "--version", "--json"], "version"),
    ] {
        let response = decode(cli(dir.path()).args(arguments).bounded_output().unwrap(), 0);
        assert_eq!(response["schema_version"], 1);
        assert_eq!(response["result"]["kind"], kind);
    }
    let response = decode(
        cli(dir.path())
            .args(["inspect", "absent", "--json"])
            .bounded_output()
            .unwrap(),
        2,
    );
    assert_eq!(response["status"], "error");
    assert_eq!(response["error"]["code"], "invalid_argument");

    let literal = cli(dir.path())
        .args(["import", "--", "--json"])
        .bounded_output()
        .unwrap();
    assert_eq!(literal.status.code(), Some(2));
    assert!(literal.stdout.is_empty());
    assert!(String::from_utf8_lossy(&literal.stderr).contains("provide --project"));
}

#[test]
fn hdr_png_signaling_cannot_enter_the_sdr_pipeline() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("hdr.png");
    image::RgbImage::from_pixel(4, 3, image::Rgb([80, 100, 160]))
        .save(&target)
        .unwrap();
    let mut png = fs::read(&target).unwrap();
    let cicp = [
        0, 0, 0, 4, b'c', b'I', b'C', b'P', 9, 16, 0, 1, 77, 35, 35, 254,
    ];
    png.splice(33..33, cicp);
    fs::write(&target, png).unwrap();
    let project = dir.path().join("hdr.json");
    ok(&project, &["project", "create"]);
    let rejected = invoke(&project, &["import", as_path(&target)], 5);
    assert_eq!(rejected["error"]["code"], "unsupported");
    assert_eq!(ok(&project, &["project", "info"])["photos"], 0);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn fast_doctor_checks_worker_pixels_and_reports_compilation_failure() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let missing = decode(
        cli(root)
            .args(["doctor", "--fast", "--json"])
            .bounded_output()
            .unwrap(),
        5,
    );
    let message = missing["error"]["message"].as_str().unwrap();
    for key in ["WORKER", "MODEL", "RUNTIME"] {
        assert!(message.contains(&format!("OPENRETOUCH_UPSCALE_{key}")));
    }
    let worker = root.join("probe worker");
    fs::write(
        &worker,
        r#"#!/bin/sh
set -eu
test "$OPENRETOUCH_FAST_PROBE" = 1
echo 'provider: CPU'
echo 'fast: ONNX model loading (Core ML)'
if test -f fail; then
  echo 'Failed to create a working directory' >&2
  exit 1
fi
if test -f truncated; then
  cp "$3" "$4"
  exit 0
fi
cat "$3" "$3" "$3" "$3" > "$4"
echo '[1,1]' > "$OPENRETOUCH_UPSCALE_PROGRESS"
"#,
    )
    .unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    let mut cmd = cli(root);
    cmd.args(["--json", "doctor", "--fast"])
        .env("OPENRETOUCH_UPSCALE_WORKER", &worker)
        .env("OPENRETOUCH_UPSCALE_MODEL", &worker)
        .env("OPENRETOUCH_UPSCALE_RUNTIME", &worker);
    let result = decode(cmd.bounded_output().unwrap(), 0);
    let data = &result["result"]["data"];
    assert_eq!(data["provider"], "CPU");
    assert_eq!(data["tile_progress"], true);
    fs::write(root.join("truncated"), "").unwrap();
    let result = decode(cmd.bounded_output().unwrap(), 5);
    assert!(
        result["error"]["message"]
            .as_str()
            .unwrap()
            .contains("pixels")
    );
    fs::write(root.join("fail"), "").unwrap();
    let result = decode(cmd.bounded_output().unwrap(), 5);
    let message = result["error"]["message"].as_str().unwrap();
    assert!(message.contains("model loading") && message.contains("sandbox"));
}

#[cfg(unix)]
#[test]
fn blocked_cli_is_terminated_and_reaped() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.json");
    ok(&project, &["project", "create"]);
    let source = dir.path().join("source.png");
    image::RgbImage::new(4, 3).save(&source).unwrap();
    let gate = fs::File::open(&project).unwrap();
    gate.try_lock().unwrap();
    let mut child =
        common::Running::start(command(&project).args(["import", as_path(&source)])).unwrap();
    let temp = child.temp_path().to_owned();
    child
        .wait_until("workspace", |root| {
            fs::read_dir(root)
                .unwrap()
                .flatten()
                .any(|w| w.path().join("originals").is_dir())
        })
        .unwrap();
    let pid = child.id();
    let err = child.finish(std::time::Duration::ZERO).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    assert!(!temp.exists());
    assert!(err.to_string().contains("import"));
    assert!(err.to_string().contains(&format!("pid {pid}")));
    assert_eq!(
        unsafe { libc::waitpid(pid as i32, std::ptr::null_mut(), libc::WNOHANG) },
        -1
    );
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ECHILD)
    );
    drop(gate);
    assert_eq!(ok(&project, &["project", "info"])["photos"], 0);
}

#[cfg(any(target_vendor = "apple", target_os = "linux"))]
#[test]
fn separate_fixture_roots_keep_their_cache_and_outputs() {
    let roots = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let setup = |root: &Path, shade| {
        let project = root.join("project.json");
        let source = root.join("source.png");
        image::RgbImage::from_pixel(12, 12, image::Rgb([shade; 3]))
            .save(&source)
            .unwrap();
        ok(&project, &["project", "create"]);
        let imported = ok(&project, &["import", as_path(&source)]);
        ok(
            &project,
            &[
                "inspect",
                "image",
                as_str(&imported[0]["short_id"]),
                "-o",
                as_path(&root.join("preview.png")),
            ],
        );
        (cache_dir(&project), root.join("preview.png"))
    };
    let (cache_a, output_a) = setup(roots[0].path(), 24);
    let (cache_b, output_b) = setup(roots[1].path(), 98);
    let pixels_b = fs::read(&output_b).unwrap();
    assert_ne!(fs::read(&output_a).unwrap(), pixels_b);
    fs::remove_file(output_a).unwrap();
    fs::remove_dir_all(cache_a).unwrap();
    assert!(cache_b.is_dir());
    assert_eq!(fs::read(output_b).unwrap(), pixels_b);
}
