mod common;
use common::BoundedOutput;
#[path = "common/orientation.rs"]
mod orientation;
use orientation::png_orientation;

use common::{as_path, as_str, cache_dir, command, decode, invoke, json_file, ok};
use image::{DynamicImage, ImageBuffer, ImageEncoder, Rgba, codecs::png::PngEncoder};
use serde_json::Value;
use std::{fs, path::Path};

#[test]
fn nmkd_caps_existing_large_exports_and_leaves_standard_export_size_alone() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("session.json");
    let source = root.join("source.png");
    let standard = root.join("standard.png");
    let capped = root.join("capped.png");
    image::RgbImage::new(8_000, 100).save(&source).unwrap();
    ok(&project, &["project", "create"]);
    let photos = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&photos[0]["short_id"]);
    let original = ok(&project, &["export", photo, "-o", as_path(&standard)]);
    assert_eq!(original["artifact"]["width"], 8_000);
    let job = ok(
        &project,
        &[
            "export",
            photo,
            "--upscale",
            "nmkd-superscale-8x",
            "-o",
            as_path(&capped),
        ],
    );
    assert_eq!(job["artifact"]["width"], 7_680);
    assert_eq!(job["artifact"]["height"], 96);
}

#[test]
fn crop_from_mapped_preview_can_touch_the_upstream_edges() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("session.json");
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

#[test]
fn all_exif_orientations_render_expected_pixels() {
    let folder = tempfile::tempdir().unwrap();
    let project = folder.path().join("orientation.json");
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
fn photographic_neutrals_are_exact_and_projective_roi_matches_full_render() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let project = root.join("geometry.json");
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
fn contact_sheet_sort_modes_preserve_photo_ids_and_pin_capture_order() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let project = root.join("contact.json");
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
    let duplicate = ok(&project, &["import", as_path(&later)]);
    let explicit = [&photos[0], &duplicate[0]];
    let first = as_str(&explicit[0]["short_id"]);
    let second = as_str(&explicit[1]["id"]);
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
        assert_eq!(panels[0]["photo_id"], explicit[first_panel]["id"]);
        assert_eq!(panels[1]["photo_id"], explicit[1 - first_panel]["id"]);
    }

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
fn calibrated_lens_mapping_survives_composition_reopening_and_native_roi() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = root.join("grid.png");
    let project = root.join("lens.openretouch.json");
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
fn separate_master_and_svg_delivery_verify_and_reopen_with_historical_pixels() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("delivery.json");
    ok(&project, &["project", "create"]);
    let source = root.join("photo.png");
    image::RgbImage::from_pixel(60, 40, image::Rgb([30, 40, 50]))
        .save(&source)
        .unwrap();
    let original = fs::read(&source).unwrap();
    let photo = &ok(&project, &["import", "--copy", as_path(&source)])[0];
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
    assert_eq!(fs::read(&source).unwrap(), original);
    fs::remove_file(&source).unwrap();
    let restored = root.join("restored.json");
    fs::copy(&project, &restored).unwrap();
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

    let mut document: Value = serde_json::from_slice(&fs::read(&restored).unwrap()).unwrap();
    document["assets"]["../outside"] = "AA==".into();
    json_file(&restored, document);
    assert_eq!(
        invoke(&restored, &["project", "info"], 6)["error"]["code"],
        "invalid_project"
    );
}

#[test]
fn per_photo_delivery_override_uses_png_alpha_and_explicit_jpeg_sampling() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("override.json");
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
            .bounded_output()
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
fn photographic_defaults_limit_edge_overshoot_and_preserve_export_options() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("photographic.json");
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

#[cfg(any(target_vendor = "apple", target_os = "linux"))]
#[test]
fn render_cache_evicts_older_entries_and_can_be_bypassed() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("budget.json");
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
                .bounded_output()
                .unwrap(),
            0,
        );
        fs::read(dest).unwrap()
    };
    render("source-preview.png", "1");
    ok(&project, &["op", "exposure", photo, "--ev", "0.3"]);
    let warm = render("warm.png", "1");
    let cache = cache_dir(&project).join("cache-v1");
    let files = || {
        fs::read_dir(&cache)
            .unwrap()
            .map(|entry| entry.unwrap().metadata().unwrap().len())
            .collect::<Vec<_>>()
    };
    assert_eq!(files(), [240 * 200 * 16 + 8 + 32]);
    assert_eq!(render("uncached.png", "0"), warm);
    assert_eq!(files(), [240 * 200 * 16 + 8 + 32]);
}

#[test]
fn inspection_preview_uses_area_filter_and_profiles_on_stderr() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("preview.json");
    let input = root.join("stripes.png");
    let output = root.join("inspection.png");
    image::RgbImage::from_fn(120, 60, |x, _| {
        image::Rgb([if (x + 1) / 3 % 2 == 0 { 0 } else { 255 }; 3])
    })
    .save(&input)
    .unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(&project, &["import", as_path(&input)]);
    let photo = as_str(&imported[0]["short_id"]);
    let result = command(&project)
        .args([
            "inspect",
            "image",
            photo,
            "--max-edge",
            "20",
            "-o",
            as_path(&output),
        ])
        .env("OPENRETOUCH_RENDER_PROFILE", "1")
        .env("OPENRETOUCH_CACHE_MIB", "0")
        .bounded_output()
        .unwrap();
    assert!(result.status.success());
    let reply: Value = serde_json::from_slice(&result.stdout).unwrap();
    let job = &reply["result"]["data"];
    assert_eq!(job["plan"]["preview_filter"], "area");
    let stderr = std::str::from_utf8(&result.stderr).unwrap();
    let profile: Value = serde_json::from_str(
        stderr
            .trim_end()
            .strip_prefix("openretouch.render_profile ")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(profile["job"], job["id"]);
    for stage in [
        "decode_samples",
        "input_color",
        "preview_resize",
        "encode",
        "publish",
    ] {
        assert_eq!(profile["stages"][stage]["calls"], 1, "{profile}");
    }
    let preview = image::open(&output).unwrap().into_rgb8();
    assert_eq!(preview.dimensions(), (20, 10));
    assert!(
        preview
            .pixels()
            .all(|pixel| pixel.0.iter().all(|&v| (187..=189).contains(&v)))
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn upscale_modes_select_distinct_workers_and_preserve_existing_settings() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("session.json");
    let source = root.join("source.png");
    let output = root.join("out.png");
    let settings = root.join("settings.json");
    image::RgbImage::new(32, 32).save(&source).unwrap();
    ok(&project, &["project", "create"]);
    let photos = ok(&project, &["import", as_path(&source)]);
    let photo = as_str(&photos[0]["short_id"]);
    for (mode, key) in [
        ("fast", "OPENRETOUCH_UPSCALE_WORKER"),
        ("nmkd-superscale-8x", "OPENRETOUCH_UPSCALE_WORKER"),
        ("quality", "OPENRETOUCH_KANDINSKY_DIR"),
    ] {
        for flag in ["--upscale", "--settings"] {
            let value = if flag == "--settings" {
                json_file(
                    &settings,
                    serde_json::json!({"upscale": mode.replace('-', "_")}),
                );
                as_path(&settings)
            } else {
                mode
            };
            let mut export = command(&project);
            export.args(["export", photo, flag, value, "-o", as_path(&output)]);
            if mode == "quality" && flag == "--upscale" {
                export.args(["--upscale-level", "1"]);
            }
            let result = export
                .env("OPENRETOUCH_KANDINSKY_DIR", root)
                .env("OPENRETOUCH_UPSCALE_WORKER", root)
                .bounded_output()
                .unwrap();
            let envelope = decode(result, 5);
            let message = as_str(&envelope["error"]["message"]);
            assert!(message.contains(key), "{message}");
            assert!(!output.exists());
        }
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos"),
    target_endian = "little"
))]
#[test]
fn upscale_strength_and_regions_mix_linear_pixels() {
    use std::os::unix::fs::PermissionsExt;
    for (mode, default_size, divisor) in [("quality", (16, 8), 4), ("fast", (32, 16), 1)] {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let project = root.join("session.json");
        let source = root.join("white.png");
        let settings = root.join("strength.json");
        let worker = root.join("worker");
        image::RgbImage::from_pixel(4, 2, image::Rgb([255; 3]))
            .save(&source)
            .unwrap();
        ok(&project, &["project", "create"]);
        let photos = ok(&project, &["import", as_path(&source)]);
        let photo = as_str(&photos[0]["short_id"]);
        let plain = root.join("plain.png");
        ok(
            &project,
            &[
                "export",
                photo,
                "--upscale",
                mode,
                "--upscale-strength",
                "0",
                "-o",
                as_path(&plain),
            ],
        );
        let plain = image::open(plain).unwrap().to_rgb8();
        assert_eq!(plain.dimensions(), default_size);
        assert_eq!(plain[(0, 0)].0, [255; 3]);
        fs::write(
            &worker,
            r#"#!/bin/sh
if [ "$1" = "-I" ]; then
  [ "$5" = 2 ] && [ "$6" = 0 ] || exit 1
  shift 4
fi
i=$(($7 * $8))
while [ "$i" -gt 0 ]; do
  printf '\000\000\000\000\000\000\000\000\000\000\000\000\000\000\200\077'
  i=$((i-1))
done > "$4"
"#,
        )
        .unwrap();
        fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir_all(root.join(".venv/bin")).unwrap();
        fs::copy(&worker, root.join(".venv/bin/python")).unwrap();
        fs::create_dir(root.join("model")).unwrap();
        fs::write(root.join("model/model_index.json"), "{}").unwrap();
        let mut options = serde_json::json!({
            "upscale": mode,
            "upscale_strength": 1.0,
            "upscale_regions": [
                {"x":0,"y":0,"width":0.5,"height":1,"strength":0.2},
                {"x":0.25,"y":0,"width":0.5,"height":1,"strength":0.6}
            ]
        });
        if mode == "quality" {
            options["upscale_level"] = 2.into();
            options["upscale_creativity"] = 8.into();
        }
        json_file(&settings, options);
        let output = root.join("mixed.png");
        let mut export = command(&project);
        export
            .env("OPENRETOUCH_KANDINSKY_DIR", root)
            .env("OPENRETOUCH_UPSCALE_WORKER", &worker)
            .env("OPENRETOUCH_UPSCALE_RUNTIME", &worker)
            .env("OPENRETOUCH_UPSCALE_MODEL", &worker)
            .args([
                "export",
                photo,
                "--settings",
                as_path(&settings),
                "--upscale-strength",
                "0.8",
                "-o",
                as_path(&output),
            ]);
        if mode == "quality" {
            export.args(["--upscale-creativity", "0"]);
        }
        decode(export.bounded_output().unwrap(), 0);
        let pixels = image::open(&output).unwrap().to_rgb8();
        for (x, expected) in [(3, 231u8), (12, 170), (20, 170), (28, 124)] {
            let pixel = pixels[(x / divisor, 8 / divisor)];
            assert!(pixel[0].abs_diff(expected) <= 2, "x={x}: {pixel:?}");
        }
        if mode == "fast" {
            use std::{
                ffi::CString,
                io::Read,
                os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
                time::{Duration, Instant},
            };
            let fifo = root.join("worker-lifetime");
            let path = CString::new(fifo.as_os_str().as_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
            let mut reader = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(fifo)
                .unwrap();
            fs::write(
                &worker,
                "#!/bin/sh\nexec 3>worker-lifetime\n: >worker-ready\nexec /bin/sleep 600\n",
            )
            .unwrap();
            fs::remove_file(output).unwrap();
            let mut child = common::Running::start(&mut export).unwrap();
            child
                .wait_until("upscale worker holding FIFO", |_| {
                    root.join("worker-ready").exists()
                })
                .unwrap();
            let mut byte = [0];
            assert_eq!(
                reader.read(&mut byte).unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
            assert_eq!(
                child.finish(Duration::ZERO).unwrap_err().kind(),
                std::io::ErrorKind::TimedOut
            );
            let start = Instant::now();
            loop {
                match reader.read(&mut byte) {
                    Ok(0) => break,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            start.elapsed() < Duration::from_secs(30),
                            "worker survived CLI timeout"
                        );
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    other => panic!("unexpected lifetime FIFO result: {other:?}"),
                }
            }
        }
    }
}

#[cfg(any(target_vendor = "apple", target_os = "linux"))]
#[test]
fn separate_fixture_roots_keep_their_cache_and_outputs() {
    let roots = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let setup = |root: &Path, shade| {
        let project = root.join("project.json");
        let source = root.join("source.png");
        image::RgbImage::from_pixel(12, 12, image::Rgb([shade; 3]))
            .save(&source)
            .unwrap();
        ok(&project, &["project", "create"]);
        let imported = ok(&project, &["import", as_path(&source)]);
        ok(
            &project,
            &[
                "inspect",
                "image",
                as_str(&imported[0]["short_id"]),
                "-o",
                as_path(&root.join("preview.png")),
            ],
        );
        (cache_dir(&project), root.join("preview.png"))
    };
    let (cache_a, output_a) = setup(roots[0].path(), 24);
    let (cache_b, output_b) = setup(roots[1].path(), 98);
    let pixels_b = fs::read(&output_b).unwrap();
    assert_ne!(fs::read(&output_a).unwrap(), pixels_b);
    fs::remove_file(output_a).unwrap();
    fs::remove_dir_all(cache_a).unwrap();
    assert!(cache_b.is_dir());
    assert_eq!(fs::read(output_b).unwrap(), pixels_b);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn quality_progress_is_visible_during_a_batch_and_keeps_stdout_clean() {
    check_batch_progress("quality");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn fast_progress_is_visible_during_a_batch_and_keeps_stdout_clean() {
    check_batch_progress("fast");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn check_batch_progress(mode: &str) {
    use serde_json::json;
    use std::{
        io::Write,
        os::unix::{ffi::OsStrExt, fs::PermissionsExt},
        time::Duration,
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let project = root.join("live.json");
    let source = root.join("source.png");
    image::RgbImage::new(8, 8).save(&source).unwrap();
    ok(&project, &["project", "create"]);
    ok(&project, &["import", as_path(&source)]);
    let config = root.join("config.json");
    let id = uuid::Uuid::new_v4();
    let mut run = command(&project);
    let mut options = json!({"upscale":mode});
    let worker = if mode == "quality" {
        options["upscale_level"] = 2.into();
        fs::create_dir_all(root.join(".venv/bin")).unwrap();
        fs::create_dir(root.join("model")).unwrap();
        fs::write(root.join("model/model_index.json"), "{}").unwrap();
        run.env("OPENRETOUCH_KANDINSKY_DIR", root);
        root.join(".venv/bin/python")
    } else {
        let worker = root.join("worker");
        run.env("OPENRETOUCH_UPSCALE_WORKER", &worker)
            .env("OPENRETOUCH_UPSCALE_MODEL", &worker)
            .env("OPENRETOUCH_UPSCALE_RUNTIME", &worker);
        worker
    };
    json_file(
        &config,
        json!({"version":1,"id":id,"name":mode,"format":"png","options":options}),
    );
    ok(&project, &["export-presets", "import", as_path(&config)]);
    json_file(
        &config,
        json!({"deliveries":[{"preset":id,"name":mode,"directory":root}]}),
    );
    let plan = ok(&project, &["batch", "plan", as_path(&config)]);
    let batch = as_str(&plan["id"]);
    if mode == "fast" {
        let mut failed = command(&project)
            .args(["batch", "run", batch, "--progress", "human"])
            .bounded_output()
            .unwrap();
        let progress = String::from_utf8(std::mem::take(&mut failed.stderr)).unwrap();
        let receipt = decode(failed, 0);
        let failure = &receipt["result"]["data"]["incomplete"][0]["first_output_failure"];
        assert!(as_str(&failure["error"]["message"]).contains("OPENRETOUCH_UPSCALE_MODEL"));
        assert!(progress.contains("Photo 1/1") && progress.contains(as_str(&failure["path"])));
        assert!(progress.contains("OPENRETOUCH_UPSCALE_MODEL"));
    }
    let fifo = root.join("continue");
    let path = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    let mut gate = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(fifo)
        .unwrap();
    fs::write(
        &worker,
        r#"#!/bin/sh
set -eu
if [ "$1" = "-I" ]; then
  shift 4
  progress="${4%.rgba}.progress"
else
  progress="$OPENRETOUCH_UPSCALE_PROGRESS"
fi
printf '[8,15]' > "$progress"
read -r resume < continue
printf '[15,15]' > "$progress"
dd if=/dev/zero of="$4" bs=$(($7 * $8 * 16)) count=1 2>/dev/null
"#,
    )
    .unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    let mut runner = common::Running::start(run.env("OPENRETOUCH_RENDER_PROFILE", "1").args([
        "batch",
        if mode == "fast" { "resume" } else { "run" },
        batch,
        "--progress",
        "json",
    ]))
    .unwrap();
    let live = || ok(&project, &["batch", "show", batch, "--live"]);
    runner
        .wait_until("worker tile snapshot", |_| {
            live()["progress"]["completed_tiles"] == 8
        })
        .unwrap();
    let snapshot = live();
    let event = &snapshot["progress"];
    assert_eq!(event["total_tiles"], 15);
    assert_eq!(event["batch_id"], batch);
    let job = as_str(&event["job_id"]);
    assert_eq!(
        ok(&project, &["jobs", "show", job, "--live"])["progress"]["completed_tiles"],
        8
    );
    writeln!(gate, "resume").unwrap();
    let mut result = runner.finish(Duration::from_secs(60)).unwrap();
    let stream = std::mem::take(&mut result.stderr);
    let receipt = decode(result, 0);
    assert_eq!(receipt["result"]["data"]["status"], "completed");
    assert_eq!(receipt["result"]["data"]["completed_outputs"], 1);
    let events: Vec<Value> = std::str::from_utf8(&stream)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(
        events
            .iter()
            .any(|e| e["completed_tiles"] == 8 && e["stage"] == "inference")
    );
    let (profile, progress) = events.split_last().unwrap();
    let mut stages: Vec<_> = progress.iter().map(|e| as_str(&e["stage"])).collect();
    stages.dedup();
    assert_eq!(
        stages,
        [
            "preparing",
            "loading_model",
            "inference",
            "compositing",
            "encoding",
            "publishing"
        ]
    );
    let last_tile = progress
        .iter()
        .rev()
        .find(|e| e["stage"] == "inference")
        .unwrap();
    assert_eq!(last_tile["completed_tiles"], 15);
    assert!(progress.last().unwrap()["completed_tiles"].is_null());
    assert_eq!(profile["type"], "render_profile");
    assert_eq!(profile["profile"]["job"], job);
    assert_eq!(profile["profile"]["stages"]["publish"]["calls"], 1);
    assert!(live()["progress"].is_null());
    if mode == "fast" {
        let saved = ok(&project, &["jobs", "show", job]);
        let output = Path::new(as_str(&saved["artifact"]["path"]));
        assert!(output.starts_with(root.canonicalize().unwrap()));
        fs::remove_file(output).unwrap();
        let mut resumed = command(&project)
            .args(["batch", "resume", batch, "--progress", "human"])
            .bounded_output()
            .unwrap();
        let progress = String::from_utf8(std::mem::take(&mut resumed.stderr)).unwrap();
        let receipt = decode(resumed, 0);
        let data = &receipt["result"]["data"];
        assert_eq!(data["completed_outputs"], 0);
        assert_eq!(data["status"], "blocked");
        assert_eq!(data["incomplete"][0]["output_failures"], 1);
        assert!(progress.contains("0/1 outputs"), "{progress}");
    }
}

#[cfg(all(
    any(target_os = "macos", target_os = "linux"),
    target_endian = "little"
))]
#[test]
fn quality_reuses_only_verified_unblended_inference() {
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("edit.json");
    let model = root.join("model/model_index.json");
    let worker = root.join(".venv/bin/python");
    let distribution = root.join(".venv/lib/python3.12/site-packages/torch-1.dist-info");
    fs::create_dir_all(distribution.join("licenses/third_party/a/b/c/d/e/f/g")).unwrap();
    fs::write(distribution.join("RECORD"), "installed worker libraries").unwrap();
    fs::create_dir_all(model.parent().unwrap()).unwrap();
    fs::create_dir_all(worker.parent().unwrap()).unwrap();
    fs::write(&model, "{}").unwrap();
    fs::write(
        &worker,
        r#"#!/bin/sh
echo "$5 $6" >> calls
n=$((${11} * ${12}))
while [ "$n" -gt 0 ]; do
  printf '\000\000\000\000\000\000\000\000\000\000\000\000\000\000\200\077'
  n=$((n-1))
done > "$8"
"#,
    )
    .unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    image::RgbImage::from_pixel(4, 2, image::Rgb([255; 3]))
        .save(root.join("base.png"))
        .unwrap();
    ok(&project, &["project", "create"]);
    let photos = ok(&project, &["import", "base.png"]);
    let photo = as_str(&photos[0]["short_id"]);
    let run = |args: &[&str], cache: &str| {
        let output = command(&project)
            .args(args)
            .env("OPENRETOUCH_KANDINSKY_DIR", root)
            .env("OPENRETOUCH_CACHE_MIB", cache)
            .bounded_output()
            .unwrap();
        decode(output, 0)["result"]["data"].clone()
    };
    let calls = || {
        fs::read_to_string(root.join("calls"))
            .unwrap()
            .lines()
            .count()
    };
    let compare = run(
        &[
            "inspect",
            "upscale",
            photo,
            "--upscale-level",
            "2",
            "--roi",
            "2,0,5,4",
            "-o",
            "choices",
        ],
        "2",
    );
    assert_eq!(compare["cache_hit"], false);
    assert_eq!(compare["variants"].as_array().unwrap().len(), 3);
    assert_eq!(calls(), 1);
    let panel = |n| {
        image::open(root.join(format!("choices/strength-{n}.png")))
            .unwrap()
            .to_rgb8()
    };
    assert_eq!(panel(1).dimensions(), (5, 4));
    for (n, expected) in [(1, 188u8), (2, 137), (3, 0)] {
        assert!(panel(n)[(0, 0)][0].abs_diff(expected) <= 1);
    }
    json_file(
        &root.join("options.json"),
        json!({"upscale":"quality","upscale_level":2,"upscale_strength":0.5,"upscale_regions":[{"x":0.5,"y":0,"width":0.5,"height":1,"strength":1}]}),
    );
    let warm = run(
        &[
            "inspect",
            "upscale",
            photo,
            "--settings",
            "options.json",
            "--roi",
            "3,0,2,4",
            "--strengths",
            "0.5,1",
            "-o",
            "sheet.png",
        ],
        "2",
    );
    assert_eq!(warm["cache_hit"], true);
    let strip = image::open(root.join("sheet.png")).unwrap().to_rgb8();
    assert_eq!(strip[(0, 0)], panel(1)[(1, 0)]);
    assert_eq!(strip[(1, 0)], panel(3)[(0, 0)]);
    json_file(
        &root.join("pins.json"),
        json!({"grid":compare["grid"],"locations":[{"region":compare["region"],"focus":[3,1],"note":"Inspect"}]}),
    );
    let delivered = run(
        &[
            "export",
            photo,
            "--settings",
            "options.json",
            "--review",
            "--reuse-regions",
            "pins.json",
            "-o",
            "warm.png",
        ],
        "2",
    );
    let review = &delivered["review"];
    assert_eq!(review["grid"], compare["grid"], "{delivered}");
    assert_eq!(review["locations"][0]["focus"], json!([3, 1]));
    let reference = image::open(root.join("warm.review/revision.png"))
        .unwrap()
        .to_rgb8();
    assert_eq!(reference.dimensions(), (8, 4));
    assert!(reference.pixels().all(|p| p.0 == [255; 3]));
    let warm = image::open(root.join("warm.png")).unwrap().to_rgb8();
    assert_eq!(warm[(3, 0)], strip[(0, 0)]);
    assert_eq!(warm[(4, 0)], strip[(1, 0)]);
    assert_eq!(calls(), 1);
    let cached = fs::read_dir(cache_dir(&project).join("cache-v1"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.metadata().unwrap().len() == 32 + 8 * 4 * 3)
        .unwrap();
    fs::write(cached, vec![0; 32 + 8 * 4 * 3]).unwrap();
    let export = |output, creativity, limit| {
        run(
            &[
                "export",
                photo,
                "--upscale",
                "quality",
                "--upscale-level",
                "2",
                "--upscale-creativity",
                creativity,
                "-o",
                output,
            ],
            limit,
        )
    };
    export("recovered.png", "4", "2");
    assert_eq!(calls(), 2);
    export("new.png", "5", "2");
    assert_eq!(calls(), 3);
    fs::write(model, "{\"version\":2}").unwrap();
    export("model.png", "5", "2");
    assert_eq!(calls(), 4);
    export("uncached.png", "5", "0");
    assert_eq!(calls(), 5);
    ok(&project, &["op", "exposure", photo, "--ev=-1"]);
    export("edited.png", "5", "2");
    assert_eq!(calls(), 6);
    let worker_source = fs::read_to_string(&worker).unwrap();
    fs::write(&worker, worker_source.replace(r"\200\077", r"\000\077")).unwrap();
    export("alpha.png", "5", "2");
    export("cached-alpha.png", "5", "2");
    assert_eq!(calls(), 7);
    let alpha = image::open(root.join("cached-alpha.png"))
        .unwrap()
        .to_rgba8();
    assert_eq!(alpha[(0, 0)].0, [0, 0, 0, 128]);
    assert_eq!(
        alpha,
        image::open(root.join("alpha.png")).unwrap().to_rgba8()
    );
    run(
        &[
            "export",
            photo,
            "--upscale",
            "quality",
            "--upscale-level",
            "1",
            "--upscale-creativity",
            "5",
            "-o",
            "native.png",
        ],
        "2",
    );
    assert_eq!(calls(), 8);
}
