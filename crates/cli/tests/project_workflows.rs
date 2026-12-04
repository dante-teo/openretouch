mod common;
#[path = "common/texture.rs"]
mod texture;
use texture::{texture_regression_mask, texture_regression_project};
#[path = "common/orientation.rs"]
mod orientation;
use orientation::png_orientation;

use common::{as_path, as_str, cli, command, decode, invoke, json_file, ok};
use image::{DynamicImage, ImageBuffer, ImageDecoder, ImageReader, Rgba};
use serde_json::{Value, json};
use std::{fs, path::Path};

#[test]
fn style_strength_preserves_pixels_and_photo_overrides_across_revisions() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("style.orp");
    let source = root.join("input.png");
    image::RgbImage::from_fn(32, 24, |x, y| image::Rgb([50 + x as u8, 80 + y as u8, 100]))
        .save(&source)
        .unwrap();
    let source = as_path(&source);
    ok(&project, &["project", "create"]);
    let photos = ok(&project, &["import", source, source, source]);
    let a = as_str(&photos[0]["short_id"]);
    let b = as_str(&photos[1]["short_id"]);
    let c = as_str(&photos[2]["short_id"]);
    let exposure = |photo, ev| ok(&project, &["op", "exposure", photo, "--ev", ev]);
    let base_a = exposure(a, "0.12");
    let base_b = exposure(b, "-0.15");
    let authored = exposure(a, "0.6");
    let path = root.join("parameters.json");
    let write = |value: Value| fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
    write(
        json!({"type":"photographic","parameters":{"operator":"curve","channel":"master","points":[
            {"input":0.0,"output":0.0},{"input":0.35,"output":0.48},{"input":1.0,"output":1.0}
        ]}}),
    );
    let with_curve = ok(
        &project,
        &[
            "op",
            "add",
            a,
            "--parameters",
            as_path(&path),
            "--strength",
            "0.8",
        ],
    );
    let ids = format!(
        "{},{}",
        as_str(&authored["graph"]["operations"][1]["id"]),
        as_str(&with_curve["graph"]["operations"][2]["id"])
    );
    let group = ok(
        &project,
        &[
            "styles",
            "create",
            "Studio",
            a,
            "--operations",
            &ids,
            "--request-id",
            "capture",
        ],
    );
    let id = as_str(&group["definition"]["defaults"]["id"]);
    let render = |photo, revision: &Value, name| {
        let dest = root.join(format!("{name}.png"));
        ok(
            &project,
            &[
                "inspect",
                "image",
                photo,
                "--revision",
                as_str(revision),
                "-o",
                as_path(&dest),
            ],
        );
        fs::read(dest).unwrap()
    };
    assert_eq!(
        render(a, &with_curve["id"], "ungrouped"),
        render(a, &group["instance"]["revision_id"], "grouped")
    );

    let apply = ok(&project, &["styles", "apply", id, b]);
    assert_eq!(
        apply[0]["revision"]["graph"]["operations"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(apply, ok(&project, &["styles", "apply", id, b]));
    assert_eq!(
        base_a["graph"]["operations"][0],
        with_curve["graph"]["operations"][0]
    );
    let target = &apply[0]["revision"]["graph"]["operations"][1];
    let edited = ok(
        &project,
        &[
            "op",
            "update",
            b,
            as_str(&target["id"]),
            "--strength",
            "0.5",
        ],
    );
    let per_photo = ok(
        &project,
        &[
            "styles",
            "set",
            id,
            b,
            "--strength",
            "0.4",
            "--expect-revision",
            as_str(&edited["id"]),
        ],
    );
    let override_rev = as_str(&per_photo["revisions"][0]["revision_id"]);
    let shared = ok(
        &project,
        &[
            "styles",
            "set",
            id,
            "--strength",
            "0.7",
            "--expect-generation",
            "1",
        ],
    );
    assert_eq!(shared["revisions"].as_array().unwrap().len(), 2);
    write(json!([]));
    assert_eq!(
        invoke(
            &project,
            &[
                "styles",
                "set",
                id,
                "--targets",
                as_path(&path),
                "--strength",
                "0.1",
            ],
            2,
        )["error"]["message"],
        "--targets must name at least one photo"
    );
    let inspect = |photo| ok(&project, &["styles", "show", id, photo]);
    let b_style = inspect(b);
    assert_eq!(b_style["instance"]["strength_source"], "photo_override");
    assert_eq!(
        b_style["instance"]["operations"][0]["parameter_source"],
        "photo_override"
    );
    assert_eq!(
        b_style["instance"]["operations"][0]["effective_strength"],
        0.2
    );
    assert_eq!(
        b_style["instance"]["operations"][1]["operation"]["adjustment"],
        with_curve["graph"]["operations"][2]["adjustment"]
    );
    assert_eq!(inspect(a)["instance"]["strength"], 0.7);
    assert_eq!(
        invoke(
            &project,
            &[
                "styles",
                "set",
                id,
                b,
                "--strength",
                "0.2",
                "--expect-revision",
                override_rev
            ],
            4
        )["error"]["code"],
        "revision_conflict"
    );
    assert_eq!(
        invoke(
            &project,
            &[
                "styles",
                "set",
                id,
                "--strength",
                "0.2",
                "--expect-generation",
                "1"
            ],
            4
        )["error"]["code"],
        "revision_conflict"
    );

    let compare = root.join("compare.png");
    let job = ok(
        &project,
        &[
            "styles",
            "compare",
            id,
            b,
            "--roi",
            "3,2,12,8",
            "-o",
            as_path(&compare),
        ],
    );
    let rows = job["artifact"]["mappings"].as_array().unwrap();
    let sheet = image::open(&compare).unwrap().to_rgb16();
    let panels: Vec<_> = rows
        .iter()
        .map(|row| {
            let area = &row["artifact"];
            assert_eq!(area["width"], 12.0);
            assert_eq!(area["height"], 8.0);
            let x = area["x"].as_f64().unwrap() as u32;
            let y = area["y"].as_f64().unwrap() as u32;
            sheet.get_pixel(x + 3, y + 3)[0]
        })
        .collect();
    assert!(panels.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(inspect(b), b_style);
    assert_eq!(
        job["plan"]["kind"]["strengths"],
        json!([0.0, 0.3, 0.5, 0.7, 1.0])
    );

    let zero = ok(&project, &["styles", "set", id, a, "--strength", "0"]);
    let disabled = ok(
        &project,
        &[
            "styles",
            "set",
            id,
            a,
            "--enabled",
            "false",
            "--reset-strength",
        ],
    );
    let zero = render(a, &zero["revisions"][0]["revision_id"], "zero");
    assert_eq!(
        zero,
        render(a, &disabled["revisions"][0]["revision_id"], "disabled")
    );
    assert_eq!(zero, render(a, &base_a["id"], "base"));
    let restored = ok(&project, &["history", "undo", a]);
    assert_eq!(inspect(a)["instance"]["revision_id"], restored["id"]);
    assert_eq!(inspect(a)["instance"]["group"]["strength_override"], 0.0);
    ok(&project, &["history", "redo", a]);
    assert_eq!(inspect(a)["instance"]["enabled"], false);
    ok(&project, &["project", "info"]);
    assert_eq!(inspect(b), b_style);
    assert_eq!(
        ok(
            &project,
            &[
                "styles",
                "create",
                "Studio",
                a,
                "--operations",
                &ids,
                "--request-id",
                "capture"
            ]
        ),
        group
    );

    let mut edition = group["definition"]["preset"].clone();
    edition["edition"] = json!(2);
    edition["items"][0]["adjustment"]["ev"] = json!(0.25);
    write(edition);
    ok(
        &project,
        &["presets", "import", as_path(&path), "--expect-edition", "1"],
    );
    ok(&project, &["styles", "apply", id, b]);
    assert_eq!(
        inspect(b)["instance"]["operations"][0]["operation"]["adjustment"]["ev"],
        0.6
    );
    ok(
        &project,
        &["styles", "apply", id, b, "--reset-operation-overrides"],
    );
    assert_eq!(
        inspect(b)["instance"]["operations"][0]["operation"]["adjustment"]["ev"],
        0.25
    );
    assert_eq!(inspect(b)["instance"]["strength"], 0.4);
    ok(&project, &["styles", "set", id, b, "--reset-strength"]);
    assert_eq!(inspect(b)["instance"]["strength"], 0.7);

    write(json!({"selection":{"include":{"ids":[photos[2]["id"]]}},"recipe":{"preset":id}}));
    let plan = ok(&project, &["batch", "plan", as_path(&path), "--details"]);
    assert_eq!(plan["style"]["generation"], 2);
    let batch = as_str(&plan["id"]);
    assert_eq!(
        ok(&project, &["batch", "run", batch])["status"],
        "completed"
    );
    assert_eq!(inspect(c)["instance"]["strength"], 0.7);
    let removed = ok(&project, &["styles", "remove", id, b]);
    assert_eq!(
        removed[0]["graph"]["operations"],
        base_b["graph"]["operations"]
    );
    ok(&project, &["project", "validate"]);
}

#[test]
fn style_capture_keeps_the_manual_mask_and_rejects_spatial_operators() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("local-style.orp");
    let source = root.join("input.png");
    image::RgbImage::from_pixel(16, 12, image::Rgb([52, 82, 102]))
        .save(&source)
        .unwrap();
    ok(&project, &["project", "create"]);
    let photos = ok(&project, &["import", as_path(&source), as_path(&source)]);
    let a = as_str(&photos[0]["short_id"]);
    let b = as_str(&photos[1]["short_id"]);
    let path = root.join("parameters.json");
    let write = |value: Value| fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
    write(json!({"definition":{"type":"rectangle","rect":{"x":1,"y":1,"width":10,"height":9}}}));
    let result = ok(&project, &["masks", "resolve", a, as_path(&path)]);
    write(
        json!({"definition":{"type":"brush","base":result["mask"]["id"],"erase":true,
        "points":[{"x":4.5,"y":4.5}],"settings":{"radius":2.0,"hardness":1.0,"opacity":1.0,"flow":1.0,"spacing":0.25}}}),
    );
    let result = ok(&project, &["masks", "resolve", a, as_path(&path)]);
    let mask = &result["mask"]["id"];
    write(
        json!({"type":"localized","parameters":{"operator":"exposure","ev":0.6},
        "masks":{"target":mask}}),
    );
    let local = ok(&project, &["op", "add", a, "--parameters", as_path(&path)]);
    let crop = ok(
        &project,
        &[
            "op", "crop", a, "--x", "0", "--y", "0", "--width", "15", "--height", "10",
        ],
    );
    let ops = &crop["graph"]["operations"];
    assert_eq!(
        invoke(
            &project,
            &[
                "styles",
                "create",
                "Crop",
                a,
                "--operations",
                as_str(&ops[1]["id"])
            ],
            5
        )["error"]["code"],
        "unsupported"
    );
    let captured = ok(
        &project,
        &[
            "styles",
            "create",
            "Local",
            a,
            "--operations",
            as_str(&ops[0]["id"]),
        ],
    );
    let id = as_str(&captured["definition"]["defaults"]["id"]);
    assert_eq!(
        captured["definition"]["preset"]["items"][0]["local_only"],
        true
    );
    assert_eq!(
        invoke(&project, &["styles", "apply", id, b], 5)["error"]["code"],
        "unsupported"
    );
    ok(&project, &["styles", "apply", id, a]);
    ok(&project, &["styles", "set", id, "--strength", "0.3"]);
    let current = ok(&project, &["history", "show", a]);
    assert_eq!(current["graph"]["operations"][1], ops[1]);
    assert_eq!(
        current["graph"]["operations"][0]["adjustment"],
        local["graph"]["operations"][0]["adjustment"]
    );
    let effective = root.join("effective.png");
    ok(
        &project,
        &[
            "masks",
            "effective",
            a,
            as_str(&ops[0]["id"]),
            "--transparent",
            "-o",
            as_path(&effective),
        ],
    );
    let alpha = image::open(effective).unwrap().to_rgba16();
    assert_eq!(alpha.get_pixel(4, 4)[3], 0);
    assert_eq!(alpha.get_pixel(8, 5)[3], 19661);

    let mut edition = captured["definition"]["preset"].clone();
    edition["edition"] = json!(2);
    edition["items"][0]["adjustment"]["parameters"]["ev"] = json!(0.8);
    write(edition);
    ok(
        &project,
        &["presets", "import", as_path(&path), "--expect-edition", "1"],
    );
    write(json!({"recipe": {"preset": id}}));
    let planned = ok(&project, &["batch", "plan", as_path(&path), "--dry-run"]);
    let action = |short_id| {
        &planned["photos"]
            .as_array()
            .unwrap()
            .iter()
            .find(|photo| photo["short_id"] == short_id)
            .unwrap()["operations"][0]["action"]
    };
    assert_eq!(action(a), "update");
    assert_eq!(action(b), "blocked");
    let applied = ok(&project, &["styles", "apply", id, a]);
    let local = &applied[0]["revision"]["graph"]["operations"][0];
    assert_eq!(local["preset"]["local_mask_override"], true);
    assert_eq!(local["adjustment"]["masks"]["target"], *mask);
    assert_eq!(local["adjustment"]["parameters"]["ev"], 0.8);

    let operation_id = as_str(&local["id"]);
    ok(
        &project,
        &["op", "update", a, operation_id, "--strength", "0.2"],
    );
    write(json!({"recipe": {"preset": id, "sync": {"reset_overrides": true}}}));
    let planned = ok(&project, &["batch", "plan", as_path(&path), "--dry-run"]);
    let source = planned["photos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|photo| photo["short_id"] == a)
        .unwrap();
    assert_eq!(source["operations"][0]["action"], "update");
    let reset = ok(
        &project,
        &["styles", "apply", id, a, "--reset-operation-overrides"],
    );
    let restored = &reset[0]["revision"]["graph"]["operations"][0];
    assert_eq!(restored, local);
    assert_eq!(restored["adjustment"]["masks"]["target"], *mask);

    ok(
        &project,
        &["op", "update", a, operation_id, "--strength", "0.4"],
    );
    write(json!({
        "selection": {"include": {"ids": [a]}},
        "recipe": {"preset": id, "sync": {"reset_overrides": true}},
    }));
    let plan = ok(&project, &["batch", "plan", as_path(&path)]);
    let batch = ok(
        &project,
        &["batch", "run", as_str(&plan["id"]), "--details"],
    );
    assert_eq!(batch["status"], "completed");
    assert_eq!(
        ok(&project, &["history", "show", a])["graph"]["operations"][0],
        *local
    );

    write(
        json!({"stage":1,"definition":{"type":"flood","seed":{"x":8.5,"y":5.5},
        "tolerance":0.08,"transition":0.02}}),
    );
    let dependent = ok(&project, &["masks", "resolve", a, as_path(&path)]);
    write(
        json!({"type":"localized","parameters":{"operator":"exposure","ev":0.1},
        "masks":{"target":dependent["mask"]["id"]}}),
    );
    let accepted = ok(&project, &["op", "add", a, "--parameters", as_path(&path)]);
    assert_eq!(
        invoke(&project, &["styles", "set", id, "--strength", "0.5"], 4)["error"]["code"],
        "stale_mask"
    );
    assert_eq!(ok(&project, &["history", "show", a])["id"], accepted["id"]);
    assert_eq!(
        ok(&project, &["styles", "show", id])["definition"]["defaults"]["strength"],
        0.3
    );
}

#[test]
fn style_activation_checks_the_latest_preset_edition_before_registering() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("edition.orp");
    let source = root.join("input.png");
    image::RgbImage::new(16, 12).save(&source).unwrap();
    ok(&project, &["project", "create"]);
    let photos = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&photos[0]["short_id"]);
    let id = uuid::Uuid::new_v4().to_string();
    let path = root.join("preset.json");
    let write = |value: &Value| fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
    let mut preset = json!({
        "id": id, "name": "Portrait", "version": 1, "edition": 1,
        "items": [{
            "slot_id": uuid::Uuid::new_v4(), "adjustment": {"type": "exposure", "ev": 0.2},
            "enabled": true, "strength": 1.0,
        }],
    });
    write(&preset);
    ok(&project, &["presets", "import", as_path(&path)]);
    preset["edition"] = json!(2);
    preset["items"].as_array_mut().unwrap().push(json!({
        "slot_id": uuid::Uuid::new_v4(), "enabled": true, "strength": 1.0,
        "adjustment": {"type": "geometry", "parameters": {"flip_horizontal": true}},
    }));
    write(&preset);
    ok(
        &project,
        &["presets", "import", as_path(&path), "--expect-edition", "1"],
    );

    assert_eq!(
        invoke(
            &project,
            &["styles", "apply", &id, photo, "--edition", "1"],
            5
        )["error"]["code"],
        "unsupported"
    );
    assert_eq!(ok(&project, &["styles", "list"]), json!([]));
    assert_eq!(
        ok(&project, &["photos", "show", photo])["current_revision"],
        photos[0]["current_revision"]
    );
    let applied = ok(&project, &["presets", "apply", &id, photo]);
    assert_eq!(
        applied[0]["graph"]["operations"][1]["adjustment"]["type"],
        "geometry"
    );

    preset["edition"] = json!(3);
    preset["items"].as_array_mut().unwrap().pop();
    write(&preset);
    ok(
        &project,
        &["presets", "import", as_path(&path), "--expect-edition", "2"],
    );
    let activated = ok(&project, &["styles", "apply", &id, photo, "--edition", "1"]);
    assert_eq!(activated[0]["revision"]["graph"]["styles"][0]["edition"], 1);
}

#[test]
fn style_comparison_keeps_strength_labels_in_each_small_tile() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("labels.orp");
    let source = root.join("input.png");
    image::RgbImage::new(16, 12).save(&source).unwrap();
    ok(&project, &["project", "create"]);
    let photos = ok(&project, &["import", as_path(&source), as_path(&source)]);
    let a = as_str(&photos[0]["short_id"]);
    let b = as_str(&photos[1]["short_id"]);
    let edit = ok(&project, &["op", "exposure", a, "--ev", "0.5"]);
    let style = ok(
        &project,
        &[
            "styles",
            "create",
            "Portrait",
            a,
            "--operations",
            as_str(&edit["graph"]["operations"][0]["id"]),
        ],
    );
    let id = as_str(&style["definition"]["defaults"]["id"]);
    ok(&project, &["styles", "apply", id, b]);
    let compare = |photos, name| {
        let dest = root.join(name);
        ok(
            &project,
            &[
                "styles",
                "compare",
                id,
                photos,
                "--cell",
                "128",
                "--strengths",
                "0,0.12345,1",
                "-o",
                as_path(&dest),
            ],
        );
        image::open(dest).unwrap().to_rgb16()
    };
    let single = compare(a, "single.png");
    let sheet = compare(&format!("{a},{b}"), "sheet.png");
    for column in 0..3 {
        let x = column * 128;
        let expected = image::imageops::crop_imm(&single, x, 133, 128, 8).to_image();
        for row in 0..2 {
            let y = row * 148;
            let photo_id = image::imageops::crop_imm(&sheet, x, y + 130, 128, 8).to_image();
            assert!(photo_id.pixels().any(|pixel| pixel[0] > 60_000));
            let strength = image::imageops::crop_imm(&sheet, x, y + 139, 128, 8).to_image();
            assert!(
                strength == expected,
                "strength label differs in row {row}, column {column}"
            );
        }
    }
}

#[test]
fn import_edit_inspect_undo_reopen_export() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("session.orp");
    let photo_path = root.join("a.png");
    let jpg = root.join("b.jpg");
    let tif = root.join("c.tiff");
    let photo = ImageBuffer::from_fn(24, 16, |x, y| {
        Rgba([8000 + x as u16 * 57, 12000 + y as u16 * 39, 13000, 65535])
    });
    DynamicImage::ImageRgba16(photo.clone())
        .save(&photo_path)
        .unwrap();
    DynamicImage::ImageRgba16(photo.clone())
        .into_rgb8()
        .save(&jpg)
        .unwrap();
    DynamicImage::ImageRgba16(photo.clone()).save(&tif).unwrap();
    let raw_alias = root.join("camera.3fr");
    fs::copy(&tif, &raw_alias).unwrap();
    let bytes = fs::read(&photo_path).unwrap();
    let versioned_schema = decode(cli().args(["schema", "--json"]).output().unwrap(), 0);
    let schema = jsonschema::validator_for(&versioned_schema["result"]["data"]).unwrap();
    assert!(schema.is_valid(&versioned_schema));
    assert!(schema.is_valid(&invoke(&project, &["project", "create"], 0)));
    let unsupported = invoke(&project, &["import", as_path(&raw_alias)], 5);
    assert!(schema.is_valid(&unsupported));
    assert_eq!(unsupported["error"]["code"], "unsupported");
    let args = ["import", as_path(root), "--request-id", "import-1"];
    let imports = invoke(&project, &args, 0);
    assert!(schema.is_valid(&imports));
    assert_eq!(imports, invoke(&project, &args, 0));
    let imports = &imports["result"]["data"];
    let photos = imports.as_array().unwrap();
    assert_eq!(photos.len(), 3);
    assert_eq!(
        photos
            .iter()
            .map(|photo| as_str(&photo["source"]["format"]))
            .collect::<Vec<_>>(),
        ["png", "jpeg", "tiff"]
    );
    assert_eq!(photos[0]["source"]["bits_per_sample"], 16);
    assert_eq!(
        fs::read(project.join(as_str(&photos[0]["original_path"]))).unwrap(),
        bytes
    );
    let id = as_str(&photos[0]["short_id"]);
    let id2 = as_str(&photos[1]["short_id"]);
    ok(
        &project,
        &[
            "photos",
            "tag",
            id,
            "--rating",
            "5",
            "--flag",
            "pick",
            "--request-id",
            "tag",
        ],
    );
    let selection = ok(
        &project,
        &[
            "photos",
            "list",
            "--min-rating",
            "4",
            "--flag",
            "pick",
            "--sort",
            "name",
            "--fields",
            "short_id,rating",
            "--limit",
            "1",
        ],
    );
    assert_eq!(
        selection["items"],
        serde_json::json!([{ "short_id": id, "rating": 5 }])
    );
    let initial = as_str(&photos[0]["current_revision"]);
    let exposure_args = [
        "op",
        "exposure",
        id,
        "--ev",
        "1",
        "--expect-revision",
        initial,
        "--request-id",
        "boost",
    ];
    let revision = ok(&project, &exposure_args);
    assert_eq!(revision, ok(&project, &exposure_args));
    assert_eq!(revision["graph"]["operations"].as_array().unwrap().len(), 1);
    let operation = as_str(&revision["graph"]["operations"][0]["id"]);
    let exp_rev = as_str(&revision["id"]);
    let conflict = invoke(
        &project,
        &["op", "exposure", id, "--ev", "2", "--request-id", "boost"],
        4,
    );
    assert!(schema.is_valid(&conflict));
    assert_eq!(conflict["error"]["code"], "request_conflict");
    assert_eq!(
        invoke(
            &project,
            &[
                "op",
                "exposure",
                id,
                "--ev",
                "2",
                "--expect-revision",
                initial
            ],
            4
        )["error"]["code"],
        "revision_conflict"
    );
    let crop = ok(
        &project,
        &[
            "op",
            "crop",
            id,
            "--x",
            "2.25",
            "--y",
            "1.5",
            "--width",
            "12.5",
            "--height",
            "8.5",
            "--expect-revision",
            exp_rev,
        ],
    );
    let crop_rev = as_str(&crop["id"]);
    let crop_op = as_str(&crop["graph"]["operations"][1]["id"]);
    assert_eq!(crop["graph"]["operations"][1]["anchor"]["stage"], 1);
    let full = root.join("full.png");
    let preview = root.join("preview.png");
    let roi = root.join("roi.png");
    let original = root.join("original.png");
    let comparison = root.join("before-after.png");
    let contact = root.join("contact.jpg");
    let full_args = ["render", id, "-o", as_path(&full), "--request-id", "full"];
    let full_job = invoke(&project, &full_args, 0);
    assert!(schema.is_valid(&full_job));
    assert_eq!(full_job, invoke(&project, &full_args, 0));
    let artifact = &full_job["result"]["data"]["artifact"];
    assert_eq!(artifact["width"], 13);
    assert_eq!(artifact["height"], 9);
    assert_eq!(artifact["mappings"][0]["revision_id"], crop_rev);
    let job = ok(
        &project,
        &[
            "inspect",
            "image",
            id,
            "--max-edge",
            "5",
            "-o",
            as_path(&preview),
        ],
    );
    let job_id = as_str(&job["id"]);
    let point = ok(
        &project,
        &["coords", "map", job_id, "--x", "2.5", "--y", "1.5"],
    );
    assert_eq!(point, serde_json::json!({ "x": 8.5, "y": 5.75 }));
    let roundtrip = ok(
        &project,
        &[
            "coords",
            "map",
            job_id,
            "--direction",
            "to-artifact",
            "--x",
            "8.5",
            "--y",
            "5.75",
        ],
    );
    assert_eq!(roundtrip, serde_json::json!({ "x": 2.5, "y": 1.5 }));
    ok(
        &project,
        &[
            "inspect",
            "roi",
            id,
            "--x",
            "4",
            "--y",
            "3",
            "--width",
            "5",
            "--height",
            "4",
            "-o",
            as_path(&roi),
        ],
    );
    ok(
        &project,
        &["inspect", "compare", id, "-o", as_path(&comparison)],
    );
    let sheet = ok(
        &project,
        &[
            "inspect",
            "contact",
            id,
            id2,
            "--columns",
            "2",
            "--cell",
            "128",
            "-o",
            as_path(&contact),
        ],
    );
    assert_eq!(sheet["artifact"]["mappings"].as_array().unwrap().len(), 2);
    let img = image::open(&full).unwrap().into_rgba16();
    let tile = image::open(&roi).unwrap().into_rgba16();
    for (x, y, sample) in tile.enumerate_pixels() {
        assert_eq!(sample, img.get_pixel(x + 4, y + 3));
    }
    ok(
        &project,
        &[
            "render",
            id,
            "--revision",
            "original",
            "-o",
            as_path(&original),
        ],
    );
    assert_eq!(image::open(&original).unwrap().into_rgba16(), photo);
    let s = f64::from(photo.get_pixel(8, 6)[0]) / 65535.0;
    let expected = (((s + 0.055) / 1.055).powf(2.4) * 2.0).powf(1.0 / 2.4) * 1.055 - 0.055;
    let actual = f64::from(img.get_pixel(6, 4)[0]) / 65535.0;
    assert!((expected - actual).abs() < 0.001);
    let mut decoder = ImageReader::open(&full).unwrap().into_decoder().unwrap();
    assert!(decoder.icc_profile().unwrap().is_some());
    let updated = ok(
        &project,
        &[
            "op",
            "update",
            id,
            operation,
            "--ev",
            "-0.5",
            "--strength",
            "0.5",
            "--enabled",
            "false",
        ],
    );
    assert_eq!(updated["graph"]["operations"][0]["enabled"], false);
    assert_eq!(full_job, invoke(&project, &full_args, 0));
    let moved = ok(&project, &["op", "move", id, crop_op, "--index", "0"]);
    assert_eq!(moved["graph"]["operations"][0]["id"], crop_op);
    ok(&project, &["op", "remove", id, operation]);
    let undo = ok(&project, &["history", "undo", id]);
    assert_eq!(undo["id"], moved["id"]);
    let redo = ok(&project, &["history", "redo", id]);
    assert_eq!(redo["graph"]["operations"].as_array().unwrap().len(), 1);
    let reopened = ok(&project, &["project", "info"]);
    assert_eq!(reopened["photos"], 3);
    let export = root.join("export.jpg");
    let historic = ok(
        &project,
        &["export", id, "--revision", exp_rev, "-o", as_path(&export)],
    );
    assert_eq!(historic["artifact"]["width"], 24);
    assert_eq!(historic["artifact"]["height"], 16);
    assert!(
        ImageReader::open(&export)
            .unwrap()
            .into_decoder()
            .unwrap()
            .icc_profile()
            .unwrap()
            .is_some()
    );
    let checked = ok(&project, &["project", "validate"]);
    assert_eq!(checked["checked_revisions"], 8);
    assert_eq!(fs::read(&photo_path).unwrap(), bytes);
    assert_eq!(
        invoke(&project, &["export", id, "-o", as_path(&photo_path)], 4)["error"]["code"],
        "output_collision"
    );
    assert_eq!(fs::read(&photo_path).unwrap(), bytes);
    assert_eq!(
        invoke(&project, &["capabilities", "generative_editing"], 5)["error"]["code"],
        "unsupported"
    );
    let vision = ok(&project, &["vision", "models"]);
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        assert_eq!(
            ok(&project, &["capabilities", "semantic_segmentation"]),
            vision
        );
    } else {
        assert_eq!(
            invoke(&project, &["capabilities", "semantic_segmentation"], 5)["error"]["code"],
            "unsupported"
        );
    }
    fs::remove_file(&full).unwrap();
    let missing = invoke(&project, &full_args, 6);
    assert_eq!(missing["error"]["code"], "source_modified");
    assert!(!full.exists());
    let invalid = invoke(&project, &["photos", "list", "--limit", "0"], 2);
    assert!(schema.is_valid(&invalid));
    assert_eq!(invalid["error"]["code"], "invalid_argument");
}

#[test]
fn modified_reference_and_competing_edit_are_reported() {
    let folder = tempfile::tempdir().unwrap();
    let project = folder.path().join("lock.orp");
    let source = folder.path().join("ref.png");
    png_orientation(&source, 1);
    ok(&project, &["project", "create"]);
    let photo = ok(&project, &["import", "--reference", as_path(&source)]);
    let id = as_str(&photo[0]["short_id"]);
    let initial = as_str(&photo[0]["current_revision"]);
    use std::process::Stdio;
    let start = |ev| {
        command(&project)
            .args([
                "op",
                "exposure",
                id,
                "--ev",
                ev,
                "--expect-revision",
                initial,
            ])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = start("1");
    let second = start("2");
    let statuses = [
        first.wait_with_output().unwrap(),
        second.wait_with_output().unwrap(),
    ];
    assert_eq!(statuses.iter().filter(|o| o.status.success()).count(), 1);
    assert_eq!(
        statuses
            .iter()
            .filter(|o| o.status.code() == Some(4))
            .count(),
        1
    );
    png_orientation(&source, 8);
    assert_eq!(
        invoke(&project, &["project", "validate"], 6)["error"]["code"],
        "source_modified"
    );
    let output = folder.path().join("missing.png");
    assert_eq!(
        invoke(&project, &["render", id, "-o", as_path(&output)], 6)["error"]["code"],
        "source_modified"
    );
    assert!(!output.exists());
}

#[test]
fn references_preserve_named_masked_statistics_and_matching_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let project = root.join("references.orp");
    let source = root.join("subject.png");
    let ref_path = root.join("reference.png");
    ImageBuffer::from_fn(4, 2, |_, _| Rgba([82_u8, 82, 82, 255]))
        .save(&source)
        .unwrap();
    ImageBuffer::from_fn(4, 2, |x, _| {
        if x < 2 {
            Rgba([125_u8, 125, 125, 255])
        } else {
            Rgba([230, 30, 20, 255])
        }
    })
    .save(&ref_path)
    .unwrap();
    ok(&project, &["project", "create"]);
    let main = ok(&project, &["import", as_path(&source)]);
    let id = main[0]["short_id"].as_str().unwrap();
    let reference = ok(
        &project,
        &[
            "references",
            "import",
            as_path(&ref_path),
            "--request-id",
            "ref-import",
        ],
    );
    let reference_id = reference["id"].as_str().unwrap();
    let input = root.join("input.json");
    let mask = root.join("region.json");
    json_file(
        &input,
        serde_json::json!({"type":"reference","id":reference_id}),
    );
    json_file(
        &mask,
        serde_json::json!({
            "type":"mask","mask":{"type":"raster","width":4,"height":2,"values":[1,1,0,0,1,1,0,0]}
        }),
    );
    let args = [
        "samples",
        "save",
        "Neutral patch",
        "--input",
        as_path(&input),
        "--region",
        as_path(&mask),
        "--space",
        "srgb",
        "--request-id",
        "named-patch",
    ];
    let saved = ok(&project, &args);
    assert_eq!(saved, ok(&project, &args));
    let stats = &saved["statistics"];
    assert_eq!(stats["selected_pixels"], 4);
    assert_eq!(stats["coverage"], 0.5);
    assert!((stats["channels"][0]["mean"].as_f64().unwrap() - 125.0 / 255.0).abs() < 1e-5);
    assert_eq!(
        stats["luminance_histogram"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .sum::<u64>(),
        4
    );
    assert_eq!(ok(&project, &["project", "info"])["photos"], 1);
    let sample = saved["id"].as_str().unwrap();
    assert_eq!(ok(&project, &["samples", "show", sample]), saved);
    ok(&project, &["references", "remove", reference_id]);
    assert_eq!(ok(&project, &["references", "list"]), serde_json::json!([]));
    assert_eq!(ok(&project, &["samples", "show", sample]), saved);
    let settings = root.join("match.json");
    json_file(
        &settings,
        serde_json::json!({"reference":sample,"tone":1.0,"chroma":0.0}),
    );
    let applied = ok(
        &project,
        &[
            "samples",
            "match",
            id,
            "--settings",
            as_path(&settings),
            "--request-id",
            "tone",
        ],
    );
    assert_eq!(
        applied["graph"]["operations"][0]["adjustment"]["parameters"]["chroma_delta"],
        serde_json::json!([0.0, 0.0])
    );
    json_file(&input, serde_json::json!({"type":"photo","photo":id}));
    json_file(&mask, serde_json::json!({"type":"pixel","x":1,"y":1}));
    let measured = ok(
        &project,
        &[
            "samples",
            "measure",
            "--input",
            as_path(&input),
            "--region",
            as_path(&mask),
        ],
    );
    assert!(
        (measured["luminance"]["median"].as_f64().unwrap()
            - stats["luminance"]["median"].as_f64().unwrap())
        .abs()
            < 1e-6
    );
}

#[test]
fn preset_editions_synchronize_atomically_and_respect_local_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let project = root.join("presets.orp");
    let source = root.join("small.png");
    image::RgbImage::from_pixel(10, 8, image::Rgb([120, 91, 76]))
        .save(&source)
        .unwrap();
    ok(&project, &["project", "create"]);
    let imports = ok(
        &project,
        &[
            "import",
            as_path(&source),
            as_path(&source),
            as_path(&source),
        ],
    );
    let id = |i: usize| imports[i]["short_id"].as_str().unwrap();
    ok(&project, &["op", "exposure", id(0), "--ev", "0.4"]);
    let params = root.join("color.json");
    json_file(
        &params,
        serde_json::json!({"type":"photographic","parameters":{"operator":"color","saturation":0.1}}),
    );
    ok(
        &project,
        &["op", "add", id(0), "--parameters", as_path(&params)],
    );
    let preset = ok(&project, &["presets", "create", "Base correction", id(0)]);
    let preset_id = preset["id"].as_str().unwrap();
    let exported = root.join("preset.json");
    ok(
        &project,
        &["presets", "export", preset_id, "-o", as_path(&exported)],
    );
    assert_eq!(
        ok(&project, &["presets", "validate", as_path(&exported)]),
        preset
    );
    let mut invalid = preset.clone();
    invalid["items"][0]["enabled"] = serde_json::json!(false);
    invalid["items"][0]["adjustment"]["ev"] = serde_json::json!(12.0);
    let invalid_path = root.join("invalid-preset.json");
    json_file(&invalid_path, invalid);
    assert_eq!(
        invoke(
            &project,
            &["presets", "validate", as_path(&invalid_path)],
            2
        )["error"]["code"],
        "invalid_graph"
    );
    let selected = format!("{},{}", id(1), id(2));
    let applied = ok(
        &project,
        &[
            "presets",
            "apply",
            preset_id,
            &selected,
            "--request-id",
            "apply1",
        ],
    );
    assert_eq!(
        applied,
        ok(&project, &["presets", "apply", preset_id, &selected])
    );
    let local_id = applied[0]["graph"]["operations"][0]["id"].as_str().unwrap();
    let color_id = applied[0]["graph"]["operations"][1]["id"].as_str().unwrap();
    ok(&project, &["op", "update", id(1), local_id, "--ev", "0.7"]);
    ok(&project, &["op", "remove", id(1), color_id]);

    let mut second = preset.clone();
    second["edition"] = serde_json::json!(2);
    second["items"][0]["adjustment"]["ev"] = serde_json::json!(0.2);
    second["items"][1]["adjustment"]["parameters"]["saturation"] = serde_json::json!(0.3);
    let new_path = root.join("preset-2.json");
    json_file(&new_path, second);
    ok(
        &project,
        &[
            "presets",
            "import",
            as_path(&new_path),
            "--expect-edition",
            "1",
        ],
    );
    let groups = root.join("targets.json");
    json_file(
        &groups,
        serde_json::json!([{"photo":id(2)},{"photo":id(1),"expect_revision":applied[0]["id"]}]),
    );
    let stale = invoke(
        &project,
        &["presets", "apply", preset_id, "--targets", as_path(&groups)],
        4,
    );
    assert_eq!(stale["error"]["code"], "revision_conflict");
    assert_eq!(
        ok(&project, &["photos", "show", id(2)])["current_revision"],
        applied[1]["id"]
    );
    let synced = ok(&project, &["presets", "apply", preset_id, &selected]);
    assert_eq!(
        synced[0]["graph"]["operations"].as_array().unwrap().len(),
        1
    );
    assert_eq!(synced[0]["graph"]["operations"][0]["adjustment"]["ev"], 0.7);
    assert_eq!(synced[1]["graph"]["operations"][0]["adjustment"]["ev"], 0.2);
    let sync = root.join("sync.json");
    json_file(
        &sync,
        serde_json::json!({"categories":["tone"],"reset_overrides":true}),
    );
    let reset = ok(
        &project,
        &[
            "presets",
            "apply",
            preset_id,
            id(1),
            "--sync",
            as_path(&sync),
        ],
    );
    assert_eq!(reset[0]["graph"]["operations"][0]["id"], local_id);
    assert_eq!(reset[0]["graph"]["operations"][0]["adjustment"]["ev"], 0.2);
    assert_eq!(reset[0]["graph"]["operations"].as_array().unwrap().len(), 1);
    json_file(&sync, serde_json::json!({"reset_overrides":true}));
    let reset = ok(
        &project,
        &[
            "presets",
            "apply",
            preset_id,
            id(1),
            "--sync",
            as_path(&sync),
        ],
    );
    assert_eq!(reset[0]["graph"]["operations"].as_array().unwrap().len(), 2);
    assert_eq!(ok(&project, &["presets", "apply", preset_id, id(1)]), reset);
}

#[test]
fn preset_slot_category_cannot_change_after_an_edition_omits_it() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("presets.orp");
    let file = dir.path().join("preset.json");
    let id = "e88768d1-9bf7-4177-a1e4-7fc84ac8edbd";
    ok(&project, &["project", "create"]);
    let first = serde_json::json!({
        "version":1,"id":id,"name":"Corrections","edition":1,
        "items":[
            {"slot_id":"775e12a8-7e2b-4a87-8077-aa0278f45373","enabled":true,"strength":1.0,
             "adjustment":{"type":"exposure","ev":0.5}},
            {"slot_id":"bdd93c19-9c41-4d94-bbd8-077d622f31f1","enabled":true,"strength":1.0,
             "adjustment":{"type":"photographic","parameters":{"operator":"color","saturation":0.1}}}
        ]
    });
    json_file(&file, first.clone());
    ok(&project, &["presets", "import", as_path(&file)]);
    let mut second = first.clone();
    second["edition"] = serde_json::json!(2);
    second["items"].as_array_mut().unwrap().remove(0);
    json_file(&file, second);
    ok(
        &project,
        &["presets", "import", as_path(&file), "--expect-edition", "1"],
    );

    let mut third = first;
    third["edition"] = serde_json::json!(3);
    let mut invalid = third.clone();
    invalid["items"][0]["adjustment"] = third["items"][1]["adjustment"].clone();
    json_file(&file, invalid);
    let args = ["presets", "import", as_path(&file), "--expect-edition", "2"];
    assert_eq!(
        invoke(&project, &args, 2)["error"]["code"],
        "invalid_argument"
    );
    assert_eq!(ok(&project, &["presets", "show", id])["edition"], 2);

    json_file(&file, third);
    assert_eq!(ok(&project, &args)["edition"], 3);
}

#[test]
fn batch_selection_is_frozen_and_reports_partial_recipes_and_revision_conflicts() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("batch.orp");
    ok(&project, &["project", "create"]);
    let mut imported = Vec::new();
    for file in ["a.png", "b.png", "c.png"] {
        let source = root.join(file);
        image::RgbImage::from_pixel(32, 20, image::Rgb([50, 65, 70]))
            .save(&source)
            .unwrap();
        imported.push(ok(&project, &["import", as_path(&source)])[0].clone());
    }
    let a = as_str(&imported[0]["short_id"]);
    let b = as_str(&imported[1]["short_id"]);
    let c = as_str(&imported[2]["short_id"]);
    let metadata = root.join("metadata.json");
    fs::write(
        &metadata,
        r#"{"groups":["portraits"],"tags":["studio"],"review":"accepted"}"#,
    )
    .unwrap();
    for photo in [a, b] {
        ok(&project, &["photos", "catalog", photo, as_path(&metadata)]);
        ok(
            &project,
            &["photos", "tag", photo, "--rating", "4", "--flag", "pick"],
        );
    }
    let selector = serde_json::json!({"include":{"groups":["portraits"],"min_rating":4,"tags":["studio"],
        "formats":["png"],"review":["accepted"],"flags":["pick"]},"exclude":{"flags":["reject"]},
        "sort":"name","descending":true});
    let select_file = root.join("select.json");
    fs::write(&select_file, serde_json::to_vec(&selector).unwrap()).unwrap();
    let selection = ok(
        &project,
        &["photos", "select", as_path(&select_file), "--limit", "1"],
    );
    assert_eq!(selection["total"], 2);
    assert_eq!(selection["items"][0]["photo"]["short_id"], b);
    assert_eq!(selection["items"][0]["catalog"]["review"], "accepted");

    let preset_id = uuid::Uuid::new_v4().to_string();
    let slot = uuid::Uuid::new_v4().to_string();
    let region_slot = uuid::Uuid::new_v4().to_string();
    let preset = root.join("recipe.json");
    fs::write(&preset, serde_json::to_vec(&serde_json::json!({
        "version":1,"id":preset_id,"edition":1,"name":"Test portrait",
        "items":[
            {"slot_id":slot,"adjustment":{"type":"exposure","ev":0.25},"strength":1.0,"enabled":true},
            {"slot_id":region_slot,"adjustment":{"type":"exposure","ev":0.1},"strength":1.0,"enabled":true,
                "semantic":{"target":{"role":"client","region":"facial_skin"}}}
        ]
    })).unwrap()).unwrap();
    ok(&project, &["presets", "import", as_path(&preset)]);
    let input = root.join("batch.json");
    fs::write(
        &input,
        serde_json::to_vec(&serde_json::json!({
            "selection":selector,"recipe":{"preset":preset_id}
        }))
        .unwrap(),
    )
    .unwrap();

    let dry = ok(&project, &["batch", "plan", as_path(&input), "--dry-run"]);
    assert_eq!(dry["photos"][0]["operations"][0]["action"], "create");
    assert_eq!(dry["photos"][0]["operations"][1]["action"], "blocked");
    assert_eq!(
        dry["photos"][0]["operations"][1]["regions"][0]["role"],
        "client"
    );
    assert_eq!(ok(&project, &["batch", "list"])["total"], 0);
    assert_eq!(
        ok(&project, &["photos", "show", b])["current_revision"],
        imported[1]["current_revision"]
    );

    let prepared = ok(
        &project,
        &["batch", "plan", as_path(&input), "--request-id", "plan"],
    );
    assert_eq!(
        prepared,
        ok(
            &project,
            &["batch", "plan", as_path(&input), "--request-id", "plan"]
        )
    );
    let batch = as_str(&prepared["id"]);
    ok(&project, &["photos", "tag", b, "--flag", "reject"]);
    ok(&project, &["photos", "catalog", c, as_path(&metadata)]);
    let manual = ok(&project, &["op", "exposure", a, "--ev", "0.5"]);
    let result = ok(&project, &["batch", "run", batch, "--details"]);
    assert_eq!(result["status"], "partially_completed");
    let first = &result["photos"][0];
    assert_eq!(first["short_id"], b);
    assert_eq!(first["status"], "partially_completed");
    assert_eq!(first["issues"][0]["slot_id"], region_slot);
    assert_eq!(first["applied_operations"].as_array().unwrap().len(), 1);
    assert_eq!(result["photos"][1]["error"]["code"], "revision_conflict");
    assert_eq!(
        ok(&project, &["photos", "show", a])["current_revision"],
        manual["id"]
    );
    assert_eq!(
        ok(&project, &["photos", "show", c])["current_revision"],
        imported[2]["current_revision"]
    );
    let resumed = ok(
        &project,
        &[
            "batch",
            "resume",
            batch,
            "--photo",
            as_str(&imported[1]["short_id"]),
            "--details",
        ],
    );
    assert_eq!(
        resumed["photos"][0]["result_revision"],
        first["result_revision"]
    );
    assert_eq!(
        resumed["photos"][0]["applied_operations"],
        first["applied_operations"]
    );
    assert_eq!(
        ok(
            &project,
            &["batch", "photos", batch, "--offset", "1", "--limit", "1"]
        )["items"][0]["short_id"],
        a
    );
    let manual = ok(&project, &["op", "exposure", b, "--ev", "0.4"]);
    let manual_operation = manual["graph"]["operations"][1]["id"].clone();
    let removed = ok(
        &project,
        &[
            "presets",
            "remove",
            &preset_id,
            b,
            "--expect-revision",
            as_str(&manual["id"]),
        ],
    );
    assert_eq!(removed["graph"]["operations"].as_array().unwrap().len(), 1);
    assert_eq!(removed["graph"]["operations"][0]["id"], manual_operation);
}

#[test]
fn current_only_package_keeps_active_patch_inputs_and_prunes_abandoned_artifacts() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("source.orp");
    let input = root.join("source.png");
    let replacement = root.join("replacement.png");
    let definition = root.join("definition.json");
    ImageBuffer::from_fn(48, 32, |x, y| Rgba([70 + x as u8, 80 + y as u8, 90, 255]))
        .save(&input)
        .unwrap();
    ImageBuffer::from_pixel(16, 12, Rgba([180_u8, 130, 90, 255]))
        .save(&replacement)
        .unwrap();
    let write = |value: Value| fs::write(&definition, serde_json::to_vec(&value).unwrap()).unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", "--reference", as_path(&input)]);
    let photo = as_str(&imported[0]["short_id"]);
    let original = as_str(&imported[0]["initial_revision"]);
    let base = ok(&project, &["op", "exposure", photo, "--ev", "0.25"]);
    let base = as_str(&base["id"]);
    let abandoned = ok(&project, &["op", "exposure", photo, "--ev", "-0.3"]);
    let abandoned = as_str(&abandoned["id"]);
    write(json!({"photo":photo,"crop":{"x":2,"y":2,"width":10,"height":9}}));
    let orphan = ok(&project, &["external", "prepare", as_path(&definition)]);
    let orphan_path = as_str(&orphan["manifest"]["image"]["path"]);
    ok(&project, &["history", "undo", photo]);
    write(json!({"definition":{"type":"rectangle","rect":{"x":8,"y":8,"width":16,"height":12}}}));
    let target = ok(&project, &["masks", "resolve", photo, as_path(&definition)]);
    write(
        json!({"photo":photo,"crop":{"x":8,"y":8,"width":16,"height":12},
        "masks":{"target":target["mask"]["id"]}}),
    );
    let prepared = ok(&project, &["external", "prepare", as_path(&definition)]);
    assert_eq!(prepared["manifest"]["source_revision"], base);
    write(json!({"preparation":prepared["id"],"path":replacement}));
    let candidate = ok(&project, &["external", "import", as_path(&definition)]);
    write(
        json!({"preparation":prepared["id"],"candidate":candidate["id"],"expected_revision":base}),
    );
    let revision = ok(&project, &["external", "apply", as_path(&definition)]);
    let active = as_str(&revision["id"]);
    let before = root.join("original-export.png");
    ok(&project, &["export", photo, "-o", as_path(&before)]);

    let full = root.join("full");
    let compact = root.join("compact");
    let full_manifest = ok(&project, &["project", "package", as_path(&full)]);
    let manifest = ok(
        &project,
        &[
            "project",
            "package",
            as_path(&compact),
            "--current-revision-only",
        ],
    );
    assert_eq!(manifest["scope"], "current_revision_only");
    assert_eq!(manifest["support_revisions"], 1);
    assert!(full.join(orphan_path).is_file());
    assert!(!compact.join(orphan_path).exists());
    assert!(
        manifest["files"].as_array().unwrap().len()
            < full_manifest["files"].as_array().unwrap().len()
    );
    assert_eq!(ok(&project, &["history", "list", photo])["total"], 4);

    fs::remove_file(input).unwrap();
    fs::remove_file(replacement).unwrap();
    ok(
        &project,
        &["project", "validate-package", as_path(&compact)],
    );
    let restored = root.join("restore.orp");
    ok(&restored, &["project", "restore", as_path(&compact)]);
    let history = ok(&restored, &["history", "list", photo]);
    assert_eq!(history["total"], 2);
    assert_eq!(history["items"][0]["id"], active);
    assert_eq!(history["items"][0]["parent_id"], original);
    assert_eq!(history["items"][1]["id"], original);
    for revision in [base, abandoned] {
        assert_eq!(
            invoke(
                &restored,
                &["history", "show", photo, "--revision", revision],
                3
            )["error"]["code"],
            "not_found"
        );
    }
    let after = root.join("restored-export.png");
    ok(
        &restored,
        &["export", photo, "--revision", active, "-o", as_path(&after)],
    );
    assert_eq!(fs::read(before).unwrap(), fs::read(after).unwrap());
    assert_eq!(ok(&restored, &["history", "undo", photo])["id"], original);
    assert_eq!(ok(&restored, &["history", "redo", photo])["id"], active);
}

#[test]
fn collection_operation_types_filter_current_revisions_and_freeze_batch_selection() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("operation-types.orp");
    let input = root.join("input.png");
    image::RgbImage::new(32, 24).save(&input).unwrap();
    ok(&project, &["project", "create"]);
    let first = ok(&project, &["import", as_path(&input)]);
    let second = ok(&project, &["import", as_path(&input)]);
    let photo_a = as_str(&first[0]["short_id"]);
    let photo_b = as_str(&second[0]["short_id"]);
    ok(&project, &["op", "exposure", photo_a, "--ev", "0.5"]);
    ok(&project, &["op", "exposure", photo_b, "--ev", "0.25"]);
    ok(&project, &["history", "undo", photo_b]);

    let selection = root.join("selection.json");
    for (key, expected) in [("include", photo_a), ("exclude", photo_b)] {
        fs::write(
            &selection,
            serde_json::to_vec(&json!({(key):{"operation_types":["exposure"]}})).unwrap(),
        )
        .unwrap();
        let selected = ok(&project, &["photos", "select", as_path(&selection)]);
        assert_eq!(selected["total"], 1);
        assert_eq!(selected["items"][0]["photo"]["short_id"], expected);
    }

    let preset = ok(&project, &["presets", "create", "Exposure", photo_a]);
    let request = root.join("batch.json");
    fs::write(
        &request,
        serde_json::to_vec(&json!({
            "selection":{"include":{"operation_types":["exposure"]}},
            "recipe":{"preset":preset["id"]},
        }))
        .unwrap(),
    )
    .unwrap();
    let planned = ok(&project, &["batch", "plan", as_path(&request), "--details"]);
    assert_eq!(planned["photos"].as_array().unwrap().len(), 1);
    assert_eq!(planned["photos"][0]["short_id"], photo_a);
}

#[test]
fn batch_recipe_preserves_a_renderable_revision_when_an_update_would_stale_a_clone() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("retouch.orp");
    let input = root.join("input.png");
    ImageBuffer::from_fn(48, 32, |x, y| Rgba([60 + x as u8, 70 + y as u8, 90, 255]))
        .save(&input)
        .unwrap();
    ok(&project, &["project", "create"]);
    let first = ok(&project, &["import", as_path(&input)]);
    let second = ok(&project, &["import", as_path(&input)]);
    let photo_a = as_str(&first[0]["short_id"]);
    let photo_b = as_str(&second[0]["short_id"]);
    let preset_file = root.join("preset.json");
    let preset_id = uuid::Uuid::new_v4().to_string();
    let slot = uuid::Uuid::new_v4().to_string();
    let mut preset = json!({
        "version":1,"id":preset_id,"edition":1,"name":"Exposure",
        "items":[{"slot_id":slot,"adjustment":{"type":"exposure","ev":0.2},"strength":1.0,"enabled":true}]
    });
    fs::write(&preset_file, serde_json::to_vec(&preset).unwrap()).unwrap();
    ok(&project, &["presets", "import", as_path(&preset_file)]);
    ok(
        &project,
        &[
            "presets",
            "apply",
            &preset_id,
            &format!("{photo_a},{photo_b}"),
        ],
    );
    let clone = root.join("clone.json");
    fs::write(&clone, serde_json::to_vec(&json!({
        "type":"retouch",
        "parameters":{"tool":"clone","source":{"type":"input"},"strokes":[{
            "stroke":{"id":uuid::Uuid::new_v4(),"path":[{"x":12.5,"y":12.5}],"brush":{"radius":3.0,"hardness":1.0}},
            "donor":{"type":"point","point":{"x":28.5,"y":12.5}}
        }]}
    })).unwrap()).unwrap();
    let original = ok(
        &project,
        &["op", "add", photo_a, "--parameters", as_path(&clone)],
    );
    let original_path = root.join("original.png");
    let rendered = ok(
        &project,
        &["export", photo_a, "-o", as_path(&original_path)],
    );
    preset["edition"] = 2.into();
    preset["items"][0]["adjustment"]["ev"] = 0.5.into();
    fs::write(&preset_file, serde_json::to_vec(&preset).unwrap()).unwrap();
    ok(
        &project,
        &[
            "presets",
            "import",
            as_path(&preset_file),
            "--expect-edition",
            "1",
        ],
    );
    let request = root.join("batch.json");
    fs::write(
        &request,
        serde_json::to_vec(&json!({"recipe":{"preset":preset_id}})).unwrap(),
    )
    .unwrap();
    let planned = ok(&project, &["batch", "plan", as_path(&request), "--details"]);
    let batch = as_str(&planned["id"]);
    let result = ok(&project, &["batch", "run", batch, "--details"]);
    assert_eq!(result["status"], "partially_completed");
    let photos = result["photos"].as_array().unwrap();
    assert_eq!(photos[0]["short_id"], photo_a);
    assert_eq!(photos[0]["status"], "needs_review");
    assert_eq!(photos[0]["error"]["code"], "stale_retouch");
    assert!(photos[0]["result_revision"].is_null());
    assert_eq!(photos[1]["short_id"], photo_b);
    assert_eq!(photos[1]["status"], "completed");
    assert_eq!(
        ok(&project, &["photos", "show", photo_a])["current_revision"],
        original["id"]
    );
    assert_eq!(
        ok(&project, &["op", "list", photo_b, "--details"])["graph"]["operations"][0]["adjustment"]
            ["ev"],
        0.5
    );
    let correction = root.join("correction.json");
    json_file(
        &correction,
        json!({
            "photo":photo_a,
            "expected_revision":original["id"],
            "operation":original["graph"]["operations"][0]["id"],
            "strength":0.8
        }),
    );
    assert_eq!(
        invoke(&project, &["review", "accept", as_path(&correction)], 4)["error"]["code"],
        "stale_retouch",
    );
    assert_eq!(
        ok(&project, &["photos", "show", photo_a])["current_revision"],
        original["id"]
    );
    let preserved = root.join("preserved.png");
    let rerendered = ok(&project, &["export", photo_a, "-o", as_path(&preserved)]);
    assert_eq!(
        rendered["artifact"]["blake3"],
        rerendered["artifact"]["blake3"]
    );
}

#[cfg(any(target_vendor = "apple", target_os = "linux"))]
#[test]
fn storage_cleanup_preserves_history_deliverables_and_unknown_paths() {
    use serde_json::json;
    use std::os::unix::fs::symlink;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let (project, imported) = texture_regression_project(&root);
    let photo = as_str(&imported["short_id"]);
    let request = root.join("operation.json");
    let mask = texture_regression_mask(&project, photo, &request, 8);
    let mask_path = project.join("masks-v1").join(as_str(&mask["asset_blake3"]));
    let mask_bytes = fs::read(&mask_path).unwrap();
    json_file(
        &request,
        json!({"type":"retouch","masks":{"target":mask["id"]},
            "parameters":{"tool":"dodge","ev":0.4,"strokes":[]}}),
    );
    let historical = ok(
        &project,
        &["op", "add", photo, "--parameters", as_path(&request)],
    );
    let revision = as_str(&historical["id"]);
    let op = &historical["graph"]["operations"][0];
    let run = |args: &[&str]| {
        decode(
            command(&project)
                .env("OPENRETOUCH_CACHE_MIB", "32")
                .env_remove("OPENRETOUCH_REVIEW_CACHE_MIB")
                .args(args)
                .output()
                .unwrap(),
            0,
        )["result"]["data"]
            .clone()
    };
    let before = root.join("retained.png");
    run(&[
        "inspect",
        "image",
        photo,
        "--revision",
        revision,
        "-o",
        as_path(&before),
    ]);
    json_file(
        &request,
        json!({"photo":photo,"operation":op["id"],"expected_revision":revision,"strength":0.5}),
    );
    let trial = run(&[
        "review",
        "trial",
        as_path(&request),
        "--compare-roi",
        "8,8,30,30",
    ]);
    let disposable = std::path::PathBuf::from(as_str(&trial["comparison"]["path"]));
    let preserved = std::path::PathBuf::from(as_str(&trial["context"]["path"]));
    let preserve = as_path(preserved.strip_prefix(&project).unwrap());
    assert!(disposable.is_file());
    assert!(preserved.is_file());
    let original = project.join(as_str(&imported["original_path"]));
    let original_bytes = fs::read(&original).unwrap();
    let cache = project.join("cache-v1");
    let unexpected = cache.join("user.txt");
    fs::write(&unexpected, "user data").unwrap();
    let corrupt = cache.join("c".repeat(64));
    fs::write(&corrupt, "broken cache").unwrap();
    let abandoned = cache.join(".openretouch-stage-Ab12Xy");
    fs::write(&abandoned, "interrupted").unwrap();
    let foreign = root.join("foreign");
    fs::create_dir(&foreign).unwrap();
    let target = foreign.join("f".repeat(64));
    fs::write(&target, "outside").unwrap();
    symlink(&foreign, cache.join("directory")).unwrap();
    let symlinked = cache.join("a".repeat(64));
    symlink(&target, &symlinked).unwrap();
    let hardlink = cache.join("d".repeat(64));
    fs::hard_link(&original, &hardlink).unwrap();

    let size = ok(&project, &["project", "size", "--details"]);
    assert_eq!(
        size["categories"]["originals"]["usage"]["logical_bytes"],
        original_bytes.len() as u64
    );
    let schema = ok(&project, &["schema", "project-storage"]);
    assert!(jsonschema::is_valid(&schema, &size));
    let project_link = root.join("linked.orp");
    symlink(&project, &project_link).unwrap();
    assert_eq!(
        invoke(&project_link, &["project", "clean", "--dry-run"], 2)["error"]["code"],
        "invalid_argument"
    );
    let detail = |path: &Path| {
        let path = as_path(path.strip_prefix(&project).unwrap());
        size["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["path"] == path)
            .unwrap()
    };
    assert_eq!(detail(&symlinked)["retention"], "unknown");
    assert_eq!(detail(&hardlink)["eligible"], false);
    assert_eq!(detail(&unexpected)["retention"], "unknown");
    assert_eq!(detail(&corrupt)["eligible"], true);
    assert_eq!(detail(&abandoned)["category"], "temporary");

    let database = project.join("project.sqlite3");
    let accepted = fs::read(&database).unwrap();
    let stale = ok(&project, &["project", "clean", "--dry-run"]);
    assert_eq!(fs::read(&database).unwrap(), accepted);
    assert!(corrupt.is_file());
    let undone = ok(&project, &["history", "undo", photo]);
    assert_eq!(
        invoke(
            &project,
            &["project", "clean", "--apply", as_str(&stale["plan_id"])],
            4
        )["error"]["code"],
        "revision_conflict"
    );
    assert!(corrupt.is_file());
    assert_eq!(
        invoke(
            &project,
            &["project", "clean", "--preserve", "../foreign"],
            2
        )["error"]["code"],
        "invalid_argument"
    );
    let reader = openretouch_engine::Project::open_for_review(&project).unwrap();
    let blocked = ok(&project, &["project", "clean", "--dry-run"]);
    assert!(blocked["plan_id"].is_null());
    assert!(!blocked["conflicts"].as_array().unwrap().is_empty());
    assert_eq!(
        invoke(
            &project,
            &["project", "clean", "--apply", as_str(&stale["plan_id"])],
            4
        )["error"]["code"],
        "job_conflict"
    );
    drop(reader);

    let plan = ok(
        &project,
        &[
            "project",
            "clean",
            "--dry-run",
            "--preserve",
            preserve,
            "--details",
        ],
    );
    let cleaned = ok(
        &project,
        &[
            "project",
            "clean",
            "--apply",
            as_str(&plan["plan_id"]),
            "--preserve",
            preserve,
        ],
    );
    assert_eq!(cleaned["reclaimed"], plan["eligible"]);
    assert_eq!(cleaned["integrity"]["checked_revisions"], 2);
    assert_eq!(fs::read(&original).unwrap(), original_bytes);
    assert_eq!(fs::read(&mask_path).unwrap(), mask_bytes);
    assert!(!corrupt.exists() && !abandoned.exists() && !disposable.exists());
    assert!(preserved.is_file() && unexpected.is_file() && hardlink.is_file());
    assert_eq!(fs::read(&symlinked).unwrap(), b"outside");
    assert_eq!(fs::read(&target).unwrap(), b"outside");
    assert_eq!(
        ok(
            &project,
            &[
                "history",
                "redo",
                photo,
                "--expect-revision",
                as_str(&undone["id"])
            ]
        )["id"],
        revision
    );
    let after = root.join("recreated.png");
    run(&[
        "inspect",
        "image",
        photo,
        "--revision",
        revision,
        "-o",
        as_path(&after),
    ]);
    assert_eq!(fs::read(before).unwrap(), fs::read(after).unwrap());
    let regenerated = run(&[
        "review",
        "trial",
        as_path(&request),
        "--compare-roi",
        "8,8,30,30",
    ]);
    assert_eq!(
        trial["comparison"]["blake3"],
        regenerated["comparison"]["blake3"]
    );
    assert!(disposable.is_file());
}

#[test]
fn compound_guarded_edits_resolve_steps_and_keep_independent_operations() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let project = root.join("compound.orp");
    ok(&project, &["project", "create"]);
    let input = root.join("source.png");
    image::RgbImage::from_pixel(32, 24, image::Rgb([80, 110, 130]))
        .save(&input)
        .unwrap();
    let photos = ok(&project, &["import", as_path(&input)]);
    let photo = &photos[0];
    let short = as_str(&photo["short_id"]);
    let guard = &photo["current_revision"];
    let request = root.join("edit.json");
    let steps = json!([
        {"type":"selection","name":"face","save_as":"client skin","definition":{"type":"ellipse",
            "rect":{"x":4,"y":4,"width":16,"height":12}}},
        {"type":"edit","name":"lift","edit":{"action":"add","adjustment":{
            "type":"photographic","parameters":{"operator":"exposure","ev":0.3}}},
            "masks":{"target":{"result":"face"}}},
        {"type":"edit","edit":{"action":"update","id":{"result":"lift"},"strength":0.4}},
    ]);
    let definition = json!({"targets":[{"photo":short,"expect_revision":guard}],"steps":steps});
    json_file(&request, definition.clone());
    let apply = [
        "op",
        "apply",
        as_path(&request),
        "--request-id",
        "local-edit",
    ];
    let result = ok(&project, &apply);
    assert_eq!(result, ok(&project, &apply));
    assert_eq!(result["completed_steps"], 3);
    assert_eq!(result["failed_steps"], 0);
    assert_eq!(result["photos"][0]["previous_revision"], *guard);
    let outcomes = &result["photos"][0]["steps"];
    assert_eq!(outcomes[0]["saved_name"], "client skin");
    assert_eq!(outcomes[1]["masks"]["target"], outcomes[0]["mask"]);
    assert_eq!(
        ok(&project, &["masks", "list", short])[0]["name"],
        "client skin"
    );
    assert_eq!(outcomes[1]["operation"], outcomes[2]["operation"]);
    let op = as_str(&outcomes[1]["operation"]);
    let selected = ok(&project, &["op", "list", short, "--operation", op]);
    assert_eq!(selected["operation"]["adjustment"]["type"], "localized");
    assert_eq!(selected["operation"]["strength"], 0.4);
    let summary = ok(&project, &["op", "list", short]);
    assert_eq!(summary["operations"][0]["id"], op);
    assert!(summary.get("graph").is_none());
    let error = invoke(&project, &["op", "apply", as_path(&request)], 4);
    assert_eq!(
        error["error"]["context"]["current_revision"],
        summary["revision"]
    );
    assert_eq!(error["error"]["context"]["expected_revision"], *guard);
    let changed = ok(
        &project,
        &[
            "op",
            "update",
            short,
            op,
            "--enabled",
            "false",
            "--expect-revision",
            as_str(&summary["revision"]),
        ],
    );
    assert_eq!(changed["graph"]["operations"][0]["enabled"], false);
    let later = json!({
        "targets":[{"photo":short,"expect_revision":changed["id"]}],
        "steps":[
            {"type":"edit","edit":{"action":"add","adjustment":{"type":"photographic",
                "parameters":{"operator":"color","vibrance":0.1}}},
                "masks":{"target":{"name":"client skin"}}}
        ]
    });
    json_file(&request, later);
    let reused = ok(&project, &["op", "apply", as_path(&request)]);
    assert_eq!(
        reused["photos"][0]["steps"][0]["masks"]["target"],
        outcomes[0]["mask"]
    );
    let duplicate = json!({
        "name":"client skin",
        "definition":{"type":"rectangle","rect":{"x":0,"y":0,"width":6,"height":6}}
    });
    json_file(&request, duplicate);
    assert_eq!(
        invoke(&project, &["masks", "resolve", short, as_path(&request)], 4)["error"]["code"],
        "already_exists"
    );
    let amendment = json!({
        "amend":outcomes[0]["recipe"],
        "definition":{"type":"rectangle","rect":{"x":1,"y":1,"width":4,"height":4}}
    });
    json_file(&request, amendment);
    let amended = ok(&project, &["masks", "resolve", short, as_path(&request)]);
    assert_eq!(amended["mask"]["name"], "client skin");
    assert_ne!(amended["mask"]["id"], outcomes[0]["mask"]);

    let current = &reused["photos"][0]["revision"];
    json_file(
        &request,
        json!({
            "targets":[{"photo":short,"expect_revision":current}],
            "steps":[
                {"type":"edit","edit":{"action":"add","adjustment":{"type":"photographic",
                    "parameters":{"operator":"color","vibrance":0.1}}},
                    "masks":{"target":{"name":"client skin"}}}
            ]
        }),
    );
    let newest = ok(&project, &["op", "apply", as_path(&request)]);
    assert_eq!(
        newest["photos"][0]["steps"][0]["masks"]["target"],
        amended["mask"]["id"]
    );
    let pinned = ok(&project, &["op", "list", short, "--operation", op]);
    assert_eq!(
        pinned["operation"]["adjustment"]["masks"]["target"],
        outcomes[0]["mask"]
    );
}

#[test]
fn concurrent_compound_shape_preparation_commits_one_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.orp");
    let source = dir.path().join("source.png");
    image::RgbImage::from_pixel(240, 200, image::Rgb([60, 90, 130]))
        .save(&source)
        .unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&imported[0]["short_id"]);
    let request = dir.path().join("compound.json");
    json_file(
        &request,
        json!({
            "targets": [{"photo": photo, "expect_revision": imported[0]["current_revision"]}],
            "steps": [
                {"type": "selection", "name": "box", "save_as": "committed", "definition": {
                    "type": "rectangle", "rect": {"x":5, "y":7, "width":100, "height":60}
                }},
                {"type": "edit", "edit": {"action": "add", "adjustment": {
                    "type": "photographic", "parameters": {"operator": "exposure", "ev": 0.3}
                }}, "masks": {"target": {"result": "box"}}}
            ]
        }),
    );
    let apply = || {
        command(&project)
            .args(["op", "apply", as_path(&request), "--request-id", "shared"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = apply();
    let second = apply();
    let first = decode(first.wait_with_output().unwrap(), 0);
    let second = decode(second.wait_with_output().unwrap(), 0);
    assert_eq!(first, second);
    assert_eq!(first["result"]["data"]["completed_steps"], 2);
    let saved = ok(&project, &["masks", "list", photo]);
    assert_eq!(saved.as_array().unwrap().len(), 1);
    assert_eq!(saved[0]["name"], "committed");
}

#[test]
fn compound_rolls_back_across_photos_and_retains_only_successful_partial_steps() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let project = root.join("rollback.orp");
    ok(&project, &["project", "create"]);
    let inputs = [root.join("one.png"), root.join("two.png")];
    for (i, path) in inputs.iter().enumerate() {
        image::RgbImage::from_pixel(12, 12, image::Rgb([60 + i as u8, 80, 90]))
            .save(path)
            .unwrap();
    }
    let imported = ok(
        &project,
        &["import", as_path(&inputs[0]), as_path(&inputs[1])],
    );
    let a = &imported[0];
    let b = &imported[1];
    let request = root.join("compound.json");
    let mut definition = json!({
        "targets":[
            {"photo":a["short_id"],"expect_revision":a["current_revision"]},
            {"photo":b["id"],"expect_revision":b["current_revision"],"steps":[
                {"type":"edit","name":"invalid","edit":{"action":"add","adjustment":{"type":"exposure","ev":12}}},
                {"type":"edit","edit":{"action":"remove","id":{"result":"invalid"}}},
                {"type":"edit","edit":{"action":"add","adjustment":{"type":"exposure","ev":0.1}}}
            ]}
        ],
        "steps":[
            {"type":"selection","name":"area","definition":{"type":"rectangle",
                "rect":{"x":2,"y":2,"width":6,"height":8}}},
            {"type":"edit","edit":{"action":"add","adjustment":{"type":"exposure","ev":0.2}}}
        ]
    });
    json_file(&request, definition.clone());
    let apply = ["op", "apply", as_path(&request)];
    assert_eq!(invoke(&project, &apply, 2)["error"]["context"]["step"], 2);
    for photo in [a, b] {
        let short = as_str(&photo["short_id"]);
        let current = ok(&project, &["op", "list", short]);
        assert_eq!(current["revision"], photo["current_revision"]);
        assert_eq!(current["operations"], json!([]));
        assert_eq!(ok(&project, &["masks", "list", short]), json!([]));
    }
    definition["mode"] = json!("partial");
    json_file(&request, definition);
    let applied = ok(&project, &apply);
    assert_eq!(applied["completed_steps"], 5);
    assert_eq!(applied["failed_steps"], 2);
    assert_eq!(
        applied["photos"][1]["steps"][3]["error"]["code"],
        "invalid_argument"
    );
    assert_eq!(applied["photos"][1]["steps"][4]["status"], "operation");
}
