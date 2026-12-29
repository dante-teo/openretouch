#pragma once
#include "planes.hpp"
namespace mini {
struct Unchanged {
  const char *reason;
};
inline P center(const Points &a) {
  P s;
  for (auto p : a)
    s += p;
  return s * (1. / a.size());
}
inline void append(Points &a, const Points &b) {
  a.insert(a.end(), b.begin(), b.end());
}
struct Face {
  double span = 0;
  Rect box;
  array<Points, 6> parts;
  Face(array<Points, 9> g, double yaw, double width, Size size) {
    for (auto &a : g)
      for (auto &p : a) {
        p.x *= size.width;
        p.y *= size.height;
        if (!isfinite(p.x) || !isfinite(p.y))
          throw Unchanged{"Invalid landmarks"};
      }
    for (int i : {0, 1, 2, 4})
      if (g[i].size() < 3)
        throw Unchanged{"Incomplete face"};
    for (auto a : g[0])
      for (auto b : g[1])
        span = max(span, cv::norm(a - b));
    if (abs(yaw) > 1.25) {
      if (yaw < 0) {
        g[0] = g[1];
        g[6] = g[7];
      }
      g[1].clear();
      g[7].clear();
      g[8].clear();
      span = width * size.width * .66;
    }
    if (span < 55 || span > min(size.width, size.height) * .9)
      throw Unchanged{"Face too small or cropped"};
    parts[0] = g[0];
    parts[1] = g[1];
    parts[2] = g[2];
    append(parts[2], g[3]);
    parts[3] = g[4];
    append(parts[3], g[5]);
    parts[5] = g[8];
    for (int i : {6, 7})
      if (g[i].size() > 1)
        for (int j = 0; j < 10; j++) {
          double t = (g[i].size() - 1) / 9. * j;
          int k = min(int(t), int(g[i].size()) - 2);
          parts[4].push_back(g[i][k] + (g[i][k + 1] - g[i][k]) * (t - k));
        }
    append(g[0], g[1]);
    auto eyes = center(g[0]), mouth = center(parts[3]), c = (eyes + mouth) * .5;
    if (c.x <= 0 || c.x >= size.width || c.y <= 0 || c.y >= size.height)
      throw Unchanged{"Face center outside guide"};
    double d = cv::norm(eyes - mouth) / span;
    if (d <= .30 || d >= 1.35)
      throw Unchanged{"Inconsistent landmark scale"};
    double half = 1.43 * span;
    box = Rect(cv::Point(cvRound(c.x - half), cvRound(c.y - half)),
               cv::Point(cvRound(c.x + half), cvRound(c.y + half))) &
          Rect({}, size);
    for (auto &a : parts)
      for (auto &p : a)
        p -= P(box.tl());
  }
  F mask(double padding, int start = 0, int end = 6) const {
    Mat combined(box.size(), CV_8U, cv::Scalar(0));
    for (int i = start; i < end; i++) {
      vector<cv::Point> points;
      for (auto p : parts[i])
        points.emplace_back(cvRound(p.x), cvRound(p.y));
      if (points.empty())
        continue;
      auto fill = [&](vector<cv::Point> pts) {
        vector<cv::Point> hull;
        cv::convexHull(pts, hull);
        cv::fillConvexPoly(combined, hull, 1);
      };
      if (i < 4)
        fill(points);
      else if (i == 4 && points.size() == 20) {
        fill({points.begin(), points.begin() + 10});
        fill({points.begin() + 10, points.end()});
      } else if (i == 4 && points.size() > 3)
        fill(points);
      else
        cv::polylines(combined, points, false, 1, 1);
    }
    Mat dist;
    cv::distanceTransform(cv::Scalar(1) - combined, dist, cv::DIST_L2, 5);
    return ramp(1 - F(dist) / float(max(1., span * padding)), 0, 1);
  }
};
struct Frame {
  const Face &face;
  Mat a, b;
  F guide, base, region, mask, dist;
  double scale;
  Frame(Mat original, Mat candidate, const Face &f)
      : face(f), a(original(f.box)), b(candidate(f.box)), scale(128 / f.span) {
    auto s = scaled(b.size(), scale);
    guide = resize(luma(a), s, area);
    base = resize(luma(b), s, area);
    region = clip(f.mask(.195) * 1.15f);
    mask = resize(region, s);
    dist = generate(b.size(), [&](int i) {
      int x = i % b.cols, y = i / b.cols;
      return min({x, y, b.cols - 1 - x, b.rows - 1 - y});
    });
  }
  F taper(int margin = 3) const {
    return map(dist, [&](float d) {
      return clamp((d - margin) /
                       max(10., (margin == 3 ? .11 : .10) * face.span),
                   0., 1.);
    });
  }
  F permitted(int margin = 3) const {
    return zip(dist, region,
               [&](float d, float r) { return float(d > margin && r > 0); });
  }
};
inline bool valid(const V &v, double span, F *bad = nullptr,
                  double limit = .0551) {
  auto s = v.x.size();
  bool ok = true;
  for (int y = 0, i = 0; y < s.height; y++)
    for (int x = 0; x < s.width; x++, i++) {
      int l = i - (x > 0), r = i + (x < s.width - 1), t = i - s.width * (y > 0),
          b = i + s.width * (y < s.height - 1);
      auto dx = [&](const F &f) { return (f[r] - f[l]) / (r - l); };
      auto dy = [&](const F &f) { return (f[b] - f[t]) / ((b - t) / s.width); };
      float det = (1 + dx(v.x)) * (1 + dy(v.y)) - dx(v.y) * dy(v.x);
      float mag = v.x[i] * v.x[i] + v.y[i] * v.y[i];
      if (!isfinite(det) || !isfinite(mag))
        throw runtime_error("Nonfinite sampling grid");
      bool reject =
          det <= .6f || det >= 1.55f || mag > float(pow(limit * span, 2));
      if (bad)
        (*bad)[i] = reject;
      ok &= !reject;
    }
  return ok;
}
inline bool relax(V &v, double span, const F &support) {
  double step = max(1., span / 200);
  F bad(support.size());
  for (int i = 0; i < 4; i++) {
    if (valid(v, span, &bad))
      return true;
    int radius = ceil(step * (2 + i));
    Mat near;
    cv::dilate(bad.m, near, Mat::ones(2 * radius + 1, 2 * radius + 1, CV_8U));
    auto weight = clip(1.3 * blur(F(near), radius * .65)) * clip(support * 8);
    v = v + (blur(v, step * (1 + .4 * i)) - v) * weight;
  }
  return valid(v, span);
}
inline V cap(const V &v, double span, float epsilon = .0001f) {
  return v * clip(float(.055 * span) / (length(v) + epsilon));
}
inline V field(const Frame &f, const V &motion) {
  auto span = f.face.span;
  auto v =
      cap(resize(motion, f.b.size()) / float(f.scale) * f.region, span, 1e-5f) *
      f.taper();
  auto alt = v;
  auto allowed = f.permitted();
  if (relax(alt, span, f.region * allowed))
    return alt;
  for (int i = 0; i < 12; i++) {
    v = v * allowed;
    if (valid(v, span, nullptr, 1e6))
      return v;
    v = blur(v, 1.5) * .92f;
  }
  return v * 0.f;
}
} // namespace mini
