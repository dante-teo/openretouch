#pragma once
#include "face.hpp"
#include "model.hpp"
namespace mini {
inline F band(const F &x, double s, double w) {
  return blur(x, s) - blur(x, w);
}
inline F structural(const F &x, double s, double w) {
  auto u = band(x, s, w);
  return map(u / root(blur(sq(u), w) + 36),
             [](float z) { return 32 * atanf(z); });
}
inline double alignment(const Frame &f) {
  auto u = structural(f.guide, 1.25, 7), v = structural(f.base, 1.25, 7);
  auto sum = [](F a) { return cv::sum(a.m)[0]; };
  return sum(u * v * f.mask) /
         max(1., sqrt(sum(f.mask * u * u) * sum(f.mask * v * v)));
}
// Symmetric normal equations shared by alignment, phase and gradient fits.
struct Fit {
  F xx, yy, xy, u, v, det;
  Fit(V g, F diff, double window, float damping, const F *weight = nullptr,
      const V *second = nullptr, const F *other = nullptr) {
    auto moment = [&](F x, F y, F a = {}, F b = {}) {
      auto t = x * y;
      if (weight)
        t = t * (*weight);
      if (second)
        t = t + a * b;
      return blur(t, window);
    };
    V extra = second ? *second : V{};
    F z = other ? *other : F{};
    xx = moment(g.x, g.x, extra.x, extra.x) + damping;
    yy = moment(g.y, g.y, extra.y, extra.y) + damping;
    xy = moment(g.x, g.y, extra.x, extra.y);
    u = moment(g.x, diff, extra.x, z);
    v = moment(g.y, diff, extra.y, z);
    det = xx * yy - xy * xy;
  }
  V step() const { return {(yy * u - xy * v) / det, (xx * v - xy * u) / det}; }
  F explained() const {
    return (u * u * yy + v * v * xx - 2 * xy * u * v) / det;
  }
};
inline V lk(F a, F b) {
  V v;
  for (double s : {2.2, 1.35, .85}) {
    double w = 3.4 * s + 1;
    auto p = structural(a, s, w), q = structural(b, s, w);
    if (!v.x.m.empty())
      q = warp(q, v);
    auto diff = p - q, weight = 1 / root(1 + sq(diff / 18));
    auto step = Fit(grad((p + q) * .5), diff, w, 2, &weight).step();
    auto inc = step / root(1 + sq(length(step) / float(1.3 * s)));
    v = blur(v.x.m.empty() ? inc : v + inc, 1.5 * s);
  }
  return v;
}
inline F offset(F a, F b, float divisor, double s) {
  auto w =
      1 / (1 + sq((gradient(blur(a, .82)) + gradient(blur(b, .82))) / divisor));
  return blur((a - b) * w, s) / blur(w, s);
}
inline void subtract(Frame &f, F local) {
  auto change = resize(local, f.a.size(), cubic);
  Mat a;
  f.a.convertTo(a, CV_32F);
  f.a = a;
  for (int i = 0; i < change.n(); i++)
    f.a.ptr<cv::Vec3f>()[i] -= cv::Vec3f::all(change[i]);
}
inline List cues(F a, F b, Size size) {
  auto v = lk(a, b), cycle = v + warp(lk(b, a), v);
  List planes{v.x, v.y, cycle.x, cycle.y};
  for (double s : {1., 2.4}) {
    auto p = structural(a, s, s * 5), q = structural(b, s, s * 5);
    auto ga = grad(p, s), gb = grad(q, s);
    auto add = [&](F x, F y) {
      planes.insert(planes.end(), {(sq(x) + sq(y)) / 220,
                                   (x + y) * (p - q) / 195, sq(x - y) / 230});
    };
    add(ga.y, gb.y);
    add(ga.x, gb.x);
    planes.insert(planes.end(), {sq(p - warp(q, v)) / 130, sq(p - q) / 190});
  }
  for (auto &x : planes)
    x = clip(resize(x, size, area), -6, 6);
  return planes;
}
inline V select(Frame &f, const Model &model) {
  auto a = f.guide, b = f.base;
  auto ga = gradient(blur(a, .82)), gb = gradient(blur(b, .82));
  auto off = offset(a, b, 9, 3), local = off - blur(off, 10);
  Size size((a.m.cols + 3) / 4, (a.m.rows + 3) / 4);
  auto x = cues(a, b, size), y = cues(a - off, b, size);
  auto flow = [&](const List &input) {
    auto r = model.flow(input, false);
    return V{input[0] + 1.5 * tanhPlane(r[0]),
             input[1] + 1.5 * tanhPlane(r[1])} *
           (2 * map(r[2], sigmoid));
  };
  auto v = flow(x), w = flow(y);
  List attrs{v.x,  v.y,  w.x,  w.y,   w.x - v.x, w.y - v.y, x[2],
             x[3], y[2], y[3], x[10], x[18],     y[10],     y[18]};
  for (auto z : {local / 14, absolute(local) / 14, gradient(off) / 4, ga / 13,
                 gb / 13, (a - b - off) / 22, sq(a - b - off) / 600})
    attrs.push_back(resize(z, size, area));
  auto g = model.selector(attrs)[0];
  subtract(f, blur(resize(g, a.size()), 2.5) * local);
  return blur(resize(v + (w - v) * g, a.size(), cubic), 1.7);
}
inline V phase(F a, F b, V v) {
  auto p = band(a, .76, 2.6), q = band(warp(b, v, cubic), .76, 2.6);
  auto pa = root(blur(sq(p), 3.8) + 1), qa = root(blur(sq(q), 3.8) + 1);
  auto similarity = blur(p * q, 3.8) / (pa * qa);
  p = p * clip(qa / pa, .52, 1.95);
  auto step = Fit(grad((p + q) * .5), p - q, 3.8, .65).step();
  return v + blur(step * (ramp(similarity, .4, .87) /
                          root(1 + sq(length(step) / .72))),
                  1.35) *
                 .84f;
}
inline F suppress(F a, F b) {
  auto x = band(a, .58, 1.38), y = band(b, .58, 1.38), xx = blur(sq(x), 4.25);
  auto residual = [&](F z) {
    auto yy = blur(sq(z), 4.25), xy = blur(x * z, 4.25),
         g = clip(xy / (yy + .001), .35, 2.6);
    return root(clip(xx + g * (g * yy - 2 * xy), 0, FLT_MAX) / (xx + 1));
  };
  auto raw = low(residual(y), residual(blur(y, .98)));
  auto p = band(a, .65, 1.9), q = band(b, .65, 1.9);
  auto k = clip(blur(p * q, 5.2) / (blur(q * q, 5.2) + .01), .35, 2.6),
       d = p - k * q, mse = blur(sq(d), 5.2);
  auto ratio =
      Fit(grad((p + k * q) * .5), d, 5.2, .08).explained() / (mse + .04);
  auto shape = high(ramp(root(mse / (blur(sq(p), 5.2) + 1)), .20, .43),
                    ramp(ratio, .055, .28));
  return blur(ramp(raw, .035, .13) * shape, 2.3);
}
inline F contour(const Frame &f, Mat pic, double s, const Model &m) {
  auto a = luma(f.a), b = luma(pic), x = blur(a, 1.18 * s),
       y = blur(b, 1.18 * s);
  auto energy = [](F z, double w) { return root(blur(sq(z), w) + 1e-5); };
  auto u = x - blur(a, 14 * s), v = y - blur(b, 14 * s), p = energy(u, 14 * s),
       q = energy(v, 14 * s);
  auto diff = u * clip((q + 5) / (p + 5), .63, 1.65) - v;
  auto ma = gradient(x, s), mb = gradient(y, s);
  auto wt = ramp(energy(mb, 2.6 * s), 1.8, 7);
  List inputs{u / 28, v / 28, p / 24, q / 24, ma / 11, mb / 11, diff / 15, wt};
  for (auto z : {a, b})
    inputs.insert(inputs.end(), {band(z, .65 * s, 2.3 * s) / 13,
                                 band(z, 2.3 * s, 5.8 * s) / 18});
  for (auto &z : inputs)
    z = clip(resize(z, scaled(b.size(), 1 / (2 * s)), area), -5, 5);
  auto gate = resize(m.edge(inputs)[0], a.size());
  return f.region * gate * (wt * 36 * tanhPlane(diff / 36));
}
inline V project(const Frame &f, V v, const Model &m) {
  auto c = warp(f.b, v, lanczos);
  double span = f.face.span, s = max(.5, span / 256);
  auto d = blur(
      Fit(grad(blur(luma(c), s * 1.2), s), contour(f, c, s, m), s * 2.3, 10)
          .step(),
      s * 1.75);
  d = d * (float(s) / root(1 + sq(length(d) / 1.9))) * f.region * f.taper(4);
  for (float w : {1.f, .65f}) {
    auto alt = v + d * w;
    if (relax(alt, span, f.region * f.permitted(4)))
      return alt;
  }
  for (float w : {1.f, .65f, .35f, .15f}) {
    auto alt = v + d * w;
    if (valid(alt, span, nullptr, .055))
      return alt;
  }
  return v;
}
} // namespace mini
