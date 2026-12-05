mod common;

use std::path::Path;

use common::{as_path, as_str, invoke, json_file, ok};
use image::{DynamicImage, ImageBuffer, Rgba};
use serde_json::{Value, json};

fn mask(project: &Path, photo: &str, kind: &str, [x, y, width, height]: [u32; 4]) -> Value {
    let path = project.with_extension("selection.json");
    json_file(
        &path,
        json!({
            "definition":{"type":kind,"rect":{"x":x,"y":y,"width":width,"height":height}}
        }),
    );
    ok(project, &["masks", "resolve", photo, as_path(&path)])["mask"]["id"].clone()
}

fn add(project: &Path, photo: &str, adjustment: &Value) -> Value {
    let path = project.with_extension("adjustment.json");
    json_file(&path, adjustment.clone());
    ok(
        project,
        &["op", "add", photo, "--parameters", as_path(&path)],
    )
}

fn glare(target: &Value, reference: &Value) -> Value {
    json!({
        "type":"retouch",
        "parameters":{"tool":"skin","correction":{"type":"glare_reduce","reference_mask":reference}},
        "masks":{"target":target}
    })
}

#[test]
fn skin_glare_trial_preserves_color_texture_sheen_and_protected_pixels() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("glare.json");
    let source = root.join("synthetic-skin.png");
    let srgb = |v: f32| ((1.055 * v.powf(1.0 / 2.4) - 0.055) * 65535.0).round() as u16;
    let image = ImageBuffer::from_fn(192, 88, |x, y| {
        let reflection = |cx: f32, strength: f32| {
            let dx = (x as f32 - cx) / 12.0;
            let dy = (y as f32 - 40.0) / 10.0;
            strength * (-0.5 * (dx * dx + dy * dy)).exp()
        };
        let sheen = reflection(47.0, 0.51) + reflection(145.0, 0.095);
        let detail = if (x + y) % 2 == 0 { 0.007 } else { -0.007 };
        let [r, g, b] = [0.39, 0.19, 0.115].map(|v| srgb(v + detail + sheen));
        Rgba([r, g, b, u16::MAX])
    });
    DynamicImage::ImageRgba16(image).save(&source).unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&imported[0]["short_id"]);
    let current = as_str(&imported[0]["current_revision"]);
    let strong = mask(&project, photo, "ellipse", [7, 5, 80, 70]);
    let light = mask(&project, photo, "ellipse", [105, 5, 80, 70]);
    let reference = mask(&project, photo, "rectangle", [83, 10, 23, 50]);
    let exclude = mask(&project, photo, "rectangle", [35, 38, 3, 3]);
    let protect = mask(&project, photo, "rectangle", [57, 38, 3, 3]);
    let mut correction = glare(&strong, &reference);
    correction["masks"]["exclusions"] = json!([exclude]);
    correction["masks"]["protections"] = json!([{"mask":protect,"mode":"hard","strength":1.0}]);
    correction["masks"]["use_frozen"] = json!(false);
    correction["masks"]["accept_review"] = json!(false);
    let request = root.join("trial.json");
    json_file(
        &request,
        json!({
            "photo":photo, "expected_revision": current, "edits":[
                {"action":"add","adjustment":correction,"strength":0.95},
                {"action":"add","adjustment":glare(&light,&reference),"strength":0.30}
            ]
        }),
    );
    let trial = ok(
        &project,
        &[
            "review",
            "trial-edits",
            as_path(&request),
            "--compare-roi",
            "0,0,192,88",
        ],
    );
    assert_eq!(trial["accepted_revision_id"], current);
    assert_eq!(ok(&project, &["history", "show", photo])["id"], current);
    let comparison = &trial["comparison"];
    assert_eq!(comparison["native"], true);
    let pixels = image::open(as_str(&comparison["path"]))
        .unwrap()
        .into_rgb16();
    let sample = |panel: usize, x: u32, y: u32| {
        let region = &comparison["panels"][panel]["artifact_region"];
        assert_eq!(region["width"], 192);
        assert_eq!(region["height"], 88);
        let [ox, oy] = ["x", "y"].map(|axis| region[axis].as_u64().unwrap() as u32);
        pixels
            .get_pixel(x + ox, y + oy)
            .0
            .map(|v| f32::from(v) / 65535.0)
    };
    for (x, y) in [(36, 39), (58, 39), (0, 0), (98, 40)] {
        assert_eq!(sample(0, x, y), sample(1, x, y), "pixel {x},{y}");
    }
    let old = sample(0, 47, 40);
    let new = sample(1, 47, 40);
    assert!(old[1] - new[1] > 0.13, "{old:?} -> {new:?}");
    assert!(
        new[0] - new[1] > old[0] - old[1] + 0.015,
        "{old:?} -> {new:?}"
    );
    assert!(new[1] > sample(1, 47, 55)[1]);
    let original_detail = (old[1] - sample(0, 48, 40)[1]).abs();
    let retained_detail = (new[1] - sample(1, 48, 40)[1]).abs();
    assert!(retained_detail >= 0.7 * original_detail);
    let light_before = sample(0, 145, 40)[1];
    let light_after = sample(1, 145, 40)[1];
    assert!(light_before > light_after && light_before - light_after < 0.022);
    assert!(light_after - sample(1, 145, 64)[1] > 0.055);
    let accepted = ok(&project, &["review", "accept-edits", as_path(&request)]);
    assert_eq!(accepted["parent_id"], current);
    assert_eq!(accepted["graph"]["operations"][0]["adjustment"], correction);
}

#[test]
fn review_reports_final_clipping_by_output_profile_and_preserves_attribution() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("clipping.json");
    let source = root.join("synthetic-lighting.png");
    image::RgbImage::from_fn(224, 72, |x, _| {
        image::Rgb(match x {
            20..=75 => [233, 232, 230],
            145..=194 => [232, 121, 100],
            _ => [100, 74, 60],
        })
    })
    .save(&source)
    .unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&imported[0]["short_id"]);
    let stage = ok(&project, &["op", "exposure", photo, "--ev", "0.48"]);
    let operation = &stage["graph"]["operations"][0]["id"];
    let target = mask(&project, photo, "rectangle", [0, 0, 110, 72]);
    add(
        &project,
        photo,
        &json!({
            "type":"localized","parameters":{"operator":"exposure","ev":-0.60},"masks":{"target":target}
        }),
    );
    let review = |profile| {
        ok(
            &project,
            &[
                "review",
                "batch",
                "--photo",
                photo,
                "--issue",
                "clipping",
                "--profile",
                profile,
            ],
        )
    };
    let srgb = review("srgb");
    let findings = srgb["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2, "{srgb}");
    assert_eq!(
        findings[0]["final_assessment"]["status"], "still_present",
        "{srgb}"
    );
    assert_eq!(findings[1]["final_assessment"]["status"], "resolved");
    assert_eq!(findings[1]["final_assessment"]["clipped_samples"], 0);
    assert_eq!(findings[1]["operation_id"], *operation);
    assert_eq!(findings[1]["operation_region"]["x"], 20);
    assert_eq!(findings[1]["final_assessment"]["final_region"]["x"], 20);
    let p3 = review("display-p3");
    assert!(
        p3["findings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|f| { f["final_assessment"]["status"] == "resolved" }),
        "{p3}"
    );
    assert_ne!(
        srgb["final_profile"]["blake3"],
        p3["final_profile"]["blake3"]
    );
    let jpeg = root.join("delivery.jpg");
    ok(
        &project,
        &["export", photo, "--profile", "srgb", "-o", as_path(&jpeg)],
    );
    let image = image::open(jpeg).unwrap().into_rgb8();
    assert!(image.get_pixel(47, 35).0.into_iter().max().unwrap() < 250);
    ok(
        &project,
        &[
            "op", "crop", photo, "--x", "0.5", "--y", "0", "--width", "220", "--height", "72",
        ],
    );
    let resampled = review("srgb");
    assert!(
        resampled["findings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|f| { f["final_assessment"]["status"] == "not_verified" }),
        "{resampled}"
    );
}

#[test]
fn guarded_revision_trial_reanchors_two_retouches_without_advancing_history() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("recovery.json");
    let source = root.join("synthetic-contours.png");
    image::RgbImage::from_fn(120, 96, |x, y| {
        if x.abs_diff(60).pow(2) + y.abs_diff(48).pow(2) < 39 * 39 {
            image::Rgb([236, 181, 141])
        } else {
            image::Rgb([36, 54, 79])
        }
    })
    .save(&source)
    .unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&imported[0]["short_id"]);
    let target = mask(&project, photo, "ellipse", [24, 13, 72, 70]);
    let reference = mask(&project, photo, "rectangle", [54, 40, 18, 18]);
    add(&project, photo, &glare(&target, &reference));
    let warp = |x: f64, y: f64| {
        json!({
            "type":"retouch",
            "parameters":{"tool":"liquify","max_displacement":5.0,"strokes":[{
                "mode":"push","vector":[2.0,0.0],"stroke":{
                    "id":"00000000-0000-4000-8000-000000000001","path":[{"x":x,"y":y}],
                    "brush":{"radius":15.0}
                }
            }]}
        })
    };
    add(&project, photo, &warp(59.5, 11.5));
    let current = add(&project, photo, &warp(94.5, 56.5));
    let graph = current["graph"]["operations"].as_array().unwrap();
    let (glare_op, first, second) = (&graph[0]["id"], &graph[1]["id"], &graph[2]["id"]);
    let revise_glare = json!({"action":"update","id":glare_op,"strength":0.4});
    let compound = root.join("compound.json");
    json_file(
        &compound,
        json!({
            "targets":[{"photo":photo,"expect_revision":current["id"]}],"steps":[
                {"type":"edit","edit":revise_glare}
            ]
        }),
    );
    let failed = invoke(&project, &["op", "apply", as_path(&compound)], 4);
    assert_eq!(failed["error"]["code"], "stale_retouch");
    let affected = failed["error"]["context"]["affected_operations"]
        .as_array()
        .unwrap();
    assert_eq!(affected.len(), 2, "{failed}");
    for (row, id) in affected.iter().zip([first, second]) {
        assert_eq!(row["operation"], *id);
        assert_ne!(
            row["authored_input_stage_key"],
            row["candidate_input_stage_key"]
        );
        assert_eq!(row["authored_transform_id"], row["candidate_transform_id"]);
        assert_eq!(row["actions"], json!(["reanchor", "revise", "disable"]));
    }
    let request = root.join("trial.json");
    let mut definition =
        json!({"photo":photo,"expected_revision":current["id"],"edits":[revise_glare]});
    json_file(&request, definition.clone());
    let preview = [
        "review",
        "trial-edits",
        as_path(&request),
        "--compare-roi",
        "0,0,120,96",
    ];
    let trial = ok(&project, &preview);
    assert_eq!(trial["comparison"]["native"], true);
    assert_eq!(trial["preview_reanchors"], json!([first, second]));
    assert_eq!(
        ok(&project, &["history", "show", photo])["id"],
        current["id"]
    );

    definition["reanchor"] = json!([first]);
    json_file(&request, definition.clone());
    let accept = ["review", "accept-edits", as_path(&request)];
    let rejected = invoke(&project, &accept, 4);
    assert_eq!(
        rejected["error"]["context"]["affected_operations"][0]["operation"],
        *second
    );
    assert_eq!(
        ok(&project, &["history", "show", photo])["id"],
        current["id"]
    );
    definition["edits"].as_array_mut().unwrap().push(json!({
        "action":"update","id":second,"adjustment":warp(95.5, 56.5)
    }));
    json_file(&request, definition);
    assert_eq!(ok(&project, &preview)["preview_reanchors"], json!([first]));
    let accepted = ok(&project, &accept);
    assert_eq!(accepted["parent_id"], current["id"]);
    assert_eq!(accepted["graph"]["operations"][1]["id"], *first);
    assert_eq!(accepted["graph"]["operations"][2]["id"], *second);
    assert_eq!(
        accepted["graph"]["operations"][1]["adjustment"],
        graph[1]["adjustment"]
    );
    assert_eq!(
        ok(
            &project,
            &[
                "history",
                "show",
                photo,
                "--revision",
                as_str(&current["id"])
            ]
        ),
        current
    );
    assert_eq!(
        invoke(&project, &accept, 4)["error"]["code"],
        "revision_conflict"
    );
}
