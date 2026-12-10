mod common;

use std::{fs, path::Path};

use common::{as_path, as_str, invoke, json_file, ok};
use image::{ImageBuffer, Rgb};
use serde_json::{Value, json};

fn source(path: &Path, variant: u8) {
    ImageBuffer::from_fn(160, 96, |x, y| {
        if x >= 145 {
            Rgb([23_u8, 24, 25])
        } else if (28..70).contains(&x) && (25..62).contains(&y) {
            Rgb([239, 204, 180])
        } else {
            Rgb([195 + variant, 147, 120])
        }
    })
    .save(path)
    .unwrap();
}

fn rectangle(name: &str, x: u32, y: u32, width: u32, height: u32) -> Value {
    json!({"type":"selection", "name":name, "save_as":name, "definition":{
        "type":"rectangle", "rect":{"x":x,"y":y,"width":width,"height":height}
    }})
}

fn skin(name: &str, correction: &str, target: &str, reference: &str) -> Value {
    json!({
        "type":"edit","name":name, "masks":{"target":{"name":target}},
        "reference_mask":{"name":reference},
        "edit":{"action":"add","adjustment":{
            "type":"retouch","parameters":{"tool":"skin","correction":{"type":correction}}
        }}
    })
}

#[test]
fn batch_preflight_reports_one_small_glare_reference_and_keeps_the_project_bytes() {
    let folder = tempfile::tempdir().unwrap();
    let project = folder.path().join("session.json");
    let request = folder.path().join("request.json");
    ok(&project, &["project", "create"]);
    let paths = [0_u8, 1, 2, 3].map(|i| {
        let path = folder.path().join(format!("portrait-{i}.png"));
        source(&path, i);
        path
    });
    let photos = ok(
        &project,
        &[
            "import",
            as_path(&paths[0]),
            as_path(&paths[1]),
            as_path(&paths[2]),
            as_path(&paths[3]),
        ],
    );
    let photos = photos.as_array().unwrap();
    let targets = photos.iter().enumerate().map(|(i, photo)| {
        let reference = if i == 1 { rectangle("reference", 100, 10, 3, 2) } else { rectangle("reference", 100, 10, 12, 12) };
        json!({"photo":photo["short_id"], "expect_revision":photo["current_revision"], "steps":[
            reference, skin("shoulder glare", "glare_reduce", "target", "reference"),
            {"type":"edit","name":"finish","edit":{"action":"add","adjustment":{"type":"exposure","ev":0.1}}}
        ]})
    }).collect::<Vec<_>>();
    let mut input = json!({"targets":targets,"steps":[rectangle("target", 21, 18, 50, 48)]});
    json_file(&request, input.clone());
    let before = fs::read(&project).unwrap();
    let report = invoke(
        &project,
        &["op", "apply", as_path(&request), "--preflight"],
        4,
    );
    assert_eq!(report["result"]["kind"], "compound_preflight");
    let report = &report["result"]["data"];
    assert_eq!(report["ready"], false);
    let results = report["photos"].as_array().unwrap();
    assert_eq!(
        results
            .iter()
            .map(|p| p["ready"].as_bool().unwrap())
            .collect::<Vec<_>>(),
        [true, false, true, true]
    );
    let failed = &results[1];
    assert_eq!(failed["photo_id"], photos[1]["id"]);
    assert_eq!(failed["filename"], photos[1]["name"]);
    assert_eq!(failed["steps"][2]["step"], 2);
    assert_eq!(failed["steps"][2]["name"], "shoulder glare");
    assert_eq!(failed["steps"][2]["operation_type"], "glare_reduce");
    let failure = &failed["steps"][2]["failure"];
    assert_eq!(failure["sample_selection_name"], "reference");
    assert_eq!(failure["error"]["code"], "insufficient_skin_sample");
    let sample = &failure["error"]["context"]["skin_sample"];
    assert_eq!(
        sample["bounds"],
        json!({"x":100,"y":10,"width":3,"height":2})
    );
    assert_eq!(sample["eligible_pixels"], 6);
    assert_eq!(sample["minimum_pixels"], 16);
    assert_eq!(failed["steps"][3]["status"], "blocked");
    assert_eq!(failed["steps"][3]["depends_on"]["step"], 2);
    assert_eq!(fs::read(&project).unwrap(), before);

    input["targets"][1]["steps"][0] = rectangle("reference", 104, 13, 12, 12);
    json_file(&request, input);
    assert_eq!(
        ok(
            &project,
            &[
                "op",
                "apply",
                as_path(&request),
                "--preflight",
                "--request-id",
                "portrait-edit"
            ]
        )["ready"],
        true
    );
    assert_eq!(fs::read(&project).unwrap(), before);
    let committed = ok(
        &project,
        &[
            "op",
            "apply",
            as_path(&request),
            "--request-id",
            "portrait-edit",
        ],
    );
    for (i, photo) in photos.iter().enumerate() {
        assert_ne!(
            committed["photos"][i]["revision"],
            photo["current_revision"]
        );
    }
    let photo = as_str(&photos[1]["short_id"]);
    let compare = folder.path().join("comparison.png");
    let output = folder.path().join("export.png");
    ok(
        &project,
        &[
            "inspect",
            "compare",
            photo,
            "--roi",
            "0,0,160,96",
            "-o",
            as_path(&compare),
        ],
    );
    ok(&project, &["export", photo, "-o", as_path(&output)]);
    assert_eq!(image::image_dimensions(output).unwrap(), (160, 96));
}

#[test]
fn second_skin_operation_samples_its_actual_input_and_writes_the_correct_crop() {
    let folder = tempfile::tempdir().unwrap();
    let project = folder.path().join("session.json");
    let portrait = folder.path().join("portrait.png");
    let request = folder.path().join("request.json");
    let evidence = folder.path().join("evidence");
    source(&portrait, 0);
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&portrait)]);
    let photo = &imported[0];
    let mut input = json!({"targets":[{"photo":photo["short_id"],"expect_revision":photo["current_revision"]}],"steps":[
        rectangle("target", 25, 20, 50, 51),
        rectangle("first reference", 85, 52, 15, 15),
        rectangle("second reference", 107, 43, 11, 13),
        skin("first", "chroma_match", "target", "first reference"),
        {"type":"edit","name":"darken sample","masks":{"target":{"name":"second reference"}},"edit":{"action":"add","adjustment":{
            "type":"photographic","parameters":{"operator":"exposure","ev":-10.0}
        }}},
        skin("second", "chroma_match", "target", "second reference"),
        rectangle("independent", 1, 1, 5, 6)
    ]});
    json_file(&request, input.clone());
    let before = fs::read(&project).unwrap();
    let report = invoke(
        &project,
        &[
            "op",
            "apply",
            as_path(&request),
            "--preflight",
            "--evidence-dir",
            as_path(&evidence),
        ],
        4,
    );
    let steps = &report["result"]["data"]["photos"][0]["steps"];
    assert_eq!(steps[3]["status"], "ready");
    assert_eq!(steps[4]["status"], "ready");
    assert_eq!(steps[5]["status"], "failed");
    assert_eq!(steps[6]["status"], "ready");
    assert_eq!(steps[5]["operation_type"], "chroma_match");
    let failure = &steps[5]["failure"];
    assert_eq!(failure["sample_selection_name"], "second reference");
    assert_eq!(failure["error"]["context"]["input_stage"], 2);
    let sample = &failure["error"]["context"]["skin_sample"];
    assert_eq!(
        sample["bounds"],
        json!({"x":107,"y":43,"width":11,"height":13})
    );
    assert_eq!(sample["eligible_pixels"], 0);
    assert_eq!(sample["minimum_pixels"], 8);
    let artifact = &failure["evidence"];
    assert_eq!(
        artifact["bounds"],
        json!({"x":83,"y":19,"width":59,"height":61})
    );
    let crop = image::open(as_str(&artifact["crop"])).unwrap().into_rgb16();
    let overlay = image::open(as_str(&artifact["overlay"]))
        .unwrap()
        .into_rgb16();
    assert_eq!(crop.dimensions(), (59, 61));
    assert_eq!(overlay.dimensions(), crop.dimensions());
    assert_eq!(crop.get_pixel(0, 0), overlay.get_pixel(0, 0));
    assert!(crop.get_pixel(24, 24)[0] < 3500);
    assert_ne!(crop.get_pixel(24, 24), overlay.get_pixel(24, 24));
    assert_eq!(fs::read(&project).unwrap(), before);
    input["steps"][5]["reference_mask"]["name"] = json!("first reference");
    json_file(&request, input);
    assert_eq!(
        ok(&project, &["op", "apply", as_path(&request), "--preflight"])["ready"],
        true
    );
}

#[test]
fn saved_rotated_ellipses_merge_with_maximum_coverage_and_keep_legacy_coverage() {
    let folder = tempfile::tempdir().unwrap();
    let project = folder.path().join("session.json");
    let portrait = folder.path().join("portrait.png");
    let request = folder.path().join("request.json");
    source(&portrait, 0);
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&portrait)]);
    let photo = &imported[0];
    let ellipse = |name: &str, x, y, width, height, rotation, feather| {
        let mut step = rectangle(name, x, y, width, height);
        step["definition"]["type"] = json!("ellipse");
        if let Some(rotation) = rotation {
            step["definition"]["rotation_degrees"] = json!(rotation);
        }
        if let Some(feather) = feather {
            step["definition"]["feather_px"] = json!(feather);
        }
        step
    };
    json_file(
        &request,
        json!({"targets":[{"photo":photo["short_id"],"expect_revision":photo["current_revision"]}],"steps":[
            ellipse("shoulder", 21, 29, 45, 18, Some(30), Some(9)),
            ellipse("clavicle", 48, 41, 36, 14, Some(-22), Some(7)),
            {"type":"selection","name":"glare target","save_as":"glare target","definition":{"type":"combine","operator":"union",
                "inputs":[{"name":"shoulder"},{"result":"clavicle"}]}},
            rectangle("nearby", 90, 20, 21, 16),
            skin("glare", "glare_reduce", "glare target", "nearby"),
            ellipse("legacy", 21, 29, 45, 18, None, None),
            ellipse("hard", 21, 29, 45, 18, Some(0), Some(0))
        ]}),
    );
    assert_eq!(
        ok(&project, &["op", "apply", as_path(&request), "--preflight"])["ready"],
        true
    );
    let result = ok(&project, &["op", "apply", as_path(&request)]);
    let steps = result["photos"][0]["steps"].as_array().unwrap();
    let shoulder = ok(&project, &["masks", "show", as_str(&steps[0]["mask"])]);
    assert_eq!(shoulder["recipe"]["definition"]["rotation_degrees"], 30.0);
    assert_eq!(shoulder["recipe"]["definition"]["feather_px"], 9.0);
    assert_eq!(steps[4]["masks"]["target"], steps[2]["mask"]);
    let export = |i: usize| {
        let path = folder.path().join(format!("mask-{i}.png"));
        ok(
            &project,
            &[
                "masks",
                "export",
                as_str(&steps[i]["mask"]),
                "-o",
                as_path(&path),
            ],
        );
        image::open(path).unwrap().into_luma16()
    };
    assert_eq!(export(5), export(6));
    let (a, b, union) = (export(0), export(1), export(2));
    assert!(
        a.pixels()
            .zip(b.pixels())
            .any(|(a, b)| (1..65535).contains(&a[0]) && (1..65535).contains(&b[0]))
    );
    assert!(
        a.pixels()
            .zip(b.pixels())
            .zip(union.pixels())
            .all(|((a, b), u)| u[0] == a[0].max(b[0]))
    );
}
