#pragma once
#include "registration.hpp"
namespace mini {
inline pair<double, double> stats(F a, Mat mask) {
  cv::Scalar mean, sd;
  cv::meanStdDev(a.m, mean, sd, mask);
  return {mean[0], sd[0]};
}
class MaskedSamples {
  vector<float> values;

public:
  MaskedSamples(const F &plane, const Mat &mask) {
    for (int i = 0; i < plane.n(); i++)
      if (mask.ptr<uchar>()[i])
        values.push_back(plane[i]);
    CV_Assert(!values.empty());
  }
  double percentile(double fraction) {
    double k = fraction * (values.size() - 1);
    auto p = values.begin() + int(k);
    nth_element(values.begin(), p, values.end());
    if (k == int(k))
      return *p;
    return *p + (k - int(k)) * (*min_element(p + 1, values.end()) - *p);
  }
  bool below(double fraction, double limit, double peak) {
    return percentile(fraction) < limit &&
           *max_element(values.begin(), values.end()) < peak;
  }
};
inline void checkResolution(const Frame &f, Mat native, Mat candidate,
                            double ratio) {
  if (ratio <= 1 || f.face.span / ratio >= 55)
    return;
  Mat mask = Mat::zeros(candidate.size(), CV_32F);
  f.face.mask(.06).m.copyTo(mask(f.face.box));
  Mat use = resized(mask, native.size(), cv::INTER_LINEAR) > .4;
  int samples = cv::countNonZero(use);
  if (samples < 32)
    return;
  auto a = luma(native), b = luma(resized(candidate, native.size(), area));
  auto g = grad(blur((a + b) * .5, 1));
  auto delta = blur(a - b, 1);
  auto sum = [&](F x) { return cv::mean(x.m, use)[0] * samples; };
  double xx = sum(sq(g.x)) + 1, yy = sum(sq(g.y)) + 1, xy = sum(g.x * g.y),
         u = sum(g.x * delta), v = sum(g.y * delta), det = xx * yy - xy * xy;
  auto error =
      absolute(delta - (g.x * clamp((yy * u - xy * v) / det, -.48, .48) +
                        g.y * clamp((xx * v - xy * u) / det, -.48, .48)));
  if (cv::mean(error.m, use)[0] < 2 &&
      MaskedSamples(error, use).below(.99, 6.5, 11))
    throw Unchanged{"Low-resolution guide agrees with candidate"};
}
struct Focus {
  double radius = 0, strength = 0, agreement = 0;
  Frame matchingView(const Frame &ref) const {
    Frame view = ref;
    if (radius) {
      view.b = gaussian(ref.b, radius);
      view.base = resize(luma(view.b), ref.base.size(), area);
    }
    return view;
  }
};
inline Focus measureFocus(const Frame &f, double ratio) {
  double span = f.face.span, s = f.face.focusScale(),
         factor = max(1., s / 1.25);
  auto a = luma(f.a), b = luma(f.b), z = f.face.mask(.09, 0, 4),
       whole = f.face.mask(.09);
  if (factor > 1) {
    for (auto p : {&a, &b, &z, &whole})
      *p = resize(*p, scaled(p->size(), 1 / factor), area);
    s /= factor;
  }
  Mat use = z.m > .32;
  if (cv::countNonZero(use) < 64)
    return {};
  auto bandwidth = [&](F im, double r) {
    auto energy = [&](double k) {
      auto g = grad(blur(im, hypot(k, r)));
      return sqrt(cv::mean(dot(g, g).m, use)[0] * .5);
    };
    return energy(s) / max(.1, energy(4 * s));
  };
  double target = bandwidth(a, 0);
  if (target >= bandwidth(b, .5 * s))
    return {};
  double lo = 0, hi = 5 * s;
  for (int i = 0; i < 6; i++) {
    double mid = (lo + hi) / 2;
    if (bandwidth(b, mid) > target)
      lo = mid;
    else
      hi = mid;
  }
  double width = (lo + hi) / 2;
  auto x = blur(a, s), y = blur(b, hypot(s, width));
  auto [mx, sx] = stats(x, use);
  auto [my, sy] = stats(y, use);
  double gain = sy / max(1., sx);
  auto local = root(blur(sq(gain * (x - mx) - (y - my)), 3.5 * s));
  Mat full = whole.m > .32;
  if (gain > .65 && gain < 1.55 &&
      MaskedSamples(local, full).below(.98, 1.55, 3.2))
    throw Unchanged{"Guide matches candidate after optical blur"};
  double agreement =
      1 - ramp(MaskedSamples(local, use).percentile(.25), 1.5, 2.6);
  double tiny = 1 - ramp(span / ratio, 52, 66);
  double amount = max({agreement, tiny, ramp(width / s, 1.55, 2.16)});
  if (amount < .08)
    return {};
  return {width * (1 + .12 * tiny) * factor * amount, amount,
          max(agreement, tiny * .7) * (1 - ramp(abs(gain - 1), .03, .15))};
}
inline double refineMotion(const Frame &ref, const Frame &view, V &flow,
                           Focus focus, double ratio) {
  auto a = luma(ref.a), b = luma(ref.b);
  if (focus.agreement > 0) {
    double s = ref.face.focusScale();
    auto observed = blur(a, 1.15 * s);
    for (double r : {6., 5., 4.}) {
      auto predicted =
          blur(warp(b, flow, cubic), hypot(focus.radius, 1.15 * s));
      auto step = Fit(grad(.5 * (observed + predicted)) * float(s),
                      observed - predicted, r * s, 1.25)
                      .step();
      flow = cap(flow + step * (focus.agreement * s * view.region /
                                root(1 + sq(length(step) / 2))),
                 ref.face.span);
      if (focus.agreement <= .85)
        break;
    }
  }
  Mat select = view.region.m > .4;
  if (ratio <= 1 || cv::countNonZero(select) < 64)
    return 0;
  double s = ref.face.detailScale();
  b = warp(b, flow, cubic);
  auto x = blur(a, 6 * s), y = blur(b, 6 * s);
  auto [mx, sx] = stats(x, select);
  auto [my, sy] = stats(y, select);
  double gain = sy / max(1., sx), offset = my - mx * gain;
  if (gain <= .45 || gain >= 2.5)
    return 0;
  double amount =
      ramp(abs(log(gain)), .1, .29) *
      (1 - ramp(stats(x * gain + offset - y, select).second, 1.95, 3.5));
  if (!amount)
    return 0;
  a = blur(a, 2.6 * s) * gain + offset;
  b = blur(b, hypot(2.6 * s, .29 * ratio));
  auto d = a - b;
  auto step =
      Fit(grad(.75 * b + .25 * a), d - .45 * blur(d, 12 * s), 5.4 * s, 3)
          .step();
  flow = flow +
         step * (amount * view.region / root(1 + sq(length(step) / (2 * s))));
  return amount;
}
inline double blocking(Mat native, double ratio, bool relative = false) {
  if (ratio <= 1.2 || min(native.rows, native.cols) < 64)
    return 0;
  auto gray = luma(native(
      Rect(max(0, (native.cols - 1024) / 2), max(0, (native.rows - 1024) / 2),
           min(1024, native.cols), min(1024, native.rows))));
  double evidence = DBL_MAX;
  for (int axis = 0; axis < 2; axis++) {
    Mat plane;
    if (axis)
      cv::transpose(gray.m, plane);
    else
      plane = gray.m;
    vector<double> phase(8);
    int width = (plane.cols - (relative ? 1 : 3)) / 8 * 8;
    for (int y = 0; y < plane.rows; y++) {
      auto row = plane.ptr<float>(y);
      auto diff = [&](int x) { return abs(row[x + 1] - row[x]); };
      for (int x = 0; x < width; x++)
        phase[x % 8] +=
            relative
                ? min(12.f, diff(x))
                : clamp(diff(x + 1) - .5f * (diff(x) + diff(x + 2)), 0.f, 16.f);
    }
    for (auto &p : phase)
      p /= plane.rows * (width / 8);
    double peak = *max_element(phase.begin(), phase.end()), mid = median(phase);
    evidence = min(evidence, relative ? peak / max(.1, mid) : peak - mid);
  }
  if (relative)
    return ramp(evidence, 1.16, 1.25);
  double strength = ramp(evidence, 1.6, 2.25) * ramp(ratio, 1.2, 1.8);
  return strength < .05 ? 0 : strength;
}
inline double nativeAmount(const Frame &view, Mat native, double ratio,
                           double radius, double exposure, double blocks) {
  double amount = ramp(ratio, 1.9, 2.8) * (1 - ramp(radius / ratio, .68, .9));
  if (!amount)
    return 0;
  auto mismatch = absolute(blur(luma(view.a) - luma(view.b), 9 * ratio));
  amount *= ramp(cv::mean(mismatch.m, view.region.m > .4)[0], .75, 1.5);
  double protection = ramp(blocks, .05, .4);
  if (radius > .16 * ratio)
    protection = max(protection, blocking(native, ratio, true) *
                                     ramp(radius / ratio, .16, .28));
  amount *= (1 - exposure) * (1 - protection);
  return amount < .05 ? 0 : amount;
}
struct DetailPolicy {
  bool transfer, lashes;
  double width, ratio, nativeGain;
  F trust;
};
inline DetailPolicy detailPolicy(const Frame &view, Mat native, double ratio,
                                 Focus focus, double exposure, double width,
                                 F trust, F tonal) {
  double blocks = blocking(native, ratio);
  return {focus.strength < 1,
          focus.strength <= .5,
          max(focus.radius ? focus.radius : width, .65 * ratio * blocks),
          ratio,
          nativeAmount(view, native, ratio, focus.radius, exposure, blocks),
          trust * (1 - exposure) * tonal * (1 - focus.strength) *
              (1 - .46 * blocks)};
}
inline void applyNativeGain(const Frame &view, Mat pic, Mat candidate,
                            Mat native, double amount) {
  if (!amount)
    return;
  auto box = view.face.box;
  auto weight = amount * view.face.mask(.15, 0, 4) * view.region;
  double s = max(1.2, view.face.span / 180);
  auto fine = [&](F x) { return x - blur(x, s); };
  auto power = [&](F x) { return root(blur(sq(fine(x)), 3.5 * s) + 1); };
  auto target = luma(native);
  Mat output = candidate.clone();
  for (int i = 0; i < 2; i++) {
    pic.copyTo(output(box));
    auto diff = target - luma(resized(output, native.size(), area));
    F delta(resize(blur(diff, .48) - blur(diff, 4), candidate.size(), cubic)
                .m(box)
                .clone());
    auto before = luma(pic), change = weight * 18 * tanhPlane(delta / 18),
         after = before + change;
    mini::apply(
        pic, change + weight * clip(power(before) / power(after) - 1, 0, .7) *
                          fine(after));
  }
}
} // namespace mini
