mod common;
use common::BoundedOutput;
#[path = "common/texture.rs"]
mod texture;
use texture::{texture_regression_mask, texture_regression_project};

use common::{
    as_path, as_str, cache_dir, command, decode, extract_asset, invoke, json_file, ok, set_asset,
};
use image::{DynamicImage, ImageBuffer, Rgba};
use serde_json::Value;
use std::{fs, path::Path};

#[test]
fn localized_masks_keep_hard_protected_pixels_and_reopen_with_exact_coverage() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("masks.json");
    let source = root.join("input.png");
    let before = root.join("before.png");
    let after = root.join("after.png");
    let photo = ImageBuffer::from_fn(12, 8, |x, y| {
        Rgba([
            14000 + x as u16 * 80,
            12000 + y as u16 * 32,
            13500,
            u16::MAX,
        ])
    });
    DynamicImage::ImageRgba16(photo).save(&source).unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source), as_path(&source)]);
    let id = as_str(&imported[0]["short_id"]);
    let other = as_str(&imported[1]["short_id"]);
    let initial = as_str(&imported[0]["current_revision"]);
    let file = root.join("definition.json");
    let write = |data: Value| fs::write(&file, serde_json::to_vec(&data).unwrap()).unwrap();
    let resolve = |definition, key| {
        write(json!({"definition":definition,"expect_revision":initial}));
        ok(
            &project,
            &["masks", "resolve", id, as_path(&file), "--request-id", key],
        )
    };
    let target = resolve(
        json!({"type":"rectangle","rect":{"x":2.25,"y":1.0,"width":7.5,"height":6.0}}),
        "target",
    );
    let target_id = as_str(&target["mask"]["id"]);
    assert_eq!(
        target["mask"]["bounds"],
        json!({"x":2,"y":1,"width":8,"height":6})
    );
    let hard_path = root.join("protect.png");
    image::GrayImage::from_fn(12, 8, |x, y| {
        image::Luma([if (4..6).contains(&x) && (2..6).contains(&y) {
            255
        } else {
            0
        }])
    })
    .save(&hard_path)
    .unwrap();
    let hard = resolve(
        json!({"type":"import","path":hard_path,"channel":"gray"}),
        "hard",
    );
    let exclusion = resolve(
        json!({"type":"rectangle","rect":{"x":8.0,"y":4.0,"width":2.0,"height":3.0}}),
        "exclude",
    );
    let soft = resolve(
        json!({"type":"rectangle","rect":{"x":6.0,"y":1.0,"width":1.0,"height":6.0}}),
        "soft",
    );
    assert_eq!(
        soft,
        ok(
            &project,
            &[
                "masks",
                "resolve",
                id,
                as_path(&file),
                "--request-id",
                "soft"
            ]
        )
    );
    let operation = json!({"type":"localized","parameters":{"operator":"exposure","ev":1.0},"masks":{
        "target":target_id,
        "exclusions":[exclusion["mask"]["id"]],
        "protections":[{"mask":hard["mask"]["id"],"mode":"hard","strength":1.0},{"mask":soft["mask"]["id"],"mode":"soft","strength":0.5}]
    }});
    write(operation.clone());
    let wrong = invoke(
        &project,
        &["op", "add", other, "--parameters", as_path(&file)],
        2,
    );
    assert_eq!(wrong["error"]["code"], "invalid_argument");
    let edited = ok(
        &project,
        &[
            "op",
            "add",
            id,
            "--parameters",
            as_path(&file),
            "--expect-revision",
            initial,
        ],
    );
    let op = as_str(&edited["graph"]["operations"][0]["id"]);
    ok(&project, &["project", "info"]);
    ok(
        &project,
        &[
            "export",
            id,
            "--revision",
            "original",
            "-o",
            as_path(&before),
        ],
    );
    ok(&project, &["export", id, "-o", as_path(&after)]);
    let before = image::open(before).unwrap().into_rgba16();
    let after = image::open(after).unwrap().into_rgba16();
    for (x, y, pixel) in after.enumerate_pixels() {
        let untouched = !(2..10).contains(&x)
            || !(1..7).contains(&y)
            || ((4..6).contains(&x) && (2..6).contains(&y))
            || (x >= 8 && y >= 4);
        if untouched {
            assert_eq!(pixel, before.get_pixel(x, y), "{x},{y}");
        } else {
            assert!(pixel[0] > before.get_pixel(x, y)[0], "{x},{y}");
        }
        assert_eq!(pixel[3], before.get_pixel(x, y)[3]);
    }
    assert!(after.get_pixel(6, 3)[0] < after.get_pixel(7, 3)[0]);
    let gray = root.join("coverage.png");
    let exported = ok(
        &project,
        &[
            "masks",
            "export",
            target_id,
            "--roi",
            "2,1,2,1",
            "-o",
            as_path(&gray),
        ],
    );
    assert_eq!(exported["bit_depth"], 16);
    assert_eq!(
        exported["mapping"]["source"],
        json!({"x":2.0,"y":1.0,"width":2.0,"height":1.0})
    );
    let samples = image::open(gray).unwrap().into_luma16().into_raw();
    assert_eq!(samples, vec![49151, 65535]);
    let effective = root.join("effective.png");
    let evidence = ok(
        &project,
        &[
            "masks",
            "effective",
            id,
            op,
            "--roi",
            "4,2,4,2",
            "--transparent",
            "-o",
            as_path(&effective),
        ],
    );
    let mapping = ok(
        &project,
        &[
            "coords",
            "map",
            as_str(&evidence["id"]),
            "--x",
            "0.5",
            "--y",
            "0.5",
        ],
    );
    assert_eq!(mapping, json!({"x":4.5,"y":2.5}));
    let pixels = image::open(effective).unwrap().into_rgba16();
    assert_eq!(pixels.get_pixel(0, 0)[3], 0);
    assert_eq!(pixels.get_pixel(2, 0)[3], 32768);
    assert_eq!(pixels.get_pixel(3, 0)[3], 65535);
    ok(&project, &["project", "validate"]);
}

#[test]
fn selection_history_keeps_old_mask_assets_and_detects_color_dependency_changes() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("history.json");
    let source = root.join("photo.png");
    image::RgbImage::from_fn(16, 12, |x, _| image::Rgb([64 + x as u8, 64, 64]))
        .save(&source)
        .unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&imported[0]["short_id"]);
    let stage = ok(&project, &["op", "exposure", photo, "--ev", "0.5"]);
    let global = as_str(&stage["graph"]["operations"][0]["id"]);
    let file = root.join("json.txt");
    let write = |data: Value| fs::write(&file, serde_json::to_vec(&data).unwrap()).unwrap();
    write(
        json!({"stage":1,"definition":{"type":"color","range":{"type":"luminance","min":0.02,"max":0.2,"transition":0.01}}}),
    );
    let original = ok(&project, &["masks", "resolve", photo, as_path(&file)]);
    let original_id = as_str(&original["mask"]["id"]);
    let recipe = as_str(&original["recipe"]["id"]);
    write(
        json!({"amend":{"id":recipe,"version":1},"definition":{"type":"brush","base": original_id,"erase":true,"points":[{"x":4.5,"y":4.5}],"settings":{
            "radius":2.0,"hardness":1.0,"opacity":1.0,"flow":1.0,"spacing":0.2
        }}}),
    );
    let edited = ok(&project, &["masks", "resolve", photo, as_path(&file)]);
    assert_eq!(edited["recipe"]["id"], recipe);
    assert_eq!(edited["recipe"]["version"], 2);
    assert_eq!(edited["mask"]["dependencies"], json!([original_id]));
    assert_eq!(
        edited["mask"]["color_dependencies"],
        original["mask"]["color_dependencies"]
    );
    assert_eq!(
        invoke(&project, &["masks", "resolve", photo, as_path(&file)], 4)["error"]["code"],
        "revision_conflict"
    );
    let local = |frozen| json!({"type":"localized","parameters":{"operator":"exposure","ev":0.5},"masks":{"target":original_id,"use_frozen":frozen}});
    write(local(false));
    let good = ok(
        &project,
        &["op", "add", photo, "--parameters", as_path(&file)],
    );
    let op = as_str(&good["graph"]["operations"][1]["id"]);
    ok(
        &project,
        &["op", "update", photo, global, "--strength", "0.5"],
    );
    let stale = ok(&project, &["masks", "show", original_id]);
    assert_eq!(stale["stale_dependencies"].as_array().unwrap().len(), 1);
    assert_eq!(stale["recipe"]["version"], 1);
    let output = root.join("changed.png");
    let failure = invoke(&project, &["export", photo, "-o", as_path(&output)], 4);
    assert_eq!(failure["error"]["code"], "stale_mask");
    assert!(!output.exists());
    let good_output = root.join("historical.png");
    ok(
        &project,
        &[
            "export",
            photo,
            "--revision",
            as_str(&good["id"]),
            "-o",
            as_path(&good_output),
        ],
    );
    write(local(true));
    ok(
        &project,
        &["op", "update", photo, op, "--parameters", as_path(&file)],
    );
    ok(&project, &["export", photo, "-o", as_path(&output)]);
}

#[test]
fn source_oriented_mask_reprojects_through_a_mirrored_revision() {
    use serde_json::json;
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("mapping.json");
    let source = root.join("source.png");
    image::RgbImage::from_pixel(8, 6, image::Rgb([64, 64, 64]))
        .save(&source)
        .unwrap();
    ok(&project, &["project", "create"]);
    let photos = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&photos[0]["short_id"]);
    let file = root.join("input.json");
    let write = |value: Value| fs::write(&file, serde_json::to_vec(&value).unwrap()).unwrap();
    write(json!({"definition":{"type":"rectangle","rect":{"x":0,"y":0,"width":3,"height":6}}}));
    let mask = ok(&project, &["masks", "resolve", photo, as_path(&file)]);
    write(json!({"type":"geometry","parameters":{"flip_horizontal":true,"resample":"nearest"}}));
    ok(
        &project,
        &["op", "add", photo, "--parameters", as_path(&file)],
    );
    write(
        json!({"type":"localized","parameters":{"operator":"exposure","ev":1.0},"masks":{"target":mask["mask"]["id"]}}),
    );
    let revision = ok(
        &project,
        &["op", "add", photo, "--parameters", as_path(&file)],
    );
    let operation = as_str(&revision["graph"]["operations"][1]["id"]);
    let evidence = root.join("flipped.png");
    let job = ok(
        &project,
        &[
            "masks",
            "effective",
            photo,
            operation,
            "--transparent",
            "-o",
            as_path(&evidence),
        ],
    );
    let rgba = image::open(evidence).unwrap().into_rgba16();
    assert_eq!(rgba.get_pixel(0, 0)[3], 0);
    assert_eq!(rgba.get_pixel(7, 0)[3], u16::MAX);
    assert_eq!(
        job["artifact"]["selection"]["masks"],
        json!([mask["mask"]["id"]])
    );
    let point = ok(
        &project,
        &[
            "coords",
            "map",
            as_str(&job["id"]),
            "--x",
            "7.5",
            "--y",
            "0.5",
        ],
    );
    assert_eq!(point, json!({"x":0.5,"y":0.5}));
}

#[test]
fn retouch_clone_is_revisioned_subpixel_local_and_independently_editable() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("portrait.json");
    let source = root.join("source.png");
    ImageBuffer::from_fn(56, 44, |x, y| {
        Rgba([3000 + x as u16 * 700, 9000 + y as u16 * 500, 16000, 65535])
    })
    .save(&source)
    .unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&imported[0]["short_id"]);
    let original = as_str(&imported[0]["current_revision"]);
    let recipe = root.join("clone.json");
    let mut edit = serde_json::json!({
        "type":"retouch",
        "parameters":{
            "tool":"clone","source":{"type":"input"},
            "strokes":[{
                "stroke":{"id":"00000000-0000-4000-8000-000000000001","path":[{"x":21.5,"y":19.5}],
                    "brush":{"radius":3.0,"hardness":1.0}},
                "donor":{"type":"point","point":{"x":31.75,"y":19.5}}
            },{
                "stroke":{"id":"00000000-0000-4000-8000-000000000002","path":[{"x":21.5,"y":30.5}],
                    "brush":{"radius":2.0,"hardness":1.0}},
                "donor":{"type":"point","point":{"x":31.5,"y":30.5}}
            }]
        }
    });
    fs::write(&recipe, serde_json::to_vec(&edit).unwrap()).unwrap();
    let args = [
        "op",
        "add",
        photo,
        "--parameters",
        as_path(&recipe),
        "--expect-revision",
        original,
        "--request-id",
        "clone-add",
    ];
    let first = ok(&project, &args);
    assert_eq!(first, ok(&project, &args));
    let operation = as_str(&first["graph"]["operations"][0]["id"]);
    let first_revision = as_str(&first["id"]);
    let report = ok(&project, &["retouch", "report", photo, operation]);
    assert_eq!(report["revision_id"], first_revision);
    assert!(report["changed_pixels"].as_u64().unwrap() > 30);
    assert_eq!(
        first["graph"]["operations"][0]["anchor"]["source_revision"],
        original
    );
    let render = |revision, name: &str| {
        let path = root.join(name);
        ok(
            &project,
            &[
                "render",
                photo,
                "--revision",
                revision,
                "-o",
                as_path(&path),
            ],
        );
        image::open(&path).unwrap().to_rgba16()
    };
    let before = render(original, "before.png");
    let stamped = render(first_revision, "stamped.png");
    for y in 0_u32..44 {
        for x in 0_u32..56 {
            if x.abs_diff(21) > 3 || (y.abs_diff(19) > 3 && y.abs_diff(30) > 2) {
                assert_eq!(stamped.get_pixel(x, y), before.get_pixel(x, y));
            }
        }
    }
    assert_eq!(stamped.get_pixel(21, 30), before.get_pixel(31, 30));
    let value = stamped.get_pixel(21, 19)[0];
    assert!(before.get_pixel(31, 19)[0] < value && value < before.get_pixel(32, 19)[0]);
    let comparison = root.join("compare.png");
    let evidence = ok(
        &project,
        &[
            "retouch",
            "inspect",
            photo,
            operation,
            "--roi",
            "18,17,18,16",
            "-o",
            as_path(&comparison),
        ],
    );
    assert_eq!(
        evidence["artifact"]["retouch"]["revision_id"],
        first_revision
    );
    assert_eq!(evidence["artifact"]["retouch"]["operation_id"], operation);
    assert_eq!(
        evidence["artifact"]["mappings"].as_array().unwrap().len(),
        2
    );
    let both = image::open(&comparison).unwrap().to_rgba16();
    assert_eq!(both.get_pixel(3, 2), before.get_pixel(21, 19));
    assert_eq!(both.get_pixel(25, 2), stamped.get_pixel(21, 19));
    edit["parameters"]["strokes"][0]["stroke"]["enabled"] = false.into();
    fs::write(&recipe, serde_json::to_vec(&edit).unwrap()).unwrap();
    let second = ok(
        &project,
        &[
            "op",
            "update",
            photo,
            operation,
            "--parameters",
            as_path(&recipe),
            "--expect-revision",
            first_revision,
        ],
    );
    let revised = render(as_str(&second["id"]), "revised.png");
    assert_eq!(revised.get_pixel(21, 19), before.get_pixel(21, 19));
    assert_eq!(revised.get_pixel(21, 30), stamped.get_pixel(21, 30));
    assert_eq!(
        ok(&project, &["history", "undo", photo])["id"],
        first_revision
    );
    assert_eq!(
        ok(&project, &["history", "redo", photo])["id"],
        second["id"]
    );
    ok(
        &project,
        &["op", "exposure", photo, "--index", "0", "--ev", "0.25"],
    );
    assert_eq!(
        invoke(&project, &["retouch", "report", photo, operation], 4)["error"]["code"],
        "stale_retouch"
    );
    let roi = root.join("roi.png");
    ok(
        &project,
        &[
            "inspect",
            "roi",
            photo,
            "--revision",
            first_revision,
            "--x",
            "19",
            "--y",
            "17",
            "--width",
            "8",
            "--height",
            "7",
            "-o",
            as_path(&roi),
        ],
    );
    assert_eq!(
        *image::open(roi).unwrap().to_rgba16().get_pixel(2, 2),
        *stamped.get_pixel(21, 19)
    );
}

#[test]
fn retouch_blemishes_require_selection_and_warp_bounds_unsafe_fields() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("portrait.json");
    let source = root.join("source.png");
    ImageBuffer::from_fn(96, 96, |x: u32, y: u32| {
        let grad = 24000 + 70 * x as u16 + 30 * y as u16;
        let mark = if x.abs_diff(44) <= 1 && y.abs_diff(50) <= 1 {
            9000
        } else {
            0
        };
        Rgba([grad - mark, grad - mark, grad - mark, 65535_u16])
    })
    .save(&source)
    .unwrap();
    ok(&project, &["project", "create"]);
    let photos = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&photos[0]["short_id"]);
    let initial = as_str(&photos[0]["current_revision"]);
    let file = root.join("request.json");
    let write = |value| fs::write(&file, serde_json::to_vec(&value).unwrap()).unwrap();
    write(
        serde_json::json!({"definition":{"type":"rectangle","rect":{"x":8,"y":8,"width":80,"height":80}}}),
    );
    let mask = ok(&project, &["masks", "resolve", photo, as_path(&file)]);
    let mask_id = as_str(&mask["mask"]["id"]);
    write(
        serde_json::json!({"masks":{"target":mask_id},"max_radius":4,"threshold":0.024,"limit":12}),
    );
    let args = [
        "retouch",
        "detect",
        photo,
        as_path(&file),
        "--request-id",
        "detect",
    ];
    let detection = ok(&project, &args);
    assert_eq!(detection, ok(&project, &args));
    assert_eq!(
        ok(&project, &["photos", "show", photo])["current_revision"],
        initial
    );
    let set = as_str(&detection["id"]);
    let candidate = as_str(&detection["candidates"][0]["id"]);
    assert_eq!(detection["candidates"][0]["status"], "unreviewed");
    let repair =
        serde_json::json!([{"candidate":candidate,"donor":{"type":"auto","search_radius":26}}]);
    write(repair.clone());
    assert_eq!(
        invoke(
            &project,
            &[
                "retouch",
                "repair",
                set,
                as_path(&file),
                "--expect-revision",
                initial
            ],
            4
        )["error"]["code"],
        "retouch_needs_review"
    );
    write(serde_json::json!([{"candidate":candidate,"status":"rejected"}]));
    ok(&project, &["retouch", "review", set, as_path(&file)]);
    assert_eq!(
        ok(&project, &["retouch", "candidates", set])["candidates"][0]["status"],
        "rejected"
    );
    write(serde_json::json!([{
        "candidate":candidate,"status":"accepted","point":{"x":44.5,"y":50.5},"radius":4
    }]));
    let reviewed = ok(&project, &["retouch", "review", set, as_path(&file)]);
    assert_eq!(reviewed["candidates"][0]["point"]["x"], 44.5);
    assert_eq!(reviewed["candidates"][0]["radius"], 4);
    assert_eq!(reviewed["candidates"][0]["id"], candidate);
    write(repair);
    let healed = ok(
        &project,
        &[
            "retouch",
            "repair",
            set,
            as_path(&file),
            "--expect-revision",
            initial,
            "--request-id",
            "heal-one",
        ],
    );
    let heal = as_str(&healed["graph"]["operations"][0]["id"]);
    let report = ok(&project, &["retouch", "report", photo, heal]);
    assert!(report["changed_pixels"].as_u64().unwrap() > 0);
    let donors = report["donors"].as_array().unwrap();
    assert!(donors.len() >= 2);
    assert!(report["repair_quality"].is_object());
    assert_eq!(donors.iter().filter(|d| d["selected"] == true).count(), 1);
    assert!(
        donors
            .iter()
            .any(|d| d["measurements"]["fine_texture_delta"].is_number())
    );
    assert!(
        report["repair_quality"]["boundary_samples"]
            .as_u64()
            .unwrap()
            > 0
    );
    let mut warp = serde_json::json!({"type":"retouch","masks":{"target":mask_id},
        "parameters":{"tool":"liquify","max_displacement":5.0,"strokes":[
            {"mode":"push","vector":[2.0,0.0],"stroke":{"id":"00000000-0000-4000-8000-000000000001","path":[{"x":46.5,"y":44.5}],"brush":{"radius":15.0}}},
            {"mode":"pinch","stroke":{"id":"00000000-0000-4000-8000-000000000002","strength":0.18,"path":[{"x":60.5,"y":42.5}],"brush":{"radius":10.0}}},
            {"mode":"bulge","stroke":{"id":"00000000-0000-4000-8000-000000000003","strength":0.18,"path":[{"x":40.5,"y":60.5}],"brush":{"radius":10.0}}}
        ]}
    });
    write(warp.clone());
    let edited = ok(
        &project,
        &["op", "add", photo, "--parameters", as_path(&file)],
    );
    let op = as_str(&edited["graph"]["operations"][1]["id"]);
    let report = ok(&project, &["retouch", "report", photo, op]);
    assert!(report["warp"]["maximum_displacement"].as_f64().unwrap() > 1.0);
    assert_eq!(report["warp"]["invalid_cells"], 0);
    let nonlinear_revision = as_str(&edited["id"]);
    write(serde_json::json!({
        "revision":{"type":"revision","id":nonlinear_revision},
        "stage":2,
        "definition":{"type":"rectangle","rect":{"x":11,"y":12,"width":12,"height":13}}
    }));
    let newer_mask = ok(&project, &["masks", "resolve", photo, as_path(&file)]);
    assert_eq!(newer_mask["mask"]["anchor"]["stage"], 2);
    assert_eq!(
        newer_mask["mask"]["anchor"]["revision_id"],
        nonlinear_revision
    );
    let newer_id = as_str(&newer_mask["mask"]["id"]);
    write(serde_json::json!({
        "revision":{"type":"revision","id":nonlinear_revision},
        "stage":2,
        "definition":{"type":"combine","operator":"intersection","inputs":[newer_id,mask_id]}
    }));
    assert_eq!(
        invoke(&project, &["masks", "resolve", photo, as_path(&file)], 4)["error"]["code"],
        "stale_mask"
    );
    write(
        serde_json::json!({"type":"retouch","masks":{"target":newer_id},
        "parameters":{"tool":"dodge","ev":0.25,"strokes":[]}}),
    );
    let second_edit = ok(
        &project,
        &["op", "add", photo, "--parameters", as_path(&file)],
    );
    let dodge = as_str(&second_edit["graph"]["operations"][2]["id"]);
    assert!(
        ok(&project, &["retouch", "report", photo, dodge])["changed_pixels"]
            .as_u64()
            .unwrap()
            > 0
    );
    warp["parameters"]["strokes"][0]["vector"] = serde_json::json!([50.0, 0.0]);
    write(warp);
    ok(
        &project,
        &["op", "update", photo, op, "--parameters", as_path(&file)],
    );
    let qualified = ok(&project, &["retouch", "report", photo, op]);
    assert_eq!(qualified["warp"]["invalid_cells"], 0);
    assert_eq!(qualified["warp"]["invalid_samples"], 0);
    assert!(
        qualified["warp"]["refinement"]["field_scale"]
            .as_f64()
            .unwrap()
            <= 0.1
    );
    assert!(
        qualified["warp"]["refinement"]["unscaled_foldover_cells"]
            .as_u64()
            .unwrap()
            > 0
    );
}

#[test]
fn external_regional_candidates_preserve_protection_and_render_after_file_removal() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("external.json");
    let source = root.join("original.png");
    let alternative = root.join("external-result.png");
    let definition = root.join("definition.json");
    ImageBuffer::from_fn(40, 32, |x, y| {
        Rgba([50 + x as u8, 60 + y as u8, 100, 255_u8])
    })
    .save(&source)
    .unwrap();
    ImageBuffer::from_pixel(16, 16, Rgba([190_u8, 140, 85, 255]))
        .save(&alternative)
        .unwrap();
    let write = |value: Value| fs::write(&definition, serde_json::to_vec(&value).unwrap()).unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&imported[0]["short_id"]);
    let base = ok(&project, &["op", "exposure", photo, "--ev", "0.25"]);
    let base = as_str(&base["id"]);
    let mask = |x, y, width, height| {
        write(
            json!({"definition":{"type":"rectangle","rect":{"x":x,"y":y,"width":width,"height":height}}}),
        );
        ok(&project, &["masks", "resolve", photo, as_path(&definition)])["mask"]["id"].clone()
    };
    let target = mask(10, 8, 10, 9);
    let hard = mask(12, 8, 2, 9);
    let detail = mask(16, 10, 2, 3);
    let texture = mask(12, 10, 3, 3);
    let excluded = mask(19, 15, 1, 2);
    write(
        json!({"photo":photo, "revision":{"type":"revision","id":base},"stage":1,"padding":2,
            "format":"tiff","output":{"bits":16},"references":[source],"masks":{
                "target":target, "exclusions":[excluded], "protections":[{"mask":hard,"mode":"hard","strength":1.0}]
            }
        }),
    );
    let preparation = ok(
        &project,
        &[
            "external",
            "prepare",
            as_path(&definition),
            "--request-id",
            "prepare",
        ],
    );
    assert_eq!(
        preparation,
        ok(
            &project,
            &[
                "external",
                "prepare",
                as_path(&definition),
                "--request-id",
                "prepare"
            ]
        )
    );
    let id = as_str(&preparation["id"]);
    let manifest = &preparation["manifest"];
    assert_eq!(
        manifest["crop"],
        json!({"x":8,"y":6,"width":14,"height":13})
    );
    assert_eq!(manifest["source_revision"], base);
    assert_eq!(manifest["bit_depth"], 16);
    assert_eq!(
        manifest["mapping"]["source"],
        json!({"x":8.0,"y":6.0,"width":14.0,"height":13.0})
    );
    assert_eq!(manifest["references"][0]["width"], 40);
    let mask_file = extract_asset(&project, as_str(&manifest["effective_mask"]["path"]));
    let weights = image::open(mask_file).unwrap().to_luma16();
    assert_eq!(weights.get_pixel(4, 2).0[0], 0);
    assert_eq!(weights.get_pixel(2, 2).0[0], u16::MAX);
    assert_eq!(weights.get_pixel(11, 9).0[0], 0);
    assert_eq!(manifest["masks"][2]["role"], "hard_protection");
    assert_eq!(
        serde_json::from_slice::<Value>(
            &fs::read(extract_asset(&project, as_str(&manifest["manifest_path"]))).unwrap()
        )
        .unwrap(),
        *manifest
    );

    write(json!({"preparation":id,"path":alternative,"label":"external candidate"}));
    let candidate = ok(
        &project,
        &[
            "external",
            "import",
            as_path(&definition),
            "--request-id",
            "import",
        ],
    );
    assert_eq!(
        candidate,
        ok(
            &project,
            &[
                "external",
                "import",
                as_path(&definition),
                "--request-id",
                "import"
            ]
        )
    );
    let candidate = as_str(&candidate["id"]);
    write(
        json!({"preparation":id,"path":alternative,"content":{"x":1,"y":1,"width":8,"height":8},
            "placement":{"x":10,"y":8,"width":10,"height":9},"label":"other candidate"
        }),
    );
    let alternate = ok(&project, &["external", "import", as_path(&definition)]);
    let alternate = as_str(&alternate["id"]);
    write(
        json!({"preparation":id,"path":alternative,"placement":{"x":10,"y":8,"width":32,"height":9}}),
    );
    assert_eq!(
        invoke(&project, &["external", "import", as_path(&definition)], 2)["error"]["code"],
        "invalid_argument"
    );
    fs::remove_file(alternative).unwrap();
    assert_eq!(
        ok(&project, &["photos", "show", photo])["current_revision"],
        base
    );
    let comparison = ok(&project, &["external", "compare", id, "--view", "context"]);
    assert_eq!(comparison["artifact"]["width"], 80);
    assert_eq!(comparison["measurements"].as_array().unwrap().len(), 2);
    assert_eq!(
        comparison["measurements"][1]["candidate_grid"],
        json!([8, 8])
    );
    assert_eq!(
        comparison["measurements"][1]["hard_protection_violations"],
        0
    );
    ok(&project, &["external", "decide", id, alternate, "rejected"]);
    assert_eq!(
        ok(&project, &["external", "show", id])["candidates"][1]["decision"],
        "rejected"
    );

    let before = root.join("before.png");
    let accepted = root.join("accepted.png");
    let restored = root.join("restored.png");
    ok(
        &project,
        &["export", photo, "--revision", base, "-o", as_path(&before)],
    );
    write(
        json!({"preparation":id,"candidate":candidate,"expected_revision":base,"blend":{"feather_pixels":1.0}}),
    );
    let applied = ok(
        &project,
        &[
            "external",
            "apply",
            as_path(&definition),
            "--request-id",
            "apply",
        ],
    );
    assert_eq!(
        applied,
        ok(
            &project,
            &[
                "external",
                "apply",
                as_path(&definition),
                "--request-id",
                "apply"
            ]
        )
    );
    let op = as_str(&applied["graph"]["operations"][1]["id"]);
    assert_eq!(ok(&project, &["external", "inspect", photo, op]), "valid");
    ok(&project, &["export", photo, "-o", as_path(&accepted)]);
    let old = image::open(&before).unwrap().to_rgba16();
    let current = image::open(&accepted).unwrap().to_rgba16();
    let mut changed = 0;
    for (x, y, pixel) in old.enumerate_pixels() {
        if pixel != current.get_pixel(x, y) {
            assert!((10..20).contains(&x) && (8..17).contains(&y) && !(12..14).contains(&x));
            assert!(!(x == 19 && (15..17).contains(&y)));
            changed += 1;
        }
    }
    assert!(changed > 0);

    write(
        json!({"preparation":id,"candidate":alternate,"expected_revision":applied["id"],
            "replace":op,"blend":{"restoration":{"masks":{"target":detail},"strength":1.0},
                "compositing":{"detail_restore":{"masks":{"target":texture},"strength":1.0}}}
        }),
    );
    let refined = ok(&project, &["external", "apply", as_path(&definition)]);
    assert_eq!(refined["graph"]["operations"][1]["id"], op);
    ok(&project, &["export", photo, "-o", as_path(&restored)]);
    let restored = image::open(restored).unwrap().to_rgba16();
    assert_eq!(old.get_pixel(16, 10), restored.get_pixel(16, 10));
    assert_ne!(current.get_pixel(16, 10), restored.get_pixel(16, 10));
    let evidence = ok(
        &project,
        &["external", "evidence", photo, op, "--view", "difference"],
    );
    assert_eq!(evidence["measurements"][0]["outside_mask_changes"], 0);
    assert_eq!(evidence["panel_mappings"][1]["artifact"]["x"], 10.0);
    let review = ok(
        &project,
        &["external", "evidence", photo, op, "--view", "review"],
    );
    let sheet = image::open(as_str(&review["sheets"][0]["artifact"]["path"]))
        .unwrap()
        .to_rgb8();
    assert_eq!(sheet.dimensions(), (120, 32));
    let cyan = sheet[(80 + 14, 10)].0;
    assert!(cyan[1] > cyan[0] && cyan[2] > cyan[0], "{cyan:?}");
    assert!(cyan[2] > sheet[(80 + 15, 10)][2]);
    assert!(cyan[2] > sheet[(80 + 12, 10)][2]);
    assert_eq!(sheet[(0, 0)], sheet[(40, 0)]);
    for (x, channel) in [(12, 0), (15, 1), (16, 2)] {
        let tint = sheet[(80 + x, 10)].0;
        assert_eq!(tint[channel], *tint.iter().max().unwrap(), "{x} {tint:?}");
    }

    let half = ok(
        &project,
        &[
            "op",
            "update",
            photo,
            op,
            "--strength",
            "0.5",
            "--expect-revision",
            as_str(&refined["id"]),
        ],
    );
    ok(
        &project,
        &[
            "history",
            "undo",
            photo,
            "--expect-revision",
            as_str(&half["id"]),
        ],
    );
    assert_eq!(
        ok(
            &project,
            &[
                "history",
                "redo",
                photo,
                "--expect-revision",
                as_str(&refined["id"])
            ]
        )["id"],
        half["id"]
    );
    let upstream = as_str(&applied["graph"]["operations"][0]["id"]);
    let stale = ok(
        &project,
        &["op", "update", photo, upstream, "--strength", "0.8"],
    );
    assert_eq!(ok(&project, &["external", "inspect", photo, op]), "stale");
    write(
        json!({"preparation":id,"candidate":alternate,"expected_revision":stale["id"],"replace":op}),
    );
    assert_eq!(
        invoke(&project, &["external", "apply", as_path(&definition)], 4)["error"]["code"],
        "retouch_needs_review"
    );
    ok(
        &project,
        &[
            "op", "crop", photo, "--x", "2", "--y", "2", "--width", "32", "--height", "28",
            "--index", "1",
        ],
    );
    assert_eq!(
        ok(&project, &["external", "inspect", photo, op]),
        "safely_remappable"
    );

    let moved = root.join("moved.json");
    fs::rename(project, &moved).unwrap();
    let historical = root.join("historical.png");
    ok(
        &moved,
        &[
            "export",
            photo,
            "--revision",
            as_str(&applied["id"]),
            "-o",
            as_path(&historical),
        ],
    );
    assert_eq!(image::open(historical).unwrap().to_rgba16(), current);
    ok(&moved, &["project", "validate"]);
}

#[test]
fn external_full_frame_import_uses_oriented_alpha_and_independent_opacity() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("full.json");
    let base = dir.path().join("base.png");
    let candidate = dir.path().join("alpha.png");
    let result = dir.path().join("result.png");
    let args = dir.path().join("args.json");
    ImageBuffer::from_pixel(16, 16, Rgba([90_u8, 90, 90, 255]))
        .save(&base)
        .unwrap();
    ImageBuffer::from_fn(8, 8, |x, _| {
        Rgba([210_u8, 40, 60, if x > 3 { 255 } else { 0 }])
    })
    .save(&candidate)
    .unwrap();
    let write = |data: Value| fs::write(&args, serde_json::to_vec(&data).unwrap()).unwrap();
    ok(&root, &["project", "create"]);
    let source = ok(&root, &["import", as_path(&base)]);
    let photo = as_str(&source[0]["short_id"]);
    write(json!({"photo":photo,"revision":{"type":"original"}}));
    let prepared = ok(&root, &["external", "prepare", as_path(&args)]);
    let id = as_str(&prepared["id"]);
    assert_eq!(
        prepared["manifest"]["crop"],
        json!({"x":0,"y":0,"width":16,"height":16})
    );
    write(json!({"preparation":id,"path":candidate}));
    let candidate = ok(&root, &["external", "import", as_path(&args)]);
    write(
        json!({"preparation":id,"candidate":candidate["id"],"expected_revision":source[0]["current_revision"],
        "strength":0.5,"blend":{"opacity":0.5}}),
    );
    let reviewed = ok(&root, &["external", "apply", as_path(&args), "--review"]);
    let revision = &reviewed["revision"];
    let review = &reviewed["review"];
    assert_eq!(review["revision_id"], revision["id"]);
    let sheet = image::open(as_str(&review["sheets"][0]["artifact"]["path"]))
        .unwrap()
        .to_rgb8();
    assert_eq!(sheet.dimensions(), (48, 16));
    assert_eq!(sheet[(0, 6)], sheet[(16, 6)]);
    assert!(sheet[(47, 6)][1] > sheet[(32, 6)][1]);
    let operation = &revision["graph"]["operations"][0];
    assert_eq!(operation["strength"], 0.5);
    assert_eq!(
        operation["adjustment"]["parameters"]["blend"]["opacity"],
        0.5
    );
    ok(&root, &["export", photo, "-o", as_path(&result)]);
    let actual = image::open(result).unwrap().to_rgb8();
    assert_eq!(actual.get_pixel(0, 6).0, [90, 90, 90]);
    assert!((110..155).contains(&actual.get_pixel(15, 6).0[0]));
    assert_eq!(sheet[(31, 6)], actual[(15, 6)]);

    let aligned = dir.path().join("aligned.png");
    write(json!({
        "preparation": id,
        "candidate": candidate["id"],
        "expected_revision": revision["id"],
        "replace": operation["id"],
        "blend": {"alignment": {"matrix": [[2.0, 0.0, -6.0], [0.0, 2.0, 0.0]]}}
    }));
    let response = decode(
        command(&root)
            .env("OPENRETOUCH_INSPECTION_MIB", "0")
            .args(["external", "apply", as_path(&args), "--review"])
            .bounded_output()
            .unwrap(),
        0,
    );
    let replacement = &response["result"]["data"];
    assert_eq!(replacement["operation_id"], operation["id"]);
    assert!(replacement["review"].is_null());
    assert_eq!(replacement["review_error"]["code"], "unsupported");
    let full = ok(
        &root,
        &[
            "external",
            "evidence",
            photo,
            as_str(&operation["id"]),
            "--view",
            "review",
            "--baseline",
            "original",
        ],
    );
    assert_eq!(full["revision_id"], replacement["revision"]["id"]);
    assert_eq!(full["baseline_revision_id"], source[0]["current_revision"]);
    ok(&root, &["export", photo, "-o", as_path(&aligned)]);
    let aligned = image::open(aligned).unwrap().to_rgb8();
    assert_eq!(aligned.get_pixel(15, 6).0, [90, 90, 90]);
    assert!(aligned.get_pixel(8, 6).0[0] > 190);
}

#[test]
fn boundary_refinement_keeps_native_mask_patches_and_painted_corrections() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("masks.json");
    let source = root.join("input.png");
    let photo = ImageBuffer::from_fn(24, 12, |x, _| {
        if x < 12 {
            Rgba([22000_u16, 16000, 15000, u16::MAX])
        } else {
            Rgba([19000_u16, 22000, 24000, u16::MAX])
        }
    });
    DynamicImage::ImageRgba16(photo).save(&source).unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&imported[0]["short_id"]);
    let request_path = root.join("mask.json");
    let write = |definition| {
        fs::write(
            &request_path,
            serde_json::to_vec(&json!({"definition": definition})).unwrap(),
        )
        .unwrap();
    };
    let resolve = |definition| {
        write(definition);
        let saved = ok(
            &project,
            &["masks", "resolve", photo, as_path(&request_path)],
        );
        as_str(&saved["mask"]["id"]).to_owned()
    };
    let export = |id: &str, name: &str| {
        let path = root.join(name);
        ok(&project, &["masks", "export", id, "-o", as_path(&path)]);
        image::open(path).unwrap().into_luma16()
    };
    let base =
        resolve(json!({"type":"rectangle","rect":{"x":2.0,"y":1.0,"width":8.0,"height":10.0}}));
    let file = root.join("crop.png");
    let roi = json!({"x":8,"y":4,"width":4,"height":3});
    let middle = [0, 30000, 32768, u16::MAX];
    ImageBuffer::from_fn(4, 3, |x, _| image::Luma([middle[x as usize]]))
        .save(&file)
        .unwrap();
    let patch =
        resolve(json!({"type":"patch","input":base,"path":file,"channel":"gray","roi":roi}));
    write(
        json!({"type":"patch","input":base,"path":file,"channel":"gray",
                "roi":{"x":8,"y":4,"width":5,"height":3}}),
    );
    assert_eq!(
        invoke(
            &project,
            &["masks", "resolve", photo, as_path(&request_path)],
            2
        )["error"]["code"],
        "invalid_argument"
    );
    fs::remove_file(&file).unwrap();
    let painted = resolve(json!({
        "type":"brush","base":patch,"erase":true,
        "points":[{"x":6.5,"y":5.5}],
        "settings":{"radius":1.0,"hardness":1.0,"opacity":0.75,"flow":1.0,"spacing":0.2}
    }));
    let preserved =
        resolve(json!({"type":"rectangle","rect":{"x":11.0,"y":3.0,"width":1.0,"height":1.0}}));
    let refine = |replace_manual| {
        resolve(json!({
            "type":"refine","input":painted,"replace_manual":replace_manual,
            "refinement":{"type":"boundary","profile":"silhouette","radius":2,
                          "roi":{"x":5,"y":3,"width":10,"height":6},
                          "preserve":preserved}
        }))
    };
    let refined = refine(false);
    let replaced = refine(true);
    let original = export(&base, "base.png");
    let patched = export(&patch, "patch.png");
    let brushed = export(&painted, "painted.png");
    let result = export(&refined, "refined.png");
    let override_result = export(&replaced, "override.png");
    for (x, y, pixel) in original.enumerate_pixels() {
        let in_patch = (8..12).contains(&x) && (4..7).contains(&y);
        let in_refinement = (5..15).contains(&x) && (3..9).contains(&y);
        if in_patch {
            assert_eq!(patched.get_pixel(x, y).0[0], middle[(x - 8) as usize]);
        } else {
            assert_eq!(patched.get_pixel(x, y), pixel);
        }
        if in_patch
            || !in_refinement
            || patched.get_pixel(x, y) != brushed.get_pixel(x, y)
            || (x, y) == (11, 3)
        {
            assert_eq!(result.get_pixel(x, y), brushed.get_pixel(x, y), "{x},{y}");
        }
    }
    assert_ne!(result, brushed);
    assert_ne!(override_result.get_pixel(9, 5), brushed.get_pixel(9, 5));
    assert_eq!(export(&patch, "historical.png"), patched);

    let review = ok(
        &project,
        &["masks", "boundary", &refined, "--roi", "8,4,4,3"],
    );
    assert_eq!(review["transition_pixels"], 6);
    assert_eq!(
        review["mapping"]["source"],
        json!({"x":8.0,"y":4.0,"width":4.0,"height":3.0})
    );
    assert_eq!(review["tiles"][0]["roi"], roi);
    let overlay = root.join("boundary.png");
    ok(
        &project,
        &[
            "masks",
            "overlay",
            &refined,
            "--boundary",
            "--transparent",
            "--roi",
            "8,4,4,3",
            "-o",
            as_path(&overlay),
        ],
    );
    let overlay = image::open(overlay).unwrap();
    assert_eq!((overlay.width(), overlay.height()), (4, 3));

    let path = resolve(json!({"type":"polygon","points":[
        {"x":13.0,"y":3.0},{"x":15.0,"y":3.0},{"x":14.0,"y":5.0}
    ]}));
    let combined = resolve(json!({"type":"combine","operator":"union",
                                  "inputs":[refined,path],"preserve":[path]}));
    let combined_result = resolve(json!({"type":"refine","input":combined,
        "refinement":{"type":"boundary","profile":"silhouette","radius":2}}));
    let feathered = resolve(json!({"type":"refine","input":combined,
        "refinement":{"type":"feather","radius":2}}));
    let feathered_values = export(&feathered, "feathered.png");
    let path_values = export(&path, "path.png");
    let combined_values = export(&combined, "combined.png");
    let combined_result_values = export(&combined_result, "combined-refined.png");
    for (x, y, pixel) in path_values.enumerate_pixels() {
        if pixel.0[0] > 0 {
            assert_eq!(
                combined_result_values.get_pixel(x, y),
                combined_values.get_pixel(x, y)
            );
            assert_eq!(
                feathered_values.get_pixel(x, y),
                combined_values.get_pixel(x, y)
            );
        }
    }
    ok(&project, &["project", "validate"]);
}

#[test]
fn boundary_memory_budget_counts_resident_masks_and_tile_scratch() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("masks.json");
    let source = root.join("input.png");
    image::RgbImage::new(2048, 1024).save(&source).unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&imported[0]["short_id"]);
    let warm = root.join("warm.png");
    ok(
        &project,
        &[
            "inspect",
            "roi",
            photo,
            "--x",
            "300",
            "--y",
            "180",
            "--width",
            "120",
            "--height",
            "120",
            "-o",
            as_path(&warm),
        ],
    );
    let request = root.join("mask.json");
    let write = |definition: &Value| {
        fs::write(
            &request,
            serde_json::to_vec(&json!({"definition": definition})).unwrap(),
        )
        .unwrap();
    };
    let args = ["masks", "resolve", photo, as_path(&request)];
    let resolve = |definition| {
        write(&definition);
        ok(&project, &args)["mask"]["id"].clone()
    };
    let base = resolve(
        json!({"type":"rectangle","rect":{"x":300.0,"y":200.0,"width":800.0,"height":400.0}}),
    );
    let painted = resolve(json!({
        "type":"brush","base":base,"erase":true,"points":[{"x":310.5,"y":220.5}],
        "settings":{"radius":1.0,"hardness":1.0,"opacity":1.0,"flow":1.0,"spacing":0.2}
    }));
    let mut definition = json!({
        "type":"refine","input":painted,
        "refinement":{"type":"boundary","profile":"silhouette","radius":64,"preserve":base}
    });
    let run = |status| {
        decode(
            command(&project)
                .args(args)
                .env("OPENRETOUCH_MEMORY_MIB", "64")
                .bounded_output()
                .unwrap(),
            status,
        )
    };
    write(&definition);
    let error = run(5);
    assert_eq!(error["error"]["code"], "unsupported");
    assert!(as_str(&error["error"]["message"]).contains("estimated raster memory"));
    definition["refinement"]["roi"] = json!({"x":300,"y":180,"width":120,"height":120});
    write(&definition);
    run(0);
}

#[test]
fn harmonization_preserves_light_mask_protection_and_saved_reference_provenance() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("skin.json");
    let source = root.join("input.png");
    image::RgbImage::from_fn(208, 112, |x, y| {
        let light = (y / 5) as u8;
        let pore = ((x * 17 + y * 7) % 5) as u8;
        if x >= 160 {
            image::Rgb(match x {
                160..=164 => [255, 255, 248],
                165..=168 => [2, 2, 2],
                169..=173 => [185, 85, 192],
                _ => [169 + light + pore, 126 + light, 92 + light],
            })
        } else if x < 85 {
            image::Rgb([171 + light + pore, 99 + light, 99 + light])
        } else {
            image::Rgb([170 + light + pore, 114 + light, 102 + light])
        }
    })
    .save(&source)
    .unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source)]);
    let id = as_str(&imported[0]["short_id"]);
    let temp = root.join("parameters.json");
    let mask = |x, y, width, height| {
        json_file(
            &temp,
            json!({"definition":{"type":"rectangle",
            "rect":{"x":x,"y":y,"width":width,"height":height}}}),
        );
        ok(&project, &["masks", "resolve", id, as_path(&temp)])["mask"]["id"].clone()
    };
    let target = mask(10, 8, 132, 96);
    let protection = mask(49, 38, 25, 21);
    let input = root.join("sample-input.json");
    json_file(
        &input,
        json!({"type":"photo","photo":id,"revision":{"type":"original"}}),
    );
    let region = root.join("sample-region.json");
    json_file(
        &region,
        json!({"type":"rectangle","rect":{"x":160,"y":10,"width":44,"height":90}}),
    );
    let sample = ok(
        &project,
        &[
            "samples",
            "save",
            "Cheek",
            "--input",
            as_path(&input),
            "--region",
            as_path(&region),
            "--space",
            "srgb",
        ],
    );
    let profile = &sample["skin_profile"]["distribution"];
    assert!(
        profile["rejected_outliers"].as_u64().unwrap() > 50,
        "{profile}"
    );
    assert!(
        profile["eligible_samples"].as_u64().unwrap() < 44 * 90,
        "{profile}"
    );
    for band in ["shadows", "midtones", "highlights"] {
        assert!(profile[band]["median"].is_array(), "{profile}");
    }
    json_file(
        &temp,
        json!({
            "type":"retouch",
            "masks":{"target":target,"protections":[{"mask":protection,"mode":"hard","strength":1.0}]},
            "parameters":{"tool":"skin","correction":{"type":"harmonize","settings":{
                "scale":28,"transition":12,"limit":0.045,"references":[
                    {"source":{"type":"named_sample","id":sample["id"]},"weight":0.8},
                    {"source":{"type":"oklab","value":[0.63,0.037,0.055]},"tone":"midtones","weight":0.2}
                ]
            }}}
        }),
    );
    let adjustment: Value = serde_json::from_slice(&fs::read(&temp).unwrap()).unwrap();
    let edit = ok(
        &project,
        &[
            "op",
            "add",
            id,
            "--parameters",
            as_path(&temp),
            "--strength",
            "0.7",
        ],
    );
    let op = as_str(&edit["graph"]["operations"][0]["id"]);
    let report = ok(&project, &["retouch", "report", id, op]);
    assert!(
        report["changed_pixels"].as_u64().unwrap() > 4_000,
        "{report}"
    );
    assert!(
        report["mean_absolute_luminance_delta"].as_f64().unwrap() < 1e-6,
        "{report}"
    );
    assert_eq!(
        report["harmonization"]["effective_operation_strength"],
        0.7_f32
    );
    assert_eq!(
        report["harmonization"]["references"][0]["distribution"],
        *profile
    );
    let render = |revision: &str, name: &str| {
        let path = root.join(name);
        ok(
            &project,
            &[
                "inspect",
                "image",
                id,
                "--revision",
                revision,
                "--bits",
                "16",
                "-o",
                as_path(&path),
            ],
        );
        image::open(path).unwrap().into_rgb16()
    };
    let before = render("original", "before.png");
    let after = render("current", "after.png");
    assert_ne!(before.get_pixel(30, 25), after.get_pixel(30, 25));
    for (x, y, pixel) in before.enumerate_pixels() {
        if !(10..142).contains(&x)
            || !(8..104).contains(&y)
            || (49..74).contains(&x) && (38..59).contains(&y)
        {
            assert_eq!(pixel, after.get_pixel(x, y), "unwanted change at {x},{y}");
        }
    }
    for view in [
        "compare",
        "effect",
        "chroma-difference",
        "luminance-difference",
    ] {
        let path = root.join(format!("{view}.png"));
        ok(
            &project,
            &[
                "retouch",
                "inspect",
                id,
                op,
                "--view",
                view,
                "--roi",
                "0,0,208,112",
                "--bits",
                "16",
                "-o",
                as_path(&path),
            ],
        );
        let image = image::open(path).unwrap();
        assert_eq!(image.height(), 112);
    }
    let mut light_only = adjustment;
    let settings = &mut light_only["parameters"]["correction"]["settings"];
    settings["hue"] = json!(0);
    settings["chroma"] = json!(0);
    settings["luminance"] = json!(1);
    json_file(&temp, light_only);
    ok(
        &project,
        &["op", "update", id, op, "--parameters", as_path(&temp)],
    );
    let light = ok(&project, &["retouch", "report", id, op]);
    assert!(
        light["mean_absolute_luminance_delta"].as_f64().unwrap() > 0.001,
        "{light}"
    );
    assert_eq!(light["harmonization"]["settings"]["luminance"], 1.0);
    assert_eq!(render(as_str(&edit["id"]), "pinned.png"), after);
}

#[test]
fn narrow_masked_skin_swatch_is_saved_between_full_image_grid_columns() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("skin.json");
    let source = root.join("wide.png");
    image::RgbImage::from_pixel(3_840, 96, image::Rgb([175, 129, 102]))
        .save(&source)
        .unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source)]);
    let input = root.join("sample-input.json");
    let region = root.join("sample-region.json");
    json_file(
        &input,
        json!({"type":"photo","photo":imported[0]["short_id"]}),
    );
    json_file(
        &region,
        json!({"type":"mask","mask":{"type":"polygon","points":[
            {"x":5,"y":5},{"x":10,"y":5},{"x":10,"y":65},{"x":5,"y":65}
        ]}}),
    );
    let sample = ok(
        &project,
        &[
            "samples",
            "save",
            "Narrow swatch",
            "--input",
            as_path(&input),
            "--region",
            as_path(&region),
        ],
    );
    assert_eq!(sample["statistics"]["selected_pixels"], 300);
    let profile = &sample["skin_profile"]["distribution"];
    assert_eq!(profile["eligible_samples"], 300, "{sample}");
    assert!(profile["midtones"]["median"].is_array());
    assert_eq!(
        ok(&project, &["samples", "show", as_str(&sample["id"])]),
        sample
    );
}

#[test]
fn adaptive_texture_exports_proposals_and_keeps_pinned_recovery_in_the_project() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let project = root.join("texture.json");
    let source = root.join("portrait.png");
    image::RgbImage::from_fn(116, 88, |x, y| {
        let spot = ((x as f32 - 58.0).hypot(y as f32 - 44.0) / 10.0).powi(2);
        let detail = (5.0 * (x as f32 * 0.85).cos() * (y as f32 * 0.64).sin()) as i32;
        let level = (x / 12) as i32 - (14.0 * (-spot).exp()) as i32 + detail;
        image::Rgb([(168 + level) as u8, (122 + level) as u8, (93 + level) as u8])
    })
    .save(&source)
    .unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&imported[0]["short_id"]);
    let request = root.join("request.json");
    let rect_mask = |x, y, width, height| {
        json_file(
            &request,
            json!({"definition":{"type":"rectangle",
            "rect":{"x":x,"y":y,"width":width,"height":height}}}),
        );
        ok(&project, &["masks", "resolve", photo, as_path(&request)])["mask"]["id"].clone()
    };
    let target = rect_mask(10, 8, 96, 72);
    let hard = rect_mask(26, 22, 15, 10);
    let masks = json!({"target":target,
        "protections":[{"mask":hard,"mode":"hard","strength":1.0}]});
    let add = |tool: Value| {
        json_file(
            &request,
            json!({"type":"retouch","masks":masks,"parameters":tool}),
        );
        ok(
            &project,
            &["op", "add", photo, "--parameters", as_path(&request)],
        )
    };
    let softened = add(json!({"tool":"frequency","settings":{
        "smoothing":0.9,"micro_tone":0.4,"texture_preservation":0.0,
        "separation_radius":4,"smoothing_radius":23,"transition":4
    }}));
    let edited = as_str(&softened["id"]);
    let smoothing = as_str(&softened["graph"]["operations"][0]["id"]);
    let report = ok(&project, &["retouch", "report", photo, smoothing]);
    assert_eq!(report["texture"]["effective_smoothing_radius"], 23);
    assert!(report["changed_pixels"].as_u64().unwrap() > 1000);

    for view in [
        "low-frequency",
        "high-frequency",
        "smoothing-mask",
        "texture-loss",
        "over-retouch",
        "luminance-difference",
        "dodge-proposal",
        "burn-proposal",
    ] {
        let path = root.join(format!("{view}.png"));
        ok(
            &project,
            &[
                "retouch",
                "inspect",
                photo,
                smoothing,
                "--view",
                view,
                "--roi",
                "0,0,116,88",
                "-o",
                as_path(&path),
            ],
        );
        let pixels = image::open(&path).unwrap().to_rgba16();
        if view.ends_with("proposal") {
            assert_eq!(pixels.get_pixel(30, 24)[3], 0);
            assert_eq!(pixels.get_pixel(0, 0)[3], 0);
            assert!(pixels.pixels().any(|p| p[3] > 0));
        }
    }
    let proposal = root.join("dodge-proposal.png");
    json_file(
        &request,
        json!({"definition":{"type":"import","path":as_path(&proposal),
        "channel":"alpha"}}),
    );
    let mask = ok(&project, &["masks", "resolve", photo, as_path(&request)]);
    assert!(mask["mask"]["bounds"].is_object());

    ok(&project, &["op", "exposure", photo, "--ev", "0.25"]);
    let recovered = add(json!({"tool":"frequency",
        "settings":{"texture_recovery":1.0,"separation_radius":4,
            "recovery_source":{"revision":edited,"operation":smoothing}}}));
    let recovery = as_str(&recovered["graph"]["operations"][2]["id"]);
    let report_after = ok(&project, &["retouch", "report", photo, recovery]);
    assert_eq!(
        report_after["texture"]["recovery_input_stage_key"],
        report["input_stage_key"]
    );
    assert!(report_after["changed_pixels"].as_u64().unwrap() > 100);
    assert!(
        report_after["mean_absolute_luminance_delta"]
            .as_f64()
            .unwrap()
            < 0.003
    );

    let restored = root.join("restored.json");
    fs::copy(&project, &restored).unwrap();
    assert_eq!(
        ok(&restored, &["retouch", "report", photo, recovery]),
        report_after
    );
    let render = |project: &Path, filename: &str| {
        let path = root.join(filename);
        ok(project, &["inspect", "image", photo, "-o", as_path(&path)]);
        image::open(path).unwrap().to_rgba16()
    };
    assert_eq!(
        render(&project, "master.png"),
        render(&restored, "restored.png")
    );
    let before = render(&project, "edited.png");
    ok(
        &project,
        &["op", "update", photo, recovery, "--strength", "0"],
    );
    let after = render(&project, "bypassed.png");
    for (x, y) in [(0, 0), (30, 24), (110, 82)] {
        assert_eq!(before.get_pixel(x, y), after.get_pixel(x, y));
    }
}

#[test]
fn historical_clone_and_texture_sources_reject_mixed_nesting() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let (project, imported) = texture_regression_project(dir.path());
    let photo = as_str(&imported["short_id"]);
    let request = dir.path().join("edit.json");
    let mask = texture_regression_mask(&project, photo, &request, 8);
    let add = |parameters: Value| {
        json_file(
            &request,
            json!({"type":"retouch", "masks":{"target":mask["id"]}, "parameters":parameters}),
        );
        ok(
            &project,
            &["op", "add", photo, "--parameters", as_path(&request)],
        )
    };
    let marker = || add(json!({"tool":"fixed_frequency", "settings":{"radius":5}}));
    let recovery = |revision: &Value, operation: &Value| {
        json!({"tool":"frequency", "settings":{"texture_recovery":1.0,
            "recovery_source":{"revision":revision["id"],"operation":operation}}})
    };
    let clone_from = |revision: &Value| {
        add(json!({"tool":"clone",
        "source":{"type":"revision","photo_id":imported["id"],"revision_id":revision["id"]},
        "strokes":[{
            "stroke":{"id":"00000000-0000-4000-8000-000000000001",
                "path":[{"x":32.5,"y":26.5}],"brush":{"radius":4.0}},
            "donor":{"type":"point","point":{"x":52.5,"y":26.5}}
        }]}))
    };

    let flat = marker();
    let pinned = add(recovery(&flat, &flat["graph"]["operations"][0]["id"]));
    assert!(
        ok(
            &project,
            &[
                "retouch",
                "report",
                photo,
                as_str(&pinned["graph"]["operations"][1]["id"])
            ]
        )["texture"]["recovery_input_stage_key"]
            .is_string()
    );
    let nested_clone = clone_from(&pinned);
    let clone_id = as_str(&nested_clone["graph"]["operations"][2]["id"]);
    let error = invoke(&project, &["retouch", "report", photo, clone_id], 4);
    assert_eq!(error["error"]["code"], "retouch_needs_review");
    assert!(as_str(&error["error"]["message"]).contains("pinned texture recovery"));

    for _ in 0..2 {
        ok(&project, &["history", "undo", photo]);
    }
    let flat_clone = clone_from(&flat);
    let clone_id = as_str(&flat_clone["graph"]["operations"][1]["id"]);
    ok(&project, &["retouch", "report", photo, clone_id]);
    let after_clone = marker();
    json_file(
        &request,
        json!({"type":"retouch","masks":{"target":mask["id"]},
            "parameters":recovery(&after_clone, &after_clone["graph"]["operations"][2]["id"])}),
    );
    let error = invoke(
        &project,
        &["op", "add", photo, "--parameters", as_path(&request)],
        2,
    );
    assert_eq!(error["error"]["code"], "invalid_graph");
    assert!(as_str(&error["error"]["message"]).contains("earlier historical donor"));
    assert_eq!(
        ok(&project, &["history", "show", photo])["id"],
        after_clone["id"]
    );
}

#[test]
fn first_texture_review_checks_pinned_masks_even_when_the_donor_raster_is_cached() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (project, imported) = texture_regression_project(root);
    let photo = as_str(&imported["short_id"]);
    let request = root.join("edit.json");
    let donor_mask = texture_regression_mask(&project, photo, &request, 5);
    let target = texture_regression_mask(&project, photo, &request, 13);
    let run = |args: &[&str]| {
        decode(
            command(&project)
                .env("OPENRETOUCH_CACHE_MIB", "64")
                .args(args)
                .bounded_output()
                .unwrap(),
            0,
        )["result"]["data"]
            .clone()
    };
    let add = |mask: &Value, parameters: Value| {
        json_file(
            &request,
            json!({"type":"retouch","masks":{"target":mask["id"]},"parameters":parameters}),
        );
        run(&["op", "add", photo, "--parameters", as_path(&request)])
    };
    add(&donor_mask, json!({"tool":"dodge","ev":0.2,"strokes":[]}));
    let pinned = add(
        &target,
        json!({"tool":"fixed_frequency","settings":{"radius":5}}),
    );
    let operation = &pinned["graph"]["operations"][1]["id"];
    let report = run(&["retouch", "report", photo, as_str(operation)]);
    let cached_stage = cache_dir(&project)
        .join("cache-v1")
        .join(as_str(&report["input_stage_key"]));
    assert!(cached_stage.is_file());

    for _ in 0..2 {
        run(&["history", "undo", photo]);
    }
    let edited = add(
        &target,
        json!({"tool":"frequency","settings":{
            "texture_recovery":1.0,"recovery_source":{"revision":pinned["id"],"operation":operation}
        }}),
    );
    let recovery = as_str(&edited["graph"]["operations"][0]["id"]);
    let review = || {
        run(&["review", "batch", "--photo", photo, "--operation", recovery])
            ["photos"][0]["operations"][0].clone()
    };
    let asset = format!("masks-v1/{}", as_str(&donor_mask["asset_blake3"]));
    let original = set_asset(&project, &asset, None).unwrap();
    let first = review();
    assert_eq!(first["reused"], false, "{first}");
    assert_eq!(first["error"]["code"], "invalid_project", "{first}");

    set_asset(&project, &asset, Some(original));
    let first_valid = review();
    assert!(first_valid["error"].is_null(), "{first_valid}");
    assert_eq!(first_valid["reused"], false);
    assert_eq!(review()["reused"], true);
    set_asset(&project, &asset, None);
    let cached = review();
    assert_eq!(cached["reused"], false, "{cached}");
    assert_eq!(cached["error"]["code"], "invalid_project", "{cached}");
}

#[test]
fn dodge_and_burn_proposals_require_an_alpha_preserving_format() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (project, imported) = texture_regression_project(root);
    let photo = as_str(&imported["short_id"]);
    let request = root.join("edit.json");
    let mask = texture_regression_mask(&project, photo, &request, 8);
    json_file(
        &request,
        json!({"type":"retouch","masks":{"target":mask["id"]},
            "parameters":{"tool":"frequency","settings":{"micro_tone":1.0}}}),
    );
    let edit = ok(
        &project,
        &["op", "add", photo, "--parameters", as_path(&request)],
    );
    let operation = as_str(&edit["graph"]["operations"][0]["id"]);
    for view in ["dodge-proposal", "burn-proposal"] {
        let jpeg = root.join(format!("{view}.jpg"));
        let error = invoke(
            &project,
            &[
                "retouch",
                "inspect",
                photo,
                operation,
                "--view",
                view,
                "-o",
                as_path(&jpeg),
            ],
            2,
        );
        assert_eq!(error["error"]["code"], "invalid_argument");
        assert!(!jpeg.exists());

        let tiff = root.join(format!("{view}.tiff"));
        ok(
            &project,
            &[
                "retouch",
                "inspect",
                photo,
                operation,
                "--view",
                view,
                "-o",
                as_path(&tiff),
            ],
        );
        let image = image::open(tiff).unwrap();
        assert!(image.color().has_alpha());
        assert!(image.to_rgba16().pixels().any(|pixel| pixel[3] > 0));
    }
    let jpeg = root.join("compare.jpg");
    ok(
        &project,
        &["retouch", "inspect", photo, operation, "-o", as_path(&jpeg)],
    );
    assert!(jpeg.is_file());
}

#[test]
fn flyaway_paths_are_reviewed_and_repaired_independently_on_the_native_grid() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("hair.openretouch.json");
    let source = root.join("input.png");
    let clean = |x, y| 28400 + 30 * x as u16 + 26 * y as u16;
    let mask_x = |y| 39 + y / 18;
    ImageBuffer::from_fn(112, 90, |x, y| {
        let value = clean(x, y);
        let value = if (15..73).contains(&y) && x == mask_x(y) {
            value - 9000
        } else if (19..70).contains(&y) && x == 74 {
            value + 7800
        } else {
            value
        };
        Rgba([value, value, value, 65535_u16])
    })
    .save(&source)
    .unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&imported[0]["short_id"]);
    let initial = as_str(&imported[0]["current_revision"]);
    let file = root.join("hair.json");
    let path = as_path(&file);
    let write = |value: Value| fs::write(&file, serde_json::to_vec(&value).unwrap()).unwrap();
    let mask = |x, y, width, height| {
        write(
            json!({"definition":{"type":"rectangle","rect":{"x":x,"y":y,"width":width,"height":height}}}),
        );
        ok(&project, &["masks", "resolve", photo, path])["mask"]["id"].clone()
    };
    let target = mask(12, 9, 87, 75);
    let protected = mask(38, 35, 8, 5);
    let masks =
        json!({"target":target,"protections":[{"mask":protected,"mode":"hard","strength":1.0}]});
    let hair_context = mask(14, 11, 18, 65);
    let face_context = mask(34, 12, 21, 64);
    let clothes_context = mask(67, 12, 21, 64);
    write(
        json!({"masks":masks,"threshold":0.025,"min_length":14,"limit":8,
        "hair":hair_context,"face":face_context,"clothing":clothes_context}),
    );
    let detect = [
        "retouch",
        "hair",
        "detect",
        photo,
        path,
        "--request-id",
        "flyaway-detection",
    ];
    let set = ok(&project, &detect);
    assert_eq!(set, ok(&project, &detect));
    assert_eq!(set["revision_id"], initial);
    assert_eq!(
        ok(&project, &["photos", "show", photo])["current_revision"],
        initial
    );
    let set_id = as_str(&set["id"]);
    let candidates = set["candidates"].as_array().unwrap();
    let candidate_at = |desired: f64| {
        candidates
            .iter()
            .find(|c| {
                let path = c["path"].as_array().unwrap();
                (path[path.len() / 2]["x"].as_f64().unwrap() - desired).abs() < 2.0
            })
            .unwrap()
    };
    let dark = candidate_at(41.0);
    let bright = candidate_at(74.5);
    assert_eq!(bright["status"], "unreviewed");
    assert_eq!(dark["context"], "face");
    assert_eq!(bright["context"], "clothing");
    let dark_id = as_str(&dark["id"]);
    let bright_id = as_str(&bright["id"]);
    let overlay = ok(
        &project,
        &[
            "retouch",
            "hair",
            "overlay",
            set_id,
            "--roi",
            "12,9,87,75",
            "-o",
            as_path(&root.join("candidate-overlay.png")),
        ],
    );
    assert_eq!(overlay["artifact"]["retouch"]["revision_id"], initial);
    write(json!([{"candidate":dark_id}]));
    let repair = [
        "retouch",
        "hair",
        "repair",
        set_id,
        path,
        "--expect-revision",
        initial,
    ];
    assert_eq!(
        invoke(&project, &repair, 4)["error"]["code"],
        "retouch_needs_review"
    );

    let dark_path: Vec<_> = (15..73)
        .map(|y| {
            json!({
                "x":f64::from(mask_x(y)) + 0.5,"y":f64::from(y) + 0.5,
                "width": if y < 40 { 1.0 } else { 2.25 }
            })
        })
        .collect();
    write(
        json!([{"candidate":dark_id,"status":"accepted","path":dark_path},
        {"candidate":bright_id,"status":"rejected"}]),
    );
    let reviewed = ok(&project, &["retouch", "hair", "review", set_id, path]);
    let amended = reviewed["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == dark_id)
        .unwrap();
    assert_eq!(amended["path"][35]["width"], 2.25);
    assert!(amended["evidence"].is_null());
    write(json!([{"candidate":bright_id,"status":"accepted"}]));
    ok(&project, &["retouch", "hair", "review", set_id, path]);
    write(
        json!([{"candidate":dark_id},{"candidate":bright_id,"method":"heal",
        "donor":{"type":"auto","search_radius":22},"strength":0.42}]),
    );
    let edited = ok(&project, &repair);
    let ops = edited["graph"]["operations"].as_array().unwrap();
    assert_eq!(ops.len(), 2);
    let first = as_str(&ops[0]["id"]);
    let second = as_str(&ops[1]["id"]);
    let report = |id| ok(&project, &["retouch", "report", photo, id]);
    let restored = report(first);
    assert!(restored["hair_quality"].is_object());
    assert!(restored["changed_pixels"].as_u64().unwrap() > 30);
    assert_eq!(
        restored["repair_issues"]
            .as_array()
            .map(Vec::len)
            .unwrap_or(0),
        0
    );
    assert!(restored["hair_quality"]["sampled_pixels"].as_u64().unwrap() > 30);
    assert!(
        report(second)["donors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["selected"] == true)
    );
    for view in [
        "effect",
        "donors",
        "hair-residual",
        "hair-direction",
        "repair-seams",
        "compare",
    ] {
        ok(
            &project,
            &[
                "retouch",
                "inspect",
                photo,
                second,
                "--view",
                view,
                "--roi",
                "12,9,87,75",
                "-o",
                as_path(&root.join(format!("{view}.png"))),
            ],
        );
    }
    let batch = ok(
        &project,
        &["review", "batch", "--photo", photo, "--operation", second],
    );
    let checks = batch["photos"][0]["operations"][0]["checks"]
        .as_array()
        .unwrap();
    assert!(
        checks
            .iter()
            .any(|c| c["issue"] == "hair_residual" && c["status"] == "evaluated")
    );
    assert!(
        checks
            .iter()
            .any(|c| c["issue"] == "hair_direction_discontinuity")
    );
    let render = |revision, label| {
        let dest = root.join(format!("{label}.png"));
        ok(
            &project,
            &[
                "inspect",
                "roi",
                photo,
                "--revision",
                revision,
                "--x",
                "0",
                "--y",
                "0",
                "--width",
                "112",
                "--height",
                "90",
                "--bits",
                "16",
                "-o",
                as_path(&dest),
            ],
        );
        image::open(dest).unwrap().into_rgb16()
    };
    let before = render(initial, "before");
    let after = render(as_str(&edited["id"]), "after");
    for (x, y, p) in before.enumerate_pixels() {
        if ((38..46).contains(&x) && (35..40).contains(&y))
            || (x.abs_diff(mask_x(y)) > 3 && x.abs_diff(74) > 3)
        {
            assert_eq!(p, after.get_pixel(x, y));
        }
    }
    assert_ne!(
        before.get_pixel(mask_x(51), 51),
        after.get_pixel(mask_x(51), 51)
    );
    let disabled = ok(
        &project,
        &["op", "update", photo, first, "--enabled", "false"],
    );
    let only_bright = render(as_str(&disabled["id"]), "only-bright");
    assert_eq!(
        only_bright.get_pixel(mask_x(51), 51),
        before.get_pixel(mask_x(51), 51)
    );
    assert_ne!(only_bright.get_pixel(74, 51), before.get_pixel(74, 51));

    ok(&project, &["project", "validate"]);
}

#[test]
fn refined_liquify_reports_control_loss_to_batch_review_and_pins_the_line() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("liquify.json");
    let source = root.join("input.png");
    ImageBuffer::from_fn(96, 72, |x, y| {
        let texture = if x % 7 < 2 || y % 9 < 2 { 23 } else { 0 };
        Rgba([80 + x as u8 + texture, 95 + y as u8, 100, 255])
    })
    .save(&source)
    .unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&imported[0]["short_id"]);
    let file = root.join("warp.json");
    json_file(
        &file,
        json!({
            "type":"retouch",
            "parameters":{
                "tool":"liquify", "max_displacement":6,
                "constraints":{"lines":[[{"x":48.5,"y":10.5},{"x":48.5,"y":61.5}]]},
                "strokes":[{"mode":"push", "vector":[5,0],
                    "stroke":{"id":"00000000-0000-4000-8000-000000000001",
                              "brush":{"radius":28},"path":[{"x":48.5,"y":36.5}]}}]
            }
        }),
    );
    let edited = ok(
        &project,
        &["op", "add", photo, "--parameters", as_path(&file)],
    );
    let operation = as_str(&edited["graph"]["operations"][0]["id"]);
    let revision = as_str(&edited["id"]);
    let report = ok(
        &project,
        &[
            "retouch",
            "report",
            photo,
            operation,
            "--revision",
            revision,
        ],
    );
    assert_eq!(report["warp"]["invalid_samples"], 0);
    assert_eq!(report["warp"]["invalid_cells"], 0);
    assert_eq!(
        report["warp"]["refinement"]["line_displacement_pixels"],
        json!([0.0])
    );
    let control = &report["warp"]["refinement"]["strokes"][0]["control"];
    assert_eq!(control["requested_destination"]["x"], 48.5);
    assert!(control["destination_error_pixels"].as_f64().unwrap() > 2.0);

    let lines = root.join("constraints.png");
    ok(
        &project,
        &[
            "retouch",
            "inspect",
            photo,
            operation,
            "--view",
            "constraints",
            "--roi",
            "15,8,67,58",
            "-o",
            as_path(&lines),
        ],
    );
    assert!(lines.is_file());
    let review = ok(&project, &["review", "batch", "--min-priority", "low"]);
    let finding = review["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["evidence"]["magnitude_unit"] == "constrained_field_diagnostics")
        .unwrap();
    assert_eq!(finding["operation_id"], operation);
    assert!(
        finding["evidence"]["details"]["maximum_explicit_control_error_fraction"]
            .as_f64()
            .unwrap()
            > 0.4
    );
}

#[test]
fn external_registration_is_inspectable_and_reopens_without_the_return_file() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let project = root.join("align.json");
    let source = root.join("source.png");
    let returned = root.join("returned.png");
    let definition = root.join("definition.json");
    let write = |data: Value| json_file(&definition, data);
    let args = |command: &str| ok(&project, &["external", command, as_path(&definition)]);
    let (width, height) = (176, 144);
    let original = ImageBuffer::from_fn(width, height, |x, y| {
        let noise = (x * 31 + y * 103 + x * y * 113) % 71;
        let block = (x / 11 * 13 + y / 9 * 17 + (x / 11) * (y / 9) * 7) % 98;
        let value = (45 + noise + block) as u8;
        Rgba([value, value.saturating_add(12), value - 8, 255])
    });
    original.save(&source).unwrap();
    let modified = ImageBuffer::from_fn(width, height, |x, y| {
        let u = (x + 4).min(width - 1);
        let v = y.saturating_sub(3);
        let mut pixel = *original.get_pixel(u, v);
        if (70..104).contains(&u) && (57..86).contains(&v) {
            pixel[0] = pixel[0].saturating_add(25);
        }
        pixel
    });
    modified.save(&returned).unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&imported[0]["short_id"]);
    let previous = ok(&project, &["op", "exposure", photo, "--ev", "0.1"]);
    let base = as_str(&previous["id"]);
    let mask = |x, y, width, height| {
        write(
            json!({"definition":{"type":"rectangle","rect":{"x":x,"y":y,"width":width,"height":height}}}),
        );
        ok(&project, &["masks", "resolve", photo, as_path(&definition)])["mask"]["id"].clone()
    };
    let target = mask(58, 46, 58, 53);
    let protection = mask(83, 60, 4, 18);
    let detail = mask(60, 50, 8, 42);
    write(json!({"photo":photo,"masks":{"target":target,
        "protections":[{"mask":protection,"mode":"hard","strength":1}]},
        "crop":{"x":0,"y":0,"width":width,"height":height}}));
    let preparation = args("prepare")["id"].clone();
    write(json!({"preparation":preparation,"path":returned}));
    let candidate = args("import")["id"].clone();
    write(
        json!({"preparation":preparation,"candidate":candidate,"evidence":true,"overlay_opacity":0.35}),
    );
    let automatic = args("align");
    assert_eq!(automatic["status"], "qualified", "{automatic}");
    let proposed = &automatic["proposals"][0];
    let offset = |row: usize| proposed["transform"]["matrix"][row][2].as_f64().unwrap();
    assert!((offset(0) - 4.0).abs() < 0.35);
    assert!((offset(1) + 3.0).abs() < 0.35);
    assert!(proposed["inliers"].as_u64().unwrap() > 10);
    assert!(proposed["correspondences"][0]["source"].is_object());
    assert!(
        project
            .join(as_str(&proposed["evidence"]["artifact"]["path"]))
            .is_file()
    );
    assert_eq!(
        ok(&project, &["photos", "show", photo])["current_revision"],
        base
    );

    write(
        json!({"preparation":preparation,"candidate":candidate,"mode":{"type":"manual",
        "model":"translation","points":[{"candidate":[32.5,44.5],"reference":[36.5,41.5]}]}}),
    );
    let manual = args("align");
    let matrix = &manual["proposals"][0]["transform"];
    assert_eq!(matrix, &json!({"matrix":[[1.0,0.0,4.0],[0.0,1.0,-3.0]]}));
    assert_eq!(manual["status"], "user_specified");
    assert!(manual["reliable_proposal"].is_null());

    write(json!({"preparation":preparation,"candidate":candidate,
        "mode":{"type":"original"},"placement":{"x":8,"y":10,"width":130,"height":100},
        "stable_regions":[{"x":8,"y":10,"width":25,"height":25}]}));
    let nominal = args("align");
    assert_eq!(nominal["mapping"]["source"]["x"], 8.0);
    assert_eq!(nominal["mapping"]["source"]["y"], 10.0);
    assert_eq!(
        nominal["proposals"][0]["transform"],
        nominal["nominal_transform"]
    );

    let blend = json!({"alignment":matrix,"compositing":{"seam":"multiband",
        "seam_strength":0.8,"seam_radius":5,"color":{"exposure":1,"white_balance":1},
        "detail_restore":{"masks":{"target":detail},"strength":0.7}}});
    write(
        json!({"preparation":preparation,"candidate":candidate,"expected_revision":base,"blend":blend}),
    );
    let accepted = args("apply");
    let operation = &accepted["graph"]["operations"][1];
    let id = as_str(&operation["id"]);
    assert!(operation["adjustment"].get("version").is_none());
    let before = root.join("before.png");
    let after = root.join("after.png");
    ok(
        &project,
        &["export", photo, "--revision", base, "-o", as_path(&before)],
    );
    fs::remove_file(returned).unwrap();
    ok(&project, &["export", photo, "-o", as_path(&after)]);
    let a = image::open(&before).unwrap().to_rgba16();
    let b = image::open(&after).unwrap().to_rgba16();
    let mut changed = 0;
    for (x, y, p) in a.enumerate_pixels() {
        if p != b.get_pixel(x, y) {
            assert!((58..116).contains(&x) && (46..99).contains(&y));
            assert!(!((83..87).contains(&x) && (60..78).contains(&y)));
            changed += 1;
        }
    }
    assert!(changed > 100);
    let evidence = ok(
        &project,
        &["external", "evidence", photo, id, "--view", "diagnostics"],
    );
    assert_eq!(evidence["operation_id"], id);
    assert_eq!(evidence["revision_id"], accepted["id"]);
    assert_eq!(evidence["candidate_ids"][0], candidate);
    assert_eq!(evidence["measurements"][0]["hard_protection_violations"], 0);
    assert_eq!(ok(&project, &["history", "undo", photo])["id"], base);
    assert_eq!(
        ok(&project, &["history", "redo", photo])["id"],
        accepted["id"]
    );
    let repeated = root.join("repeated.png");
    ok(&project, &["export", photo, "-o", as_path(&repeated)]);
    assert_eq!(fs::read(repeated).unwrap(), fs::read(after).unwrap());

    let mut revised_blend = blend;
    revised_blend["compositing"]["seam_strength"] = json!(0.3);
    write(
        json!({"preparation":preparation,"candidate":candidate,"expected_revision":accepted["id"],
        "replace":id,"blend":revised_blend}),
    );
    let revised = args("apply");
    assert_eq!(revised["graph"]["operations"][1]["id"], id);
    assert_eq!(
        revised["graph"]["operations"][1]["adjustment"]["parameters"]["blend"]["alignment"],
        *matrix
    );
}

#[test]
fn revision_review_reserves_the_baseline_during_a_cold_render() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("review.json");
    let source = dir.path().join("source.png");
    let patch = dir.path().join("patch.png");
    let definition = dir.path().join("definition.json");
    image::RgbImage::new(1024, 1024).save(&source).unwrap();
    image::RgbImage::new(16, 16).save(&patch).unwrap();
    ok(&project, &["project", "create"]);
    let photos = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&photos[0]["short_id"]);
    let external = |action: &str, data: Value| {
        json_file(&definition, data);
        ok(&project, &["external", action, as_path(&definition)])
    };
    let prepared = external(
        "prepare",
        json!({"photo":photo,"crop":{"x":0,"y":0,"width":16,"height":16}}),
    );
    let candidate = external("import", json!({"preparation":prepared["id"],"path":patch}));
    let applied = external(
        "apply",
        json!({"preparation":prepared["id"],"candidate":candidate["id"],"expected_revision":photos[0]["current_revision"]}),
    );
    let op = as_str(&applied["graph"]["operations"][0]["id"]);
    let result = command(&project)
        .env("OPENRETOUCH_MEMORY_MIB", "64")
        .env("OPENRETOUCH_CACHE_MIB", "0")
        .args([
            "external",
            "evidence",
            photo,
            op,
            "--view",
            "review",
            "--baseline",
            "original",
        ])
        .bounded_output()
        .unwrap();
    let error = decode(result, 5);
    assert_eq!(error["error"]["code"], "unsupported");
    assert!(
        as_str(&error["error"]["message"]).contains("estimated raster memory 56623104 bytes"),
        "{error}"
    );
}

#[test]
fn portrait_review_preserves_native_candidate_and_undo() {
    use serde_json::json;
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("portrait.json");
    let source = root.join("source.png");
    let native = root.join("generated.png");
    let request = root.join("request.json");
    let cli = |args: &[&str]| ok(&project, args);
    let external = |command: &str, data: Value| {
        json_file(&request, data);
        cli(&["external", command, as_path(&request)])
    };
    for (path, scale, offset, base) in [(&source, 1, 0., 190.), (&native, 2, 2., 230.)] {
        image::RgbImage::from_fn(192 * scale, 160 * scale, |x, y| {
            let x = (x as f32 + 0.5) / scale as f32;
            let y = (y as f32 + 0.5) / scale as f32 - offset;
            let mut v = base;
            for cx in [55., 68., 81.] {
                v -= 130. * (-((x - cx).powi(2) + (y - 60.).powi(2)) / 7.).exp();
            }
            image::Rgb([v as u8, v as u8, v as u8])
        })
        .save(path)
        .unwrap();
    }
    cli(&["project", "create"]);
    let photo = &cli(&["import", as_path(&source)])[0];
    let prep = external("prepare", json!({"photo":photo["short_id"]}));
    let id = as_str(&prep["id"]);
    let version = || {
        serde_json::from_slice::<Value>(&fs::read(&project).unwrap()).unwrap()["version"].clone()
    };
    assert_eq!(version(), 1);
    let imported = external(
        "import",
        json!({"preparation":id,"path":native,"portrait":true}),
    );
    assert_eq!(version(), 2);
    assert_eq!(cli(&["project", "info"])["schema_version"], 2);
    fs::remove_file(&native).unwrap();
    let preview = external(
        "portrait",
        json!({"preparation":id,"candidate":imported["id"],
        "face":{"x":0,"y":0,"width":192,"height":160},
        "mode":{"type":"original"},"landmarks":{"type":"manual","left_eye":[[55,60],[68,60],[81,60]],"lips":[[86,120],[101,120]]}}),
    );
    assert_eq!(preview["regions"][0]["status"], "corrected");
    assert_eq!(preview["regions"][2]["status"], "insufficient_evidence");
    let sheet = extract_asset(&project, as_str(&preview["sheet"]["path"]));
    assert_eq!(image::image_dimensions(sheet).unwrap(), (1152, 388));
    assert_eq!(
        cli(&["photos", "show", as_str(&photo["short_id"])])["current_revision"],
        photo["current_revision"]
    );
    let accepted = cli(&["external", "accept-portrait", id, as_str(&preview["id"])]);
    assert_eq!(accepted["asset_hash"], imported["source_blake3"]);
    assert_eq!(version(), 2);
    let reopened = cli(&["external", "show", id]);
    assert_eq!(reopened["portraits"][0]["accepted_photo"], accepted["id"]);
    assert_eq!(reopened["candidates"][0]["asset"], imported["asset"]);
    let result = as_str(&accepted["short_id"]);
    let export = |name: &str| {
        let path = root.join(name);
        cli(&["export", result, "-o", as_path(&path)]);
        image::open(path).unwrap().to_rgb16()
    };
    let corrected = export("corrected.png");
    assert_eq!(corrected.dimensions(), (384, 320));
    assert_eq!(
        cli(&["history", "undo", result])["id"],
        accepted["initial_revision"]
    );
    let before = export("before.png");
    for (x, y, pixel) in corrected.enumerate_pixels() {
        if !(92..180).contains(&x) || !(105..143).contains(&y) {
            assert_eq!(pixel, before.get_pixel(x, y));
        }
    }
    let peak = |im: &ImageBuffer<image::Rgb<u16>, Vec<u16>>| {
        (110..135).min_by_key(|&y| im.get_pixel(136, y)[0]).unwrap()
    };
    assert!(peak(&corrected).abs_diff(120) < peak(&before).abs_diff(120));
    assert_eq!(
        cli(&["history", "redo", result])["id"],
        accepted["current_revision"]
    );
    cli(&["project", "validate"]);
}

fn preview_refinement(
    project: &Path,
    input: &Path,
    master: &Path,
    mut options: Value,
) -> (Value, Value) {
    use serde_json::json;
    let cli = |args: &[&str]| ok(project, args);
    let request = project.with_file_name("request.json");
    let external = |name: &str, data: Value| {
        json_file(&request, data);
        cli(&["external", name, as_path(&request)])
    };
    cli(&["project", "create"]);
    let photo = &cli(&["import", as_path(input)])[0];
    let prep = external("prepare", json!({"photo":photo["short_id"]}));
    let id = as_str(&prep["id"]);
    let candidate = external(
        "import",
        json!({"preparation":id,"path":master,"portrait":true}),
    );
    options["preparation"] = prep["id"].clone();
    options["candidate"] = candidate["id"].clone();
    (prep, external("portrait", options))
}

#[test]
fn refine_aligns_opposite_corners_without_a_face() {
    use serde_json::json;
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let project = dir.path().join("frame.json");
    let cli = |args: &[&str]| ok(&project, args);
    let input = dir.path().join("input.png");
    let master = dir.path().join("master.png");
    let corners = [(30, 25, 1), (224, 130, -1)];
    for (path, offset) in [(&input, 0), (&master, 3)] {
        image::RgbImage::from_fn(256, 160, |x, y| {
            let mut value = 210.;
            for (cx, cy, sign) in corners {
                let dx = (x as i32 - cx) as f32;
                let dy = (y as i32 - cy - sign * offset) as f32;
                value -= 160. * (-dx.powi(2) / 75. - dy.powi(2) / 9.).exp();
            }
            image::Rgb([value as u8; 3])
        })
        .save(path)
        .unwrap();
    }
    let (prep, frame) = preview_refinement(
        &project,
        &input,
        &master,
        json!({"landmarks":{"type":"refine"}, "face":{"x":0,"y":0,"width":96,"height":80}}),
    );
    let id = as_str(&prep["id"]);
    assert_eq!(frame["sheet"]["width"], 3 * 96);
    let request = dir.path().join("request.json");
    let mut outside = frame["request"].clone();
    outside["face"]["x"] = json!(161);
    json_file(&request, outside);
    let error = invoke(&project, &["external", "portrait", as_path(&request)], 2);
    assert_eq!(error["error"]["code"], "invalid_argument");
    assert_eq!(frame["refinement"]["detections"], json!([0, 0]));
    assert_eq!(frame["regions"][0]["region"], "frame");
    assert!(frame["refinement"]["changed_pixels"].as_u64().unwrap() > 0);
    let accepted = cli(&["external", "accept-portrait", id, as_str(&frame["id"])]);
    let path = dir.path().join("result.png");
    cli(&[
        "export",
        as_str(&accepted["short_id"]),
        "-o",
        as_path(&path),
    ]);
    let result = image::open(path).unwrap().to_rgb8();
    for (x, y, sign) in corners {
        assert!(result[(x as u32, y as u32)][0] < result[(x as u32, (y + 3 * sign) as u32)][0]);
    }
    assert_eq!(result[(128, 80)][0], 210);
    cli(&["project", "validate"]);
}

#[test]
fn portrait_refinement_reopens_the_reviewed_asset_and_rejects_tampering() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("refinement.json");
    let cli = |args: &[&str]| ok(&project, args);
    let input = dir.path().join("input.png");
    let master = dir.path().join("master.png");
    for (path, offset) in [(&input, 0.), (&master, 3.)] {
        image::RgbImage::from_fn(192, 128, |x, y| {
            let spot = |cx: f32| {
                (-((x as f32 - cx).powi(2) / 75. + (y as f32 - 55. - offset).powi(2) / 9.)).exp()
            };
            image::Rgb([(210. - 160. * (spot(50.) + spot(142.))) as u8; 3])
        })
        .save(path)
        .unwrap();
    }
    let (prep, preview) = preview_refinement(
        &project,
        &input,
        &master,
        json!({
            "mode": {"type":"original"},
            "face": {"x":0,"y":0,"width":192,"height":128},
            "landmarks": {
                "type":"manual",
                "left_eye":[[45,55],[55,55]],
                "right_eye":[[137,55],[147,55]]
            }
        }),
    );
    let id = as_str(&prep["id"]);
    assert_eq!(cli(&["project", "info"])["schema_version"], 4);
    let asset = as_str(&preview["refinement"]["correction"]["path"]);
    let accept = ["external", "accept-portrait", id, as_str(&preview["id"])];
    let original = set_asset(&project, asset, Some(json!("AAAA"))).unwrap();
    assert_eq!(
        invoke(&project, &accept, 6)["error"]["code"],
        "source_modified"
    );
    set_asset(&project, asset, Some(original));
    let accepted = cli(&accept);
    let result = as_str(&accepted["short_id"]);
    let history = cli(&["history", "show", result]);
    assert_eq!(
        history["graph"]["operations"][0]["adjustment"]["type"],
        "external_patch"
    );
    let path = dir.path().join("rendered.png");
    cli(&["export", result, "-o", as_path(&path)]);
    let corrected = image::open(path).unwrap().to_rgb8();
    assert!(corrected[(50, 55)][0] < corrected[(50, 58)][0]);
    assert_eq!(corrected[(95, 55)][0], 210);
    cli(&["project", "validate"]);
}

#[test]
fn identical_large_portraits_keep_their_contours() {
    use serde_json::json;
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("same.json");
    let source = root.join("edge.png");
    let request = root.join("request.json");
    image::RgbImage::from_fn(800, 800, |_, y| {
        image::Rgb([if y < 305 { 0 } else { 255 }; 3])
    })
    .save(&source)
    .unwrap();
    let external = |command: &str, data: Value| {
        json_file(&request, data);
        ok(&project, &["external", command, as_path(&request)])
    };
    ok(&project, &["project", "create"]);
    let photo = &ok(&project, &["import", as_path(&source)])[0];
    let prep = external("prepare", json!({"photo":photo["short_id"]}));
    let candidate = external(
        "import",
        json!({
            "preparation":prep["id"], "path":source, "portrait":true
        }),
    );
    let preview = external(
        "portrait",
        json!({
            "preparation":prep["id"], "candidate":candidate["id"],
            "face":{"x":0,"y":0,"width":800,"height":800},
            "mode":{"type":"original"},
            "landmarks":{"type":"manual","jaw":[[300,305],[400,305]]}
        }),
    );
    let jaw = &preview["regions"][3];
    assert_eq!(jaw["matched"], 2);
    assert_eq!(jaw["status"], "aligned");
    assert_eq!(jaw["strokes"], json!([]));
}

#[test]
fn delivered_review_tracks_the_real_file_and_reopens_a_replaced_patch() {
    use serde_json::json;
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("review.json");
    let file = root.join("args.json");
    let write = |value| json_file(&file, value);
    let run = |args: &[&str]| ok(&project, args);
    let args = as_path(&file);
    image::RgbImage::from_fn(32, 16, |x, y| {
        image::Rgb([(x * 7) as u8, (y * 15) as u8, 110])
    })
    .save(root.join("base.png"))
    .unwrap();
    image::RgbImage::from_pixel(10, 12, image::Rgb([240, 13, 5]))
        .save(root.join("red.png"))
        .unwrap();
    run(&["project", "create"]);
    let photos = run(&["import", "base.png"]);
    let photo = as_str(&photos[0]["short_id"]);
    write(json!({"photo":photo,"crop":{"x":2,"y":2,"width":10,"height":12}}));
    let prep = run(&["external", "prepare", args]);
    write(json!({"preparation":prep["id"],"path":"red.png","label":"</script><b>untrusted"}));
    let candidate = run(&["external", "import", args]);
    write(
        json!({"preparation":prep["id"],"candidate":candidate["id"],"expected_revision":photos[0]["current_revision"]}),
    );
    let original = run(&["external", "apply", args]);
    let op = &original["graph"]["operations"][0]["id"];
    write(json!({"type":"geometry","parameters":{"flip_horizontal":true,"resample":"nearest"}}));
    let rev = run(&["op", "add", photo, "--parameters", args]);
    write(json!({"resize":{"width":16,"height":16,"mode":"pad"}}));
    let result = run(&[
        "export",
        photo,
        "-o",
        "first.jpg",
        "--quality",
        "12",
        "--settings",
        args,
        "--review",
        "--roi",
        "8,4,7,8",
        "--sheet-limit",
        "2",
    ]);
    assert_eq!(result["job"]["status"], "succeeded");
    let review = &result["review"];
    assert_eq!(review["revision_id"], rev["id"], "{result}");
    let patch = &review["patches"][0];
    assert_eq!(patch["operation_id"], *op);
    let path = root.join("first.review");
    let html = fs::read_to_string(path.join("index.html")).unwrap();
    assert!(!html.contains("</script><b>untrusted"));
    let mask = image::open(path.join(as_str(&patch["mask"])))
        .unwrap()
        .to_rgb8();
    assert_eq!(mask[(10, 5)].0, [0, 255, 0]);
    for (x, y) in [(9, 5), (10, 4), (12, 11), (15, 10)] {
        assert_eq!(mask[(x, y)].0, [0; 3]);
    }
    let delivered = image::open(root.join("first.jpg")).unwrap().to_rgb8();
    let final_panel = image::open(path.join("final.png")).unwrap().to_rgb8();
    let rendered = image::open(path.join("revision.png")).unwrap().to_rgb8();
    let sheet = image::open(as_str(&review["sheets"][0]["path"]))
        .unwrap()
        .to_rgb8();
    assert_eq!(sheet.dimensions(), (21, 8));
    assert_eq!(sheet[(9, 1)], final_panel[(10, 5)]);
    assert_eq!(sheet[(16, 1)], mask[(10, 5)]);
    assert_eq!(review["locations"][1]["focus"], json!([10, 5]));
    assert_eq!(patch["placement"], prep["manifest"]["crop"]);
    assert_eq!(patch["alternatives"], json!([]));
    assert_ne!(rendered, final_panel);
    assert!(
        delivered
            .iter()
            .zip(final_panel.iter())
            .all(|(a, b)| a.abs_diff(*b) <= 1)
    );
    let mut replacement: Value =
        serde_json::from_slice(&fs::read(path.join(as_str(&patch["replacement"]))).unwrap())
            .unwrap();
    assert_eq!(replacement, patch["definition"]);
    assert_eq!(replacement["expected_revision"], rev["id"]);
    replacement["blend"]["opacity"] = json!(0.2);
    json_file(&root.join("repair.json"), replacement);
    let repaired = run(&["external", "apply", "repair.json"]);
    assert_eq!(repaired["graph"]["operations"][0]["id"], *op);
    assert_eq!(
        repaired["graph"]["operations"][1],
        rev["graph"]["operations"][1]
    );
    assert_eq!(
        invoke(&project, &["external", "apply", "repair.json"], 4)["error"]["code"],
        "revision_conflict"
    );
    let next = run(&["export", photo, "--settings", args, "-o", "repaired.png"]);
    let bytes = fs::read(&project).unwrap();
    let check = run(&[
        "review",
        "export",
        as_str(&next["id"]),
        "--baseline",
        "first.jpg",
        "--reuse-regions",
        "first.review/manifest.json",
    ]);
    assert_eq!(check["locations"], review["locations"]);
    assert_eq!(check["revision_id"], repaired["id"]);
    assert_eq!(
        image::open(root.join("repaired.review/previous.png"))
            .unwrap()
            .to_rgb8(),
        final_panel
    );
    assert_eq!(bytes, fs::read(&project).unwrap());
    let invalid_focus = root.join("outside.json");
    json_file(
        &invalid_focus,
        json!({"grid":review["grid"],"locations":[
            {"region":{"x":1,"y":1,"width":4,"height":4},"focus":[10,10],"note":"outside"}
        ]}),
    );
    assert_eq!(
        invoke(
            &project,
            &[
                "review",
                "export",
                "first.jpg",
                "--reuse-regions",
                "outside.json",
                "-o",
                "invalid.review"
            ],
            2
        )["error"]["code"],
        "invalid_argument"
    );
    assert!(!root.join("invalid.review").exists());
    let mismatch = run(&[
        "export",
        photo,
        "-o",
        "other.png",
        "--review",
        "--reuse-regions",
        "first.review/manifest.json",
    ]);
    assert_eq!(mismatch["review_error"]["code"], "invalid_argument");
    assert!(root.join("other.png").is_file());
    fs::write(root.join("first.jpg"), "changed").unwrap();
    assert_eq!(
        invoke(&project, &["review", "export", "first.jpg"], 6)["error"]["code"],
        "source_modified"
    );
}

#[test]
fn regional_sources_preserve_protections_and_report_actual_landmark_mix() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let project = root.join("portrait.json");
    let request = root.join("args.json");
    let cli = |args: &[&str]| ok(&project, args);
    let external = |command: &str, data: Value| {
        json_file(&request, data);
        cli(&["external", command, "args.json"])
    };
    for (name, level) in [
        ("source.png", 80),
        ("candidate.png", 190),
        ("detail.png", 32),
    ] {
        image::RgbImage::from_pixel(160, 96, image::Rgb([level; 3]))
            .save(root.join(name))
            .unwrap();
    }
    cli(&["project", "create"]);
    let photo = &cli(&["import", "source.png"])[0];
    let id = as_str(&photo["short_id"]);
    let prep = external("prepare", json!({"photo":id}));
    let candidate = external(
        "import",
        json!({"preparation":prep["id"],"path":"candidate.png","portrait":true}),
    );
    let detail = external(
        "import",
        json!({"preparation":prep["id"],"path":"detail.png","label":"Detail pass"}),
    );
    fs::remove_file(root.join("candidate.png")).unwrap();
    fs::remove_file(root.join("detail.png")).unwrap();
    let geometry = external(
        "portrait",
        json!({"preparation":prep["id"],"candidate":candidate["id"],
        "mode":{"type":"original"},"face":{"x":0,"y":0,"width":160,"height":96},
        "landmarks":{"type":"manual","left_eye":[[45,35],[55,35]],"right_eye":[[105,35]],"lips":[[73,71],[85,71]]}}),
    );
    let mask = |x, y, width, height| {
        json_file(
            &request,
            json!({"definition":{"type":"rectangle","rect":{"x":x,"y":y,"width":width,"height":height}}}),
        );
        cli(&["masks", "resolve", id, "args.json"])["mask"]["id"].clone()
    };
    let target = mask(0, 0, 160, 96);
    let hard = mask(48, 32, 4, 4);
    let detail_source = json!({"type":"candidate","candidate":detail["id"]});
    let patch = json!({"preparation":prep["id"],"candidate":candidate["id"],"expected_revision":photo["current_revision"],
    "masks":{"target":target,"protections":[{"mask":hard,"mode":"hard","strength":1}]},
    "blend":{"restoration":{"masks":{"target":mask(80,68,10,7)},"strength":1.0},
    "sources":{"portrait_review":geometry["id"],"regions":[
        {"name":"eye","area":{"type":"landmarks","feature":"left_eye","padding_pixels":5},"source":detail_source,"feather_pixels":3},
        {"name":"mouth","area":{"type":"mask","masks":{"target":mask(65,65,28,14)}},"source":detail_source},
        {"name":"lip edge","area":{"type":"ellipse","rect":{"x":69,"y":67,"width":9,"height":9}},"source":{"type":"pinned"},"strength":0.5}
    ]}}});
    let before = fs::read(&project).unwrap();
    let mut invalid = patch.clone();
    invalid["blend"]["sources"]["regions"][0]["area"]["feature"] = json!("jaw");
    json_file(&request, invalid);
    assert_eq!(
        invoke(&project, &["external", "apply", "args.json"], 2)["error"]["code"],
        "invalid_argument"
    );
    let preview = external("preview", patch.clone());
    assert_eq!(preview["preview"], true);
    assert_eq!(before, fs::read(&project).unwrap());
    let evidence = &preview["sources"];
    assert_eq!(
        evidence["regions"][0]["source"]["source_blake3"],
        detail["source_blake3"]
    );
    let features = &evidence["geometry"];
    assert_eq!(
        features[0]["bounds"],
        json!({"x":45,"y":35,"width":11,"height":1})
    );
    assert!(features[3]["bounds"].is_null());
    assert_eq!(features[0]["landmark_weights"]["eye"], 1.);
    assert_eq!(features[1]["landmark_weights"]["primary"], 1.);
    assert_eq!(features[2]["status"], "insufficient_evidence");
    assert_eq!(features[2]["landmark_weights"]["mouth"], 0.75);
    assert_eq!(features[2]["landmark_weights"]["lip edge"], 0.25);
    let preview_image = image::open(as_str(&preview["sheets"][0]["artifact"]["path"]))
        .unwrap()
        .to_rgb8();
    let rev = external("apply", patch);
    let op = as_str(&rev["graph"]["operations"][0]["id"]);
    let masks = cli(&["external", "evidence", id, op, "--view", "masks"]);
    let overlay = image::open(as_str(&masks["artifact"]["path"]))
        .unwrap()
        .to_rgb8();
    let blue = |x: u32| overlay[(160 + x, 71)][2];
    assert!(blue(73) > blue(105) + 50);
    assert_eq!(blue(85), blue(105));
    assert_eq!(cli(&["project", "info"])["schema_version"], 3);
    let result = cli(&["export", id, "-o", "composite.png", "--review"]);
    assert_eq!(result["review"]["patches"][0]["sources"], *evidence);
    let composite = image::open(root.join("composite.png")).unwrap().to_rgb8();
    assert_eq!(
        composite,
        image::imageops::crop_imm(&preview_image, 160, 0, 160, 96).to_image()
    );
    for (x, y, v) in [(45, 35, 32), (49, 33, 80), (105, 35, 190), (85, 71, 32)] {
        assert_eq!(composite[(x, y)].0, [v; 3]);
    }
    assert!((33..80).contains(&composite[(73, 71)][0]));
    assert!((33..190).contains(&composite[(40, 35)][0]));
    assert_eq!(
        cli(&["history", "undo", id])["id"],
        photo["current_revision"]
    );
    assert_eq!(cli(&["history", "redo", id])["id"], rev["id"]);
    cli(&["project", "validate"]);
}
