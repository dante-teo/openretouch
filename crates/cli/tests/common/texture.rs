use super::{as_path, json_file, ok};
use serde_json::Value;
use std::path::Path;

pub fn texture_regression_project(root: &Path) -> (std::path::PathBuf, Value) {
    let project = root.join("texture.json");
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

pub fn texture_regression_mask(project: &Path, photo: &str, request: &Path, x: u32) -> Value {
    json_file(
        request,
        serde_json::json!({"definition":{"type":"rectangle",
            "rect":{"x":x,"y":6,"width":70,"height":60}}}),
    );
    ok(project, &["masks", "resolve", photo, as_path(request)])["mask"].clone()
}
