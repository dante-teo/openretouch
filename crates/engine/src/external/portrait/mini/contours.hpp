#pragma once
#include "optics.hpp"
namespace mini {
inline F signal(const Frame &ref, Mat native, Size output) {
  double s = ref.face.detailScale();
  auto raw = luma(ref.a);
  int side = max(native.rows, native.cols);
  if (side > 3072)
    cv::resize(native, native, {}, 3072. / side, 3072. / side, area);
  auto gray = luma(native);
  auto box = ref.face.box;
  auto project = [&](cv::Point p) {
    return cv::Point(cvRound(p.x * (double(native.cols) / output.width)),
                     cvRound(p.y * (double(native.rows) / output.height)));
  };
  Rect r(project(box.tl()), project(box.br()));
  if (r.empty())
    return raw;
  F crop(gray.m(r).clone());
  auto diff = absolute(crop - blur(crop, 1.35));
  double sigma =
      median(vector<float>(diff.data(), diff.data() + diff.n())) / .6745;
  r = Rect(r.tl() - cv::Point(20, 20), r.br() + cv::Point(20, 20)) &
      Rect({}, gray.size());
  Mat input, clean;
  gray.m(r).convertTo(input, CV_8U);
  cv::fastNlMeansDenoising(input, clean, clamp(2.3 * sigma, 2., 12.) * .88, 5,
                           17);
  clean.convertTo(gray.m(r), CV_32F);
  F smooth(resized(gray.m, output, cubic)(box).clone());
  auto delta =
      raw - map(clip(smooth, 0, 255), [](float x) { return nearbyintf(x); });
  return raw - .90 * clip((blur(sq(delta), 6 * s) - 1) / 19) * delta;
}
inline F lowpass(F x, double s) {
  if (s < 6)
    return blur(x, s);
  int step = max(1, int(s / 3.5));
  Size small(max(1, x.m.cols / step), max(1, x.m.rows / step));
  return resize(blur(resize(x, small, area), s / step), x.size(), cubic);
}
struct Renderer {
  F a, weight;
  double s;
  const DetailPolicy &detail;
  const Model &model;
  F correct(F c) const {
    auto small = scaled(a.size(), 1 / (3 * s));
    List attrs;
    auto add = [&](initializer_list<F> values) {
      for (auto &v : values)
        attrs.push_back(resize(clip(v, -6, 6), small, area));
    };
    auto rms = [&](F x, double r) {
      return root(clip(lowpass(sq(x), r * s), 0, FLT_MAX) + .01);
    };
    auto am = lowpass(a, .9 * s), al = lowpass(a, 35 * s),
         bm = lowpass(c, .9 * s), bl = lowpass(c, 35 * s);
    auto aa = rms(am - al, 20), bb = rms(bm - bl, 20);
    auto ratio = clip(root(sq(bb) + 144) / root(sq(aa) + 144), .63, 1.63);
    add({aa / 28, bb / 28, ratio - 1, absolute(al - bl) / 16});
    constexpr double radii[] = {.9, 2.5, 6.4, 15., 35.},
                     windows[] = {4, 4, 6, 10, 17};
    constexpr float levels[] = {5, 8, 12, 18, 24},
                    scales[] = {.08, 1.10, 1.18, 1.20, 1.05};
    List proposals;
    F x = a, y = c, d = a - c, z = d, offset, h;
    for (int i = 0; i < 5; i++) {
      double radius = radii[i] * s, r = windows[i];
      float k = levels[i];
      auto ax = i == 0   ? am
                : i == 4 ? al
                         : lowpass(a, radius),
           by = i == 0   ? bm
                : i == 4 ? bl
                         : lowpass(c, radius),
           dz = lowpass(d, radius);
      auto u = x - ax, v = y - by, change = u * ratio - v;
      auto t = rms(u, r), j = rms(v, r), e = rms(u - v, r);
      add({t / k, j / k, e / k, (sq(t) + sq(j) - sq(e)) / (2 * t * j + .45),
           absolute(change) / k});
      proposals.push_back((.25 * change + .75 * (z - dz)) * scales[i]);
      if (i == 0) {
        h = j / k * k;
        offset = dz;
      }
      if (i == 1)
        h = hypotPlane({h, j / k * k});
      if (i == 3)
        offset = offset - dz;
      x = ax;
      y = by;
      z = dz;
    }
    auto dx = am - bm, base = lowpass(dx, 6 * s);
    add({absolute(base) / 16, rms(dx - base, 6) / 10, rms(base, 15) / 16});
    auto activity = [&](F v) {
      return root(blur(sq(gradient(blur(v, 1.5 * s), 1.45 * s)), 2.65 * s));
    };
    auto e = activity(c), skin = 16 / (16 + sq(e));
    auto mu = blur(offset * skin, 4 * s) / (blur(skin, 4 * s) + .075),
         sd = root(blur(sq(offset - mu), 4 * s) + 1);
    add({e / 6, activity(a) / 6, skin, absolute(mu) / 12, sd / 12,
         absolute(mu) / (sd + 2)});
    auto gates = model.contours(attrs);
    constexpr float gain[] = {1.55, 1.42, 1.28, 1.12, 1};
    auto sum = proposals[0] * gain[0] * resize(gates[0], a.size());
    for (int i = 1; i < 5; i++)
      sum = sum + proposals[i] * gain[i] * resize(gates[i], a.size());
    auto cap = 4 + 120 * h * h / (sq(h) + 65),
         change = cap * tanhPlane(sum / cap);
    auto shade = blur(change * skin, 3.62 * s) / (blur(skin, 3.62 * s) + .09);
    d = weight * (change - resize(gates[5], a.size()) * shade) *
        (1 - resize(gates[6], a.size()) * skin);
    auto budget = 3.8 + 125 * sq(sq(1 - skin));
    d = d / root(root(1 + sq(sq(d / budget))));
    auto before = c - blur(c, 1.4 * s), after = before + d - blur(d, 1.4 * s);
    auto energy = [&](F v) { return blur(sq(v), 3.8 * s) + 1.4; };
    auto restore = weight *
                   clip(root(energy(before) / energy(after)) - 1, 0, .75) *
                   (.65 + resize(gates[7], a.size()));
    return d + restore * (.65 * before + .35 * after);
  }
  void operator()(Mat pic) const {
    if (!detail.transfer)
      return;
    double ratio = detail.ratio;
    double small =
        ratio > 1 ? 1 - ramp(Face::detailSpan * s / ratio, 62, 106) : 0;
    auto c = luma(pic);
    auto d = correct(blur(
        c, max(detail.width, small * .315 * sqrt(max(0., ratio * ratio - 1)))));
    auto power = [&](F x) {
      return blur(sq(gradient(blur(x, 1.1 * s), s)), 3.6 * s) + 4;
    };
    d = d * (1 - .48 * ramp(blur(c, 3 * s), 85, 164) *
                     ramp(root(power(c) / power(a)), 1.15, 1.95));
    if (small > 0) {
      d = (d + small * (blur(d, .475 * ratio) - d)) * (1 + .35 * small);
      double scale = max(.85, 1.28 * s);
      auto p = c - blur(c, scale), q = c + d - blur(c + d, scale);
      auto amount =
          root((blur(sq(p), 4 * s) + 1.4) / (blur(sq(q), 4 * s) + 1.4));
      d = d + small * weight * clip(amount - 1, 0, .8) * (1.60 * q);
      d.m.setTo(0, weight.m <= 0);
    }
    d = d * detail.trust;
    auto floor = generate(pic.size(), [&](int i) {
      auto p = pic.ptr<cv::Vec3b>()[i];
      return min({p[0], p[1], p[2]});
    });
    auto glint =
        ramp(floor, 78, 165) * ramp(floor - blur(floor, 5.5 * s), 2, 33);
    mini::apply(pic, d + glint * (8 * tanhPlane(d / 8) - d));
  }
};
} // namespace mini
