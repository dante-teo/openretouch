use super::mesh::Anchor;

pub(super) const MAX_FINE_FRACTION: f32 = 0.018;
const PATCH_HALF: i32 = 7;
const MIN_CONFIDENCE: f32 = 0.12;

pub(super) type Vector = [f32; 2];

pub(super) fn ramp(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

#[derive(Clone, Copy)]
pub(super) struct Grid {
    pub width: usize,
    pub height: usize,
    pub span: f32,
}

impl Grid {
    pub fn count(self) -> usize {
        self.width * self.height
    }

    pub fn blur(self, mut plane: Vec<f32>, fraction: f32) -> Vec<f32> {
        let radius = (self.span * fraction - 0.5).round().max(1.) as usize;
        let mut tmp = vec![0.; plane.len()];
        for _ in 0..3 {
            for (length, lines, stride, step) in [
                (self.width, self.height, 1, self.width),
                (self.height, self.width, self.width, 1),
            ] {
                for row in 0..lines {
                    let start = row * step;
                    let at = |i: usize| plane[start + i.min(length - 1) * stride] as f64;
                    let mut sum = at(0) * radius as f64 + (0..=radius).map(at).sum::<f64>();
                    for i in 0..length {
                        tmp[start + i * stride] = (sum / (2 * radius + 1) as f64) as f32;
                        sum += at(i + radius + 1) - at(i.saturating_sub(radius));
                    }
                }
                std::mem::swap(&mut plane, &mut tmp);
            }
        }
        plane
    }

    pub fn band(self, y: &[f32], fine: f32, broad: f32) -> Vec<f32> {
        let low = self.blur(y.to_vec(), fine);
        let base = self.blur(y.to_vec(), broad);
        low.into_iter().zip(base).map(|(a, b)| a - b).collect()
    }

    pub fn sample<const N: usize>(self, values: &[[f32; N]], x: f32, y: f32) -> [f32; N] {
        let x = x.clamp(0., (self.width - 1) as f32);
        let y = y.clamp(0., (self.height - 1) as f32);
        let i = y as usize * self.width + x as usize;
        let right = usize::from((x as usize) + 1 < self.width);
        let below = usize::from((y as usize) + 1 < self.height) * self.width;
        let lerp = |a, b, t: f32| a + (b - a) * t;
        std::array::from_fn(|c| {
            let row = |i: usize| lerp(values[i][c], values[i + right][c], x.fract());
            lerp(row(i), row(i + below), y.fract())
        })
    }

    fn patch_step(self) -> i32 {
        (self.span * 0.014).round() as i32
    }

    pub(super) fn patch_radius(self) -> i32 {
        self.patch_step() * PATCH_HALF
    }

    fn correlation(self, a: &[f32], b: &[f32], x: i32, y: i32, dx: i32, dy: i32) -> Option<f32> {
        const SAMPLES: f32 = ((2 * PATCH_HALF + 1) * (2 * PATCH_HALF + 1)) as f32;
        let radius = self.patch_radius();
        let step = self.patch_step();
        if x.min(x + dx) < radius
            || y.min(y + dy) < radius
            || x.max(x + dx) + radius >= self.width as i32
            || y.max(y + dy) + radius >= self.height as i32
        {
            return None;
        }
        let (mut u, mut v, mut uu, mut vv, mut uv) = (0., 0., 0., 0., 0.);
        for j in -PATCH_HALF..=PATCH_HALF {
            let row = (y + j * step) * self.width as i32 + x;
            for k in -PATCH_HALF..=PATCH_HALF {
                let i = row + k * step;
                let (p, q) = (a[i as usize], b[(i + dy * self.width as i32 + dx) as usize]);
                u += p;
                v += q;
                uu += p * p;
                vv += q * q;
                uv += p * q;
            }
        }
        let (aa, bb) = (uu - u * u / SAMPLES, vv - v * v / SAMPLES);
        if aa.min(bb) < SAMPLES * 1.5 || aa.min(bb) < aa.max(bb) * 0.045 {
            return None;
        }
        Some(((uv - u * v / SAMPLES) / (aa * bb).sqrt()).clamp(-1., 1.))
    }

    pub fn correspondence(
        self,
        a: &[f32],
        b: &[f32],
        p: &Anchor,
        [x, y]: [i32; 2],
    ) -> Option<(Vector, f32)> {
        if p.confidence.is_nan() || p.confidence <= MIN_CONFIDENCE {
            return None;
        }
        let score = |dx, dy| self.correlation(a, b, x, y, dx, dy);
        let initial = score(0, 0)?;
        let r = self.span * 0.065;
        let mut best = (initial, [0., 0.], initial);
        for dy in -(r as i32)..=r as i32 {
            for dx in -(r as i32)..=r as i32 {
                let d = (dx as f32).hypot(dy as f32);
                if d > r {
                    continue;
                }
                let Some(c) = score(dx, dy) else { continue };
                let prior = (x as f32 + dx as f32 - p.target[0] as f32)
                    .hypot(y as f32 + dy as f32 - p.target[1] as f32);
                let merit = c - 0.025 * (d / r).powi(2) - 0.012 * (prior / r).powi(2);
                if merit > best.0 && c > initial + 0.004 {
                    best = (merit, [dx as f32, dy as f32], c);
                }
            }
        }
        let (_, mut delta, mut c) = best;
        if delta != [0., 0.] {
            let (u, v) = (x + delta[0] as i32, y + delta[1] as i32);
            let radius = r as i32;
            let mut reverse = c;
            for j in -radius..=radius {
                for i in -radius..=radius {
                    if (i as f32 + delta[0]).hypot(j as f32 + delta[1]) > self.span * 0.018
                        && let Some(s) = self.correlation(b, a, u, v, i, j)
                    {
                        reverse = reverse.max(s);
                    }
                }
            }
            if reverse > c + 0.018 {
                delta = [0.; 2];
                c = initial;
            }
        }
        let confidence = p.confidence * ramp((c - 0.48) / 0.37);
        (confidence > MIN_CONFIDENCE).then_some((delta, confidence))
    }

    pub fn regularize(self, flow: &mut [Vector]) {
        let mut slope = 0f32;
        for (i, &[u, v]) in flow.iter().enumerate() {
            for j in [
                if i % self.width > 0 { i - 1 } else { i },
                if i >= self.width { i - self.width } else { i },
            ] {
                slope = slope.max((u - flow[j][0]).hypot(v - flow[j][1]));
            }
        }
        if slope > 0.48 {
            for [u, v] in flow {
                *u *= 0.48 / slope;
                *v *= 0.48 / slope;
            }
        }
    }

    pub fn refine(self, reference: &[f32], warped: &[f32], mask: &[f32]) -> Vec<Vector> {
        let a = self.band(reference, 0.010, 0.052);
        let b = self.band(warped, 0.010, 0.052);
        let mut tensors: [Vec<f32>; 5] = std::array::from_fn(|_| vec![0.; a.len()]);
        for i in self.width..a.len() - self.width {
            if mask[i] == 0. || i % self.width == 0 || i % self.width == self.width - 1 {
                continue;
            }
            let gradient = |v: &[f32]| {
                [
                    (v[i + 1] - v[i - 1]) * 0.5,
                    (v[i + self.width] - v[i - self.width]) * 0.5,
                ]
            };
            let [ax, ay] = gradient(&a);
            let [bx, by] = gradient(&b);
            let dot = (ax * bx + ay * by).max(0.);
            let weight = mask[i] * dot / (1. + ax.hypot(ay) * bx.hypot(by));
            let (x, y, t) = ((ax + bx) * 0.5, (ay + by) * 0.5, a[i] - b[i]);
            for (plane, value) in tensors.iter_mut().zip([x * x, x * y, y * y, x * t, y * t]) {
                plane[i] = weight * value;
            }
        }
        let [xx, xy, yy, xt, yt] = tensors.map(|v| self.blur(v, 0.032));
        let limit = self.span * MAX_FINE_FRACTION;
        let mut flow = [vec![0.; a.len()], vec![0.; a.len()]];
        for i in 0..a.len() {
            let (x, y, z) = (xx[i] + 1.5, xy[i], yy[i] + 1.5);
            let det = x * z - y * y;
            let u = (xt[i] * z - yt[i] * y) / det;
            let v = (yt[i] * x - xt[i] * y) / det;
            let weight = mask[i] * limit / limit.hypot(u.hypot(v));
            flow[0][i] = weight * u;
            flow[1][i] = weight * v;
        }
        let [u, v] = flow.map(|v| self.blur(v, 0.015));
        u.into_iter().zip(v).map(|(x, y)| [x, y]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflicting_vectors_keep_the_sampling_grid_oriented() {
        let grid = Grid {
            width: 2,
            height: 2,
            span: 160.,
        };
        let mut flow = [[5., 2.], [-5., -5.], [4., -2.], [-4., 3.]];
        grid.regularize(&mut flow);
        for [x, y] in [[0., 0.], [0., 1.], [1., 0.], [1., 1.]] {
            let [l, r] = [0., 1.].map(|u| grid.sample(&flow, u, y));
            let [t, b] = [0., 1.].map(|v| grid.sample(&flow, x, v));
            let det = (1. + r[0] - l[0]) * (1. + b[1] - t[1]) - (r[1] - l[1]) * (b[0] - t[0]);
            assert!(det > 0.);
        }
    }
}
