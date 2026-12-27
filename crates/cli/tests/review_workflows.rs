mod common;
use common::BoundedOutput;

use common::{as_path, as_str, command, decode, extract_asset, invoke, json_file, ok, set_asset};
use image::{DynamicImage, ImageBuffer, Rgba};
use serde_json::Value;
use std::{fs, path::Path};

#[test]
fn review_batch_pins_revisions_reuses_unchanged_scans_and_inspects_native_evidence() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("review.json");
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
    let pinned_project = fs::read(&project).unwrap();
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
    assert_eq!(fs::read(&project).unwrap(), pinned_project);
    assert_eq!(ok(&project, &["jobs", "list"])["total"], 0);

    let wall_mask = ok(&project, &["masks", "show", &wall]);
    let asset = format!("masks-v1/{}", as_str(&wall_mask["mask"]["asset_blake3"]));
    let backup = set_asset(&project, &asset, None).unwrap();
    let missing = ok(&project, &scope);
    assert_eq!(missing["matching_findings"], 0, "{missing}");
    assert_eq!(
        missing["photos"][0]["operations"][0]["error"]["code"],
        "invalid_project"
    );
    assert_eq!(missing["photos"][1]["operations"][0]["reused"], true);
    assert_eq!(missing["photos"][0]["operations"][0]["reused"], false);
    set_asset(&project, &asset, Some(Value::from("T1JNQVNLMDFpbnZhbGlk")));
    let corrupt = ok(&project, &scope);
    assert_eq!(
        corrupt["photos"][0]["operations"][0]["error"]["code"],
        "invalid_project"
    );
    set_asset(&project, &asset, Some(backup));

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
    let project = root.join("patch-review.json");
    let source = root.join("texture.png");
    let control = root.join("control.png");
    let pinned_control = root.join("pinned.png");
    DynamicImage::ImageRgba16(ImageBuffer::from_fn(220, 168, |x, y| {
        let n = (x * 23 + y * 41 + (x * y) % 53) % 43;
        let band = if (x + 2 * y) % 17 < 6 { 14500 } else { 0 };
        let value = 13700 + n as u16 * 410 + band;
        Rgba([value, value - 1800, value - 4200, u16::MAX])
    }))
    .save(&source)
    .unwrap();
    fs::copy(&source, &control).unwrap();
    fs::copy(&source, &pinned_control).unwrap();
    ok(&project, &["project", "create"]);
    let imported = ok(
        &project,
        &[
            "import",
            as_path(&source),
            as_path(&control),
            as_path(&pinned_control),
        ],
    );
    let request = root.join("request.json");
    let mut operations = Vec::new();
    for (index, photo) in imported.as_array().unwrap().iter().enumerate() {
        json_file(
            &request,
            json!({"photo":photo["short_id"],"crop":{"x":30,"y":28,"width":150,"height":108}}),
        );
        let prepared = ok(&project, &["external", "prepare", as_path(&request)]);
        let pinned = extract_asset(&project, as_str(&prepared["manifest"]["image"]["path"]));
        let image = image::open(pinned).unwrap().into_rgba16();
        let candidate = root.join(format!("patch-{index}.png"));
        if index != 1 {
            DynamicImage::ImageRgba16(ImageBuffer::from_fn(
                image.width(),
                image.height(),
                |x, y| *image.get_pixel(x.saturating_sub(3), (y + 2).min(image.height() - 1)),
            ))
            .save(&candidate)
            .unwrap();
        } else {
            fs::copy(
                extract_asset(&project, as_str(&prepared["manifest"]["image"]["path"])),
                &candidate,
            )
            .unwrap();
        }
        json_file(
            &request,
            json!({"preparation":prepared["id"],"path":candidate}),
        );
        let saved = ok(&project, &["external", "import", as_path(&request)]);
        let mut blend = json!({"feather_pixels":0});
        if index == 2 {
            blend["sources"] = json!({"regions":[{
                "name":"original","source":{"type":"pinned"},
                "area":{"type":"rectangle","rect":{"x":0,"y":0,"width":150,"height":108}}
            }]});
        }
        json_file(
            &request,
            json!({"preparation":prepared["id"],"candidate":saved["id"],
            "expected_revision":photo["current_revision"],"blend":blend}),
        );
        let revision = ok(&project, &["external", "apply", as_path(&request)]);
        operations.push(revision["graph"]["operations"][0]["id"].clone());
    }
    assert_eq!(operations.len(), 3);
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
    let candidate = extract_asset(&project, as_str(&prepared["manifest"]["image"]["path"]));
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
    let later_asset = as_str(&saved["asset"]["path"]);
    let backup = set_asset(&project, later_asset, None).unwrap();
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
    set_asset(&project, later_asset, Some(backup));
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
    let project = root.join("review-detail.json");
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
            .bounded_output()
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
            .bounded_output()
            .unwrap(),
        0,
    );
    assert!(
        enough["result"]["data"]["photos"][0]["operations"][0]["error"].is_null(),
        "{enough}"
    );
}

#[test]
fn cached_review_rechecks_harmonization_reference_mask_assets() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("skin-review.json");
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
        let asset = format!("masks-v1/{}", as_str(&mask["asset_blake3"]));
        let original = set_asset(&project, &asset, None).unwrap();
        let missing = review();
        assert_eq!(missing["reused"], false, "{missing}");
        assert_eq!(missing["error"]["code"], "invalid_project", "{missing}");
        set_asset(&project, &asset, Some(Value::from("T1JNQVNLMDFpbnZhbGlk")));
        let corrupt = review();
        assert_eq!(corrupt["error"]["code"], "invalid_project", "{corrupt}");
        set_asset(&project, &asset, Some(original));
        assert_eq!(review()["reused"], true);
    }
}

#[test]
fn review_locates_skipped_patch_repairs() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("review.json");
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
fn correction_trial_preserves_history_and_rechecks_changed_operations() {
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let project = root.join("correction.json");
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
    let accepted = fs::read(&project).unwrap();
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
    assert_eq!(fs::read(&project).unwrap(), accepted);

    let mut failed = request.clone();
    failed["strength"] = json!(3.0);
    json_file(&definition, failed);
    let failure = invoke(&project, &compare, 2);
    assert!(failure["error"].is_object());
    assert_eq!(fs::read(&project).unwrap(), accepted);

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
    let envelope = invoke(&project, &["review", "accept", as_path(&definition)], 4);
    assert_eq!(envelope["error"]["code"], "revision_conflict");
    assert_eq!(
        ok(&project, &["photos", "show", photo])["current_revision"],
        corrected["id"]
    );
    ok(&project, &["project", "validate"]);
}
