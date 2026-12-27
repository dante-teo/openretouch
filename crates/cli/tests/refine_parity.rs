#![cfg(all(feature = "e2e", target_os = "macos"))]
mod common;
use common::{BoundedOutput, as_path, as_str, command, decode, json_file, ok};
use serde_json::json;
use std::{fs, path::PathBuf};

#[test]
#[ignore = "requires local portrait pairs, FaceMesh and ImageMagick"]
fn refine_export_parity() {
    let root = PathBuf::from(std::env::var_os("PORTRAIT_CASES").unwrap())
        .canonicalize()
        .unwrap();
    let output = PathBuf::from(std::env::var_os("PORTRAIT_RESULTS").unwrap());
    fs::create_dir(&output).unwrap();
    let output = output.canonicalize().unwrap();
    let mut cases: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.join("refined.png").is_file())
        .collect();
    cases.sort();
    assert!(!cases.is_empty());
    let mut total = 0;
    for dir in cases {
        let case = dir.file_name().unwrap();
        let dest = output.join(case);
        fs::create_dir(&dest).unwrap();
        let work = tempfile::tempdir_in(&dest).unwrap();
        let project = &work.path().join("edit.json");
        let request = work.path().join("request.json");
        ok(project, &["project", "create"]);
        let imported = ok(
            project,
            &["import", "--copy", as_path(&dir.join("quality.png"))],
        );
        json_file(&request, json!({"photo":imported[0]["short_id"],"stage":0}));
        let prep = ok(project, &["external", "prepare", as_path(&request)]);
        json_file(
            &request,
            json!({"preparation":prep["id"],"path":dir.join("imagegen.png"),"portrait":true}),
        );
        let candidate = ok(project, &["external", "import", as_path(&request)]);
        json_file(
            &request,
            json!({"preparation":prep["id"],"candidate":candidate["id"],"landmarks":{"type":"face_mesh"}}),
        );
        let response = decode(
            command(project)
                .args(["external", "portrait", as_path(&request)])
                .env(
                    "OPENRETOUCH_REFINE_PYTHON",
                    std::env::var_os("FACE_PYTHON").unwrap(),
                )
                .bounded_output()
                .unwrap(),
            0,
        );
        let review = &response["result"]["data"];
        json_file(&dest.join("review.json"), review.clone());
        let result = ok(
            project,
            &[
                "external",
                "accept-portrait",
                as_str(&prep["id"]),
                as_str(&review["id"]),
            ],
        );
        let file = dest.join("native.png");
        ok(
            project,
            &[
                "export",
                as_str(&result["short_id"]),
                "--bits",
                "8",
                "-o",
                as_path(&file),
            ],
        );
        ok(project, &["project", "validate"]);
        let expected = image::open(dir.join("refined.png")).unwrap().into_rgb8();
        let actual = image::open(file).unwrap().into_rgb8();
        assert_eq!(expected.dimensions(), actual.dimensions());
        let changed = expected
            .pixels()
            .zip(actual.pixels())
            .filter(|(a, b)| a != b)
            .count();
        let diff = expected
            .as_raw()
            .iter()
            .zip(actual.as_raw())
            .map(|(a, b)| a.abs_diff(*b));
        let max = diff.clone().max().unwrap();
        let mae = diff.map(u64::from).sum::<u64>() as f64 / actual.len() as f64;
        println!(
            "{case:?} {}x{} changed={changed} max={max} mae={mae}",
            actual.width(),
            actual.height()
        );
        total += changed;
    }
    assert_eq!(total, 0);
}
