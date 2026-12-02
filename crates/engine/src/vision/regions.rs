use rayon::prelude::*;
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

use super::{runtime::grid, *};
use crate::{
    Error, ErrorCode, Photo, Point, Project, ResolvedMask, Result,
    project::{check_expected, photo_in, signature},
    resource,
    selection::{check_photo, load, mask_in},
};

pub(super) const SEMANTIC: &[Region] = &[
    Region::Person,
    Region::Background,
    Region::Foreground,
    Region::Hair,
    Region::Skin,
    Region::FacialSkin,
    Region::BodySkin,
    Region::Clothing,
];

pub(super) const ANATOMICAL: &[Region] = &[
    Region::Face,
    Region::Forehead,
    Region::Cheeks,
    Region::Nose,
    Region::Chin,
    Region::Eyes,
    Region::Eyebrows,
    Region::Eyelids,
    Region::Lips,
    Region::Ears,
    Region::Neck,
    Region::Chest,
    Region::SubjectLeftShoulder,
    Region::SubjectRightShoulder,
    Region::SubjectLeftUpperArm,
    Region::SubjectRightUpperArm,
    Region::SubjectLeftForearm,
    Region::SubjectRightForearm,
    Region::SubjectLeftHand,
    Region::SubjectRightHand,
    Region::Torso,
    Region::Waist,
    Region::Hips,
    Region::SubjectLeftThigh,
    Region::SubjectRightThigh,
    Region::SubjectLeftLowerLeg,
    Region::SubjectRightLowerLeg,
    Region::SubjectLeftFoot,
    Region::SubjectRightFoot,
];

pub(super) const MANUAL: &[Region] = &[
    Region::Accessories,
    Region::Eyelashes,
    Region::Makeup,
    Region::NaturalSkinMarks,
];

fn region_key(region: Region) -> Result<String> {
    Ok(serde_json::to_string(&region)?)
}

pub(crate) fn region_binding(
    db: &Connection,
    subject: Uuid,
    region: Region,
) -> Result<Option<Uuid>> {
    let raw: Option<String> = db
        .query_row(
            "SELECT mask_id FROM subject_regions WHERE subject_id=?1 AND region=?2",
            params![subject.to_string(), region_key(region)?],
            |r| r.get(0),
        )
        .optional()?;
    raw.map(|id| {
        Uuid::parse_str(&id).map_err(|_| {
            Error::new(
                ErrorCode::InvalidProject,
                "invalid mask in anatomical binding",
            )
        })
    })
    .transpose()
}

pub(crate) fn subject_laterality(db: &Connection, subject: Uuid) -> Result<Laterality> {
    let raw: Option<String> = db
        .query_row(
            "SELECT record FROM subject_laterality WHERE subject_id=?1",
            [subject.to_string()],
            |r| r.get(0),
        )
        .optional()?;
    raw.map_or(Ok(Laterality::Unknown), |v| Ok(serde_json::from_str(&v)?))
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}

pub(crate) fn validate_role(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(invalid(
            "subject role needs 1–64 ASCII letters, digits, underscores or hyphens",
        ));
    }
    Ok(())
}

#[derive(Clone)]
enum Shape {
    Polygon(Vec<Point>),
    Capsule(Point, Point, f64),
}

impl Shape {
    fn contains(&self, p: Point) -> bool {
        match self {
            Self::Polygon(pts) => {
                pts.iter()
                    .zip(pts.iter().cycle().skip(1))
                    .fold(false, |inside, (a, b)| {
                        inside
                            ^ ((a.y > p.y) != (b.y > p.y)
                                && p.x < a.x + (p.y - a.y) * (b.x - a.x) / (b.y - a.y))
                    })
            }
            Self::Capsule(a, b, r) => {
                let (dx, dy) = (b.x - a.x, b.y - a.y);
                let extent = dx * dx + dy * dy;
                let t = if extent > 0.0 {
                    (((p.x - a.x) * dx + (p.y - a.y) * dy) / extent).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                (p.x - a.x - dx * t).powi(2) + (p.y - a.y - dy * t).powi(2) <= r * r
            }
        }
    }

    fn bounds(&self) -> Rect {
        let (left, top, right, bottom) = match self {
            Self::Capsule(a, b, r) => (
                a.x.min(b.x) - r,
                a.y.min(b.y) - r,
                a.x.max(b.x) + r,
                a.y.max(b.y) + r,
            ),
            Self::Polygon(points) => points.iter().fold(
                (
                    f64::INFINITY,
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                    f64::NEG_INFINITY,
                ),
                |(l, t, r, b), p| (l.min(p.x), t.min(p.y), r.max(p.x), b.max(p.y)),
            ),
        };
        Rect {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        }
    }
}

fn point(v: &Landmark) -> Point {
    Point {
        x: f64::from(v.x),
        y: f64::from(v.y),
    }
}
fn mix(a: Point, b: Point, t: f64) -> Point {
    Point {
        x: a.x + (b.x - a.x) * t,
        y: a.y + (b.y - a.y) * t,
    }
}
fn distance(a: Point, b: Point) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

const FACE_OVAL: &[usize] = &[
    10, 338, 297, 332, 284, 251, 389, 356, 454, 323, 361, 288, 397, 365, 379, 378, 400, 377, 152,
    148, 176, 149, 150, 136, 172, 58, 132, 93, 234, 127, 162, 21, 54, 103, 67, 109,
];
const LIPS: &[usize] = &[
    61, 185, 40, 39, 37, 0, 267, 269, 270, 409, 291, 375, 321, 405, 314, 17, 84, 181, 91, 146,
];
const LT_EYE: &[usize] = &[
    263, 249, 390, 373, 374, 380, 381, 382, 362, 398, 384, 385, 386, 387, 388, 466,
];
const RT_EYE: &[usize] = &[
    33, 7, 163, 144, 145, 153, 154, 155, 133, 173, 157, 158, 159, 160, 161, 246,
];
const LT_BROW: &[usize] = &[276, 283, 282, 295, 285, 336, 296, 334, 293, 300];
const RT_BROW: &[usize] = &[46, 53, 52, 65, 55, 107, 66, 105, 63, 70];

fn face_shape(subject: &Subject, region: Region) -> Option<Vec<Shape>> {
    if subject.face_landmarks.len() != 478 {
        return None;
    }
    let p = |i: usize| point(&subject.face_landmarks[i]);
    let poly = |ids: &[usize]| Shape::Polygon(ids.iter().map(|&i| p(i)).collect());
    let r = distance(p(33), p(263));
    if r < 2.0 {
        return None;
    }
    Some(match region {
        Region::Face => vec![poly(FACE_OVAL)],
        Region::Lips => vec![poly(LIPS)],
        Region::Eyes => vec![poly(LT_EYE), poly(RT_EYE)],
        Region::Eyebrows => vec![poly(LT_BROW), poly(RT_BROW)],
        Region::Eyelids => vec![
            Shape::Capsule(p(33), p(133), r * 0.11),
            Shape::Capsule(p(263), p(362), r * 0.11),
        ],
        Region::Forehead => vec![poly(&[
            21, 54, 103, 67, 109, 10, 338, 297, 332, 284, 251, 300, 285, 168, 55, 46,
        ])],
        Region::Cheeks => vec![
            poly(&[116, 117, 118, 119, 100, 205, 187, 147, 123]),
            poly(&[345, 346, 347, 348, 329, 425, 411, 376, 352]),
        ],
        Region::Nose => vec![poly(&[
            168, 193, 122, 196, 3, 98, 2, 327, 248, 419, 351, 417,
        ])],
        Region::Chin => vec![poly(&[
            172, 135, 204, 175, 424, 364, 397, 365, 379, 152, 150, 136,
        ])],
        _ => return None,
    })
}

fn pose_point(subject: &Subject, index: usize) -> Option<Point> {
    subject
        .pose_landmarks
        .get(index)
        .filter(|p| p.visibility.unwrap_or(0.0) >= 0.55 && p.presence.unwrap_or(0.0) >= 0.55)
        .map(point)
}

fn sided(region: Region) -> Option<(usize, Region)> {
    use Region::*;
    match region {
        SubjectLeftShoulder => Some((0, SubjectLeftShoulder)),
        SubjectRightShoulder => Some((1, SubjectLeftShoulder)),
        SubjectLeftUpperArm => Some((0, SubjectLeftUpperArm)),
        SubjectRightUpperArm => Some((1, SubjectLeftUpperArm)),
        SubjectLeftForearm => Some((0, SubjectLeftForearm)),
        SubjectRightForearm => Some((1, SubjectLeftForearm)),
        SubjectLeftHand => Some((0, SubjectLeftHand)),
        SubjectRightHand => Some((1, SubjectLeftHand)),
        SubjectLeftThigh => Some((0, SubjectLeftThigh)),
        SubjectRightThigh => Some((1, SubjectLeftThigh)),
        SubjectLeftLowerLeg => Some((0, SubjectLeftLowerLeg)),
        SubjectRightLowerLeg => Some((1, SubjectLeftLowerLeg)),
        SubjectLeftFoot => Some((0, SubjectLeftFoot)),
        SubjectRightFoot => Some((1, SubjectLeftFoot)),
        _ => None,
    }
}

fn pose_shape(subject: &Subject, region: Region, side: Laterality) -> Option<Vec<Shape>> {
    use Region::*;
    let p = |i| pose_point(subject, i);
    let capsule =
        |a: Point, b: Point, scale: f64| Shape::Capsule(a, b, (distance(a, b) * scale).max(1.0));
    if let Some((index, part)) = sided(region) {
        let n = index ^ usize::from(side == Laterality::Swap);
        return Some(vec![match part {
            SubjectLeftShoulder => {
                let shoulder = p(11 + n)?;
                capsule(shoulder, mix(shoulder, p(13 + n)?, 0.25), 0.65)
            }
            SubjectLeftUpperArm => capsule(
                mix(p(11 + n)?, p(13 + n)?, 0.12),
                mix(p(11 + n)?, p(13 + n)?, 0.95),
                0.22,
            ),
            SubjectLeftForearm => capsule(p(13 + n)?, p(15 + n)?, 0.17),
            SubjectLeftHand => {
                let wrist = p(15 + n)?;
                let tips = [17 + n, 19 + n, 21 + n]
                    .into_iter()
                    .filter_map(p)
                    .collect::<Vec<_>>();
                if tips.len() < 2 {
                    return None;
                }
                let mut pts = vec![wrist];
                pts.extend(tips);
                Shape::Polygon(pts)
            }
            SubjectLeftThigh => capsule(p(23 + n)?, p(25 + n)?, 0.27),
            SubjectLeftLowerLeg => capsule(p(25 + n)?, p(27 + n)?, 0.20),
            SubjectLeftFoot => capsule(p(29 + n)?, p(31 + n)?, 0.25),
            _ => unreachable!(),
        }]);
    }
    if region == Ears {
        let width = distance(p(7)?, p(8)?) * 0.085;
        return Some(
            [p(7)?, p(8)?]
                .map(|ear| Shape::Capsule(ear, ear, width))
                .into(),
        );
    }
    let (l, r) = (p(11)?, p(12)?);
    let neck_base = mix(l, r, 0.5);
    let shoulder_width = distance(l, r);
    Some(vec![match region {
        Neck => {
            let jaw = [
                172, 136, 150, 149, 176, 148, 152, 377, 400, 378, 379, 365, 397,
            ];
            let mut points = jaw
                .into_iter()
                .map(|i| subject.face_landmarks.get(i).map(point))
                .collect::<Option<Vec<_>>>()?;
            let chin = point(subject.face_landmarks.get(152)?);
            // Follow the jawline and taper toward the sternal notch along the body
            // axis. The semantic body-skin map trims the hair and garment edges.
            if shoulder_width < 2.0 || distance(chin, neck_base) < shoulder_width * 0.025 {
                return None;
            }
            let end = Point {
                x: neck_base.x + (neck_base.x - chin.x) * 0.25,
                y: neck_base.y + (neck_base.y - chin.y) * 0.25,
            };
            let first = *points.first()?;
            let last = *points.last()?;
            let left_is_l = distance(first, l) < distance(first, r);
            let ends = if left_is_l { [r, l] } else { [l, r] };
            let end_right = mix(end, ends[0], 0.26);
            let end_left = mix(end, ends[1], 0.26);
            if distance(first, last) < shoulder_width * 0.07 {
                return None;
            }
            points.extend([end_right, end_left]);
            Shape::Polygon(points)
        }
        Chest => {
            let end_l = p(23).unwrap_or(Point {
                x: l.x + neck_base.x - p(0)?.x,
                y: l.y + neck_base.y - p(0)?.y,
            });
            let end_r = p(24).unwrap_or(Point {
                x: r.x + neck_base.x - p(0)?.x,
                y: r.y + neck_base.y - p(0)?.y,
            });
            Shape::Polygon(vec![
                mix(l, r, 0.17),
                mix(r, l, 0.17),
                mix(r, end_r, 0.43),
                mix(l, end_l, 0.43),
            ])
        }
        Torso => Shape::Polygon(vec![l, r, p(24)?, p(23)?]),
        Waist => Shape::Polygon(vec![
            mix(l, p(23)?, 0.65),
            mix(r, p(24)?, 0.65),
            p(24)?,
            p(23)?,
        ]),
        Hips => Shape::Polygon(vec![
            mix(l, p(23)?, 0.86),
            mix(r, p(24)?, 0.86),
            mix(p(24)?, p(26)?, 0.2),
            mix(p(23)?, p(25)?, 0.2),
        ]),
        _ => return None,
    }])
}

fn shape(subject: &Subject, region: Region, side: Laterality) -> Option<Vec<Shape>> {
    face_shape(subject, region).or_else(|| pose_shape(subject, region, side))
}

fn region_state(subject: &Subject, region: Region, side: Laterality) -> RegionState {
    if MANUAL.contains(&region) || [Region::Foreground, Region::Background].contains(&region) {
        return RegionState::Unsupported;
    }
    if subject.state == RegionState::NotVisible || subject.state == RegionState::Ambiguous {
        return subject.state;
    }
    if sided(region).is_some() && side == Laterality::Unknown {
        return RegionState::LateralityUnknown;
    }
    if region == Region::Person
        || SEMANTIC.contains(&region)
        || shape(subject, region, side).is_some()
    {
        return RegionState::NeedsReview;
    }
    // Missing evidence does not distinguish an occluded part from a missed detection.
    if subject.pose_landmarks.is_empty() && subject.face_landmarks.is_empty() {
        RegionState::Ambiguous
    } else {
        RegionState::PartiallyVisible
    }
}

fn bounds_contains(rect: Rect, p: Point) -> bool {
    p.x >= rect.x && p.y >= rect.y && p.x < rect.x + rect.width && p.y < rect.y + rect.height
}

struct Plane<'a> {
    grid: &'a EvidenceGrid,
    values: &'a [f32],
}
impl Plane<'_> {
    fn value(&self, x: f64, y: f64, channel: usize) -> f32 {
        self.sample(x, y, |pixel| pixel[channel])
    }

    fn sample(&self, x: f64, y: f64, value: impl Fn(&[f32]) -> f32) -> f32 {
        let (w, h, c) = (
            self.grid.width as usize,
            self.grid.height as usize,
            self.grid.channels as usize,
        );
        let x = (x * w as f64 - 0.5).clamp(0.0, (w - 1) as f64);
        let y = (y * h as f64 - 0.5).clamp(0.0, (h - 1) as f64);
        let (x0, y0) = (x as usize, y as usize);
        let at = |x, y| {
            let start = (y * w + x) * c;
            value(&self.values[start..start + c])
        };
        let lerp = |a: f32, b: f32, t: f64| a + (b - a) * t as f32;
        lerp(
            lerp(at(x0, y0), at((x0 + 1).min(w - 1), y0), x.fract()),
            lerp(
                at(x0, (y0 + 1).min(h - 1)),
                at((x0 + 1).min(w - 1), (y0 + 1).min(h - 1)),
                x.fract(),
            ),
            y.fract(),
        )
    }
}

pub(crate) fn subject_silhouette<'a>(
    project: &Project,
    subject: &'a Subject,
    size: (u32, u32),
) -> Result<impl Fn(Point) -> f32 + Sync + 'a> {
    let values = grid(project, &subject.mask_logits)?;
    Ok(move |p: Point| {
        let plane = Plane {
            grid: &subject.mask_logits,
            values: &values,
        };
        plane.value(p.x / f64::from(size.0), p.y / f64::from(size.1), 0)
    })
}

// The worker stores each score minus its strongest competitor. When face
// or body skin wins, every other stored margin is relative to that winner.
// Compare the combined region against its strongest non-skin competitor
// before interpolating so a face/body seam cannot create a gap in Skin.
fn skin_margin(margins: &[f32]) -> f32 {
    let skin = margins[2].max(margins[3]);
    if skin < 0.0 {
        skin
    } else {
        -margins[0].max(margins[1]).max(margins[4]).max(margins[5])
    }
}

/// Linear transition across coarse signed model margins, without assigning confidence.
fn coverage(signal: f32, width: f32) -> f32 {
    (0.5 + signal / width).clamp(0.0, 1.0)
}

pub(crate) struct RegionResolution {
    pub analysis: Uuid,
    pub input: MaskStage,
    pub values: Vec<f32>,
    pub review: bool,
    pub verified: Option<ResolvedMask>,
}

fn check_analysis(photo: &Photo, analysis: &VisionAnalysis) -> Result<()> {
    if analysis.photo_id != photo.id
        || analysis.source_blake3 != photo.asset_hash
        || analysis.width != photo.source.width
        || analysis.height != photo.source.height
    {
        return Err(invalid("analysis belongs to a different photo source"));
    }
    Ok(())
}

fn model_mask(
    project: &Project,
    analysis: VisionAnalysis,
    subject: Option<(usize, Laterality)>,
    region: Region,
) -> Result<RegionResolution> {
    let (width, height) = (analysis.width, analysis.height);
    resource::check_pixels(width, height, 12)?;
    let shapes = subject
        .and_then(|(i, side)| shape(&analysis.subjects[i], region, side))
        .unwrap_or_default()
        .into_iter()
        .map(|s| (s.bounds(), s))
        .collect::<Vec<_>>();
    let indices: Vec<_> =
        subject.map_or_else(|| (0..analysis.subjects.len()).collect(), |(i, _)| vec![i]);
    let class_ids: &[usize] = match region {
        Region::Background | Region::Foreground => &[0],
        Region::Hair => &[1],
        Region::BodySkin | Region::Neck => &[2],
        Region::FacialSkin => &[3],
        Region::Skin => &[2, 3],
        Region::Clothing => &[4],
        _ => &[],
    };
    let semantics = if class_ids.is_empty() {
        Vec::new()
    } else {
        grid(project, &analysis.semantic_margins)?
    };
    let classes = Plane {
        grid: &analysis.semantic_margins,
        values: &semantics,
    };
    let instances = indices
        .iter()
        .map(|&i| grid(project, &analysis.subjects[i].mask_logits))
        .collect::<Result<Vec<_>>>()?;
    let masks: Vec<_> = indices
        .iter()
        .zip(&instances)
        .map(|(&i, values)| Plane {
            grid: &analysis.subjects[i].mask_logits,
            values,
        })
        .collect();
    let total = width as usize * height as usize;
    let values = (0..total)
        .into_par_iter()
        .map(|i| {
            let p = Point {
                x: (i % width as usize) as f64 + 0.5,
                y: (i / width as usize) as f64 + 0.5,
            };
            if !shapes.is_empty() && !shapes.iter().any(|(r, _)| bounds_contains(*r, p)) {
                return 0.0;
            }
            let (x, y) = (p.x / f64::from(width), p.y / f64::from(height));
            let instance = masks
                .iter()
                .map(|m| coverage(m.value(x, y, 0), 4.0))
                .fold(0.0_f32, f32::max);
            if instance == 0.0 && subject.is_some() {
                return 0.0;
            }
            let class = if region == Region::Skin {
                coverage(classes.sample(x, y, skin_margin), 0.3)
            } else {
                class_ids
                    .iter()
                    .map(|&c| coverage(classes.value(x, y, c), 0.3))
                    .fold(0.0_f32, f32::max)
            };
            match region {
                Region::Background => class.min(1.0 - instance),
                Region::Foreground => (1.0 - class).max(instance),
                Region::Person => instance,
                _ if shapes.is_empty() && !class_ids.is_empty() => instance.min(class),
                _ => {
                    let mut hits = 0_u8;
                    for dx in [-0.25, 0.25] {
                        for dy in [-0.25, 0.25] {
                            let sample = Point {
                                x: p.x + dx,
                                y: p.y + dy,
                            };
                            hits +=
                                u8::from(shapes.iter().any(|(_, shape)| shape.contains(sample)));
                        }
                    }
                    instance
                        .min(f32::from(hits) * 0.25)
                        .min(if class_ids.is_empty() { 1.0 } else { class })
                }
            }
        })
        .collect();
    Ok(RegionResolution {
        analysis: analysis.id,
        input: analysis.input,
        values,
        review: true,
        verified: None,
    })
}

pub(crate) fn resolve_region(
    project: &Project,
    photo: &Photo,
    id: Uuid,
    region: Region,
    accept_proposal: bool,
) -> Result<RegionResolution> {
    let (analysis, index) = subject_in(&project.db, photo.id, id)?;
    check_analysis(photo, &analysis)?;
    if let Some(mask) = region_binding(&project.db, id, region)? {
        let mask = mask_in(&project.db, mask)?;
        check_photo(&mask, photo)?;
        return Ok(RegionResolution {
            analysis: analysis.id,
            input: analysis.input,
            values: load(project, &mask)?,
            review: false,
            verified: Some(mask),
        });
    }
    let side = subject_laterality(&project.db, id)?;
    let state = region_state(&analysis.subjects[index], region, side);
    if !accept_proposal || state != RegionState::NeedsReview {
        return Err(Error::new(
            if state == RegionState::Unsupported {
                ErrorCode::Unsupported
            } else {
                ErrorCode::MaskNeedsReview
            },
            format!(
                "subject {id} region {region:?}: {state:?}; review the evidence or bind a verified source mask"
            ),
        ).region(state));
    }
    let resolved = model_mask(project, analysis, Some((index, side)), region)?;
    if !resolved.values.par_iter().any(|v| *v > 0.0) {
        return Err(Error::new(
            ErrorCode::MaskNeedsReview,
            format!("subject {id} region {region:?} has no visible coverage"),
        )
        .region(RegionState::NotVisible));
    }
    Ok(resolved)
}

pub(crate) fn resolve_scene(
    project: &Project,
    photo: &Photo,
    id: Uuid,
    region: Region,
    accept_proposal: bool,
) -> Result<RegionResolution> {
    let analysis = analysis_in(&project.db, id)?;
    check_analysis(photo, &analysis)?;
    if ![Region::Foreground, Region::Background].contains(&region) {
        return Err(invalid(
            "scene selection supports background and foreground",
        ));
    }
    if !accept_proposal {
        return Err(Error::new(
            ErrorCode::MaskNeedsReview,
            "scene segmentation is a proposal and needs explicit acceptance to resolve",
        ));
    }
    model_mask(project, analysis, None, region)
}

fn inspection(db: &Connection, photo: Uuid, id: Uuid) -> Result<SubjectInspection> {
    let (analysis, index) = subject_in(db, photo, id)?;
    let laterality = subject_laterality(db, id)?;
    let mut statement = db.prepare(
        "SELECT name FROM subject_roles WHERE photo_id=?1 AND subject_id=?2 ORDER BY name",
    )?;
    let roles = statement
        .query_map(params![photo.to_string(), id.to_string()], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let subject = analysis
        .subjects
        .into_iter()
        .nth(index)
        .expect("validated subject index");
    let regions = SEMANTIC
        .iter()
        .chain(ANATOMICAL)
        .chain(MANUAL)
        .copied()
        .map(|region| {
            let verified_mask = region_binding(db, id, region)?;
            let state = if verified_mask.is_some() {
                RegionState::Available
            } else {
                region_state(&subject, region, laterality)
            };
            Ok(RegionAvailability {
                region,
                state,
                verified_mask,
            })
        })
        .collect::<Result<_>>()?;
    Ok(SubjectInspection {
        analysis: analysis.id,
        photo,
        subject,
        laterality,
        roles,
        regions,
    })
}

impl Project {
    pub fn inspect_subject(&self, photo: &str, id: Uuid) -> Result<SubjectInspection> {
        inspection(&self.db, self.photo(photo)?.id, id)
    }

    pub fn bind_subject_role(
        &mut self,
        photo: &str,
        input: BindRole,
        request: Option<&str>,
    ) -> Result<SubjectInspection> {
        validate_role(&input.name)?;
        let key = signature("subjects bind-role", &(photo, &input))?;
        self.mutation(request, &key, |tx| {
            let photo = photo_in(tx, photo)?;
            check_expected(&photo, input.expect_revision)?;
            subject_in(tx, photo.id, input.subject)?;
            tx.execute(
                "INSERT INTO subject_roles(photo_id,name,subject_id) VALUES (?1,?2,?3)
                ON CONFLICT(photo_id,name) DO UPDATE SET subject_id=excluded.subject_id",
                params![photo.id.to_string(), input.name, input.subject.to_string()],
            )?;
            inspection(tx, photo.id, input.subject)
        })
    }

    pub fn correct_subject(
        &mut self,
        photo: &str,
        input: CorrectSubject,
        request: Option<&str>,
    ) -> Result<SubjectInspection> {
        let key = signature("subjects correct-laterality", &(photo, &input))?;
        self.mutation(request, &key, |tx| {
            let photo = photo_in(tx, photo)?;
            check_expected(&photo, input.expect_revision)?;
            subject_in(tx, photo.id, input.subject)?;
            tx.execute(
                "INSERT INTO subject_laterality(subject_id,record) VALUES (?1,?2)
                ON CONFLICT(subject_id) DO UPDATE SET record=excluded.record",
                params![
                    input.subject.to_string(),
                    serde_json::to_string(&input.laterality)?
                ],
            )?;
            inspection(tx, photo.id, input.subject)
        })
    }

    pub fn bind_subject_region(
        &mut self,
        photo: &str,
        input: BindRegion,
        request: Option<&str>,
    ) -> Result<SubjectInspection> {
        if [Region::Background, Region::Foreground].contains(&input.region) {
            return Err(invalid("scene regions cannot be bound to a subject"));
        }
        let key = signature("subjects bind-region", &(photo, &input))?;
        self.mutation(request, &key, |tx| {
            let photo = photo_in(tx, photo)?;
            check_expected(&photo, input.expect_revision)?;
            subject_in(tx, photo.id, input.subject)?;
            if let Some(id) = input.mask {
                let mask = mask_in(tx, id)?;
                check_photo(&mask, &photo)?;
                if mask.nonzero_pixels == 0 {
                    return Err(invalid("verified region mask is empty"));
                }
                tx.execute(
                    "INSERT INTO subject_regions(subject_id,region,mask_id) VALUES (?1,?2,?3)
                    ON CONFLICT(subject_id,region) DO UPDATE SET mask_id=excluded.mask_id",
                    params![
                        input.subject.to_string(),
                        region_key(input.region)?,
                        id.to_string()
                    ],
                )?;
            } else {
                tx.execute(
                    "DELETE FROM subject_regions WHERE subject_id=?1 AND region=?2",
                    params![input.subject.to_string(), region_key(input.region)?],
                )?;
            }
            inspection(tx, photo.id, input.subject)
        })
    }
}

const SUBJECT_COLORS: [[f32; 3]; 6] = [
    [0.05, 0.8, 0.84],
    [0.92, 0.11, 0.12],
    [0.44, 0.89, 0.09],
    [0.86, 0.41, 0.07],
    [0.84, 0.24, 0.75],
    [0.36, 0.55, 0.99],
];

const SUBJECT_NAMES: [&str; 6] = ["cyan", "red", "green", "orange", "magenta", "blue"];
const SEMANTIC_LABELS: [&str; 6] = [
    "background",
    "hair",
    "body skin",
    "facial skin",
    "clothing",
    "other",
];
const SEMANTIC_COLORS: [[f32; 3]; 6] = [
    [0.14, 0.16, 0.24],
    [0.53, 0.11, 0.91],
    [0.91, 0.44, 0.02],
    [0.04, 0.84, 0.36],
    [0.05, 0.47, 0.98],
    [0.94, 0.12, 0.28],
];
const SEMANTIC_COLOR_NAMES: [&str; 6] = ["slate", "violet", "orange", "green", "blue", "red"];

pub(crate) fn evidence_legend(analysis: &VisionAnalysis, semantic: bool) -> Vec<String> {
    if semantic {
        SEMANTIC_COLOR_NAMES
            .iter()
            .zip(SEMANTIC_LABELS)
            .map(|(color, label)| format!("{color} · {label}"))
            .collect()
    } else {
        let mut legend=vec!["Lime points are pose landmarks. Gold points are face landmarks. Hatching marks subject ambiguity.".into()];
        legend.extend(
            analysis
                .subjects
                .iter()
                .enumerate()
                .map(|(i, s)| format!("{} · {}", SUBJECT_NAMES[i % SUBJECT_NAMES.len()], s.id)),
        );
        legend
    }
}

pub(crate) fn draw_semantics(
    project: &Project,
    analysis: &VisionAnalysis,
    raster: &mut crate::color::Raster,
    mapping: &crate::Mapping,
) -> Result<()> {
    let values = grid(project, &analysis.semantic_margins)?;
    let plane = Plane {
        grid: &analysis.semantic_margins,
        values: &values,
    };
    let dx = mapping.source.width / f64::from(raster.width);
    let dy = mapping.source.height / f64::from(raster.height);
    raster
        .pixels
        .par_chunks_mut(raster.width as usize)
        .enumerate()
        .for_each(|(row, pixels)| {
            let y = (mapping.source.y + (row as f64 + 0.5) * dy) / f64::from(analysis.height);
            for (column, pixel) in pixels.iter_mut().enumerate() {
                let x = (mapping.source.x + (column as f64 + 0.5) * dx) / f64::from(analysis.width);
                let (class, margin) = (0..6)
                    .map(|class| (class, plane.value(x, y, class)))
                    .max_by(|(_, a), (_, b)| a.total_cmp(b))
                    .expect("six semantic labels");
                let weight = coverage(margin, 0.3);
                tint_pixel(pixel, SEMANTIC_COLORS[class], weight * 0.38);
            }
        });
    Ok(())
}

pub(crate) fn draw_subjects(
    project: &Project,
    analysis: &VisionAnalysis,
    raster: &mut crate::color::Raster,
    mapping: &crate::Mapping,
) -> Result<()> {
    let full_width = f64::from(analysis.width);
    let full_height = f64::from(analysis.height);
    let width = raster.width as usize;
    let height = raster.height as usize;
    for (i, subject) in analysis.subjects.iter().enumerate() {
        let color = SUBJECT_COLORS[i % SUBJECT_COLORS.len()];
        let data = grid(project, &subject.mask_logits)?;
        let plane = Plane {
            grid: &subject.mask_logits,
            values: &data,
        };
        let dx = mapping.source.width / raster.width as f64;
        let dy = mapping.source.height / raster.height as f64;
        raster
            .pixels
            .par_chunks_mut(width)
            .enumerate()
            .for_each(|(row, pixels)| {
                let y = (mapping.source.y + (row as f64 + 0.5) * dy) / full_height;
                for (column, pixel) in pixels.iter_mut().enumerate() {
                    let x = (mapping.source.x + (column as f64 + 0.5) * dx) / full_width;
                    let opacity = coverage(plane.value(x, y, 0), 4.0) * 0.32;
                    let opacity =
                        if subject.state == RegionState::Ambiguous && (column + row) % 12 < 4 {
                            opacity * 0.28
                        } else {
                            opacity
                        };
                    tint_pixel(pixel, color, opacity);
                }
            });
        if let Some(bounds) = subject.bounds {
            let project_point = |point: Point| Point {
                x: (point.x - mapping.source.x) / dx,
                y: (point.y - mapping.source.y) / dy,
            };
            let a = project_point(Point {
                x: f64::from(bounds.x),
                y: f64::from(bounds.y),
            });
            let b = project_point(Point {
                x: f64::from(bounds.x + bounds.width),
                y: f64::from(bounds.y + bounds.height),
            });
            let (left, right) = (a.x.round() as i64, b.x.round() as i64);
            let (top, bottom) = (a.y.round() as i64, b.y.round() as i64);
            let mut dot = |x: i64, y: i64, c: [f32; 3]| {
                if (0..width as i64).contains(&x) && (0..height as i64).contains(&y) {
                    tint_pixel(&mut raster.pixels[y as usize * width + x as usize], c, 1.0);
                }
            };
            for x in left.max(0)..right.min(width as i64) {
                dot(x, top, color);
                dot(x, bottom, color);
            }
            for y in top.max(0)..bottom.min(height as i64) {
                dot(left, y, color);
                dot(right, y, color);
            }
            let side = subject_laterality(&project.db, subject.id)?;
            let mut side_labels = Vec::new();
            for (is_pose, points) in [
                (false, &subject.face_landmarks),
                (true, &subject.pose_landmarks),
            ] {
                for (index, landmark) in points.iter().enumerate() {
                    if is_pose
                        && (landmark.visibility.unwrap_or(0.0) < 0.55
                            || landmark.presence.unwrap_or(0.0) < 0.55)
                    {
                        continue;
                    }
                    let p = project_point(point(landmark));
                    let (x, y) = (p.x.round() as i64, p.y.round() as i64);
                    let tint = if is_pose {
                        [0.5, 1.0, 0.1]
                    } else {
                        [1.0, 0.62, 0.04]
                    };
                    dot(x, y, tint);
                    dot(x + 1, y, tint);
                    dot(x, y + 1, tint);
                    if is_pose
                        && [11, 12, 13, 14, 15, 16, 23, 24, 25, 26, 27, 28].contains(&index)
                        && side != Laterality::Unknown
                        && x >= 0
                        && y >= 9
                        && x < width as i64
                        && y < height as i64
                    {
                        let left = (index % 2 == 1) != (side == Laterality::Swap);
                        side_labels.push((x as u32, y as u32 - 9, if left { "L" } else { "R" }));
                    }
                }
            }
            for (x, y, text) in side_labels {
                crate::pipeline::label(raster, text, x, y);
            }
            if left >= 0 && top >= 9 && left < width as i64 && top < height as i64 {
                let id = subject.id.simple().to_string();
                let status = if subject.state == RegionState::Ambiguous {
                    "?"
                } else {
                    ""
                };
                crate::pipeline::label(
                    raster,
                    &format!("{}{}", &id[..8], status),
                    left as u32,
                    top as u32 - 9,
                );
            }
        }
    }
    Ok(())
}

fn tint_pixel(pixel: &mut [f32; 4], rgb: [f32; 3], alpha: f32) {
    for c in 0..3 {
        pixel[c] += (rgb[c] * pixel[3] - pixel[c]) * alpha;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combined_skin_has_no_gap_when_body_and_face_skin_compete() {
        let grid = EvidenceGrid {
            width: 2,
            height: 1,
            channels: 6,
            blake3: String::new(),
        };
        let values = [
            -0.6, -0.8, 0.1, -0.1, -0.4, -0.9, -0.6, -0.8, -0.1, 0.1, -0.4, -0.9,
        ];
        let plane = Plane {
            grid: &grid,
            values: &values,
        };
        assert_eq!(plane.value(0.5, 0.5, 2), 0.0);
        assert_eq!(plane.value(0.5, 0.5, 3), 0.0);
        assert_eq!(coverage(plane.sample(0.5, 0.5, skin_margin), 0.3), 1.0);
        assert_eq!(skin_margin(&[-0.6, -0.8, -0.2, -0.1, 0.1, -0.9]), -0.1);
    }

    #[test]
    fn subject_side_requires_confirmation_and_swap_updates_anatomy_independently() {
        let mut pose: Vec<_> = (0..33)
            .map(|_| Landmark {
                x: 0.0,
                y: 0.0,
                z: 0.0,
                visibility: Some(0.0),
                presence: Some(0.0),
            })
            .collect();
        for (i, x, y) in [
            (11, 70.0, 30.0),
            (12, 30.0, 30.0),
            (13, 80.0, 50.0),
            (14, 20.0, 50.0),
        ] {
            pose[i] = Landmark {
                x,
                y,
                z: 0.0,
                visibility: Some(1.0),
                presence: Some(1.0),
            };
        }
        let subject = Subject {
            id: Uuid::new_v4(),
            bounds: None,
            prompt: SubjectPrompt {
                bounds: None,
                positive: vec![],
                negative: vec![],
            },
            detection: DetectionSource::Pose,
            predicted_iou: 0.0,
            decoder_ms: 0,
            mask_logits: EvidenceGrid {
                blake3: String::new(),
                width: 256,
                height: 256,
                channels: 1,
            },
            face_landmarks: vec![],
            pose_landmarks: pose,
            overlaps: vec![],
            state: RegionState::NeedsReview,
        };
        let region = Region::SubjectLeftUpperArm;
        assert_eq!(
            region_state(&subject, region, Laterality::Unknown),
            RegionState::LateralityUnknown
        );
        assert_eq!(
            region_state(&subject, region, Laterality::Model),
            RegionState::NeedsReview
        );
        let model = shape(&subject, region, Laterality::Model).unwrap();
        let corrected = shape(&subject, region, Laterality::Swap).unwrap();
        assert!(model[0].bounds().x > 50.0);
        assert!(corrected[0].bounds().x < 50.0);
        assert!(shape(&subject, Region::SubjectLeftHand, Laterality::Model).is_none());
    }
}
