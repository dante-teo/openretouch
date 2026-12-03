use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use image::{
    DynamicImage, ImageBuffer, ImageDecoder, ImageEncoder, ImageReader, Rgba,
    codecs::png::PngEncoder,
};
use serde_json::{Value, json};

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_openretouch"))
}

fn command(project: &Path) -> Command {
    let mut command = cli();
    command.arg("--json").arg("--project").arg(project);
    command
}

fn decode(output: Output, status: i32) -> Value {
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

fn invoke(project: &Path, args: &[&str], status: i32) -> Value {
    decode(command(project).args(args).output().unwrap(), status)
}

fn ok(project: &Path, args: &[&str]) -> Value {
    invoke(project, args, 0)["result"]["data"].clone()
}
fn as_str(value: &Value) -> &str {
    value.as_str().unwrap()
}
fn as_path(value: &Path) -> &str {
    value.to_str().unwrap()
}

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
fn crop_from_mapped_preview_can_touch_the_upstream_edges() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("session.orp");
    let source = root.join("source.png");
    let preview = root.join("preview.png");
    let output = root.join("output.png");
    image::RgbImage::new(820, 820).save(&source).unwrap();
    ok(&project, &["project", "create"]);
    let photos = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&photos[0]["short_id"]);
    ok(
        &project,
        &[
            "op", "crop", photo, "--x", "100.1", "--y", "100.1", "--width", "700.3", "--height",
            "700.3",
        ],
    );
    let job = ok(
        &project,
        &[
            "inspect",
            "image",
            photo,
            "--max-edge",
            "700",
            "-o",
            as_path(&preview),
        ],
    );
    let job = as_str(&job["id"]);
    let corner = |pixel| {
        let mapped = ok(
            &project,
            &["coords", "map", job, "--x", pixel, "--y", pixel],
        );
        (mapped["x"].as_f64().unwrap(), mapped["y"].as_f64().unwrap())
    };
    let (left, top) = corner("18");
    let (right, bottom) = corner("700");
    let width = right - left;
    let height = bottom - top;
    let crop = |width: f64, status| {
        invoke(
            &project,
            &[
                "op",
                "crop",
                photo,
                "--x",
                &left.to_string(),
                "--y",
                &top.to_string(),
                "--width",
                &width.to_string(),
                "--height",
                &height.to_string(),
            ],
            status,
        )
    };
    assert_eq!(crop(width + 0.01, 2)["error"]["code"], "invalid_graph");
    crop(width, 0);
    let rendered = ok(&project, &["render", photo, "-o", as_path(&output)]);
    assert_eq!(rendered["artifact"]["width"], 682);
    assert_eq!(rendered["artifact"]["height"], 682);
}

fn png_orientation(path: &Path, orientation: u8) {
    let mut encoder = PngEncoder::new(fs::File::create(path).unwrap());
    encoder
        .set_exif_metadata(vec![
            b'I',
            b'I',
            42,
            0,
            8,
            0,
            0,
            0,
            1,
            0,
            0x12,
            0x01,
            3,
            0,
            1,
            0,
            0,
            0,
            orientation,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ])
        .unwrap();
    encoder
        .write_image(
            &[12, 28, 42, 88, 101, 241],
            3,
            2,
            image::ExtendedColorType::L8,
        )
        .unwrap();
}

#[test]
fn all_exif_orientations_render_expected_pixels() {
    let folder = tempfile::tempdir().unwrap();
    let project = folder.path().join("orientation.orp");
    ok(&project, &["project", "create"]);
    let cases = [
        ([12, 28, 42, 88, 101, 241], 3, 2),
        ([42, 28, 12, 241, 101, 88], 3, 2),
        ([241, 101, 88, 42, 28, 12], 3, 2),
        ([88, 101, 241, 12, 28, 42], 3, 2),
        ([12, 88, 28, 101, 42, 241], 2, 3),
        ([88, 12, 101, 28, 241, 42], 2, 3),
        ([241, 42, 101, 28, 88, 12], 2, 3),
        ([42, 241, 28, 101, 12, 88], 2, 3),
    ];
    for (index, (samples, width, height)) in cases.into_iter().enumerate() {
        let input = folder.path().join(format!("in{index}.png"));
        let output = folder.path().join(format!("out{index}.png"));
        png_orientation(&input, index as u8 + 1);
        let imported = ok(&project, &["import", as_path(&input)]);
        assert_eq!(imported[0]["source"]["exif_orientation"], index + 1);
        ok(
            &project,
            &[
                "render",
                as_str(&imported[0]["short_id"]),
                "-o",
                as_path(&output),
            ],
        );
        let image = image::open(output).unwrap().into_rgba8();
        assert_eq!(image.dimensions(), (width, height));
        assert_eq!(
            image.pixels().map(|p| p[0]).collect::<Vec<_>>(),
            samples,
            "orientation {}",
            index + 1
        );
    }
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

fn json_file(path: &Path, value: Value) {
    fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
}

#[test]
fn photographic_neutrals_are_exact_and_projective_roi_matches_full_render() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let project = root.join("geometry.orp");
    let source = root.join("gradient.png");
    DynamicImage::ImageRgba16(ImageBuffer::from_fn(53, 37, |x, y| {
        Rgba([
            1500 + x as u16 * 975,
            1100 + y as u16 * 1175,
            9783,
            if x > 5 { 65535 } else { 21000 },
        ])
    }))
    .save(&source)
    .unwrap();
    ok(&project, &["project", "create"]);
    let imports = ok(&project, &["import", as_path(&source)]);
    let id = imports[0]["short_id"].as_str().unwrap();
    let first = root.join("first.png");
    let neutral = root.join("neutral.png");
    ok(&project, &["export", id, "-o", as_path(&first)]);
    let params = root.join("op.json");
    for operator in [
        serde_json::json!({"operator":"tone"}),
        serde_json::json!({"operator":"white_balance"}),
        serde_json::json!({"operator":"color"}),
        serde_json::json!({"operator":"levels"}),
        serde_json::json!({"operator":"detail","kind":"texture"}),
        serde_json::json!({"operator":"curve","points":[{"input":0,"output":0},{"input":1,"output":1}]}),
    ] {
        json_file(
            &params,
            serde_json::json!({"type":"photographic","parameters":operator}),
        );
        ok(
            &project,
            &["op", "add", id, "--parameters", as_path(&params)],
        );
    }
    json_file(
        &params,
        serde_json::json!({"type":"geometry","parameters":{}}),
    );
    ok(
        &project,
        &["op", "add", id, "--parameters", as_path(&params)],
    );
    ok(&project, &["export", id, "-o", as_path(&neutral)]);
    assert_eq!(fs::read(&first).unwrap(), fs::read(&neutral).unwrap());

    json_file(
        &params,
        serde_json::json!({
            "type":"geometry", "parameters":{"rotate_degrees":8,"flip_horizontal":true,"canvas":"expand"}
        }),
    );
    let rotation = ok(
        &project,
        &["op", "add", id, "--parameters", as_path(&params)],
    );
    json_file(
        &params,
        serde_json::json!({
            "type":"geometry", "parameters":{"horizontal_perspective":0.12,"canvas":"expand"}
        }),
    );
    ok(
        &project,
        &["op", "add", id, "--parameters", as_path(&params)],
    );
    json_file(
        &params,
        serde_json::json!({
            "type":"photographic",
            "parameters":{"operator":"detail","kind":"sharpening","amount":0.5,"radius":1.2},
            "mask":{"type":"rectangle","rect":{"x":5,"y":3,"width":38,"height":25}}
        }),
    );
    let detailed = ok(
        &project,
        &["op", "add", id, "--parameters", as_path(&params)],
    );
    let detail_id = detailed["graph"]["operations"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let warm = root.join("roi.png");
    let cold = root.join("roi-cold.png");
    let full = root.join("full.png");

    let roi = |path: &Path| {
        ok(
            &project,
            &[
                "inspect",
                "roi",
                id,
                "--x",
                "9",
                "--y",
                "10",
                "--width",
                "23",
                "--height",
                "14",
                "-o",
                as_path(path),
            ],
        )
    };
    let cold_job = roi(&cold);
    let full_job = ok(&project, &["render", id, "-o", as_path(&full)]);
    let warm_job = roi(&warm);
    assert_eq!(
        cold_job["artifact"]["blake3"],
        warm_job["artifact"]["blake3"]
    );
    let full_pixels = image::open(&full).unwrap().into_rgba16();
    let roi_pixels = image::open(&warm).unwrap().into_rgba16();
    assert_eq!(
        image::imageops::crop_imm(&full_pixels, 9, 10, 23, 14).to_image(),
        roi_pixels
    );
    let job = full_job["id"].as_str().unwrap();
    let source_point = ok(
        &project,
        &["coords", "map", job, "--x", "18.5", "--y", "17.5"],
    );
    let x = source_point["x"].as_f64().unwrap().to_string();
    let y = source_point["y"].as_f64().unwrap().to_string();
    let point = ok(
        &project,
        &[
            "coords",
            "map",
            job,
            "--direction",
            "to-artifact",
            "--x",
            &x,
            "--y",
            &y,
        ],
    );
    assert!((point["x"].as_f64().unwrap() - 18.5).abs() < 1e-9);
    assert!((point["y"].as_f64().unwrap() - 17.5).abs() < 1e-9);
    let compare = root.join("operation.png");
    let comparison = ok(
        &project,
        &[
            "inspect",
            "operation",
            id,
            detail_id,
            "-o",
            as_path(&compare),
        ],
    );
    assert_eq!(
        comparison["artifact"]["mappings"][0]["bypass_operation"],
        detail_id
    );
    assert_ne!(rotation["id"], detailed["id"]);
    json_file(
        &params,
        serde_json::json!({
            "type":"geometry","parameters":{"rectify_quad":[{"x":0,"y":0},{"x":1,"y":1},{"x":1,"y":0},{"x":0,"y":1}]}
        }),
    );
    assert_eq!(
        invoke(
            &project,
            &["op", "add", id, "--parameters", as_path(&params)],
            2
        )["error"]["code"],
        "invalid_graph"
    );
    assert_eq!(
        ok(&project, &["photos", "show", id])["current_revision"],
        detailed["id"]
    );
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
fn explicit_contact_sheet_import_sort_uses_project_order_in_both_directions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let project = root.join("contact.orp");
    let source = root.join("photo.png");
    image::RgbImage::from_pixel(6, 4, image::Rgb([120, 91, 76]))
        .save(&source)
        .unwrap();
    ok(&project, &["project", "create"]);
    let photos = ok(&project, &["import", as_path(&source), as_path(&source)]);
    let first = as_str(&photos[0]["short_id"]);
    let second = as_str(&photos[1]["id"]);
    let forward = format!("{first},{second}");
    let reverse = format!("{second},{first}");

    for (name, selection, sort, first_panel) in [
        ("caller", &reverse, &[][..], 1),
        ("ascending", &reverse, &["--sort", "imported"][..], 0),
        (
            "descending",
            &forward,
            &["--sort", "imported", "--descending"][..],
            1,
        ),
    ] {
        let path = root.join(format!("{name}.png"));
        let mut args = vec![
            "inspect",
            "contact",
            selection,
            "--cell",
            "128",
            "-o",
            as_path(&path),
        ];
        args.extend_from_slice(sort);
        let sheet = ok(&project, &args);
        let panels = sheet["artifact"]["mappings"].as_array().unwrap();
        assert_eq!(panels[0]["photo_id"], photos[first_panel]["id"]);
        assert_eq!(panels[1]["photo_id"], photos[1 - first_panel]["id"]);
    }
}

#[test]
fn contact_sheet_orders_capture_times_and_pins_its_photo_ids() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let project = root.join("contact.orp");
    let encode = |name: &str, date: &[u8; 19], gray| {
        let path = root.join(name);
        let mut exif = vec![
            b'I', b'I', 42, 0, 8, 0, 0, 0, 1, 0, 0x69, 0x87, 4, 0, 1, 0, 0, 0, 26, 0, 0, 0, 0, 0,
            0, 0, 1, 0, 3, 0x90, 2, 0, 20, 0, 0, 0, 44, 0, 0, 0, 0, 0, 0, 0,
        ];
        exif.extend(date);
        exif.push(0);
        let mut encoder = PngEncoder::new(fs::File::create(&path).unwrap());
        encoder.set_exif_metadata(exif).unwrap();
        encoder
            .write_image(&[gray; 24], 6, 4, image::ExtendedColorType::L8)
            .unwrap();
        path
    };
    let later = encode("aaa.png", b"2024:01:02 18:25:30", 182);
    let earlier = encode("zzz.png", b"2022:03:05 08:09:10", 49);
    ok(&project, &["project", "create"]);
    let photos = ok(&project, &["import", as_path(&later), as_path(&earlier)]);
    let first = photos[0]["short_id"].as_str().unwrap();
    let second = photos[1]["short_id"].as_str().unwrap();
    let sheet = root.join("sheet.png");
    let args = [
        "inspect",
        "contact",
        first,
        second,
        "--sort",
        "capture-time",
        "--request-id",
        "sheet",
        "-o",
        as_path(&sheet),
    ];
    let sheet = ok(&project, &args);
    let panels = sheet["artifact"]["mappings"].as_array().unwrap();
    assert_eq!(panels[0]["photo_id"], photos[1]["id"]);
    assert_eq!(panels[1]["photo_id"], photos[0]["id"]);
    assert_eq!(sheet["artifact"]["draft_thumbnail"], true);
    ok(&project, &["op", "exposure", first, "--ev", "1"]);
    assert_eq!(ok(&project, &args), sheet);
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
    let project = dir.path().join("hdr.orp");
    ok(&project, &["project", "create"]);
    let rejected = invoke(&project, &["import", as_path(&target)], 5);
    assert_eq!(rejected["error"]["code"], "unsupported");
    assert_eq!(ok(&project, &["project", "info"])["photos"], 0);
}

#[test]
fn calibrated_lens_mapping_survives_composition_reopening_and_native_roi() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = root.join("grid.png");
    let project = root.join("lens.orp");
    let params = root.join("lens.json");
    image::RgbImage::from_fn(85, 61, |x, y| {
        image::Rgb([x as u8 * 3, y as u8 * 4, ((x + y) % 8 * 30) as u8])
    })
    .save(&source)
    .unwrap();
    ok(&project, &["project", "create"]);
    let photos = ok(&project, &["import", as_path(&source)]);
    let id = as_str(&photos[0]["short_id"]);
    json_file(
        &params,
        serde_json::json!({
            "type":"lens_profile", "profile": {
                "camera_make":"Fixture","camera_model":"Body","lens_make":"Fixture","lens_model":"Zoom",
                "focal_mm":24.0,"database_blake3":"a".repeat(64),"model":"ptlens",
                "coefficients":[0.032,-0.114,0.073],"camera_crop_factor":1.0,
                "calibration_crop_factor":1.0,"calibration_aspect_ratio":1.5
            }
        }),
    );
    let revision = ok(
        &project,
        &["op", "add", id, "--parameters", as_path(&params)],
    );
    let op_id = as_str(&revision["graph"]["operations"][0]["id"]);
    assert_eq!(
        invoke(
            &project,
            &["op", "add", id, "--parameters", as_path(&params)],
            2
        )["error"]["code"],
        "invalid_graph"
    );
    assert_eq!(
        ok(&project, &["photos", "show", id])["current_revision"],
        revision["id"]
    );
    json_file(
        &params,
        serde_json::json!({"type":"geometry","parameters":{"rotate_degrees":7,"aspect":"4:5"}}),
    );
    ok(
        &project,
        &["op", "add", id, "--parameters", as_path(&params)],
    );
    ok(&project, &["project", "info"]);
    let full_path = root.join("full.png");
    let roi_path = root.join("roi.png");
    let before_path = root.join("compare.png");
    let full = ok(&project, &["render", id, "-o", as_path(&full_path)]);
    assert!(full["artifact"]["mappings"][0]["lens"].is_object());
    ok(
        &project,
        &[
            "inspect",
            "operation",
            id,
            op_id,
            "-o",
            as_path(&before_path),
        ],
    );
    let roi = ok(
        &project,
        &[
            "inspect",
            "roi",
            id,
            "--x",
            "8",
            "--y",
            "9",
            "--width",
            "13",
            "--height",
            "15",
            "-o",
            as_path(&roi_path),
        ],
    );
    let cropped = image::open(full_path).unwrap().into_rgba16();
    assert_eq!(
        image::imageops::crop_imm(&cropped, 8, 9, 13, 15).to_image(),
        image::open(roi_path).unwrap().into_rgba16()
    );
    let artifact_point = ok(
        &project,
        &[
            "coords",
            "map",
            as_str(&roi["id"]),
            "--x",
            "5.5",
            "--y",
            "6.5",
        ],
    );
    let x = artifact_point["x"].as_f64().unwrap().to_string();
    let y = artifact_point["y"].as_f64().unwrap().to_string();
    let recovered = ok(
        &project,
        &[
            "coords",
            "map",
            as_str(&full["id"]),
            "--direction",
            "to-artifact",
            "--x",
            &x,
            "--y",
            &y,
        ],
    );
    assert!((recovered["x"].as_f64().unwrap() - 13.5).abs() < 1e-8);
    assert!((recovered["y"].as_f64().unwrap() - 15.5).abs() < 1e-8);
}

#[test]
fn localized_masks_keep_hard_protected_pixels_and_reopen_with_exact_coverage() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("masks.orp");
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
    let project = root.join("history.orp");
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
    let project = root.join("mapping.orp");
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
    let project = root.join("portrait.orp");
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
    let project = root.join("portrait.orp");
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
    let project = root.join("external.orp");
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
    let mask_file = project.join(as_str(&manifest["effective_mask"]["path"]));
    let weights = image::open(mask_file).unwrap().to_luma16();
    assert_eq!(weights.get_pixel(4, 2).0[0], 0);
    assert_eq!(weights.get_pixel(2, 2).0[0], u16::MAX);
    assert_eq!(weights.get_pixel(11, 9).0[0], 0);
    assert_eq!(manifest["masks"][2]["role"], "hard_protection");
    assert_eq!(
        serde_json::from_slice::<Value>(
            &fs::read(project.join(as_str(&manifest["manifest_path"]))).unwrap()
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
            "replace":op,"blend":{"restoration":{"masks":{"target":detail},"strength":1.0}}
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

    let moved = root.join("moved.orp");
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
    let root = dir.path().join("full.orp");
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
    let revision = ok(&root, &["external", "apply", as_path(&args)]);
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

    let aligned = dir.path().join("aligned.png");
    write(json!({
        "preparation": id,
        "candidate": candidate["id"],
        "expected_revision": revision["id"],
        "replace": operation["id"],
        "blend": {"alignment": {"matrix": [[2.0, 0.0, -6.0], [0.0, 2.0, 0.0]]}}
    }));
    ok(&root, &["external", "apply", as_path(&args)]);
    ok(&root, &["export", photo, "-o", as_path(&aligned)]);
    let aligned = image::open(aligned).unwrap().to_rgb8();
    assert_eq!(aligned.get_pixel(15, 6).0, [90, 90, 90]);
    assert!(aligned.get_pixel(8, 6).0[0] > 190);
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
fn separate_master_and_svg_delivery_verify_and_restore_with_historical_pixels() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("delivery.orp");
    ok(&project, &["project", "create"]);
    let source = root.join("photo.png");
    image::RgbImage::from_pixel(60, 40, image::Rgb([30, 40, 50]))
        .save(&source)
        .unwrap();
    let original = fs::read(&source).unwrap();
    let photo = &ok(&project, &["import", "--reference", as_path(&source)])[0];
    let short = as_str(&photo["short_id"]);
    let baseline = as_str(&photo["current_revision"]);
    let saved = ok(&project, &["op", "exposure", short, "--ev", "0.45"]);
    let accepted = as_str(&saved["id"]);
    let svg = root.join("identity.svg");
    fs::write(&svg, "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 12 8'><rect x='1' y='1' width='10' height='6' fill='#ffffff'/></svg>").unwrap();
    let digest = ok(&project, &["watermarks", "import", as_path(&svg)]);
    let master_id = uuid::Uuid::new_v4().to_string();
    let social_id = uuid::Uuid::new_v4().to_string();
    let master = serde_json::json!({"version":1,"id":master_id,"name":"Archive",
        "format":"tiff","options":{"bits":16,"profile":{"type":"adobe_rgb"},"tiff_compression":"deflate"}});
    let social = serde_json::json!({"version":1,"id":social_id,"name":"Publishing",
    "format":"png","options":{"bits":8,"profile":{"type":"display_p3"},"png_compression":"best",
    "resize":{"width":40,"height":40,"mode":"pad"},
    "watermarks":[
        {"asset":digest,"position":{"type":"anchor","anchor":"top_left","margin_x":2,"margin_y":1},
            "size":{"type":"pixels","width":12},"opacity":0.45,"tint":[255,255,255]},
        {"asset":digest,"position":{"type":"relative","x":0.9,"y":0.9},
            "size":{"type":"pixels","width":9},"opacity":0.85,"rotation_degrees":12.0,"tint":[255,0,0]}
    ]}});
    for (name, preset) in [("master", master), ("publishing", social)] {
        let file = root.join(format!("{name}.json"));
        fs::write(&file, serde_json::to_vec(&preset).unwrap()).unwrap();
        ok(&project, &["export-presets", "import", as_path(&file)]);
    }
    let batch_file = root.join("batch.json");
    fs::write(
        &batch_file,
        serde_json::to_vec(&serde_json::json!({
            "selection":{"include":{"ids":[short]}},
            "deliveries":[{"preset":master_id,"directory":root,"name":"{stem}-master"},
                          {"preset":social_id,"directory":root,"name":"{stem}-social"}]
        }))
        .unwrap(),
    )
    .unwrap();
    let plan = ok(&project, &["batch", "plan", as_path(&batch_file)]);
    let batch = as_str(&plan["id"]);
    let result = ok(&project, &["batch", "run", batch, "--details"]);
    assert_eq!(result["status"], "completed", "{result:#}");
    let master_job = as_str(&result["photos"][0]["export_jobs"][0]);
    let social_job = as_str(&result["photos"][0]["export_jobs"][1]);
    let master_artifact = ok(&project, &["jobs", "verify", master_job]);
    let social_artifact = ok(&project, &["jobs", "verify", social_job]);
    assert_eq!(master_artifact["width"], 60);
    assert_eq!(master_artifact["height"], 40);
    assert_eq!(master_artifact["bits_per_sample"], 16);
    assert_eq!(social_artifact["width"], 40);
    assert_eq!(social_artifact["height"], 40);
    assert_eq!(social_artifact["bits_per_sample"], 8);
    assert_ne!(social_artifact["icc_blake3"], master_artifact["icc_blake3"]);
    let clean_path = root.join("photo-master.tiff");
    let social_path = root.join("photo-social.png");
    let clean = image::open(&clean_path).unwrap().to_rgba16();
    assert!(clean.pixels().all(|pixel| pixel == clean.get_pixel(0, 0)));
    let marked = image::open(&social_path).unwrap().to_rgba8();
    assert_eq!(marked.get_pixel(19, 1).0[3], 0);
    assert!(marked.get_pixel(6, 3).0[0] > 220);
    let red = marked.get_pixel(32, 33).0;
    assert!(red[0] > red[1] * 2 && red[3] > 180, "{red:?}");

    let initial_output = root.join("historical.tiff");
    let earlier = ok(
        &project,
        &[
            "export",
            short,
            "--revision",
            baseline,
            "-o",
            as_path(&initial_output),
            "--preset",
            &master_id,
        ],
    );
    let package = root.join("package");
    ok(&project, &["project", "package", as_path(&package)]);
    assert_eq!(
        ok(
            &project,
            &["project", "validate-package", as_path(&package)]
        )["project_id"],
        ok(&project, &["project", "info"])["id"]
    );
    assert_eq!(fs::read(&source).unwrap(), original);
    fs::remove_file(&source).unwrap();
    let restored = root.join("restored.orp");
    ok(&restored, &["project", "restore", as_path(&package)]);
    assert_eq!(
        ok(&restored, &["photos", "show", short])["current_revision"],
        accepted
    );
    assert_eq!(
        ok(&restored, &["project", "validate"])["checked_revisions"],
        2
    );
    for (name, revision, preset, checksum) in [
        (
            "again.tiff",
            baseline,
            &master_id,
            &earlier["artifact"]["blake3"],
        ),
        (
            "published.png",
            accepted,
            &social_id,
            &social_artifact["blake3"],
        ),
    ] {
        let path = root.join(name);
        let job = ok(
            &restored,
            &[
                "export",
                short,
                "--revision",
                revision,
                "-o",
                as_path(&path),
                "--preset",
                preset,
            ],
        );
        assert_eq!(job["artifact"]["blake3"], *checksum);
    }
    fs::write(&social_path, b"unrelated file").unwrap();
    assert_eq!(
        invoke(&project, &["jobs", "verify", social_job], 6)["error"]["code"],
        "source_modified"
    );

    #[cfg(unix)]
    {
        let link = package.join("originals").join(as_str(&photo["asset_hash"]));
        let asset = root.join("outside-original.png");
        fs::rename(&link, &asset).unwrap();
        std::os::unix::fs::symlink(&asset, &link).unwrap();
        let unsafe_restore = root.join("symlink.orp");
        assert_eq!(
            invoke(
                &unsafe_restore,
                &["project", "restore", as_path(&package)],
                6
            )["error"]["code"],
            "invalid_project"
        );
        assert!(!unsafe_restore.exists());
        fs::remove_file(&link).unwrap();
        fs::rename(asset, link).unwrap();
    }

    let manifest_path = package.join("openretouch-package.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    manifest["files"][0]["path"] = "../outside".into();
    fs::write(manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let target = root.join("traversal.orp");
    assert_eq!(
        invoke(&target, &["project", "restore", as_path(&package)], 6)["error"]["code"],
        "invalid_project"
    );
    assert!(!target.exists());
}

#[test]
fn per_photo_delivery_override_uses_png_alpha_and_explicit_jpeg_sampling() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("override.orp");
    ok(&project, &["project", "create"]);
    let source = root.join("original.png");
    image::RgbImage::from_pixel(48, 48, image::Rgb([20, 40, 80]))
        .save(&source)
        .unwrap();
    let photo = &ok(&project, &["import", as_path(&source)])[0];
    let photo = as_str(&photo["short_id"]);
    let mark = root.join("mark.png");
    image::RgbaImage::from_fn(12, 12, |x, y| {
        if (3..9).contains(&x) && (3..9).contains(&y) {
            image::Rgba([235, 120, 55, 150])
        } else {
            image::Rgba([255, 0, 0, 0])
        }
    })
    .save(&mark)
    .unwrap();
    let digest = ok(&project, &["watermarks", "import", as_path(&mark)]);
    let saved_file = root.join("preset.json");
    let id = uuid::Uuid::new_v4().to_string();
    fs::write(&saved_file, serde_json::to_vec(&serde_json::json!({
        "version":1, "id":id, "name":"Delivery", "format":"jpeg", "options":{"jpeg_subsampling":"4:4:4"}
    })).unwrap()).unwrap();
    ok(
        &project,
        &["export-presets", "import", as_path(&saved_file)],
    );
    let plan_file = root.join("batch.json");
    fs::write(
        &plan_file,
        serde_json::to_vec(&serde_json::json!({
            "deliveries":[{"preset":id,"name":"custom","directory":root,
                "overrides":[{"photo":photo,"quality":99,"options":{"jpeg_subsampling":"4:2:0",
                    "watermarks":[{"asset":digest,"size":{"type":"pixels","width":12},
                                   "position":{"type":"pixels","x":5,"y":5}}]}}]}]
        }))
        .unwrap(),
    )
    .unwrap();
    let plan = ok(
        &project,
        &["batch", "plan", as_path(&plan_file), "--details"],
    );
    let output = &plan["photos"][0]["outputs"][0];
    assert_eq!(output["required_watermarks"][0], digest);
    assert_eq!(output["overrides"]["options"]["jpeg_subsampling"], "4:2:0");
    let result = ok(
        &project,
        &["batch", "run", as_str(&plan["id"]), "--details"],
    );
    assert_eq!(result["status"], "completed", "{result:#}");
    let capped = root.join("capped.jpg");
    let failure = decode(
        command(&project)
            .env("OPENRETOUCH_STAGE_MIB", "0")
            .args(["export", photo, "-o", as_path(&capped)])
            .output()
            .unwrap(),
        1,
    );
    assert!(as_str(&failure["error"]["message"]).contains("staged output exceeds"));
    assert!(!capped.exists());
    assert!(fs::read_dir(root).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".part")
    }));
    let output = root.join("custom.jpg");
    let marked = image::open(output).unwrap().to_rgb8();
    let outside = marked.get_pixel(40, 40).0;
    let center = marked.get_pixel(11, 11).0;
    assert!(center[0] > outside[0] + 70 && center[2] < 100);
    assert_eq!(marked.get_pixel(30, 30).0, outside);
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

#[test]
fn boundary_refinement_keeps_native_mask_patches_and_painted_corrections() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("masks.orp");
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
    let project = root.join("masks.orp");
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
                .output()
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
fn review_batch_pins_revisions_reuses_unchanged_scans_and_inspects_native_evidence() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("review.orp");
    let input = root.join("input.png");
    let control = root.join("control.png");
    let image = ImageBuffer::from_fn(256, 192, |x, y| {
        let variation = ((x * 31 + y * 19) % 13) as u16 * 120;
        if x < 126 {
            Rgba([
                30000_u16 + variation,
                22500 + variation,
                19000 + variation,
                u16::MAX,
            ])
        } else {
            Rgba([
                49000_u16 + variation,
                48000 + variation,
                46500 + variation,
                u16::MAX,
            ])
        }
    });
    DynamicImage::ImageRgba16(image).save(&input).unwrap();
    fs::copy(&input, &control).unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&input), as_path(&control)]);
    let photo = as_str(&imported[0]["short_id"]);
    let other = as_str(&imported[1]["short_id"]);
    let mask_path = root.join("mask.json");
    let mask = |photo: &str, x, y, width, height| {
        json_file(
            &mask_path,
            json!({"definition":{"type":"rectangle","rect":{"x":x,"y":y,"width":width,"height":height}}}),
        );
        let resolved = ok(&project, &["masks", "resolve", photo, as_path(&mask_path)]);
        as_str(&resolved["mask"]["id"]).to_owned()
    };
    let expected = mask(photo, 24, 20, 136, 140);
    let clean_target = mask(photo, 24, 20, 102, 140);
    let wall = mask(photo, 126, 0, 130, 192);
    let incomplete = mask(photo, 24, 20, 135, 82);
    let control_mask = mask(other, 24, 20, 102, 140);
    let parameters = root.join("local.json");
    let localized = |target: &str| {
        json!({
            "type":"localized","masks":{"target":target},
            "parameters":{"operator":"exposure","ev":0.65}
        })
    };
    json_file(&parameters, localized(&incomplete));
    let defective = ok(
        &project,
        &["op", "add", photo, "--parameters", as_path(&parameters)],
    );
    let operation = as_str(&defective["graph"]["operations"][0]["id"]);
    let defect_revision = as_str(&defective["id"]);
    json_file(&parameters, localized(&control_mask));
    let control_revision = ok(
        &project,
        &["op", "add", other, "--parameters", as_path(&parameters)],
    );
    let other_operation = as_str(&control_revision["graph"]["operations"][0]["id"]);
    let intent = root.join("intent.json");
    json_file(
        &intent,
        json!([
            {"operation":operation,"expected":expected,"excluded":[wall]},
            {"operation":other_operation,"expected":control_mask}
        ]),
    );
    let database = project.join("project.sqlite3");
    let pinned_database = fs::read(&database).unwrap();
    let artifacts = root.join("artifacts");
    let scope = [
        "review",
        "batch",
        "--intent",
        as_path(&intent),
        "--limit",
        "6",
        "--artifacts-dir",
        as_path(&artifacts),
        "--artifact-limit",
        "1",
        "--native",
        "--contact-sheet",
        "--context",
        "2",
    ];
    let first = ok(&project, &scope);
    let findings = first["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2, "{first}");
    let leak = findings
        .iter()
        .find(|f| f["issue"] == "mask_boundary_leakage")
        .unwrap();
    assert_eq!(leak["revision_id"], defect_revision);
    assert_eq!(leak["operation_id"], operation);
    assert_eq!(leak["assessment"], "suspected");
    assert!(leak["source_region"]["x"].as_u64().unwrap() >= 126);
    let gap = findings
        .iter()
        .find(|f| f["issue"] == "incomplete_coverage")
        .unwrap();
    assert!(gap["source_region"]["y"].as_u64().unwrap() >= 102);
    assert!(first["contact_sheet"]["path"].is_string(), "{first}");
    assert_eq!(
        findings
            .iter()
            .filter(|f| f["artifact"].is_object())
            .count(),
        1
    );

    let second = ok(&project, &scope);
    assert!(
        second["photos"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["operations"][0]["reused"] == true)
    );
    assert_eq!(second["findings"][0]["id"], first["findings"][0]["id"]);
    assert_eq!(second["findings"][0]["artifact"]["reused"], true);
    assert_eq!(second["contact_sheet"]["reused"], true);
    assert_eq!(fs::read(&database).unwrap(), pinned_database);
    assert_eq!(ok(&project, &["jobs", "list"])["total"], 0);

    // SQLite still records the same digest when the on-disk intent mask is lost.
    let wall_mask = ok(&project, &["masks", "show", &wall]);
    let asset = project
        .join("masks-v1")
        .join(as_str(&wall_mask["mask"]["asset_blake3"]));
    let backup = root.join("wall-mask.backup");
    fs::rename(&asset, &backup).unwrap();
    let missing = ok(&project, &scope);
    assert_eq!(missing["matching_findings"], 0, "{missing}");
    assert_eq!(
        missing["photos"][0]["operations"][0]["error"]["code"],
        "invalid_project"
    );
    assert_eq!(missing["photos"][1]["operations"][0]["reused"], true);
    assert_eq!(missing["photos"][0]["operations"][0]["reused"], false);
    fs::write(&asset, b"ORMASK01invalid").unwrap();
    let corrupt = ok(&project, &scope);
    assert_eq!(
        corrupt["photos"][0]["operations"][0]["error"]["code"],
        "invalid_project"
    );
    fs::rename(&backup, &asset).unwrap();

    let inspected = ok(
        &project,
        &[
            "review",
            "inspect",
            photo,
            as_str(&leak["id"]),
            "--revision",
            defect_revision,
            "--operation",
            operation,
            "--intent",
            as_path(&intent),
            "--context",
            "0",
        ],
    );
    let artifact = &inspected["artifact"];
    assert_eq!(artifact["native"], true, "{inspected}");
    assert_eq!(artifact["panels"].as_array().unwrap().len(), 6);
    let panel = |index: usize| -> PixelRect {
        let p = &artifact["panels"][index]["artifact_region"];
        PixelRect::from_json(p)
    };
    let area = PixelRect::from_json(&inspected["operation_region"]);
    let final_crop = root.join("final.png");
    ok(
        &project,
        &[
            "inspect",
            "roi",
            photo,
            "--revision",
            defect_revision,
            "--x",
            &area.x.to_string(),
            "--y",
            &area.y.to_string(),
            "--width",
            &area.width.to_string(),
            "--height",
            &area.height.to_string(),
            "-o",
            as_path(&final_crop),
        ],
    );
    let sheet = image::open(as_str(&artifact["path"])).unwrap();
    let expected_pixels = image::open(final_crop).unwrap().into_rgba16();
    for index in [3, 5] {
        let p = panel(index);
        assert_eq!(
            sheet.crop_imm(p.x, p.y, p.width, p.height).into_rgba16(),
            expected_pixels
        );
    }
    let filtered = ok(
        &project,
        &[
            "review",
            "batch",
            "--photo",
            photo,
            "--revision",
            defect_revision,
            "--intent",
            as_path(&intent),
            "--issue",
            "incomplete-coverage",
            "--roi",
            "0,100,126,92",
            "--limit",
            "1",
        ],
    );
    assert_eq!(filtered["matching_findings"], 1);
    assert_eq!(filtered["findings"][0]["id"], gap["id"]);

    json_file(&parameters, localized(&clean_target));
    let correction = ok(
        &project,
        &[
            "op",
            "update",
            photo,
            operation,
            "--parameters",
            as_path(&parameters),
        ],
    );
    let current = ok(&project, &["review", "batch", "--intent", as_path(&intent)]);
    assert_eq!(current["matching_findings"], 0, "{current}");
    assert_eq!(current["photos"][0]["revision_id"], correction["id"]);
    assert_eq!(current["photos"][0]["operations"][0]["reused"], false);
    assert_eq!(current["photos"][1]["operations"][0]["reused"], true);
    let history = ok(
        &project,
        &[
            "review",
            "batch",
            "--target",
            &format!("{photo}={defect_revision}"),
            "--target",
            &format!("{other}=current"),
            "--intent",
            as_path(&intent),
        ],
    );
    assert_eq!(history["matching_findings"], 2, "{history}");
    assert_eq!(history["photos"][0]["operations"][0]["reused"], true);

    ok(
        &project,
        &[
            "history",
            "undo",
            photo,
            "--expect-revision",
            as_str(&correction["id"]),
        ],
    );
    let cropped = ok(
        &project,
        &[
            "op", "crop", photo, "--x", "10", "--y", "8", "--width", "210", "--height", "170",
        ],
    );
    let cropped_revision = as_str(&cropped["id"]);
    let crop_evidence = ok(
        &project,
        &[
            "review",
            "inspect",
            photo,
            as_str(&leak["id"]),
            "--revision",
            cropped_revision,
            "--intent",
            as_path(&intent),
            "--context",
            "0",
        ],
    );
    let crop_artifact = &crop_evidence["artifact"];
    assert!(
        crop_artifact["limitations"].as_array().unwrap().is_empty(),
        "{crop_evidence}"
    );
    let final_region = PixelRect::from_json(&crop_artifact["panels"][5]["artifact_region"]);
    let crop_pixels = root.join("cropped.png");
    ok(
        &project,
        &[
            "inspect",
            "roi",
            photo,
            "--revision",
            cropped_revision,
            "--x",
            &(area.x - 10).to_string(),
            "--y",
            &(area.y - 8).to_string(),
            "--width",
            &area.width.to_string(),
            "--height",
            &area.height.to_string(),
            "-o",
            as_path(&crop_pixels),
        ],
    );
    let cropped_sheet = image::open(as_str(&crop_artifact["path"])).unwrap();
    assert_eq!(
        cropped_sheet
            .crop_imm(
                final_region.x,
                final_region.y,
                final_region.width,
                final_region.height
            )
            .into_rgba16(),
        image::open(crop_pixels).unwrap().into_rgba16(),
    );

    json_file(
        &parameters,
        json!({"type":"geometry","parameters":{"rotate_degrees":6.0,"horizontal_perspective":0.05}}),
    );
    let rotated = ok(
        &project,
        &["op", "add", photo, "--parameters", as_path(&parameters)],
    );
    let rotated_evidence = ok(
        &project,
        &[
            "review",
            "inspect",
            photo,
            as_str(&leak["id"]),
            "--revision",
            as_str(&rotated["id"]),
            "--intent",
            as_path(&intent),
            "--context",
            "4",
        ],
    );
    assert!(
        rotated_evidence["artifact"]["panels"][5]["mapping"].is_object(),
        "{rotated_evidence}"
    );
    assert!(
        rotated_evidence["artifact"]["limitations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|value| as_str(value).contains("Final output is resampled"))
    );

    json_file(
        &mask_path,
        json!({"definition":{"type":"refine","input":control_mask,
        "refinement":{"type":"feather","radius":22}}}),
    );
    let feathered = ok(&project, &["masks", "resolve", other, as_path(&mask_path)]);
    json_file(&parameters, localized(as_str(&feathered["mask"]["id"])));
    ok(
        &project,
        &[
            "op",
            "update",
            other,
            other_operation,
            "--parameters",
            as_path(&parameters),
        ],
    );
    let without_intent = ok(&project, &["review", "batch", "--photo", other]);
    assert!(
        without_intent["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["issue"] == "mask_boundary_leakage"
                && item["assessment"] == "uncertain"),
        "{without_intent}"
    );
    assert!(
        without_intent["photos"][0]["operations"][0]["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(
                |check| check["issue"] == "incomplete_coverage" && check["status"] == "unevaluated"
            )
    );

    let group = "c9d55be0-1a5e-4bb9-b0a0-5ffc8db57f81";
    json_file(
        &parameters,
        json!({
            "type":"retouch","group":group,"masks":{"target":control_mask},
            "parameters":{"tool":"skin","correction":{"type":"brighten","ev":0.3}}
        }),
    );
    let grouped = ok(
        &project,
        &["op", "add", other, "--parameters", as_path(&parameters)],
    );
    let group_review = ok(
        &project,
        &["review", "batch", "--photo", other, "--group", group],
    );
    let operations = group_review["photos"][0]["operations"].as_array().unwrap();
    assert_eq!(operations.len(), 1);
    assert_eq!(
        operations[0]["operation_id"],
        grouped["graph"]["operations"][1]["id"]
    );

    json_file(
        &parameters,
        json!({
            "type":"retouch", "masks":{"target":control_mask},
            "parameters":{"tool":"liquify","max_displacement":5.0,"strokes":[
                {"mode":"push","vector":[2.0,0.0],"stroke":{
                    "id":"00000000-0000-4000-8000-000000000001",
                    "path":[{"x":65.5,"y":60.5}],"brush":{"radius":15.0}
                }}
            ]}
        }),
    );
    ok(
        &project,
        &["op", "add", other, "--parameters", as_path(&parameters)],
    );
    json_file(&parameters, localized(as_str(&feathered["mask"]["id"])));
    let after_warp = ok(
        &project,
        &["op", "add", other, "--parameters", as_path(&parameters)],
    );
    let unmapped_operation = as_str(&after_warp["graph"]["operations"][3]["id"]);
    let scope = [
        "review",
        "batch",
        "--photo",
        other,
        "--operation",
        unmapped_operation,
    ];
    let unmapped = ok(&project, &scope);
    let findings = unmapped["findings"].as_array().unwrap();
    assert!(!findings.is_empty(), "{unmapped}");
    assert!(
        findings
            .iter()
            .all(|f| f["source_region"].is_null() && f["source_mapping_limitation"].is_string())
    );
    let roi = ok(&project, &[&scope[..], &["--roi", "0,0,256,192"]].concat());
    assert_eq!(roi["matching_findings"], 0, "{roi}");
}

struct PixelRect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl PixelRect {
    fn from_json(value: &Value) -> Self {
        let field = |key: &str| value[key].as_u64().unwrap() as u32;
        Self {
            x: field("x"),
            y: field("y"),
            width: field("width"),
            height: field("height"),
        }
    }
}

#[test]
fn review_reports_a_shifted_patch_and_accepts_a_matching_patch_control() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("patch-review.orp");
    let source = root.join("texture.png");
    let control = root.join("control.png");
    DynamicImage::ImageRgba16(ImageBuffer::from_fn(220, 168, |x, y| {
        let n = (x * 23 + y * 41 + (x * y) % 53) % 43;
        let band = if (x + 2 * y) % 17 < 6 { 14500 } else { 0 };
        let value = 13700 + n as u16 * 410 + band;
        Rgba([value, value - 1800, value - 4200, u16::MAX])
    }))
    .save(&source)
    .unwrap();
    fs::copy(&source, &control).unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source), as_path(&control)]);
    let request = root.join("request.json");
    let mut operations = Vec::new();
    for (index, photo) in imported.as_array().unwrap().iter().enumerate() {
        json_file(
            &request,
            json!({"photo":photo["short_id"],"crop":{"x":30,"y":28,"width":150,"height":108}}),
        );
        let prepared = ok(&project, &["external", "prepare", as_path(&request)]);
        let pinned = project.join(as_str(&prepared["manifest"]["image"]["path"]));
        let image = image::open(pinned).unwrap().into_rgba16();
        let candidate = root.join(format!("patch-{index}.png"));
        if index == 0 {
            DynamicImage::ImageRgba16(ImageBuffer::from_fn(
                image.width(),
                image.height(),
                |x, y| *image.get_pixel(x.saturating_sub(3), (y + 2).min(image.height() - 1)),
            ))
            .save(&candidate)
            .unwrap();
        } else {
            fs::copy(
                project.join(as_str(&prepared["manifest"]["image"]["path"])),
                &candidate,
            )
            .unwrap();
        }
        json_file(
            &request,
            json!({"preparation":prepared["id"],"path":candidate}),
        );
        let saved = ok(&project, &["external", "import", as_path(&request)]);
        json_file(
            &request,
            json!({"preparation":prepared["id"],"candidate":saved["id"],
            "expected_revision":photo["current_revision"],"blend":{"feather_pixels":0}}),
        );
        let revision = ok(&project, &["external", "apply", as_path(&request)]);
        operations.push(revision["graph"]["operations"][0]["id"].clone());
    }
    let review = ok(&project, &["review", "batch"]);
    let findings = review["findings"].as_array().unwrap();
    assert!(
        findings.iter().all(|f| f["operation_id"] == operations[0]),
        "{review}"
    );
    let shifted = findings
        .iter()
        .find(|f| f["issue"] == "external_patch_misalignment")
        .expect("shift finding");
    assert_eq!(shifted["assessment"], "suspected");
    assert_eq!(
        shifted["evidence"]["details"]["reference_offset_x_pixels"],
        -3.0
    );
    assert_eq!(
        shifted["evidence"]["details"]["reference_offset_y_pixels"],
        2.0
    );
    assert!(findings.iter().any(|f| f["issue"] == "external_patch_seam"));

    let photo = as_str(&imported[0]["short_id"]);
    json_file(
        &request,
        json!({
            "photo":photo,"crop":{"x":30,"y":28,"width":150,"height":108}
        }),
    );
    let prepared = ok(&project, &["external", "prepare", as_path(&request)]);
    let candidate = project.join(as_str(&prepared["manifest"]["image"]["path"]));
    json_file(
        &request,
        json!({"preparation":prepared["id"],"path":candidate}),
    );
    let saved = ok(&project, &["external", "import", as_path(&request)]);
    json_file(
        &request,
        json!({"preparation":prepared["id"],"candidate":saved["id"],
        "expected_revision":shifted["revision_id"],"blend":{"feather_pixels":0}}),
    );
    let later = ok(&project, &["external", "apply", as_path(&request)]);
    let inspect = [
        "review",
        "inspect",
        photo,
        as_str(&shifted["id"]),
        "--operation",
        as_str(&operations[0]),
        "--revision",
        as_str(&later["id"]),
    ];
    let complete = ok(&project, &inspect);
    assert!(
        complete["artifact"]["panels"][5]["artifact_region"].is_object(),
        "{complete}"
    );
    let cached = ok(&project, &inspect);
    assert_eq!(cached["artifact"]["reused"], true);
    let later_asset = project.join(as_str(&saved["asset"]["path"]));
    let backup = root.join("later-patch.backup");
    fs::rename(&later_asset, &backup).unwrap();
    let partial = ok(&project, &inspect);
    assert_eq!(partial["artifact"]["reused"], false);
    assert!(
        partial["artifact"]["panels"][5]["artifact_region"].is_null(),
        "{partial}"
    );
    assert!(
        partial["artifact"]["limitations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|text| as_str(text).contains("Final output could not be aligned"))
    );
    fs::rename(&backup, &later_asset).unwrap();
    let restored = ok(&project, &inspect);
    assert_eq!(
        restored["artifact"]["blake3"],
        complete["artifact"]["blake3"]
    );
    assert_eq!(restored["artifact"]["reused"], true);
}

#[test]
fn review_masked_detail_budgets_the_input_output_and_blur() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("review-detail.orp");
    let source = root.join("detail.png");
    image::RgbImage::new(1400, 1000).save(&source).unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&imported[0]["short_id"]);
    let preview = root.join("preview.png");
    ok(
        &project,
        &[
            "inspect",
            "image",
            photo,
            "--max-edge",
            "128",
            "-o",
            as_path(&preview),
        ],
    );
    let request = root.join("request.json");
    json_file(
        &request,
        json!({"definition":{
            "type":"rectangle","rect":{"x":0,"y":0,"width":1400,"height":1000}
        }}),
    );
    let mask = ok(&project, &["masks", "resolve", photo, as_path(&request)]);
    json_file(
        &request,
        json!({"type":"localized","masks":{"target":mask["mask"]["id"]},
            "parameters":{"operator":"detail","kind":"sharpening","amount":0.5,"radius":1.0}
        }),
    );
    ok(
        &project,
        &["op", "add", photo, "--parameters", as_path(&request)],
    );
    let args = ["review", "batch", "--photo", photo];
    let low = decode(
        command(&project)
            .args(args)
            .env("OPENRETOUCH_MEMORY_MIB", "64")
            .output()
            .unwrap(),
        0,
    );
    let operation = &low["result"]["data"]["photos"][0]["operations"][0];
    assert_eq!(operation["error"]["code"], "unsupported", "{low}");
    assert!(as_str(&operation["error"]["message"]).contains("72800000 bytes"));
    let enough = decode(
        command(&project)
            .args(args)
            .env("OPENRETOUCH_MEMORY_MIB", "96")
            .output()
            .unwrap(),
        0,
    );
    assert!(
        enough["result"]["data"]["photos"][0]["operations"][0]["error"].is_null(),
        "{enough}"
    );
}

#[test]
fn harmonization_preserves_light_mask_protection_and_saved_reference_provenance() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("skin.orp");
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
    let project = root.join("skin.orp");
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
fn cached_review_rechecks_harmonization_reference_mask_assets() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("skin-review.orp");
    let source = root.join("input.png");
    image::RgbImage::from_fn(110, 64, |x, _| {
        if x < 64 {
            image::Rgb([168, 98, 97])
        } else {
            image::Rgb([160, 125, 95])
        }
    })
    .save(&source)
    .unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&imported[0]["short_id"]);
    let file = root.join("parameters.json");
    let resolve = |x, y, width, height| {
        json_file(
            &file,
            json!({"definition":{"type":"rectangle",
            "rect":{"x":x,"y":y,"width":width,"height":height}}}),
        );
        ok(&project, &["masks", "resolve", photo, as_path(&file)])["mask"].clone()
    };
    let target = resolve(8, 8, 52, 48);
    let reference = resolve(68, 7, 34, 48);
    let exclusion = resolve(68, 9, 5, 40);
    let protection = resolve(95, 9, 5, 44);
    json_file(
        &file,
        json!({
            "type":"retouch","masks":{"target":target["id"]},
            "parameters":{"tool":"skin","correction":{"type":"harmonize","settings":{
                "scale":24,"transition":5,"references":[{"source":{"type":"region","masks":{
                    "target":reference["id"],"exclusions":[exclusion["id"]],
                    "protections":[{"mask":protection["id"],"mode":"hard","strength":1}]
                }}}]
            }}}
        }),
    );
    let edit = ok(
        &project,
        &["op", "add", photo, "--parameters", as_path(&file)],
    );
    let op = as_str(&edit["graph"]["operations"][0]["id"]);
    let review = || {
        ok(
            &project,
            &["review", "batch", "--photo", photo, "--operation", op],
        )["photos"][0]["operations"][0]
            .clone()
    };
    assert_eq!(review()["reused"], false);
    assert_eq!(review()["reused"], true);

    for mask in [reference, exclusion, protection] {
        let path = project.join("masks-v1").join(as_str(&mask["asset_blake3"]));
        let original = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        let missing = review();
        assert_eq!(missing["reused"], false, "{missing}");
        assert_eq!(missing["error"]["code"], "invalid_project", "{missing}");
        fs::write(&path, b"ORMASK01invalid").unwrap();
        let corrupt = review();
        assert_eq!(corrupt["error"]["code"], "invalid_project", "{corrupt}");
        fs::write(&path, original).unwrap();
        assert_eq!(review()["reused"], true);
    }
}

#[test]
fn adaptive_texture_exports_proposals_and_keeps_pinned_recovery_in_a_current_package() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let project = root.join("texture.orp");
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

    let local_package = root.join("portable");
    ok(
        &project,
        &[
            "project",
            "package",
            as_path(&local_package),
            "--current-revision-only",
        ],
    );
    let restored = root.join("restored.orp");
    ok(&restored, &["project", "restore", as_path(&local_package)]);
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

fn texture_regression_project(root: &Path) -> (std::path::PathBuf, Value) {
    let project = root.join("texture.orp");
    let source = root.join("portrait.png");
    image::RgbImage::from_fn(96, 72, |x, y| {
        let spot = 28 * i32::from(x.abs_diff(46) < 5 && y.abs_diff(34) < 5);
        let level = x as i32 / 6 + ((x + y) % 4) as i32 - spot;
        image::Rgb([(168 + level) as u8, (122 + level) as u8, (93 + level) as u8])
    })
    .save(&source)
    .unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source)]);
    (project, imported[0].clone())
}

fn texture_regression_mask(project: &Path, photo: &str, request: &Path, x: u32) -> Value {
    json_file(
        request,
        serde_json::json!({"definition":{"type":"rectangle",
            "rect":{"x":x,"y":6,"width":70,"height":60}}}),
    );
    ok(project, &["masks", "resolve", photo, as_path(request)])["mask"].clone()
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
                .output()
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
    let cached_stage = project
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
    let path = project
        .join("masks-v1")
        .join(as_str(&donor_mask["asset_blake3"]));
    let original = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    let first = review();
    assert_eq!(first["reused"], false, "{first}");
    assert_eq!(first["error"]["code"], "invalid_project", "{first}");

    fs::write(&path, original).unwrap();
    let first_valid = review();
    assert!(first_valid["error"].is_null(), "{first_valid}");
    assert_eq!(first_valid["reused"], false);
    assert_eq!(review()["reused"], true);
    fs::remove_file(&path).unwrap();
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
fn review_locates_skipped_patch_repairs() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("review.orp");
    let source = root.join("source.png");
    ImageBuffer::from_fn(80, 80, |x, y| {
        Rgba([(x * 2) as u8, (y * 2) as u8, 100, 255])
    })
    .save(&source)
    .unwrap();
    ok(&project, &["project", "create"]);
    let photos = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&photos[0]["short_id"]);
    let file = root.join("clone.json");
    let good = "00000000-0000-4000-8000-000000000011";
    let skipped = "00000000-0000-4000-8000-000000000012";
    json_file(
        &file,
        json!({
            "type":"retouch",
            "parameters":{"tool":"clone","source":{"type":"input"},"strokes":[
                {"stroke":{"id":good,"brush":{"radius":3},"path":[{"x":31.5,"y":17.5}]},
                 "donor":{"type":"point","point":{"x":47.5,"y":17.5}}},
                {"stroke":{"id":skipped,"brush":{"radius":3},"path":[{"x":55.5,"y":42.5}]},
                 "donor":{"type":"point","point":{"x":0.5,"y":42.5}}}
            ]}
        }),
    );
    let edited = ok(
        &project,
        &["op", "add", photo, "--parameters", as_path(&file)],
    );
    let op = as_str(&edited["graph"]["operations"][0]["id"]);
    let report = ok(&project, &["retouch", "report", photo, op]);
    assert!(report["changed_pixels"].as_u64().unwrap() > 0);
    assert_eq!(report["repair_issues"][0]["stroke_id"], skipped);
    assert_eq!(report["repair_issues"][0]["kind"], "donor_outside_source");
    let review = ok(&project, &["review", "batch", "--min-priority", "low"]);
    let finding = review["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|finding| finding["evidence"]["magnitude_unit"] == "unreconstructed_repair_support")
        .unwrap();
    assert_eq!(finding["operation_id"], op);
    assert_eq!(
        finding["source_region"],
        report["repair_issues"][0]["bounds"]
    );
    assert!(as_str(&finding["reason"]).contains("skipped"));
    assert_eq!(finding["effect"]["status"], "failed_reconstruction");
    assert_eq!(finding["attribution"][0]["assessment"], "confirmed");
    assert_eq!(finding["repair_issue"]["stroke_id"], skipped);
    let inspected = ok(
        &project,
        &[
            "review",
            "inspect",
            photo,
            as_str(&finding["id"]),
            "--operation",
            op,
            "--context",
            "0",
            "--include-operation",
        ],
    );
    assert_eq!(inspected["operation"]["id"], op);
    assert_eq!(
        inspected["operation"]["adjustment"],
        edited["graph"]["operations"][0]["adjustment"]
    );
    let mask = &inspected["artifact"]["region_mask"];
    let pixels = image::open(as_str(&mask["path"])).unwrap().into_luma16();
    assert_eq!(
        pixels.pixels().filter(|p| p[0] == u16::MAX).count() as u64,
        finding["repair_issue"]["skipped_pixels"].as_u64().unwrap()
    );
    assert!(pixels.pixels().any(|p| p[0] == 0));
    assert_eq!(mask["mapping"]["revision_id"], edited["id"]);
}

#[test]
fn flyaway_paths_are_reviewed_and_repaired_independently_on_the_native_grid() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("hair.orp");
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

    let package = root.join("hair-package");
    ok(
        &project,
        &[
            "project",
            "package",
            "--current-revision-only",
            as_path(&package),
        ],
    );
    ok(
        &project,
        &["project", "validate-package", as_path(&package)],
    );
}

#[test]
fn refined_liquify_reports_control_loss_to_batch_review_and_pins_the_line() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("liquify.orp");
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
fn photographic_defaults_limit_edge_overshoot_and_preserve_export_options() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("photographic.orp");
    let source = root.join("edge.png");
    image::RgbImage::from_fn(48, 36, |x, _| {
        image::Rgb([if x < 24 { 76 } else { 182 }; 3])
    })
    .save(&source)
    .unwrap();
    ok(&project, &["project", "create"]);
    let photos = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&photos[0]["short_id"]);
    let settings = root.join("sharp.json");
    json_file(
        &settings,
        json!({
            "type":"photographic",
            "parameters":{"operator":"detail","kind":"sharpening","amount":0.9,"radius":1.1,"threshold":0.01}
        }),
    );
    let edited = ok(
        &project,
        &["op", "add", photo, "--parameters", as_path(&settings)],
    );
    let revision = as_str(&edited["id"]);
    let operation = as_str(&edited["graph"]["operations"][0]["id"]);
    let inspect = |selection, other: &[&str]| {
        let mut args = vec![
            "inspect",
            "quality",
            photo,
            "--revision",
            selection,
            "--roi",
            "0,0,48,36",
        ];
        args.extend(other);
        ok(&project, &args)
    };
    let comparison = inspect(
        revision,
        &["--operation", operation, "--profile", "display-p3"],
    );
    assert_eq!(comparison["change"]["new_local_overshoot_pixels"], 0);
    assert_eq!(
        comparison["after"]["luminance_histogram"],
        comparison["before"]["luminance_histogram"]
    );

    let native = root.join("comparison.png");
    let job = ok(
        &project,
        &[
            "inspect",
            "operation",
            photo,
            operation,
            "--roi",
            "12,0,24,36",
            "-o",
            as_path(&native),
        ],
    );
    assert_eq!(job["artifact"]["width"], 52);
    assert_eq!(job["artifact"]["height"], 36);
    assert_eq!(job["artifact"]["mappings"][1]["artifact"]["x"], 28.0);

    json_file(
        &settings,
        json!({
            "profile":{"type":"display_p3"},"gamut_mapping":"compress",
            "resize":{"mode":"fit","width":24},"sharpening":0.7
        }),
    );
    let export = root.join("final.png");
    let job = ok(
        &project,
        &[
            "export",
            photo,
            "--settings",
            as_path(&settings),
            "-o",
            as_path(&export),
        ],
    );
    assert_eq!(job["artifact"]["width"], 24);
    assert_eq!(job["artifact"]["height"], 18);
    assert_eq!(
        ok(&project, &["photos", "show", photo])["current_revision"],
        revision
    );
}

#[test]
fn external_registration_is_inspectable_and_reopens_without_the_return_file() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let project = root.join("align.orp");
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
fn correction_trial_preserves_history_and_rechecks_changed_operations() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("correction.orp");
    let source = root.join("portrait.png");
    image::RgbImage::from_fn(96, 64, |x, _| {
        if x < 48 {
            image::Rgb([150, 90, 70])
        } else {
            image::Rgb([233, 232, 230])
        }
    })
    .save(&source)
    .unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&imported[0]["short_id"]);
    let base = ok(&project, &["op", "exposure", photo, "--ev", "-0.05"]);
    let bad = ok(&project, &["op", "exposure", photo, "--ev", "0.65"]);
    let accepted_graph = ok(&project, &["op", "exposure", photo, "--ev", "0.32"]);
    let revision = as_str(&accepted_graph["id"]);
    let operation = as_str(&bad["graph"]["operations"][1]["id"]);
    let dependent = &accepted_graph["graph"]["operations"][2]["id"];
    let report = ok(&project, &["review", "batch", "--issue", "clipping"]);
    let finding = &report["findings"][0];
    assert_eq!(finding["assessment"], "confirmed");
    assert_eq!(finding["attribution"][0]["assessment"], "confirmed");
    assert_eq!(finding["attribution"][0]["operation_id"], operation);
    assert_eq!(finding["source_region"]["x"], 48);
    assert_eq!(finding["effect"]["effective_strength"], 1.0);
    assert_eq!(finding["recovery"]["prepare"]["revision"]["id"], revision);
    let id = as_str(&finding["id"]);
    let definition = root.join("trial.json");
    let request = json!({
        "photo":photo, "operation":operation, "expected_revision":revision, "strength":0.1
    });
    json_file(&definition, request.clone());
    let compare = [
        "review",
        "trial",
        as_path(&definition),
        "--finding",
        id,
        "--operation",
        operation,
        "--compare-roi",
        "42,12,40,32",
    ];
    let database = project.join("project.sqlite3");
    let accepted = fs::read(&database).unwrap();
    let trial = ok(&project, &compare);
    assert_eq!(trial["accepted_revision_id"], revision);
    assert_ne!(trial["proposed_revision_id"], revision);
    assert_eq!(
        trial["verification"]["verification"][0]["status"],
        "no_longer_detected"
    );
    assert_eq!(trial["comparison"]["native"], true);
    assert_eq!(trial["context"]["native"], false);
    for key in ["comparison", "context"] {
        let artifact = &trial[key];
        assert!(Path::new(as_str(&artifact["path"])).is_file());
        assert_eq!(artifact["panels"][0]["mapping"]["revision_id"], revision);
        assert_eq!(
            artifact["panels"][1]["mapping"]["revision_id"],
            trial["proposed_revision_id"]
        );
    }
    let mapping = &trial["comparison"]["panels"][0]["mapping"];
    let mapping_file = root.join("mapping.json");
    json_file(&mapping_file, mapping.clone());
    let x = mapping["artifact"]["x"].as_f64().unwrap() + 0.5;
    let y = mapping["artifact"]["y"].as_f64().unwrap() + 0.5;
    let point = ok(
        &project,
        &[
            "coords",
            "map",
            "--mapping",
            as_path(&mapping_file),
            "--x",
            &x.to_string(),
            "--y",
            &y.to_string(),
        ],
    );
    assert!(
        (point["x"].as_f64().unwrap() - mapping["source"]["x"].as_f64().unwrap() - 0.5).abs()
            < 1e-8
    );
    assert!(
        (point["y"].as_f64().unwrap() - mapping["source"]["y"].as_f64().unwrap() - 0.5).abs()
            < 1e-8
    );
    assert!(
        trial["verification"]["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["operation_id"] == *dependent && f["issue"] == "clipping"),
        "new downstream clipping should remain visible"
    );
    let repeated = ok(&project, &compare);
    assert_eq!(repeated["comparison"]["reused"], true);
    assert_eq!(
        repeated["verification"]["current"]["operations"][0]["reused"],
        true
    );
    let mut bypass = request.clone();
    bypass["strength"] = Value::Null;
    bypass["enabled"] = json!(false);
    json_file(&definition, bypass);
    let disabled = ok(&project, &compare);
    assert_eq!(
        disabled["verification"]["verification"][0]["status"],
        "superseded"
    );
    assert_eq!(fs::read(&database).unwrap(), accepted);

    let mut failed = request.clone();
    failed["strength"] = json!(3.0);
    json_file(&definition, failed);
    let failure = invoke(&project, &compare, 2);
    assert!(failure["error"].is_object());
    assert_eq!(fs::read(&database).unwrap(), accepted);

    json_file(&definition, request);
    let corrected = ok(
        &project,
        &[
            "review",
            "accept",
            as_path(&definition),
            "--request-id",
            "choose",
        ],
    );
    assert_eq!(corrected["parent_id"], revision);
    assert_eq!(
        corrected["graph"]["operations"][0],
        base["graph"]["operations"][0]
    );
    assert_eq!(
        ok(
            &project,
            &[
                "review",
                "accept",
                as_path(&definition),
                "--request-id",
                "choose"
            ]
        )["id"],
        corrected["id"]
    );
    let verified = ok(
        &project,
        &[
            "review",
            "verify",
            photo,
            "--before",
            revision,
            "--finding",
            id,
            "--operation",
            operation,
        ],
    );
    assert_eq!(verified["verification"][0]["status"], "no_longer_detected");
    assert_eq!(verified["current"]["operations"][0]["reused"], true);
    assert_eq!(
        verified["unchanged_operations"][0],
        base["graph"]["operations"][0]["id"]
    );
    let accepted_and_verified = ok(
        &project,
        &[
            "review",
            "accept",
            as_path(&definition),
            "--request-id",
            "choose",
            "--verify",
            "--finding",
            id,
        ],
    );
    assert_eq!(accepted_and_verified["revision"], corrected["id"]);
    assert_eq!(
        accepted_and_verified["verification"]["verification"][0]["status"],
        "no_longer_detected"
    );
    let stale = command(&project)
        .args(["review", "accept", as_path(&definition)])
        .output()
        .unwrap();
    let envelope: Value = serde_json::from_slice(&stale.stdout).unwrap();
    assert_eq!(envelope["error"]["code"], "revision_conflict");
    assert_eq!(
        ok(&project, &["photos", "show", photo])["current_revision"],
        corrected["id"]
    );
    ok(&project, &["project", "validate"]);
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

#[cfg(any(target_vendor = "apple", target_os = "linux"))]
#[test]
fn render_cache_evicts_older_entries_and_can_be_bypassed() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("budget.orp");
    let source = root.join("source.png");
    image::RgbImage::from_pixel(240, 200, image::Rgb([100, 80, 90]))
        .save(&source)
        .unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&imported[0]["short_id"]);
    let render = |name, budget: &str| {
        let dest = root.join(name);
        decode(
            command(&project)
                .env("OPENRETOUCH_CACHE_MIB", budget)
                .args(["inspect", "image", photo, "-o", as_path(&dest)])
                .output()
                .unwrap(),
            0,
        );
        fs::read(dest).unwrap()
    };
    render("source-preview.png", "1");
    ok(&project, &["op", "exposure", photo, "--ev", "0.3"]);
    let warm = render("warm.png", "1");
    let size = ok(&project, &["project", "size"]);
    let cache = &size["categories"]["render_cache"]["eligible"];
    assert_eq!(cache["files"], 1);
    assert_eq!(cache["logical_bytes"], 240 * 200 * 16 + 32);
    assert_eq!(render("uncached.png", "0"), warm);
    assert_eq!(
        ok(&project, &["project", "size"])["categories"]["render_cache"]["eligible"],
        *cache
    );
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
