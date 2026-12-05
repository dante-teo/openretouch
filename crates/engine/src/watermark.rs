use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
};

use resvg::{
    tiny_skia::{Pixmap, Transform},
    usvg,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Error, ErrorCode, Point, Project, Resample, Result,
    color::{self, Raster},
    geometry, pipeline,
    project::{hash_file, sync_dir},
};

const MAX_BYTES: u64 = 4 * 1024 * 1024;
pub(crate) const DIRECTORY: &str = "watermarks-v1";

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WatermarkAnchor {
    TopLeft,
    Top,
    TopRight,
    Left,
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl WatermarkAnchor {
    fn coefficients(self) -> (f64, f64) {
        match self {
            Self::TopLeft => (0.0, 0.0),
            Self::Top => (0.5, 0.0),
            Self::TopRight => (1.0, 0.0),
            Self::Left => (0.0, 0.5),
            Self::Center => (0.5, 0.5),
            Self::Right => (1.0, 0.5),
            Self::BottomLeft => (0.0, 1.0),
            Self::Bottom => (0.5, 1.0),
            Self::BottomRight => (1.0, 1.0),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum WatermarkPosition {
    Anchor {
        anchor: WatermarkAnchor,
        #[serde(default)]
        margin_x: u32,
        #[serde(default)]
        margin_y: u32,
    },
    Pixels {
        x: u32,
        y: u32,
    },
    Relative {
        #[schemars(range(min = 0.0, max = 1.0))]
        x: f64,
        #[schemars(range(min = 0.0, max = 1.0))]
        y: f64,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum WatermarkWidth {
    Pixels {
        width: u32,
    },
    Fraction {
        #[schemars(range(min = 0.001, max = 1.0))]
        width: f32,
    },
}

const fn one() -> f32 {
    1.0
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Watermark {
    pub asset: String,
    pub position: WatermarkPosition,
    pub size: WatermarkWidth,
    #[serde(default = "one")]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub opacity: f32,
    #[serde(default = "one")]
    #[schemars(range(min = 0.0, max = 4.0))]
    pub brightness: f32,
    pub tint: Option<[u8; 3]>,
    #[serde(default)]
    #[schemars(range(min = -180.0, max = 180.0))]
    pub rotation_degrees: f32,
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}

pub(crate) fn relative_path(digest: &str) -> Result<PathBuf> {
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(invalid("watermark asset must be a lowercase BLAKE3 hash"));
    }
    Ok(Path::new(DIRECTORY).join(digest))
}

impl Watermark {
    pub(crate) fn validate(&self) -> Result<()> {
        relative_path(&self.asset)?;
        if !(0.0..=1.0).contains(&self.opacity)
            || !(0.0..=4.0).contains(&self.brightness)
            || !(-180.0..=180.0).contains(&self.rotation_degrees)
            || matches!(self.size, WatermarkWidth::Pixels { width } if width == 0 || width > crate::MAX_DIMENSION)
            || matches!(self.size, WatermarkWidth::Fraction { width } if !(0.001..=1.0).contains(&width))
            || matches!(self.position, WatermarkPosition::Relative { x, y } if ![x, y].iter().all(|v| (0.0..=1.0).contains(v)))
        {
            return Err(invalid(
                "invalid watermark size, placement, opacity, brightness or rotation",
            ));
        }
        Ok(())
    }
}

fn svg(bytes: &[u8]) -> Result<usvg::Tree> {
    let text = std::str::from_utf8(bytes).map_err(|_| invalid("use a UTF-8 SVG watermark"))?;
    let document =
        roxmltree::Document::parse(text).map_err(|e| invalid(format!("invalid SVG: {e}")))?;
    for node in document.descendants().filter(|node| node.is_element()) {
        if matches!(
            node.tag_name().name(),
            "text" | "image" | "feImage" | "foreignObject" | "script"
        ) {
            return Err(Error::new(
                ErrorCode::Unsupported,
                "use a self-contained vector SVG with lettering converted to paths",
            ));
        }
        if node
            .attributes()
            .any(|a| a.name() == "href" && !a.value().starts_with('#'))
        {
            return Err(Error::new(
                ErrorCode::Unsupported,
                "SVG references must point to elements within the same file",
            ));
        }
    }
    let options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(text, &options).map_err(|e| invalid(format!("SVG: {e}")))?;
    if tree.root().children().is_empty() {
        return Err(invalid("SVG has no renderable graphics"));
    }
    Ok(tree)
}

pub(crate) enum Graphic {
    Svg(Box<usvg::Tree>),
    Png(Raster),
}

impl Graphic {
    fn size(&self) -> (f32, f32) {
        match self {
            Self::Svg(tree) => (tree.size().width(), tree.size().height()),
            Self::Png(raster) => (raster.width as f32, raster.height as f32),
        }
    }

    fn rasterize(self, width: u32, height: u32, transform: Transform) -> Result<Raster> {
        match self {
            Self::Svg(tree) => {
                let mut pixmap = Pixmap::new(width, height)
                    .ok_or_else(|| invalid("invalid watermark raster dimensions"))?;
                resvg::render(&tree, transform, &mut pixmap.as_mut());
                let pixels = pixmap
                    .pixels()
                    .iter()
                    .map(|sample| {
                        let color = sample.demultiply();
                        let alpha = f32::from(color.alpha()) / 255.0;
                        let [r, g, b] = rgb_linear([color.red(), color.green(), color.blue()]);
                        [r * alpha, g * alpha, b * alpha, alpha]
                    })
                    .collect();
                Ok(Raster {
                    width,
                    height,
                    pixels,
                })
            }
            Self::Png(raster) => {
                let inverse = transform
                    .invert()
                    .ok_or_else(|| invalid("invalid watermark transform"))?;
                geometry::warp_with(raster, width, height, Resample::Bilinear, |point| {
                    let mut point =
                        resvg::tiny_skia::Point::from_xy(point.x as f32, point.y as f32);
                    inverse.map_point(&mut point);
                    Ok(Point {
                        x: point.x.into(),
                        y: point.y.into(),
                    })
                })
            }
        }
    }
}

fn read(file: &mut File) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(invalid("watermark asset exceeds 4 MiB"));
    }
    Ok(bytes)
}

fn parse(file: &mut File, bytes: &[u8], digest: &str) -> Result<Graphic> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        file.rewind()?;
        let (_, raster) = color::decode(file)?;
        if hash_file(file)? != digest {
            return Err(Error::new(
                ErrorCode::SourceModified,
                format!("watermark {digest} has changed"),
            ));
        }
        if !raster.pixels.iter().any(|pixel| pixel[3] != 0.0) {
            return Err(invalid("PNG watermark is fully transparent"));
        }
        Ok(Graphic::Png(raster))
    } else {
        Ok(Graphic::Svg(Box::new(svg(bytes)?)))
    }
}

pub(crate) fn load(project: &Project, digest: &str) -> Result<Graphic> {
    let path = project.root.join(relative_path(digest)?);
    let mut file = File::open(&path).map_err(|error| {
        let code = if error.kind() == io::ErrorKind::NotFound {
            ErrorCode::NotFound
        } else {
            ErrorCode::Io
        };
        Error::new(code, format!("watermark {digest}: {error}"))
    })?;
    let bytes = read(&mut file)?;
    if blake3::hash(&bytes).to_hex().as_str() != digest {
        return Err(Error::new(
            ErrorCode::SourceModified,
            format!("watermark {digest} has changed"),
        ));
    }
    parse(&mut file, &bytes, digest)
}

fn rgb_linear(rgb: [u8; 3]) -> [f32; 3] {
    color::srgb_linear_to_rec2020(rgb.map(|value| color::srgb_to_linear(f32::from(value) / 255.0)))
}

impl Project {
    pub fn import_watermark(&self, path: &Path) -> Result<String> {
        let bytes = read(&mut File::open(path)?)?;
        let digest = blake3::hash(&bytes).to_hex().to_string();
        let destination = self.root.join(relative_path(&digest)?);
        let directory = destination.parent().expect("watermark directory");
        fs::create_dir_all(directory)?;
        let mut stage = crate::storage::staging_file(directory)?;
        stage.write_all(&bytes)?;
        parse(stage.as_file_mut(), &bytes, &digest)?;
        stage.as_file().sync_all()?;
        match stage.persist_noclobber(&destination) {
            Ok(_) => sync_dir(directory)?,
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {
                load(self, &digest)?;
            }
            Err(e) => return Err(e.error.into()),
        }
        let tx = self.write_transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO watermarks(digest) VALUES (?1)",
            [&digest],
        )?;
        self.commit(tx)?;
        Ok(digest)
    }
}

pub(crate) fn apply(project: &Project, raster: &mut Raster, watermark: &Watermark) -> Result<()> {
    let graphic = load(project, &watermark.asset)?;
    let (source_width, source_height) = graphic.size();
    let width = match watermark.size {
        WatermarkWidth::Pixels { width } => width as f32,
        WatermarkWidth::Fraction { width } => (raster.width as f32 * width).max(1.0),
    };
    let scale = width / source_width;
    let height = source_height * scale;
    let (sin, cos) = watermark.rotation_degrees.to_radians().sin_cos();
    let box_width = (width * cos.abs() + height * sin.abs() - 0.0001)
        .ceil()
        .max(1.0) as u32;
    let box_height = (width * sin.abs() + height * cos.abs() - 0.0001)
        .ceil()
        .max(1.0) as u32;
    pipeline::check_size(box_width, box_height)?;
    let remaining = raster
        .width
        .checked_sub(box_width)
        .zip(raster.height.checked_sub(box_height))
        .ok_or_else(|| invalid("rotated watermark is larger than the exported image"))?;
    let (x, y) = match watermark.position {
        WatermarkPosition::Anchor {
            anchor,
            margin_x,
            margin_y,
        } => {
            let (u, v) = anchor.coefficients();
            let at = |range: u32, margin: u32, position: f64| {
                let offset =
                    f64::from(range) * position + f64::from(margin) * (1.0 - 2.0 * position);
                (0.0..=f64::from(range))
                    .contains(&offset)
                    .then_some(offset.round() as u32)
            };
            at(remaining.0, margin_x, u)
                .zip(at(remaining.1, margin_y, v))
                .ok_or_else(|| invalid("watermark margins push it outside the exported image"))?
        }
        WatermarkPosition::Pixels { x, y } => (x, y),
        WatermarkPosition::Relative { x, y } => (
            (x * f64::from(remaining.0)).round() as u32,
            (y * f64::from(remaining.1)).round() as u32,
        ),
    };
    if x > remaining.0 || y > remaining.1 {
        return Err(invalid(
            "watermark positions must fit inside the exported image",
        ));
    }
    project.check_render_bytes(
        u64::from(raster.width) * u64::from(raster.height) * 16
            + u64::from(box_width) * u64::from(box_height) * 32
            + match &graphic {
                Graphic::Png(mark) => u64::from(mark.width) * u64::from(mark.height) * 16,
                Graphic::Svg(_) => 0,
            },
    )?;
    let transform = Transform::from_row(
        scale * cos,
        scale * sin,
        -scale * sin,
        scale * cos,
        (box_width as f32 - width * cos + height * sin) * 0.5,
        (box_height as f32 - width * sin - height * cos) * 0.5,
    );
    let mark = graphic.rasterize(box_width, box_height, transform)?;
    if watermark.opacity > 0.0 && !mark.pixels.iter().any(|pixel| pixel[3] != 0.0) {
        return Err(invalid("watermark raster is fully transparent"));
    }
    let tint = watermark.tint.map(rgb_linear);
    for (row, pixels) in mark.pixels.chunks_exact(box_width as usize).enumerate() {
        let index = (y as usize + row) * raster.width as usize + x as usize;
        for (dest, &[r, g, b, alpha]) in raster.pixels[index..index + pixels.len()]
            .iter_mut()
            .zip(pixels)
        {
            if alpha == 0.0 {
                continue;
            }
            let rgb = tint.map_or([r, g, b], |color| color.map(|v| v * alpha));
            let opacity = alpha * watermark.opacity;
            for (channel, source) in dest[..3].iter_mut().zip(rgb) {
                *channel =
                    *channel * (1.0 - opacity) + source * watermark.opacity * watermark.brightness;
            }
            dest[3] = dest[3] * (1.0 - opacity) + opacity;
        }
    }
    Ok(())
}
