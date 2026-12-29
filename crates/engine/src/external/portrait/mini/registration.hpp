#pragma once
#include "flow.hpp"
namespace mini {
inline F calibrate(Frame &f, double ratio, const Model &m,
                   double &width) {
  auto a = f.guide, b = f.base;
  List attrs;
  for (auto [s, r] : {pair{.62, 4.}, pair{1.35, 6.8}, pair{2.52, 10.7}}) {
    auto x = band(a, s, s * 2.8), y = band(b, s, s * 2.8);
    auto xx = blur(sq(x), r), yy = blur(sq(y), r), xy = blur(x * y, r);
    auto k = clip(root((xx + 1) / (yy + 1)), .3, 3), diff = x - k * y;
    Fit fit(grad((x + k * y) * .5, s), diff, r, .23);
    auto d = fit.step();
    auto ex = d.x * fit.u + d.y * fit.v, err = blur(sq(diff), r);
    attrs.insert(attrs.end(),
                 {root(xx) / 9, root(yy) / 9, xy / root((xx + .1) * (yy + .1)),
                  k - 1, root(err / (xx + 1)), ex / (err + .1), hypotPlane(d),
                  root(clip(err - ex, 0, FLT_MAX)) / 4});
  }
  for (auto z : {a, b})
    attrs.push_back(root(blur(sq(z - blur(z, .68)), 5)) / 3);
  for (auto &z : attrs)
    z = clip(z, -5, 5);
  auto out = m.evidence(attrs);
  auto prob = sq(out[0]);
  double total = max(1., cv::sum(f.mask.m)[0]);
  double strength = cv::sum((prob * f.mask).m)[0] / total,
         level = cv::sum((out[1] * 2.6 * f.mask).m)[0] / total;
  auto response = float(.55 * strength) + .45 * blur(prob, 10);
  auto confidence =
      1 - float(ramp(level, .12, .54)) * (1 - ramp(response, .015, .054));
  double radius = sqrt(max(0., level * level - .39 * .39)) * f.face.span / 128;
  width = min(radius, sqrt(max(0., ratio * ratio - 1)) * .65) *
          (1 - ramp(strength, .16, .44));
  if (width > .26) {
    f.b = gaussian(f.b, width);
    f.base = resize(luma(f.b), b.size(), area);
  }
  return resize(blur(confidence, 1.8), f.b.size());
}
inline V velocity(F a, F b, const Model &m) {
  List attrs;
  vector<V> vectors;
  for (auto [s, r] : {pair{.72, 1.55}, pair{1.38, 3.30}}) {
    auto x = blur(a, s), y = blur(b, s);
    auto p = x - blur(x, 4.8 * s), q = y - blur(y, 4.8 * s);
    auto u = grad(x), v = grad(y);
    auto aa = blur(dot(u, u), r), bb = blur(dot(v, v), r),
         ab = blur(dot(u, v), r);
    auto ratio = clip(root((bb + 4) / (aa + 4)), .42, 2.4),
         corr = ab / root((aa + .85) * (bb + .85));
    auto delta = p * ratio - q;
    auto jac = (u * ratio + v) * .5f;
    auto step = [&](Fit fit, F total) {
      auto d = fit.step();
      auto score = (fit.u * d.x + fit.v * d.y) / (blur(total, r) + 1.6);
      return pair{d / root(1 + sq(length(d) / float(2.8 * s))), score};
    };
    auto [d, ds] = step(Fit(jac, delta, r, 1.4), sq(delta));
    auto h = grad(jac.y) * float(s);
    auto z = (u * ratio - v) * float(s);
    auto [g, gs] =
        step(Fit(grad(jac.x) * float(s), z.x, r, 1.4, nullptr, &h, &z.y),
             sq(z.x) + sq(z.y));
    vectors.insert(vectors.end(), {d, g});
    auto mag = root(blur(sq(delta), r) + 1);
    attrs.insert(attrs.end(),
                 {root(aa) / 12, root(bb) / 12, corr, ratio - 1, length(d),
                  length(g), ds, gs, length(d - g), mag / 12,
                  blur(delta, r) / mag, absolute(delta) / 12});
  }
  for (auto &x : attrs)
    x = clip(x, -5, 5);
  auto gates = m.registration(attrs, false);
  V sum;
  for (int i = 0; i < 4; i++) {
    auto step = vectors[i] * (tanhPlane(gates[i]) * 1.35);
    sum = i ? sum + step : step;
  }
  return blur(sum, 1.08);
}
inline V compose(const Frame &ref, const Frame &f, V field, const Model &m) {
  double span = f.face.span, k = 208 / span;
  auto scalar = [&](Mat x) {
    return resize(luma(x), scaled(x.size(), k), k < 1 ? area : cubic);
  };
  auto a = scalar(ref.a), b = scalar(warp(f.b, field, lanczos));
  auto d = velocity(a, b, m);
  auto step = velocity(a, warp(b, d, cubic), m);
  auto weight = f.taper() * f.region;
  auto shift =
      resize(step + warp(d, step), f.b.size(), cubic) / float(k) * weight;
  for (float frac : {1.f, .68f, .4f, .2f}) {
    auto move = shift * frac;
    auto alt = cap(warp(field, move) + move, span) *
               map(weight, [](float x) { return float(x > 0); });
    if (relax(alt, span, weight))
      return alt;
  }
  return field;
}
inline pair<V, F> stabilize(const Frame &f, V field) {
  double span = f.face.span;
  if (f.face.parts[5].empty())
    return {field, F(Mat(f.b.size(), CV_32F, cv::Scalar(1)))};
  auto core = ramp(f.face.mask(.19, 0, 5), .025, .9);
  auto moments = [&](Mat image) {
    auto d = grad(blur(luma(image), span * .006), span / 200);
    double s = .024 * span;
    return array<F, 4>{blur(sq(d.x), s), blur(sq(d.y), s), blur(d.x * d.y, s),
                       hypotPlane(d)};
  };
  auto [xx, yy, xy, g] = moments(f.b);
  auto [aa, bb, ab, _] = moments(f.a);
  auto coherence = hypotPlane({xx - yy, 2 * xy}) / (xx + yy + 1);
  auto direction =
      ((xx - yy) * (aa - bb) + 4 * xy * ab) / ((aa + bb + 1) * (xx + yy + 1));
  auto alpha =
      (1 - core) * ramp(coherence, .25, .73) * (1 - ramp(direction, .2, .9));
  auto weight = clip(g, 0, 24) * f.face.mask(.19, 5) + .62;
  double r = .041 * span;
  auto pooled = blur(field * weight, r) / (blur(weight, r) + .025);
  pooled = cap(pooled * (f.taper() * ramp(f.region, 0, .66)), span);
  auto permitted = f.permitted();
  auto alt = (field - (field - pooled) * alpha) * permitted;
  return {relax(alt, span, permitted) ? alt : field, 1 - alpha};
}
inline pair<V, F> registration(const Frame &ref, Frame &f, double ratio,
                               const Model &m, double &width) {
  auto gate = calibrate(f, ratio, m, width);
  auto off = offset(f.guide, warp(f.base, lk(f.guide, f.base)), 12, 2.8);
  auto h = off - blur(off, 14), change = h * (sq(h) / (sq(h) + 64));
  f.guide = f.guide - change;
  subtract(f, change);
  auto motion = phase(f.guide, f.base, select(f, m));
  f.region = f.region * resize(suppress(f.guide, f.base), f.b.size()) * gate;
  auto v = compose(ref, f, project(f, field(f, motion), m), m);
  f.b = ref.b;
  return stabilize(f, v);
}
} // namespace mini
