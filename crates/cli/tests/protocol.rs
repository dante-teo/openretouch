mod common;
use common::BoundedOutput;

use common::{as_path, cli, decode, ok};
use serde_json::json;
use std::fs;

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
    assert!(markdown.contains("\n```\n\n## Projects\n"));
    assert!(markdown.contains("## Migrating a legacy .orp folder"));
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
fn capability_categories_advertise_working_commands_and_schemas() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("unused.json");
    let index = ok(&project, &["capabilities"]);
    let details = decode(
        cli(directory.path())
            .args(["capabilities", "--details", "--json"])
            .bounded_output()
            .unwrap(),
        0,
    );
    let mut help = std::collections::BTreeSet::new();
    let mut schemas = std::collections::BTreeSet::new();
    for command in details["result"]["data"]["commands"].as_array().unwrap() {
        help.insert(vec![command.as_str().unwrap().to_owned()]);
    }
    let categories = index["categories"].as_array().unwrap();
    assert!(categories.contains(&json!("regions")));
    for category in categories {
        let category = category.as_str().unwrap();
        let report = ok(&project, &["capabilities", "--category", category]);
        assert_eq!(report["category"], category);
        if category == "regions" {
            assert!(
                report["details"]["regions"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("neck"))
            );
        }
        for workflow in report["workflows"].as_array().unwrap() {
            help.insert(
                workflow
                    .as_str()
                    .unwrap()
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect(),
            );
        }
        for contract in report["schemas"].as_array().unwrap() {
            schemas.insert(contract.as_str().unwrap().to_owned());
        }
    }
    for command in help {
        let output = cli(directory.path())
            .args(&command)
            .args(["--help", "--json"])
            .bounded_output()
            .unwrap();
        assert_eq!(decode(output, 0)["result"]["kind"], "help", "{command:?}");
    }
    assert!(schemas.contains("photographic"));
    for contract in schemas {
        let full = ok(&project, &["schema", &contract]);
        assert!(full["$schema"].is_string(), "{contract}");
        if contract == "photographic" {
            let single = ok(&project, &["schema", "photographic", "--variant", "curve"]);
            assert_eq!(single["oneOf"].as_array().unwrap().len(), 1);
            assert_eq!(
                single["oneOf"][0]["properties"]["operator"]["const"],
                "curve"
            );
            assert!(single["$defs"]["CurvePoint"].is_object());
            assert!(full["oneOf"].as_array().unwrap().len() > 1);
            assert!(single.to_string().len() * 2 < full.to_string().len());
        }
    }
}
