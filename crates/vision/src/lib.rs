#[cfg_attr(feature = "analysis", derive(serde::Deserialize, serde::Serialize))]
pub struct Prompt {
    pub bounds: Option<[f32; 4]>,
    pub positive: Vec<[f32; 2]>,
    pub negative: Vec<[f32; 2]>,
}

impl Prompt {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        self.bounds
            .is_some_and(|[x0, y0, x1, y1]| (x0..=x1).contains(&x) && (y0..=y1).contains(&y))
    }
}

pub const MASK_EDGE: usize = 256;

pub fn auto_box(points: impl Iterator<Item = [f32; 2]>, padding: f32) -> Option<Prompt> {
    let [mut x0, mut y0, mut x1, mut y1] = [1.0_f32, 1.0, 0.0, 0.0];
    for [x, y] in points {
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    if x1 - x0 < 0.01 || y1 - y0 < 0.01 {
        return None;
    }
    let (wx, wy) = ((x1 - x0) * padding, (y1 - y0) * padding);
    Some(Prompt {
        bounds: Some([
            (x0 - wx).max(0.0),
            (y0 - wy).max(0.0),
            (x1 + wx).min(1.0),
            (y1 + wy).min(1.0),
        ]),
        positive: vec![],
        negative: vec![],
    })
}

pub fn semantic_prompts(values: &[f32], existing: &[&Prompt]) -> Vec<Prompt> {
    let mut foreground: Vec<bool> = values
        .as_chunks::<6>()
        .0
        .iter()
        .map(|classes| classes[1..5].iter().any(|&score| score >= 0.15))
        .collect();
    let mut proposals = Vec::new();
    let mut pending = Vec::new();
    for start in 0..foreground.len() {
        if !foreground[start] {
            continue;
        }
        pending.clear();
        pending.push(start);
        foreground[start] = false;
        let mut i = 0;
        let mut overlaps = 0;
        while i < pending.len() {
            let at = pending[i];
            let (x, y) = (at % MASK_EDGE, at / MASK_EDGE);
            let xy = [
                (x as f32 + 0.5) / MASK_EDGE as f32,
                (y as f32 + 0.5) / MASK_EDGE as f32,
            ];
            overlaps += usize::from(existing.iter().any(|p| p.contains(xy[0], xy[1])));
            for next in [
                (x > 0).then(|| at - 1),
                (x + 1 < MASK_EDGE).then(|| at + 1),
                (y > 0).then(|| at - MASK_EDGE),
                (y + 1 < MASK_EDGE).then(|| at + MASK_EDGE),
            ]
            .into_iter()
            .flatten()
            {
                if foreground[next] {
                    foreground[next] = false;
                    pending.push(next);
                }
            }
            i += 1;
        }
        if pending.len() >= 950
            && overlaps * 3 < pending.len()
            && let Some(p) = auto_box(
                pending.iter().map(|&at| {
                    [
                        (at % MASK_EDGE) as f32 / MASK_EDGE as f32,
                        (at / MASK_EDGE) as f32 / MASK_EDGE as f32,
                    ]
                }),
                0.15,
            )
        {
            proposals.push((pending.len(), p));
        }
    }
    proposals.sort_by_key(|proposal| std::cmp::Reverse(proposal.0));
    proposals
        .into_iter()
        .take(12_usize.saturating_sub(existing.len()))
        .map(|(_, p)| p)
        .collect()
}

pub fn candidate(
    scores: &[f32],
    logits: &[f32],
    prompt: &Prompt,
    coarse_evidence: Option<&[f32]>,
) -> usize {
    let best = scores
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.total_cmp(b))
        .expect("validated candidates")
        .0;
    let (Some(values), Some([left, top, right, bottom])) = (coarse_evidence, prompt.bounds) else {
        return best;
    };
    let reference: Vec<_> = values
        .as_chunks::<6>()
        .0
        .iter()
        .enumerate()
        .map(|(i, cls)| {
            let (x, y) = (
                ((i % MASK_EDGE) as f32 + 0.5) / MASK_EDGE as f32,
                ((i / MASK_EDGE) as f32 + 0.5) / MASK_EDGE as f32,
            );
            (left..=right).contains(&x)
                && (top..=bottom).contains(&y)
                && cls[1..5].iter().any(|&v| v >= 0.15)
        })
        .collect();
    if reference.iter().filter(|&&v| v).count() < 950 {
        return best;
    }
    let mut ranked = [0.0; 3];
    for (i, mask) in logits
        .as_chunks::<{ MASK_EDGE * MASK_EDGE }>()
        .0
        .iter()
        .enumerate()
    {
        let (mut common, mut union) = (0_u32, 0_u32);
        for (&prediction, &expected) in mask.iter().zip(&reference) {
            let inside = prediction > 0.0;
            common += u32::from(inside && expected);
            union += u32::from(inside || expected);
        }
        ranked[i] = common as f32 / union as f32;
    }
    if ranked[best] >= 0.45 {
        return best;
    }
    (0..scores.len())
        .max_by(|&a, &b| (ranked[a] + 0.2 * scores[a]).total_cmp(&(ranked[b] + 0.2 * scores[b])))
        .expect("validated candidates")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separated_human_class_components_add_only_uncovered_prompts() {
        let mut values = vec![-1.0; 256 * 256 * 6];
        for y in 80..170 {
            for x in (20..60).chain(140..190) {
                values[(y * 256 + x) * 6 + 4] = 1.0;
            }
        }
        let existing = [&Prompt {
            bounds: Some([0.05, 0.25, 0.27, 0.75]),
            positive: vec![],
            negative: vec![],
        }];
        let result = semantic_prompts(&values, &existing);
        assert_eq!(result.len(), 1);
        assert!(result[0].bounds.unwrap()[0] > 0.5);
    }

    #[test]
    fn semantic_evidence_recovers_a_low_agreement_automatic_candidate() {
        let n = MASK_EDGE * MASK_EDGE;
        let mut coarse = vec![-1.0; n * 6];
        let mut logits = vec![-1.0; n * 3];
        for y in 50..100 {
            for x in 80..145 {
                let i = y * MASK_EDGE + x;
                coarse[i * 6 + 4] = 1.0;
                logits[i + n] = 1.0;
            }
        }
        let prompt = Prompt {
            bounds: Some([0.0, 0.0, 1.0, 1.0]),
            positive: vec![],
            negative: vec![],
        };
        assert_eq!(
            candidate(&[0.99, 0.75, 0.3], &logits, &prompt, Some(&coarse)),
            1
        );
        assert_eq!(candidate(&[0.99, 0.75, 0.3], &logits, &prompt, None), 0);
    }
}
