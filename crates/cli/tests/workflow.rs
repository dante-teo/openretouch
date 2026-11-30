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
    let raw_alias = root.join("camera.dng");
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
        invoke(&project, &["capabilities", "raw_import"], 5)["error"]["code"],
        "unsupported"
    );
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
