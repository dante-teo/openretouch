use super::*;
use crate::retouch::{Brush, BrushPoint, repair};

fn fixture(width: u32, height: u32, f: impl Fn(u32, u32) -> Pixel) -> (Raster, Coverage) {
    let area = Area {
        x: 0,
        y: 0,
        width,
        height,
    };
    let raster = Raster {
        width,
        height,
        pixels: (0..area.len())
            .map(|i| {
                let (x, y) = area.xy(i);
                f(x, y)
            })
            .collect(),
    };
    (
        raster,
        Coverage {
            area,
            weights: vec![1.0; area.len()],
        },
    )
}

fn point(x: f64, y: f64) -> Point {
    Point { x, y }
}

fn stroke(center: Point, radius: f32) -> Stroke {
    Stroke {
        id: Uuid::new_v4(),
        enabled: true,
        strength: 1.0,
        brush: Brush {
            radius,
            hardness: 1.0,
            opacity: 1.0,
            flow: 1.0,
            spacing: 0.25,
        },
        path: vec![BrushPoint {
            point: center,
            pressure: 1.0,
            radius: None,
        }],
    }
}

fn manual(stroke: Stroke, donor: Point) -> RepairStroke {
    RepairStroke {
        stroke,
        donor: Donor::Point {
            point: donor,
            aligned: true,
            rotation_degrees: 0.0,
            scale: 1.0,
        },
    }
}

fn mono(luminance: f32) -> Pixel {
    [luminance, luminance, luminance, 1.0]
}

#[test]
fn screened_healing_recovers_a_lighting_gradient_while_retaining_donor_texture() {
    let clean = |x: u32, y: u32| {
        let lighting = if x < 42 {
            0.34 + 0.007 * (x as f32 - 24.0)
        } else {
            0.24
        };
        mono(
            lighting
                + 0.006
                    * ((x as f32 * std::f32::consts::FRAC_PI_2).cos()
                        + (y as f32 * std::f32::consts::FRAC_PI_2).cos()),
        )
    };
    let (input, mut coverage) = fixture(90, 55, |x, y| {
        if x.abs_diff(24) <= 3 && y.abs_diff(27) <= 3 {
            mono(0.11)
        } else {
            clean(x, y)
        }
    });
    let area = coverage.area;
    let protected = area.index(28, 28).unwrap();
    coverage.weights[protected] = 0.0;
    let entry = manual(stroke(point(24.5, 27.5), 8.0), point(56.5, 27.5));
    let mut legacy = Patch::new(&input, area);
    repair::apply(
        &input,
        &input,
        &mut legacy,
        &coverage,
        std::slice::from_ref(&entry),
        vec![],
        1.0,
        true,
    )
    .unwrap();
    let mut patch = Patch::new(&input, area);
    apply(
        &input,
        &input,
        &mut patch,
        &coverage,
        None,
        &[entry],
        vec![],
        1.0,
        true,
        false,
    );
    assert!(patch.repair_issues.is_empty());
    let error = |patch: &Patch| {
        (0..area.len())
            .filter(|&i| patch.ink[i] >= 0.99)
            .map(|i| {
                let (x, y) = area.xy(i);
                (patch.pixels[i][0] - clean(x, y)[0]).abs()
            })
            .sum::<f32>()
    };
    assert!(
        error(&patch) < 0.18 * error(&legacy),
        "{} vs {}",
        error(&patch),
        error(&legacy)
    );
    assert_eq!(patch.pixels[protected], input.pixels[protected]);
    assert_eq!(patch.ink[protected], 0.0);
    for (i, &w) in patch.ink.iter().enumerate() {
        if w == 0.0 {
            assert_eq!(patch.pixels[i], input.pixels[i]);
        }
    }
}

#[test]
fn automatic_donor_ranking_chooses_the_continuing_structure_and_flags_reuse() {
    let clean = |x: u32| mono(if x % 8 < 4 { 0.38 } else { 0.24 });
    let (input, mut mask) = fixture(104, 71, |x, y| if x < 56 { clean(x) } else { clean(y) });
    let area = mask.area;
    for (i, alpha) in mask.weights.iter_mut().enumerate() {
        let (x, y) = area.xy(i);
        *alpha = f32::from((12..=38).contains(&x) || (64..=88).contains(&x));
        if !(20..=52).contains(&y) {
            *alpha = 0.0;
        }
    }
    let brush = stroke(point(48.5, 36.5), 5.0);
    let (proposals, issue) = automatic(&input, &mask, &brush, 41, &[], &[(point(24.5, 36.5), 9.0)]);
    assert!(issue.is_none(), "{proposals:?}");
    assert!(proposals[0].point.x < 38.5);
    assert!(
        proposals
            .iter()
            .any(|c| c.rejection == Some(DonorRejection::OutsideDonorSelection))
    );
    assert!(
        proposals
            .iter()
            .any(|c| c.rejection == Some(DonorRejection::IncompatibleStructure))
    );
    assert!(proposals.iter().any(|c| {
        c.measurements
            .as_ref()
            .is_some_and(|m| m.overlap_with_used_donor)
    }));
}

#[test]
fn directional_inpaint_recovers_a_visible_line_and_leaves_protected_pixels() {
    let clean = |x| mono(if x == 28 { 0.58 } else { 0.20 });
    let (input, mut coverage) = fixture(56, 57, |x, y| {
        if x.abs_diff(28) <= 2 && y.abs_diff(27) <= 2 {
            mono(0.09)
        } else {
            clean(x)
        }
    });
    let area = coverage.area;
    let protected = area.index(30, 27).unwrap();
    coverage.weights[protected] = 0.0;
    let mut patch = Patch::new(&input, area);
    reconstruct(
        &input,
        &mut patch,
        &coverage,
        &[stroke(point(28.5, 27.5), 4.0)],
        1.0,
    );
    assert!(patch.repair_issues.is_empty());
    assert_eq!(patch.pixels[area.index(28, 27).unwrap()], clean(28));
    assert_eq!(patch.pixels[area.index(27, 27).unwrap()], clean(27));
    assert_eq!(patch.pixels[protected], input.pixels[protected]);
}

#[test]
fn sharp_clone_is_subpixel_accurate_and_respects_every_donor_tap() {
    let (input, mut mask) = fixture(52, 52, |x, _| mono(0.0003 * (x as f32).powi(2)));
    let source = point(15.75, 22.5);
    let value = source_sample(&input, None, source, true).unwrap()[0];
    let expected = 0.0003 * 15.25_f32.powi(2);
    assert!((value - expected).abs() < 1e-7);
    assert!((sample(&input, source)[0] - expected).abs() > 0.00004);

    let target = Coverage {
        area: mask.area,
        weights: mask.weights.clone(),
    };
    let denied = mask.area.index(16, 22).unwrap();
    mask.weights[denied] = 0.0;
    assert_eq!(
        source_sample(&input, Some(&mask), source, true),
        Err(RepairIssueKind::DonorExcluded)
    );
    let mut patch = Patch::new(&input, mask.area);
    let good = manual(stroke(point(28.5, 18.5), 2.0), point(10.5, 10.5));
    let bad = manual(stroke(point(32.5, 28.5), 2.0), source);
    let bad_id = bad.stroke.id;
    apply(
        &input,
        &input,
        &mut patch,
        &target,
        Some(&mask),
        &[good, bad],
        vec![],
        1.0,
        false,
        false,
    );
    assert_eq!(patch.repair_issues.len(), 1);
    assert_eq!(patch.repair_issues[0].stroke_id, bad_id);
    assert_eq!(patch.repair_issues[0].kind, RepairIssueKind::DonorExcluded);
    assert_eq!(
        patch.pixels[mask.area.index(28, 18).unwrap()],
        pixel(&input, 10, 10)
    );
    assert_eq!(
        patch.pixels[mask.area.index(32, 28).unwrap()],
        pixel(&input, 32, 28)
    );
}

#[test]
fn donor_ranking_improves_reconstruction_when_a_closer_texture_is_rotated() {
    let stripe = |offset: i32| {
        mono(if offset.rem_euclid(10) < 4 {
            0.51
        } else {
            0.21
        })
    };
    let (input, mut mask) = fixture(134, 132, |x, y| {
        if x.abs_diff(74) <= 2 && y.abs_diff(65) <= 2 {
            mono(0.08)
        } else if x >= 85 {
            stripe(y as i32 - 65)
        } else {
            stripe(x as i32 - 74)
        }
    });
    let area = mask.area;
    for (i, alpha) in mask.weights.iter_mut().enumerate() {
        let (x, y) = area.xy(i);
        let target = x.abs_diff(74) <= 5 && y.abs_diff(65) <= 5;
        let donors = (x.abs_diff(44) <= 12 || x.abs_diff(94) <= 12) && y.abs_diff(65) <= 12;
        *alpha = f32::from(target || donors);
    }
    let entry = RepairStroke {
        stroke: stroke(point(74.5, 65.5), 5.0),
        donor: Donor::Auto { search_radius: 45 },
    };
    let mut legacy = Patch::new(&input, area);
    let old = repair::apply(
        &input,
        &input,
        &mut legacy,
        &mask,
        std::slice::from_ref(&entry),
        vec![],
        1.0,
        true,
    )
    .unwrap();
    let mut improved = Patch::new(&input, area);
    let new = apply(
        &input,
        &input,
        &mut improved,
        &mask,
        None,
        &[entry],
        vec![],
        1.0,
        true,
        false,
    );
    assert!(improved.repair_issues.is_empty(), "{new:?}");
    assert!(old[0].point.x > 85.0, "{old:?}");
    assert!(
        new.iter()
            .any(|candidate| candidate.selected == Some(true) && candidate.point.x < 70.0)
    );
    let error = |patch: &Patch| {
        (63..=67)
            .map(|y| {
                (72..=76)
                    .map(|x| {
                        (patch.pixels[area.index(x, y).unwrap()][0] - stripe(x as i32 - 74)[0])
                            .abs()
                    })
                    .sum::<f32>()
            })
            .sum::<f32>()
    };
    assert!(error(&improved) < 0.1 * error(&legacy));
}

#[test]
fn strand_donor_prefers_compatible_texture_along_the_path() {
    let stripe = |p: u32| 0.35 + 0.14 * (f64::from(p) * std::f64::consts::TAU / 12.0).cos() as f32;
    let path = [
        (57.5, 54.5, 2.0),
        (67.5, 54.5, 2.4),
        (77.5, 54.5, 2.8),
        (89.5, 54.5, 2.0),
    ];
    let (input, target) = fixture(148, 99, |x, y| {
        if (57..=89).contains(&x) && y.abs_diff(54) <= 1 {
            mono(0.06)
        } else if y < 43 {
            mono(stripe(y))
        } else {
            mono(stripe(x))
        }
    });
    let area = target.area;
    let selection = Coverage {
        area,
        weights: (0..area.len())
            .map(|i| {
                let (x, y) = area.xy(i);
                f32::from(
                    (29..=120).contains(&x) && ((24..=40).contains(&y) || (70..=90).contains(&y)),
                )
            })
            .collect(),
    };
    let mut brush = stroke(point(57.5, 54.5), 2.8);
    brush.path = path
        .into_iter()
        .map(|(x, y, radius)| BrushPoint {
            point: point(x, y),
            pressure: 1.0,
            radius: Some(radius),
        })
        .collect();
    let entry = RepairStroke {
        stroke: brush,
        donor: Donor::Auto { search_radius: 36 },
    };
    let mut patch = Patch::new(&input, area);
    let proposals = apply(
        &input,
        &input,
        &mut patch,
        &target,
        Some(&selection),
        &[entry],
        vec![],
        1.0,
        true,
        true,
    );
    let selected = proposals
        .iter()
        .find(|c| c.selected == Some(true))
        .expect("compatible donor");
    assert!(selected.point.y > 70.0, "{proposals:?}");
    assert!(proposals.iter().any(|c| c.point.y < 43.0 && c.rejection == Some(DonorRejection::IncompatibleStructure)));
    assert!(patch.repair_issues.is_empty());
    let error = |p: &[Pixel]| {
        (60..86)
            .map(|x| (p[area.index(x, 54).unwrap()][0] - stripe(x)).abs())
            .sum::<f32>()
    };
    assert!(error(&patch.pixels) < 0.2 * error(&input.pixels));
}
