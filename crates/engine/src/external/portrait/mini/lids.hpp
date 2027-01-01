#pragma once
#include "contours.hpp"
namespace mini {
struct Aperture {
  double width = 0, middle = 0, contrast = 0, scatter = 100;
  array<array<float, 112>, 5> traces;
  double floor() const {
    vector<double> vals;
    for (auto s : traces) {
      double dark = *min_element(s.begin() + 41, s.begin() + 71);
      nth_element(s.begin(), s.begin() + 27, s.begin() + 31);
      nth_element(s.end() - 31, s.end() - 4, s.end());
      vals.push_back(dark / max(1.f, min(s[27], s[108])));
    }
    return median(vals);
  }
};
struct Eye {
  P center, axis, down;
  double scale;
  Aperture observe(Mat img) const {
    Mat coords(112, 73, CV_32FC2), pixels;
    for (int y = 0; y < 112; y++)
      for (int x = 0; x < 73; x++) {
        P p = center + ((x - 36) * axis + (y - 56) * down) * scale;
        coords.at<cv::Vec2f>(y, x) = {float(p.x), float(p.y)};
      }
    cv::remap(img, pixels, coords, {}, cubic, cv::BORDER_REFLECT_101);
    auto smooth = blur(luma(pixels), 2);
    Aperture result;
    vector<double> widths, centers, contrasts;
    int index = 0;
    for (int x : {17, 27, 36, 45, 55}) {
      auto &s = result.traces[index++];
      for (int y = 0; y < 112; y++) {
        float sum = 0;
        for (int j = x - 6; j <= x + 6; j++)
          sum += smooth[y * 73 + j];
        s[y] = sum / 13;
      }
      int i = min_element(s.begin() + 39, s.begin() + 73) - s.begin();
      double amp = min(*max_element(s.begin() + 18, s.begin() + i + 1),
                       *max_element(s.begin() + i, s.begin() + 94)) -
                   s[i];
      vector<double> w, m;
      for (double level : {.16, .21, .26, .32}) {
        double cut = s[i] + amp * level;
        int j = i - 1, k = i;
        while (j >= 0 && s[j] <= cut)
          --j;
        while (k < 112 && s[k] <= cut)
          ++k;
        if (j < 0 || k == 112)
          break;
        double a = j + (s[j] - cut) / (s[j] - s[j + 1]),
               b = k - (s[k] - cut) / (s[k] - s[k - 1]);
        w.push_back(b - a);
        m.push_back((a + b) / 2 - 56);
      }
      if (w.size() == 4) {
        widths.push_back(median(w));
        centers.push_back(median(m));
        contrasts.push_back(amp);
      }
    }
    if (widths.size() >= 4) {
      result.width = median(widths);
      result.middle = median(centers);
      result.contrast = median(contrasts);
      for (auto &w : widths)
        w = abs(w - result.width);
      result.scatter = median(widths);
    }
    return result;
  }
};
inline array<double, 3> direction(const Aperture &a, const Aperture &b) {
  double half = clamp((b.width - a.width) / 2, 1., 6.);
  array<double, 3> scores{-1, -1, -1};
  for (int d = -1; d <= 1; d++)
    for (int shift = -11; shift <= 11; shift++) {
      double quality = 0;
      for (int i = 0; i < 5; i++) {
        double x = 0, y = 0, xx = 0, yy = 0, xy = 0;
        for (int j = -26; j <= 26; j++) {
          double pos =
              56 + j + shift +
              d * half * clamp((j - a.middle) * 2 / max(a.width, 4.), -1., 1.);
          int k = int(pos);
          auto &s = b.traces[i];
          double p = a.traces[i][56 + j],
                 q = s[k] + (pos - k) * (s[k + 1] - s[k]);
          x += p;
          y += q;
          xx += p * p;
          yy += q * q;
          xy += p * q;
        }
        quality += (xy - x * y / 53) /
                   sqrt((1 + xx - x * x / 53) * (1 + yy - y * y / 53));
      }
      scores[d + 1] = max(scores[d + 1], quality / 5);
    }
  return scores;
}
inline double confidence(const Aperture &a, const Aperture &b,
                         const Aperture &now) {
  double w = min(b.width, now.width);
  if (w <= 0 || a.width < 4)
    return 0;
  double signal = min({a.contrast, b.contrast, now.contrast});
  double dispersion =
      max({a.scatter / a.width, b.scatter / b.width, now.scatter / now.width});
  double diff = w - a.width;
  double weight = ramp(signal, 32, 72) * ramp(diff, 2, 6) *
                  ramp(diff / w, .12, .31) * (1 - ramp(a.width, 18, 29)) *
                  (1 - ramp(dispersion, .16, .34)) *
                  (1 - ramp(abs(now.middle - a.middle), 5, 9));
  if (!weight)
    return 0;
  auto [opened, shifted, closed] = direction(a, b);
  return weight * ramp(closed - max(opened, shifted), 0, .05) *
         ramp(closed, .40, .72);
}
inline Mat blend(Mat a, Mat b, F weight) {
  Mat out(a.size(), a.type());
  for (int i = 0; i < weight.n(); i++)
    for (int c = 0; c < 3; c++) {
      int j = i * 3 + c;
      out.data[j] =
          cvRound(a.data[j] * (1 - weight[i]) + b.data[j] * weight[i]);
    }
  return out;
}
inline void lashes(Eye eye, const Frame &ref, const Frame &f, Mat pic) {
  auto a = eye.observe(ref.a), b = eye.observe(ref.b);
  double g = a.floor(), score = (1 - ramp(g, .06, .18)) *
                                ramp(b.floor() - g, .01, .055) *
                                ramp(min(a.contrast, b.contrast), 35, 80);
  if (score <= 0)
    return;
  auto q = direction(a, b);
  if (*max_element(q.begin(), q.end()) < .72)
    return;
  double s = eye.scale;
  int radius = ceil(126 * s);
  Rect r = Rect(cvRound(eye.center.x) - radius, cvRound(eye.center.y) - radius,
                2 * radius, 2 * radius) &
           Rect({}, pic.size());
  if (r.empty())
    return;
  auto original = luma(ref.a(r)), now = luma(pic(r));
  auto target = original - blur(original, 32 * s) + blur(now, 32 * s);
  auto diff = blur(target, max(.45, 1.75 * s)) - blur(now, max(.65, 2.7 * s));
  auto change = generate(r.size(), [&](int i) {
    int x = i % r.width + r.x, y = i / r.width + r.y;
    P p = (P(x, y) - eye.center) / s;
    double region = (1 - ramp(abs(p.dot(eye.axis)), 43, 79)) *
                    (1 - ramp(abs(p.dot(eye.down)), 16, 41));
    return region * f.region[y * pic.cols + x] * (.87 * score * 42) *
           tanhf(diff[i] / 42);
  });
  mini::apply(pic(r), change);
}
inline int eyelids(const Frame &ref, const Frame &f, const V &v, Mat preview,
                   Mat &pic, const Renderer &adjust) {
  auto &parts = f.face.parts;
  double span = f.face.span, s = span * .55 / 224;
  if (parts[0].empty() || parts[1].empty())
    return 0;
  P left = center(parts[0]), right = center(parts[1]), axis = right - left;
  if (cv::norm(axis) < .45 * span)
    return 0;
  axis /= cv::norm(axis);
  P down(-axis.y, axis.x);
  int count = 0;
  for (P c : {left, right}) {
    Eye eye{c, axis, down, s};
    auto a = eye.observe(ref.a), b = eye.observe(f.b);
    if (confidence(a, b, b) <= 0)
      continue;
    auto now = eye.observe(preview);
    double certainty = confidence(a, b, now);
    double delta = min(1.15 * (now.width - a.width), 12.) * certainty;
    if (delta * s < .18)
      continue;
    double shift =
        clamp(now.middle - a.middle, -delta / 2, delta / 2) * certainty;
    auto before = eye.observe(pic);
    F u(pic.size()), height(pic.size());
    for (int i = 0; i < u.n(); i++) {
      float x = (i % pic.cols - float(c.x)) / float(s),
            y = (i / pic.cols - float(c.y)) / float(s);
      u[i] = x * float(axis.x) + y * float(axis.y);
      height[i] = x * float(down.x) + y * float(down.y) - float(a.middle) +
                  .0015f * u[i] * u[i];
    }
    auto area = (1 - ramp(absolute(u), 8, 70)) *
                (1 - ramp(absolute(height), 12, 58)) * f.region;
    auto core = clip(height / float(max(6., a.width)) + .5);
    auto sample = [&](double d, V &vec) {
      auto z = float(d * s) * area;
      V extra{z * float(down.x), z * float(down.y)};
      vec = extra + warp(v, extra);
      for (int i = 0; i < area.n(); i++)
        if (area[i] == 0) {
          vec.x[i] = v.x[i];
          vec.y[i] = v.y[i];
        }
      return relax(vec, span, area);
    };
    for (double strength : {1., .85, .7, .5, .3}) {
      V upper, lower;
      if (!sample((shift - delta / 2) * strength, upper) ||
          !sample((shift + delta / 2) * strength, lower))
        continue;
      Mat val =
          blend(warp(f.b, upper, lanczos), warp(f.b, lower, lanczos), core);
      adjust(val);
      Mat updated = blend(pic, val, ramp(area, 0, .1));
      auto after = eye.observe(updated);
      if (after.width < a.width * .65 ||
          abs(after.width - a.width) >= abs(before.width - a.width))
        continue;
      pic = updated;
      count++;
      break;
    }
  }
  if (count && adjust.detail.lashes)
    for (P c : {left, right})
      lashes({c, axis, down, s}, ref, f, pic);
  return count;
}
} // namespace mini
