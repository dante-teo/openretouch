mod common;

use common::{as_path, cli, decode, ok};
use serde_json::json;
use std::fs;

#[test]
fn skill_show_prints_the_installable_skill_without_writing_files() {
    let folder = tempfile::tempdir().unwrap();
    let mut command = cli();
    command.current_dir(folder.path()).args(["skill", "show"]);

    let output = command.output().unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let markdown = String::from_utf8(output.stdout).unwrap();
    assert!(markdown.starts_with("---\nname: photo-retoucher\n"));

    let response = decode(command.arg("--json").output().unwrap(), 0);
    assert_eq!(response["result"]["kind"], "skill");
    assert_eq!(response["result"]["data"], markdown);
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);

    decode(
        cli()
            .current_dir(folder.path())
            .args(["--json", "skill", "install"])
            .output()
            .unwrap(),
        0,
    );
    let destination = folder
        .path()
        .join(".agents/skills/photo-retoucher/SKILL.md");
    assert_eq!(markdown, fs::read_to_string(destination).unwrap());
}

#[test]
fn skill_install_writes_discovery_in_the_current_directory() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let project = root.join("working folder");
    fs::create_dir(&project).unwrap();
    let destination = project.join(".agents/skills/photo-retoucher/SKILL.md");
    let index = ok(&project.join("unused.json"), &["capabilities"]);
    let mut first_install = None;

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
        let contents = fs::read_to_string(&destination).unwrap();
        assert!(contents.starts_with("---\nname: photo-retoucher\ndescription: "));
        assert!(contents.contains("\n# Photo Retoucher\n\n```sh\nopenretouch --help\n"));
        assert!(contents.contains("\n```\n\n## Projects\n"));
        assert!(contents.contains("## Migrating a legacy .orp folder"));
        for shortcut in ["category_query", "schema_query"] {
            let query = index[shortcut].as_str().unwrap();
            assert!(
                contents
                    .lines()
                    .any(|line| line == format!("openretouch {query}"))
            );
        }
        let first = first_install.get_or_insert_with(|| contents.clone());
        assert_eq!(&contents, first);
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
    let generated = fs::read_to_string(&destination).unwrap();
    assert!(!folder.path().join(".agents").exists());
    fs::write(&destination, "custom skill").unwrap();

    let collision = decode(install.output().unwrap(), 4);
    assert_eq!(collision["error"]["code"], "output_collision");
    assert_eq!(fs::read_to_string(&destination).unwrap(), "custom skill");

    decode(install.arg("--force").output().unwrap(), 0);
    assert_eq!(fs::read_to_string(&destination).unwrap(), generated);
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
    let project = dir.path().join("unused.json");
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
fn capability_categories_advertise_working_commands_and_schemas() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("unused.json");
    let index = ok(&project, &["capabilities"]);
    for category in index["categories"].as_array().unwrap() {
        let category = category.as_str().unwrap();
        let report = ok(&project, &["capabilities", "--category", category]);
        assert_eq!(report["category"], category);

        for workflow in report["workflows"].as_array().unwrap() {
            let workflow = workflow.as_str().unwrap();
            let help = cli()
                .args(workflow.split_whitespace())
                .args(["--help", "--json"])
                .output()
                .unwrap();
            let envelope = decode(help, 0);
            assert_eq!(envelope["result"]["kind"], "help", "{workflow}");
        }

        for contract in report["schemas"].as_array().unwrap() {
            let contract = contract.as_str().unwrap();
            let schema = ok(&project, &["schema", contract]);
            assert!(schema["$schema"].is_string(), "{contract}");
        }
    }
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
