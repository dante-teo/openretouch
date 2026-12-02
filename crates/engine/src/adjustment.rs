use rayon::prelude::*;

pub(crate) mod detail_v2;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Error, ErrorCode, Result, color::Raster};

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    #[default]
    Master,
    Red,
    Green,
    Blue,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CurvePoint {
    #[schemars(range(min = 0.0, max = 1.0))]
    pub input: f32,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub output: f32,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToneZone {
    Shadows,
    #[default]
    Midtones,
    Highlights,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DetailKind {
    Sharpening,
    LuminanceNoiseReduction,
    ChromaNoiseReduction,
    Clarity,
    Texture,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "operator", rename_all = "snake_case", deny_unknown_fields)]
pub enum Photographic {
    Exposure {
        #[serde(default)]
        #[schemars(range(min = -10.0, max = 10.0))]
        ev: f64,
    },
    Tone {
        #[serde(default)]
        #[schemars(range(min = -1.0, max = 1.0))]
        brightness: f32,
        #[serde(default)]
        #[schemars(range(min = -1.0, max = 1.0))]
        contrast: f32,
        #[serde(default)]
        #[schemars(range(min = -1.0, max = 1.0))]
        highlights: f32,
        #[serde(default)]
        #[schemars(range(min = -1.0, max = 1.0))]
        shadows: f32,
        #[serde(default)]
        #[schemars(range(min = -1.0, max = 1.0))]
        whites: f32,
        #[serde(default)]
        #[schemars(range(min = -1.0, max = 1.0))]
        blacks: f32,
        #[serde(default)]
        #[schemars(range(min = -1.0, max = 1.0))]
        midtones: f32,
        #[serde(default)]
        #[schemars(range(min = 0.0, max = 1.0))]
        highlight_compression: f32,
    },
    WhiteBalance {
        #[serde(default = "neutral_kelvin")]
        #[schemars(range(min = 2500.0, max = 12000.0))]
        kelvin: f32,
        #[serde(default)]
        #[schemars(range(min = -1.0, max = 1.0))]
        tint: f32,
    },
    Color {
        #[serde(default)]
        #[schemars(range(min = -1.0, max = 1.0))]
        saturation: f32,
        #[serde(default)]
        #[schemars(range(min = -1.0, max = 1.0))]
        vibrance: f32,
        #[serde(default)]
        #[schemars(range(min = -180.0, max = 180.0))]
        hue_degrees: f32,
        #[serde(default)]
        #[schemars(range(min = -1.0, max = 1.0))]
        lightness: f32,
        #[serde(default)]
        range: Option<HueRange>,
    },
    ChannelBalance {
        /// Per-channel linear gain in stops, ordered red, green and blue.
        #[serde(default)]
        ev: [f32; 3],
    },
    Grade {
        #[serde(default)]
        zone: ToneZone,
        #[serde(default)]
        #[schemars(range(min = 0.0, max = 360.0))]
        hue_degrees: f32,
        #[serde(default)]
        #[schemars(range(min = 0.0, max = 0.15))]
        chroma: f32,
    },
    Curve {
        #[serde(default)]
        channel: Channel,
        /// Also accepts a straight identity curve through (0,0) and (1,1).
        #[schemars(length(min = 2, max = 64))]
        points: Vec<CurvePoint>,
    },
    Levels {
        #[serde(default)]
        channel: Channel,
        #[serde(default)]
        #[schemars(range(min = 0.0, max = 1.0))]
        black_point: f32,
        #[serde(default = "one")]
        #[schemars(range(min = 0.0, max = 1.0))]
        white_point: f32,
        #[serde(default = "one")]
        #[schemars(range(min = 0.1, max = 10.0))]
        gamma: f32,
        #[serde(default)]
        #[schemars(range(min = 0.0, max = 1.0))]
        output_black: f32,
        #[serde(default = "one")]
        #[schemars(range(min = 0.0, max = 1.0))]
        output_white: f32,
    },
    Detail {
        kind: DetailKind,
        #[serde(default)]
        #[schemars(range(min = 0.0, max = 1.0))]
        amount: f32,
        /// Gaussian standard deviation, in pixels on the incoming revision grid.
        #[serde(default = "one")]
        #[schemars(range(min = 0.4, max = 12.0))]
        radius: f32,
        /// Edge protection in linear-light luminance.
        #[serde(default = "detail_threshold")]
        #[schemars(range(min = 0.001, max = 1.0))]
        threshold: f32,
    },
    Match {
        /// Reference divided by subject median luminance, expressed in stops.
        #[serde(default)]
        #[schemars(range(min = -4.0, max = 4.0))]
        tone_ev: f32,
        /// Reference minus subject average OKLab a and b.
        #[serde(default)]
        chroma_delta: [f32; 2],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provenance: Option<crate::MatchProvenance>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refinement: Option<MatchRefinement>,
    },
}

/// Controls for version 2 reference matching.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MatchRefinement {
    #[schemars(range(min = 0.000001, max = 64.0))]
    pub pivot: f32,
    #[schemars(range(min = -1.0, max = 1.0))]
    pub contrast: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<HueRange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<ToneZone>,
}

impl HueRange {
    pub(crate) fn valid(self) -> bool {
        (0.0..=360.0).contains(&self.center_degrees) && (1.0..=180.0).contains(&self.width_degrees)
    }

    fn coverage(self, hue: f32) -> f32 {
        let distance = (hue.to_degrees() - self.center_degrees + 180.0).rem_euclid(360.0) - 180.0;
        1.0 - smooth(0.0, self.width_degrees, distance.abs())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HueRange {
    #[schemars(range(min = 0.0, max = 360.0))]
    pub center_degrees: f32,
    /// Hue distance at which the effect reaches zero.
    #[schemars(range(min = 1.0, max = 180.0))]
    pub width_degrees: f32,
}

const fn one() -> f32 {
    1.0
}
const fn neutral_kelvin() -> f32 {
    6500.0
}
const fn detail_threshold() -> f32 {
    0.03
}

impl Photographic {
    pub(crate) fn validate(&self) -> Result<()> {
        let unit = |v| (-1.0..=1.0).contains(&v);
        let fraction = |v| (0.0..=1.0).contains(&v);
        let valid = match self {
            Self::Exposure { ev } => (-10.0..=10.0).contains(ev),
            Self::Tone {
                brightness,
                contrast,
                highlights,
                shadows,
                whites,
                blacks,
                midtones,
                highlight_compression,
            } => {
                [
                    *brightness,
                    *contrast,
                    *highlights,
                    *shadows,
                    *whites,
                    *blacks,
                    *midtones,
                ]
                .into_iter()
                .all(unit)
                    && fraction(*highlight_compression)
            }
            Self::WhiteBalance { kelvin, tint } => {
                (2500.0..=12000.0).contains(kelvin) && unit(*tint)
            }
            Self::Color {
                saturation,
                vibrance,
                hue_degrees,
                lightness,
                range,
            } => {
                [*saturation, *vibrance, *lightness].into_iter().all(unit)
                    && (-180.0..=180.0).contains(hue_degrees)
                    && range.is_none_or(HueRange::valid)
            }
            Self::ChannelBalance { ev } => ev.iter().all(|v| (-4.0..=4.0).contains(v)),
            Self::Grade {
                hue_degrees,
                chroma,
                ..
            } => (0.0..=360.0).contains(hue_degrees) && (0.0..=0.15).contains(chroma),
            Self::Curve { points, .. } => {
                (2..=64).contains(&points.len())
                    && points.first().is_some_and(|p| p.input == 0.0)
                    && points.last().is_some_and(|p| p.input == 1.0)
                    && points.iter().all(|p| fraction(p.output))
                    && points
                        .windows(2)
                        .all(|pair| pair[1].input - pair[0].input >= 0.0001)
            }
            Self::Levels {
                black_point,
                white_point,
                gamma,
                output_black,
                output_white,
                ..
            } => {
                [*black_point, *white_point, *output_black, *output_white]
                    .into_iter()
                    .all(fraction)
                    && white_point - black_point >= 0.0001
                    && output_black < output_white
                    && (0.1..=10.0).contains(gamma)
            }
            Self::Detail {
                amount,
                radius,
                threshold,
                ..
            } => {
                fraction(*amount)
                    && (0.4..=12.0).contains(radius)
                    && (0.001..=1.0).contains(threshold)
            }
            Self::Match {
                tone_ev,
                chroma_delta,
                provenance,
                refinement,
            } => {
                (-4.0..=4.0).contains(tone_ev)
                    && chroma_delta.iter().all(|v| (-0.25..=0.25).contains(v))
                    && provenance
                        .as_ref()
                        .is_none_or(crate::MatchProvenance::valid)
                    && refinement.is_none_or(|r| {
                        (0.000001..=64.0).contains(&r.pivot)
                            && unit(r.contrast)
                            && r.range.is_none_or(HueRange::valid)
                    })
            }
        };
        if valid {
            Ok(())
        } else {
            Err(Error::new(
                ErrorCode::InvalidGraph,
                format!("invalid {} parameters", self.category()),
            ))
        }
    }

    pub(crate) fn category(&self) -> &'static str {
        match self {
            Self::Exposure { .. } | Self::Tone { .. } => "tone",
            Self::WhiteBalance { .. } => "white_balance",
            Self::Color { .. } | Self::ChannelBalance { .. } | Self::Grade { .. } => "color",
            Self::Levels { .. } | Self::Curve { .. } => "curves",
            Self::Detail { .. } => "detail",
            Self::Match { .. } => "match",
        }
    }

    pub(crate) fn neutral(&self) -> bool {
        match self {
            Self::Exposure { ev } => *ev == 0.0,
            Self::Tone {
                brightness,
                contrast,
                highlights,
                shadows,
                whites,
                blacks,
                midtones,
                highlight_compression,
            } => {
                [
                    *brightness,
                    *contrast,
                    *highlights,
                    *shadows,
                    *whites,
                    *blacks,
                    *midtones,
                    *highlight_compression,
                ] == [0.0; 8]
            }
            Self::WhiteBalance { kelvin, tint } => *kelvin == neutral_kelvin() && *tint == 0.0,
            Self::Color {
                saturation,
                vibrance,
                hue_degrees,
                lightness,
                ..
            } => [*saturation, *vibrance, *hue_degrees, *lightness] == [0.0; 4],
            Self::ChannelBalance { ev } => *ev == [0.0; 3],
            Self::Grade { chroma, .. } => *chroma == 0.0,
            Self::Curve { points, .. } => points.iter().all(|p| p.input == p.output),
            Self::Levels {
                black_point,
                white_point,
                gamma,
                output_black,
                output_white,
                ..
            } => {
                [
                    *black_point,
                    *white_point,
                    *gamma,
                    *output_black,
                    *output_white,
                ] == [0.0, 1.0, 1.0, 0.0, 1.0]
            }
            Self::Detail { amount, .. } => *amount == 0.0,
            Self::Match {
                tone_ev,
                chroma_delta,
                refinement,
                ..
            } => {
                *tone_ev == 0.0
                    && *chroma_delta == [0.0; 2]
                    && refinement.is_none_or(|r| r.contrast == 0.0)
            }
        }
    }
}

impl Photographic {
    pub(crate) fn validate_version(&self, version: u32) -> Result<()> {
        if version == 1
            && matches!(
                self,
                Self::Match {
                    refinement: Some(_),
                    ..
                }
            )
        {
            return Err(Error::new(
                ErrorCode::InvalidGraph,
                "match refinement requires version 2",
            ));
        }
        self.validate()
    }
}

pub(crate) fn luminance([r, g, b]: [f32; 3]) -> f32 {
    r * 0.2627002 + g * 0.6779981 + b * 0.0593017
}

type Matrix = [[f32; 3]; 3];

const TO_XYZ: Matrix = [
    [0.636958, 0.1446169, 0.168_881],
    [0.2627002, 0.6779981, 0.0593017],
    [0.0, 0.0280727, 1.0609851],
];
const FROM_XYZ: Matrix = [
    [1.7166512, -0.3556708, -0.2533663],
    [-0.6666844, 1.6164812, 0.0157685],
    [0.0176399, -0.0427706, 0.9421031],
];

fn mul(matrix: Matrix, [r, g, b]: [f32; 3]) -> [f32; 3] {
    matrix.map(|[x, y, z]| x * r + y * g + z * b)
}

pub(crate) fn oklab(rgb: [f32; 3]) -> [f32; 3] {
    let lms = mul(
        [
            [0.8190224, 0.3619063, -0.1288738],
            [0.0329837, 0.9292868, 0.0361447],
            [0.0481772, 0.2642395, 0.6335478],
        ],
        mul(TO_XYZ, rgb),
    )
    .map(f32::cbrt);
    mul(
        [
            [0.21045426, 0.7936178, -0.004072047],
            [1.9779985, -2.4285922, 0.4505937],
            [0.025904037, 0.78277177, -0.80867577],
        ],
        lms,
    )
}

pub(crate) fn from_oklab(lab: [f32; 3]) -> [f32; 3] {
    let lms = mul(
        [
            [1.0, 0.39633778, 0.21580376],
            [1.0, -0.105561346, -0.06385417],
            [1.0, -0.08948418, -1.2914855],
        ],
        lab,
    )
    .map(|v| v * v * v);
    mul(
        FROM_XYZ,
        mul(
            [
                [1.2268798, -0.557_815, 0.28139105],
                [-0.04057575, 1.1122868, -0.07171107],
                [-0.07637295, -0.42149332, 1.586924],
            ],
            lms,
        ),
    )
}

fn smooth(start: f32, end: f32, value: f32) -> f32 {
    let t = ((value - start) / (end - start)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn grade_weight(zone: ToneZone, lightness: f32) -> f32 {
    let shadows = 1.0 - smooth(0.15, 0.55, lightness);
    let highlights = smooth(0.5, 0.9, lightness);
    match zone {
        ToneZone::Shadows => shadows,
        ToneZone::Midtones => 1.0 - shadows - highlights,
        ToneZone::Highlights => highlights,
    }
}

fn curve(points: &[CurvePoint], value: f32) -> f32 {
    // Extend the endpoint offset with unit slope to retain out-of-range information.
    if value < 0.0 {
        return points[0].output + value;
    }
    if value >= 1.0 {
        return points[points.len() - 1].output + (value - 1.0);
    }
    let i = points.partition_point(|point| point.input <= value);
    let [a, b] = [points[i - 1], points[i]];
    a.output + (b.output - a.output) * (value - a.input) / (b.input - a.input)
}

struct SmoothCurve<'a> {
    points: &'a [CurvePoint],
    slopes: Vec<f32>,
}

impl<'a> SmoothCurve<'a> {
    fn new(points: &'a [CurvePoint]) -> Self {
        let width = |i: usize| points[i + 1].input - points[i].input;
        let secant = |i: usize| (points[i + 1].output - points[i].output) / width(i);
        let mut slopes = Vec::with_capacity(points.len());
        slopes.push(secant(0));
        for i in 1..points.len() - 1 {
            let (before, after) = (secant(i - 1), secant(i));
            if before * after <= 0.0 {
                slopes.push(0.0);
            } else {
                // PCHIP uses a weighted harmonic mean to avoid overshoot.
                let a = 2.0 * width(i) + width(i - 1);
                let b = width(i) + 2.0 * width(i - 1);
                slopes.push((a + b) / (a / before + b / after));
            }
        }
        slopes.push(secant(points.len() - 2));
        Self { points, slopes }
    }

    fn sample(&self, value: f32) -> f32 {
        let i = self.points.partition_point(|point| point.input <= value);
        if i == 0 || i == self.points.len() {
            let edge = i.saturating_sub(1);
            let distance = value - self.points[edge].input;
            // Match the endpoint tangent, then return gradually to unit slope.
            return self.points[edge].output
                + distance
                + (self.slopes[edge] - 1.0) * distance / (1.0 + 20.0 * distance.abs());
        }
        let [a, b] = [self.points[i - 1], self.points[i]];
        let width = b.input - a.input;
        let t = (value - a.input) / width;
        let t2 = t * t;
        a.output
            + (b.output - a.output) * t2 * (3.0 - 2.0 * t)
            + width * t * (1.0 - t) * ((1.0 - t) * self.slopes[i - 1] - t * self.slopes[i])
    }
}

struct Tone {
    brightness: f32,
    contrast: f32,
    highlights: f32,
    shadows: f32,
    whites: f32,
    blacks: f32,
    midtones: f32,
    compression: f32,
}

impl Tone {
    fn render(&self, mut y: f32) -> f32 {
        y *= self.brightness.exp2();
        if y <= 0.0 {
            return y;
        }
        // Compose monotonic gain curves so even opposing full-strength zones
        // preserve the ordering of neighboring luminances.
        if self.contrast != 0.0 {
            y *= (self.contrast * 0.9 * ((y - 0.18) / (y + 0.18))).exp2();
        }
        if self.midtones != 0.0 {
            let mid = y / (y + 0.18);
            y *= (self.midtones * 4.0 * mid * (1.0 - mid)).exp2();
        }
        for (amount, knee) in [(self.blacks, 0.028), (self.shadows, 0.17)] {
            if amount != 0.0 {
                y *= (amount * (knee / (y + knee)).powi(2)).exp2();
            }
        }
        if self.highlights != 0.0 {
            // Reach the full highlight correction before display white while
            // tapering the influence through the upper midtones.
            let weight = 1.8 / (1.0 + (0.70 / y).powi(3));
            y *= (self.highlights * weight).exp2();
        }
        if self.whites != 0.0 {
            y *= (self.whites * (y / (y + 0.78)).powi(2)).exp2();
        }
        let knee = 0.55;
        let excess = (y - knee).max(0.0);
        y.min(knee) + excess / (1.0 + self.compression * excess / (1.0 - knee))
    }
}

fn channel_map(rgb: [f32; 3], channel: Channel, f: impl Fn(f32) -> f32) -> [f32; 3] {
    match channel {
        Channel::Master => {
            let y = luminance(rgb);
            set_luminance(rgb, y, f(y))
        }
        Channel::Red => [f(rgb[0]), rgb[1], rgb[2]],
        Channel::Green => [rgb[0], f(rgb[1]), rgb[2]],
        Channel::Blue => [rgb[0], rgb[1], f(rgb[2])],
    }
}

pub(crate) fn set_luminance(rgb: [f32; 3], y: f32, target: f32) -> [f32; 3] {
    if y > 1e-6 {
        rgb.map(|v| v * (target / y))
    } else {
        rgb.map(|v| v + target - y)
    }
}

const BRADFORD: Matrix = [
    [0.8951, 0.2664, -0.1614],
    [-0.7502, 1.7135, 0.0367],
    [0.0389, -0.0685, 1.0296],
];
const BRADFORD_INV: Matrix = [
    [0.9869929, -0.1470543, 0.1599627],
    [0.4323053, 0.5183603, 0.0492912],
    [-0.0085287, 0.0400428, 0.9684867],
];

fn planck_xy(kelvin: f32) -> [f32; 2] {
    // Planckian locus fit in CIE xy over the supported temperature interval.
    let t = 1000.0 / kelvin;
    let x = if kelvin <= 4000.0 {
        ((-0.2661239 * t - 0.234_358) * t + 0.8776956) * t + 0.179910
    } else {
        ((-3.025847 * t + 2.107038) * t + 0.2226347) * t + 0.240390
    };
    let y = if kelvin <= 4000.0 {
        ((-0.9549476 * x - 1.3741859) * x + 2.091_37) * x - 0.1674887
    } else {
        ((3.081758 * x - 5.873387) * x + 3.75113) * x - 0.3700148
    };
    [x, y]
}

fn cone_white(x: f32, y: f32) -> [f32; 3] {
    mul(BRADFORD, [x / y, 1.0, (1.0 - x - y) / y])
}

fn illuminant(kelvin: f32, tint: f32) -> [f32; 3] {
    let [x, y] = planck_xy(kelvin);
    cone_white(x, y + tint * 0.025)
}

fn display_white(kelvin: f32, tint: f32) -> [f32; 3] {
    let uv = |[x, y]: [f32; 2]| {
        let d = -2.0 * x + 12.0 * y + 3.0;
        [4.0 * x / d, 6.0 * y / d]
    };
    let [u, v] = uv(planck_xy(kelvin));
    let [ref_u, ref_v] = uv(planck_xy(neutral_kelvin()));
    let [d65_u, d65_v] = uv([0.3127, 0.3290]);
    let [a, b] = uv(planck_xy(kelvin - 30.0));
    let [c, d] = uv(planck_xy(kelvin + 30.0));
    // Offset perpendicular to the Planckian locus in CIE 1960 UCS.
    let distance = 0.014 * tint / (d - b).hypot(c - a);
    let u = d65_u + u - ref_u + distance * (d - b);
    let v = d65_v + v - ref_v - distance * (c - a);
    let scale = 1.0 / (2.0 * u - 8.0 * v + 4.0);
    cone_white(3.0 * u * scale, 2.0 * v * scale)
}

fn adapt_white(rgb: [f32; 3], gain: [f32; 3]) -> [f32; 3] {
    let lms = mul(BRADFORD, mul(TO_XYZ, rgb));
    mul(
        FROM_XYZ,
        mul(BRADFORD_INV, std::array::from_fn(|i| lms[i] * gain[i])),
    )
}

pub(crate) fn apply(
    raster: &mut Raster,
    version: u32,
    op: &Photographic,
    strength: f32,
    weights: Option<&[f32]>,
) {
    if op.neutral() || strength == 0.0 {
        return;
    }
    if let Photographic::Exposure { ev } = *op {
        apply_exposure(raster, ev, f64::from(strength), weights);
        return;
    }
    if let Photographic::Detail {
        kind,
        amount,
        radius,
        threshold,
    } = *op
    {
        if version == 2 {
            detail_v2::apply(raster, kind, amount * strength, radius, threshold, weights);
        } else {
            detail(raster, kind, amount * strength, radius, threshold, weights);
        }
        return;
    }
    let white_balance = if let Photographic::WhiteBalance { kelvin, tint } = *op {
        let white = if version == 2 {
            display_white
        } else {
            illuminant
        };
        let neutral = white(neutral_kelvin(), 0.0);
        let target = white(kelvin, tint);
        std::array::from_fn(|i| neutral[i] / target[i])
    } else {
        [1.0; 3]
    };
    let white_matrix =
        (version == 2 && matches!(op, Photographic::WhiteBalance { .. })).then(|| {
            let columns: [[f32; 3]; 3] = std::array::from_fn(|i| {
                let basis = std::array::from_fn(|j| f32::from(i == j));
                adapt_white(basis, white_balance)
            });
            std::array::from_fn(|i| std::array::from_fn(|j| columns[j][i]))
        });
    let smooth_curve = match op {
        Photographic::Curve { points, .. } if version == 2 => Some(SmoothCurve::new(points)),
        _ => None,
    };
    raster
        .pixels
        .par_iter_mut()
        .enumerate()
        .for_each(|(index, pixel)| {
            let [r, g, b, a] = *pixel;
            let mut mix = strength * weights.map_or(1.0, |w| w[index]);
            if a == 0.0 || mix == 0.0 {
                return;
            }
            let rgb = [r / a, g / a, b / a];
            let adjusted = match *op {
                Photographic::Tone {
                    brightness,
                    contrast,
                    highlights,
                    shadows,
                    whites,
                    blacks,
                    midtones,
                    highlight_compression,
                } => {
                    let y = luminance(rgb);
                    if version == 2 {
                        let tone = Tone {
                            brightness,
                            contrast,
                            highlights,
                            shadows,
                            whites,
                            blacks,
                            midtones,
                            compression: highlight_compression,
                        };
                        set_luminance(rgb, y, tone.render(y))
                    } else {
                        let shadow = 1.0 - smooth(0.02, 0.45, y);
                        let highlight = smooth(0.22, 0.85, y);
                        let middle = smooth(0.02, 0.26, y) * (1.0 - smooth(0.26, 0.9, y));
                        let ev = brightness
                            + shadows * shadow
                            + highlights * highlight
                            + midtones * middle
                            + blacks * (1.0 - smooth(0.0, 0.12, y))
                            + whites * smooth(0.6, 1.0, y);
                        let contrast_ev =
                            contrast * (y.max(0.001) / 0.18).log2().clamp(-4.0, 4.0) * 0.35;
                        let scaled = y * (ev + contrast_ev).exp2();
                        let shoulder = (scaled - 0.45).max(0.0);
                        let compressed = scaled
                            - shoulder * (shoulder * highlight_compression)
                                / (1.0 + shoulder * highlight_compression);
                        set_luminance(rgb, y, compressed)
                    }
                }
                Photographic::WhiteBalance { .. } => white_matrix.map_or_else(
                    || adapt_white(rgb, white_balance),
                    |matrix| mul(matrix, rgb),
                ),
                Photographic::Color {
                    saturation,
                    vibrance,
                    hue_degrees,
                    lightness,
                    range,
                } => {
                    let [l, a, b] = oklab(rgb);
                    let chroma = a.hypot(b);
                    let hue = b.atan2(a);
                    let relative = chroma / l.max(0.025);
                    let coverage = range.map_or(1.0, |range| {
                        let chromatic = if version == 2 {
                            smooth(0.015, 0.10, relative)
                        } else {
                            smooth(0.003, 0.025, chroma)
                        };
                        chromatic * range.coverage(hue)
                    });
                    if coverage == 0.0 {
                        return;
                    }
                    if version == 2 {
                        let weight = coverage * mix;
                        mix = 1.0;
                        let adjusted_l = l + lightness
                            * weight
                            * 0.25
                            * smooth(0.0, 0.2, l)
                            * (1.0 - smooth(0.8, 1.1, l));
                        let saturation = saturation
                            + vibrance
                                * (1.0 - smooth(0.025, 0.40, relative))
                                * smooth(0.008, 0.06, relative);
                        let gain = 1.0
                            + weight
                                * (saturation.min(0.0)
                                    + saturation.max(0.0) / (1.0 + 8.0 * relative.powi(2)));
                        let angle =
                            (hue_degrees * weight * smooth(0.006, 0.05, relative)).to_radians();
                        let (sin, cos) = angle.sin_cos();
                        let gain = gain.max(0.0) * if l > 0.025 { adjusted_l / l } else { 1.0 };
                        from_oklab([
                            adjusted_l,
                            gain * (a * cos - b * sin),
                            gain * (b * cos + a * sin),
                        ])
                    } else {
                        let hue = hue + (hue_degrees * coverage).to_radians();
                        let chroma = chroma
                            * (1.0
                                + coverage
                                    * (saturation + vibrance * (1.0 - smooth(0.0, 0.24, chroma))))
                            .max(0.0);
                        let l = l + lightness
                            * coverage
                            * 0.25
                            * smooth(0.0, 0.2, l)
                            * (1.0 - smooth(0.8, 1.1, l));
                        from_oklab([l, chroma * hue.cos(), chroma * hue.sin()])
                    }
                }
                Photographic::ChannelBalance { ev } => {
                    std::array::from_fn(|i| rgb[i] * ev[i].exp2())
                }
                Photographic::Grade {
                    zone,
                    hue_degrees,
                    chroma,
                } => {
                    let [l, a, b] = oklab(rgb);
                    let chroma = if version == 2 {
                        let existing = a.hypot(b) / l.max(0.025);
                        chroma * grade_weight(zone, l) * smooth(0.0, 0.15, l)
                            / (1.0 + 5.0 * existing.powi(2))
                    } else {
                        chroma * grade_weight(zone, l) * smooth(0.0, 0.15, l)
                    };
                    let hue = hue_degrees.to_radians();
                    from_oklab([l, a + chroma * hue.cos(), b + chroma * hue.sin()])
                }
                Photographic::Curve {
                    channel,
                    ref points,
                } => channel_map(rgb, channel, |v| {
                    smooth_curve
                        .as_ref()
                        .map_or_else(|| curve(points, v), |curve| curve.sample(v))
                }),
                Photographic::Levels {
                    channel,
                    black_point,
                    white_point,
                    gamma,
                    output_black,
                    output_white,
                } => channel_map(rgb, channel, |v| {
                    let normalized = (v - black_point) / (white_point - black_point);
                    let shaped = if (0.0..=1.0).contains(&normalized) {
                        normalized.powf(1.0 / gamma)
                    } else {
                        normalized
                    };
                    output_black + shaped * (output_white - output_black)
                }),
                Photographic::Match {
                    tone_ev,
                    chroma_delta,
                    refinement,
                    ..
                } => {
                    if let Some(refinement) = refinement {
                        let y = luminance(rgb);
                        let pivot = refinement.pivot;
                        let contrast =
                            0.9 * refinement.contrast * (y.max(0.0) - pivot) / (y.max(0.0) + pivot);
                        let gain = ((tone_ev + contrast) * mix).exp2();
                        let rgb = rgb.map(|v| v * gain);
                        let chroma_mix = mix;
                        mix = 1.0;
                        if chroma_delta == [0.0; 2] {
                            rgb
                        } else {
                            let [l, a, b] = oklab(rgb);
                            let before_l = l / gain.cbrt();
                            let weight = refinement
                                .zone
                                .map_or(1.0, |zone| grade_weight(zone, before_l));
                            let weight = weight
                                * refinement.range.map_or(1.0, |range| {
                                    range.coverage(b.atan2(a))
                                        * smooth(0.015, 0.10, a.hypot(b) / l.max(0.025))
                                });
                            let weight = weight * chroma_mix * l.max(0.0) * smooth(0.0, 0.15, l);
                            from_oklab([
                                l,
                                a + weight * chroma_delta[0],
                                b + weight * chroma_delta[1],
                            ])
                        }
                    } else {
                        let rgb = rgb.map(|v| v * tone_ev.exp2());
                        if chroma_delta == [0.0; 2] {
                            rgb
                        } else {
                            let [l, a, b] = oklab(rgb);
                            let w = smooth(0.0, 0.15, l);
                            from_oklab([l, a + w * chroma_delta[0], b + w * chroma_delta[1]])
                        }
                    }
                }
                Photographic::Exposure { .. } => unreachable!("exposure uses an EV-weighted gain"),
                Photographic::Detail { .. } => unreachable!("detail evaluated on the whole raster"),
            };
            for i in 0..3 {
                pixel[i] += (adjusted[i] * pixel[3] - pixel[i]) * mix;
            }
        });
}

pub(crate) fn apply_exposure(raster: &mut Raster, ev: f64, strength: f64, weights: Option<&[f32]>) {
    let adjusted_ev = ev * strength;
    let global_gain = adjusted_ev.exp2() as f32;
    raster
        .pixels
        .par_iter_mut()
        .enumerate()
        .for_each(|(index, pixel)| {
            let factor = weights.map_or(global_gain, |weights| {
                (adjusted_ev * f64::from(weights[index])).exp2() as f32
            });
            for channel in &mut pixel[..3] {
                *channel *= factor;
            }
        });
}

fn detail(
    raster: &mut Raster,
    kind: DetailKind,
    amount: f32,
    radius: f32,
    threshold: f32,
    weights: Option<&[f32]>,
) {
    let (w, h) = (raster.width as usize, raster.height as usize);
    let half = (radius * 3.0).ceil() as isize;
    let mut kernel: Vec<f32> = (-half..=half)
        .map(|i| (-0.5 * (i as f32 / radius).powi(2)).exp())
        .collect();
    let norm = kernel.iter().sum::<f32>();
    kernel.iter_mut().for_each(|value| *value /= norm);

    // Blur associated samples and alpha together, so transparent pixels cannot introduce colored fringes.
    let use_chroma = kind == DetailKind::ChromaNoiseReduction;
    let mut horizontal = vec![[0.0; 4]; w * h];
    horizontal
        .par_chunks_mut(w)
        .zip(raster.pixels.par_chunks(w))
        .for_each(|(out, row)| {
            for (x, pixel) in out.iter_mut().enumerate() {
                for (i, &weight) in (-half..=half).zip(&kernel) {
                    let [r, g, b, a] = row[(x as isize + i).clamp(0, w as isize - 1) as usize];
                    if use_chroma {
                        pixel[0] += weight * r;
                        pixel[1] += weight * g;
                        pixel[2] += weight * b;
                    } else {
                        pixel[0] += weight * luminance([r, g, b]);
                    }
                    pixel[3] += weight * a;
                }
            }
        });
    raster
        .pixels
        .par_chunks_mut(w)
        .enumerate()
        .for_each(|(y, row)| {
            for (x, pixel) in row.iter_mut().enumerate() {
                let [r, g, b, a] = *pixel;
                let amount = amount * weights.map_or(1.0, |wts| wts[y * w + x]);
                if a == 0.0 || amount == 0.0 {
                    continue;
                }
                let mut blur = [0.0; 4];
                for (i, &weight) in (-half..=half).zip(&kernel) {
                    let source =
                        horizontal[(y as isize + i).clamp(0, h as isize - 1) as usize * w + x];
                    for c in 0..4 {
                        blur[c] += source[c] * weight;
                    }
                }
                if blur[3] <= 0.0 {
                    continue;
                }
                let rgb = [r / a, g / a, b / a];
                let y = luminance(rgb);
                let adjusted = if use_chroma {
                    let blurred = [blur[0] / blur[3], blur[1] / blur[3], blur[2] / blur[3]];
                    let [_, aa, bb] = oklab(blurred);
                    let [l, ca, cb] = oklab(rgb);
                    let coverage = 1.0
                        - smooth(
                            threshold * 0.5,
                            threshold * 3.0,
                            (y - luminance(blurred)).abs(),
                        );
                    from_oklab([
                        l,
                        ca + amount * coverage * (aa - ca),
                        cb + amount * coverage * (bb - cb),
                    ])
                } else {
                    let delta = y - blur[0] / blur[3];
                    let edge = smooth(threshold * 0.5, threshold * 3.0, delta.abs());
                    let adjustment = match kind {
                        DetailKind::LuminanceNoiseReduction => -delta * (1.0 - edge),
                        DetailKind::Sharpening => {
                            delta * smooth(threshold * 0.1, threshold, delta.abs())
                        }
                        DetailKind::Clarity => {
                            delta * grade_weight(ToneZone::Midtones, y.max(0.0).cbrt())
                        }
                        DetailKind::Texture => {
                            delta * (1.0 - edge) * smooth(threshold * 0.1, threshold, delta.abs())
                        }
                        DetailKind::ChromaNoiseReduction => unreachable!(),
                    };
                    // Add a neutral detail component rather than changing color ratios at dark edges.
                    rgb.map(|value| value + amount * adjustment)
                };
                *pixel = [adjusted[0] * a, adjusted[1] * a, adjusted[2] * a, a];
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_two_white_adapts_display_relative_whites_to_neutral() {
        let neutral = display_white(neutral_kelvin(), 0.0);
        for kelvin in [2500.0, 4000.0, 6500.0, 12000.0] {
            for tint in [-1.0, 0.0, 1.0] {
                let white = display_white(kelvin, tint);
                let gain = std::array::from_fn(|i| neutral[i] / white[i]);
                let sample = mul(FROM_XYZ, mul(BRADFORD_INV, white));
                for channel in adapt_white(sample, gain) {
                    assert!((channel - 1.0).abs() < 0.0001);
                }
            }
        }
    }

    #[test]
    fn version_two_tone_orders_luminance_and_rolls_off_highlights() {
        for mask in 0..64 {
            let sign = |bit: u32| if mask & (1 << bit) == 0 { -1.0 } else { 1.0 };
            let tone = Tone {
                brightness: 0.5,
                contrast: sign(0),
                highlights: sign(1),
                shadows: sign(2),
                whites: sign(3),
                blacks: sign(4),
                midtones: sign(5),
                compression: 1.0,
            };
            let mut previous = 0.0;
            for i in 1..=2048 {
                let y = tone.render(i as f32 / 512.0);
                assert!(
                    y > previous && y < 1.0,
                    "mask={mask} sample={i} {previous} -> {y}"
                );
                previous = y;
            }
        }
    }

    #[test]
    fn version_two_curve_has_continuous_slopes_and_respects_the_authored_points() {
        let points = [(0.0, 0.05), (0.25, 0.5), (0.7, 0.55), (1.0, 0.95)]
            .map(|(input, output)| CurvePoint { input, output });
        let smooth = SmoothCurve::new(&points);
        for p in points {
            assert_eq!(smooth.sample(p.input), p.output);
            let dt = 0.0001;
            let left = (p.output - smooth.sample(p.input - dt)) / dt;
            let right = (smooth.sample(p.input + dt) - p.output) / dt;
            assert!((left - right).abs() < 0.004);
        }
        let values: Vec<_> = (0..4096)
            .map(|i| smooth.sample(i as f32 / 4096.0))
            .collect();
        assert!(values.windows(2).all(|pair| pair[0] <= pair[1]));
        assert!(smooth.sample(1.1) > points[3].output);
    }

    #[test]
    fn version_two_color_uses_mask_strength_as_a_hue_angle() {
        let swatch = |lightness| {
            let [r, g, b] = from_oklab([lightness, 0.2 * lightness, 0.0]);
            [r, g, b, 1.0]
        };
        let mut raster = Raster {
            width: 3,
            height: 1,
            pixels: vec![swatch(0.45), swatch(0.65), swatch(0.65)],
        };
        let original = raster.pixels[2];
        let op = Photographic::Color {
            saturation: 0.0,
            vibrance: 0.5,
            hue_degrees: 120.0,
            lightness: 0.0,
            range: None,
        };
        apply(&mut raster, 2, &op, 1.0, Some(&[0.5, 0.5, 0.0]));
        let mut relative_chroma = Vec::new();
        for [r, g, b, _] in raster.pixels[..2].iter().copied() {
            let [l, a, b] = oklab([r, g, b]);
            assert!((b.atan2(a).to_degrees() - 60.0).abs() < 0.001);
            relative_chroma.push(a.hypot(b) / l);
        }
        assert!((relative_chroma[0] - relative_chroma[1]).abs() < 1e-6);
        assert_eq!(raster.pixels[2], original);
    }

    #[test]
    fn oklab_round_trips_out_of_gamut_and_neutral_samples() {
        for rgb in [[0.18; 3], [-0.01, 0.2, 1.7], [0.1, 0.8, 0.0]] {
            for (actual, expected) in from_oklab(oklab(rgb)).into_iter().zip(rgb) {
                assert!((actual - expected).abs() < 0.00001);
            }
        }
    }

    #[test]
    fn curves_are_linear_between_points_and_keep_endpoint_headroom() {
        let points = [
            CurvePoint {
                input: 0.0,
                output: 0.1,
            },
            CurvePoint {
                input: 0.5,
                output: 0.7,
            },
            CurvePoint {
                input: 1.0,
                output: 0.9,
            },
        ];
        for (input, expected) in [(0.25, 0.4), (0.75, 0.8), (-0.15, -0.05), (1.5, 1.4)] {
            assert!((curve(&points, input) - expected).abs() < 1e-6);
        }
    }

    #[test]
    fn spatial_detail_separates_noise_and_edges() {
        let original = [0.2, 0.2, 0.22, 0.2, 0.2, 0.8, 0.8, 0.8];
        let run = |kind| {
            let mut raster = Raster {
                width: 8,
                height: 1,
                pixels: original.map(|v| [v, v, v, 1.0]).to_vec(),
            };
            detail(&mut raster, kind, 1.0, 0.8, 0.03, None);
            raster.pixels
        };
        let denoised = run(DetailKind::LuminanceNoiseReduction);
        let sharpened = run(DetailKind::Sharpening);
        assert!(denoised[2][0] < original[2]);
        assert_eq!(denoised[5][0], original[5]);
        assert!(sharpened[5][0] > original[5]);
    }
}
