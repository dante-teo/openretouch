use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use image::{
    DynamicImage, ImageBuffer, ImageDecoder, ImageEncoder, ImageReader, Rgba,
    codecs::png::PngEncoder,
};
use serde_json::Value;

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
    let reopened = ok(&project, &["project", "open"]);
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
    assert_eq!(ok(&project, &["project", "open"])["photos"], 1);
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
    assert_eq!(ok(&project, &["project", "open"])["photos"], 0);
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
    ok(&project, &["project", "open"]);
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
    ok(&project, &["project", "open"]);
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
    assert_eq!(evidence["artifact"]["retouch"]["version"], 1);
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
fn retouch_blemishes_require_selection_and_warp_rejects_unsafe_fields() {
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
    write(serde_json::json!([{"candidate":candidate,"status":"accepted"}]));
    ok(&project, &["retouch", "review", set, as_path(&file)]);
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
    assert!(report["donors"].as_array().unwrap().len() >= 2);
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
    assert_eq!(
        invoke(&project, &["retouch", "report", photo, op], 4)["error"]["code"],
        "retouch_needs_review"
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
}
