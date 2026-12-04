mod common;

use common::{as_path, cli, decode, ok};
use serde_json::json;
use std::fs;

#[test]
fn skill_install_writes_the_bundled_skill_in_the_current_directory() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let project = root.join("working folder");
    fs::create_dir(&project).unwrap();
    let destination = project.join(".agents/skills/photo-retoucher/SKILL.md");
    let bundle = include_str!("../../../skills/photo-retoucher/SKILL.md");

    for _ in 0..2 {
        let response = decode(
            cli()
                .current_dir(&project)
                .args(["--json", "skill", "install"])
                .output()
                .unwrap(),
            0,
        );
        assert_eq!(response["result"]["kind"], "saved_path");
        assert_eq!(response["result"]["data"], as_path(&destination));
        assert_eq!(fs::read_to_string(&destination).unwrap(), bundle);
    }
    assert!(!root.join(".agents").exists());
}

#[test]
fn skill_install_for_claude_preserves_a_custom_skill_until_forced() {
    let folder = tempfile::tempdir().unwrap();
    let destination = folder
        .path()
        .join(".claude/skills/photo-retoucher/SKILL.md");
    let mut install = cli();
    install
        .current_dir(folder.path())
        .args(["--json", "skill", "install", "--agent", "claude"]);

    decode(install.output().unwrap(), 0);
    assert!(destination.is_file());
    assert!(!folder.path().join(".agents").exists());
    fs::write(&destination, "custom skill").unwrap();

    let collision = decode(install.output().unwrap(), 4);
    assert_eq!(collision["error"]["code"], "output_collision");
    assert_eq!(fs::read_to_string(&destination).unwrap(), "custom skill");

    decode(install.arg("--force").output().unwrap(), 0);
    assert_eq!(
        fs::read_to_string(&destination).unwrap(),
        include_str!("../../../skills/photo-retoucher/SKILL.md")
    );
}

#[cfg(unix)]
#[test]
fn skill_install_rejects_a_symlinked_agent_directory() {
    let project = tempfile::tempdir().unwrap();
    let external = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(external.path(), project.path().join(".agents")).unwrap();

    let collision = decode(
        cli()
            .current_dir(project.path())
            .args(["--json", "skill", "install"])
            .output()
            .unwrap(),
        4,
    );
    assert_eq!(collision["error"]["code"], "output_collision");
    assert!(!external.path().join("skills").exists());
}

#[test]
fn scoped_schema_keeps_reachable_definitions_and_omits_unrequested_variants() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("unused.orp");
    let full = ok(&project, &["schema", "photographic"]);
    let single = ok(&project, &["schema", "photographic", "--variant", "curve"]);
    assert_eq!(single["oneOf"].as_array().unwrap().len(), 1);
    assert_eq!(
        single["oneOf"][0]["properties"]["operator"]["const"],
        "curve"
    );
    assert!(single["$defs"]["CurvePoint"].is_object());
    assert!(full["oneOf"].as_array().unwrap().len() > 1);
    assert!(single.to_string().len() * 2 < full.to_string().len());
    let available = ok(&project, &["capabilities", "--category", "regions"]);
    assert!(
        available["details"]["regions"]
            .as_array()
            .unwrap()
            .contains(&json!("neck"))
    );
}

#[test]
fn json_help_version_and_parse_errors_use_one_envelope() {
    for (arguments, kind) in [
        (vec!["--help", "--json"], "help"),
        (vec!["inspect", "--version", "--json"], "version"),
    ] {
        let response = decode(cli().args(arguments).output().unwrap(), 0);
        assert_eq!(response["schema_version"], 1);
        assert_eq!(response["result"]["kind"], kind);
    }
    let response = decode(
        cli()
            .args(["inspect", "absent", "--json"])
            .output()
            .unwrap(),
        2,
    );
    assert_eq!(response["status"], "error");
    assert_eq!(response["error"]["code"], "invalid_argument");

    let literal = cli().args(["import", "--", "--json"]).output().unwrap();
    assert_eq!(literal.status.code(), Some(2));
    assert!(literal.stdout.is_empty());
    assert!(String::from_utf8_lossy(&literal.stderr).contains("provide --project"));
}

#[test]
fn advertised_top_level_commands_have_json_help() {
    let report = decode(
        cli()
            .args(["capabilities", "--details", "--json"])
            .output()
            .unwrap(),
        0,
    );
    for command in report["result"]["data"]["commands"].as_array().unwrap() {
        let command = command.as_str().unwrap();
        let response = decode(
            cli().args([command, "--help", "--json"]).output().unwrap(),
            0,
        );
        assert_eq!(response["result"]["kind"], "help", "{command}");
    }
}
