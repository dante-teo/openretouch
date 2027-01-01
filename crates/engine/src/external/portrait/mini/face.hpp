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
  static constexpr double profileYaw = 1.25;
  static constexpr double profileInset = .035;
  static constexpr double detailSpan = 208;

  double span = 0;
  Rect box;
  P location;
  int profile = 0;
  array<Points, 6> parts;
  double detailScale() const { return max(.5, span / detailSpan); }
  double focusScale() const { return max(.5, span / 155); }

  Face(array<Points, 9> g, double yaw, double width, Size size,
       const Face *ref = nullptr) {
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
    if (abs(yaw) > profileYaw) {
      profile = yaw < 0 ? -1 : 1;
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
    location = c;
    if (d <= .30 || d >= 1.35) {
      bool match = ref && d >= 1.35 && d < 1.6 && abs(yaw) > .55 &&
                   abs(yaw) < profileYaw && !ref->profile &&
                   span > .8 * ref->span && span < 1.2 * ref->span &&
                   d * span < 1.45 * ref->span;
      for (int i = 0; match && i < 4; ++i)
        match = cv::norm(center(parts[i]) - center(ref->parts[i]) -
                         P(ref->box.tl())) < .18 * ref->span;
      if (!match)
        throw Unchanged{"Inconsistent landmark scale"};
      span = ref->span;
    }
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
inline F distanceInside(Mat mask) {
  Mat d;
  cv::distanceTransform(mask, d, cv::DIST_L2, 5);
  return d;
}
inline Mat resizeSilhouette(const Mat &matte, Size size) {
  // The V5 reference rounds vertical samples to bytes before the horizontal
  // pass. Exact 2x reduction instead averages each 2x2 block in one pass.
  bool half = matte.cols == 2 * size.width && matte.rows == 2 * size.height;
  if (half || size.width >= matte.cols || size.height >= matte.rows ||
      matte.cols > 3 * size.width)
    return resized(matte, size, cv::INTER_LINEAR);
  auto rows = resized(matte, {matte.cols, size.height}, cv::INTER_LINEAR_EXACT);
  return resized(rows, size, cv::INTER_LINEAR_EXACT);
}
inline F profileInterior(const Face &ref, const Face &face, Mat matte) {
  if (matte.empty())
    throw Unchanged{"Missing profile silhouette"};
  double low, high;
  cv::minMaxLoc(matte, &low, &high);
  if (low >= 150 || high <= 150)
    throw Unchanged{"Unusable profile silhouette"};
  Mat inside = matte(ref.box) > 150;
  int n = cv::countNonZero(inside);
  if (!n || n == int(inside.total()))
    throw Unchanged{"Missing boundary in profile"};
  auto dist = distanceInside(inside);
  auto c = face.location - P(ref.box.tl());
  cv::Point p(int(c.x), int(c.y));
  if (!Rect({}, dist.size()).contains(p) ||
      dist.m.at<float>(p) <= Face::profileInset * ref.span)
    throw Unchanged{"Profile silhouette misses the face"};
  return ramp(dist / ref.span, Face::profileInset, .135);
}
template <class LoadMatte>
F candidateInterior(const Face &ref, const Face &face, LoadMatte loadMatte) {
  if (cv::norm(face.location - ref.location) > .45 * ref.span)
    throw Unchanged{"Candidate face is not aligned"};
  if (face.profile != ref.profile)
    throw Unchanged{"Inconsistent profile orientation"};
  if (face.profile)
    return profileInterior(ref, face, loadMatte());
  auto jaw = face.parts[5];
  if (jaw.size() < 5)
    throw Unchanged{"Missing candidate contour"};
  auto axis = jaw.front() - jaw.back();
  double across = cv::norm(axis);
  if (across < .65 * face.span)
    throw Unchanged{"Degenerate candidate contour"};
  P up = P(axis.y, -axis.x) / across;
  if ((jaw[jaw.size() / 2] - jaw.front()).dot(up) > 0)
    up = -up;
  jaw.push_back(jaw.back() + up * (face.span * .68));
  jaw.push_back(jaw.front() + up * (face.span * .68));
  vector<cv::Point> polygon;
  for (auto p : jaw)
    polygon.push_back(p + P(face.box.tl() - ref.box.tl()));
  Mat inside = Mat::zeros(ref.box.size(), CV_8U);
  cv::fillPoly(inside, vector<vector<cv::Point>>{polygon}, 1);
  auto dist = distanceInside(inside);
  if (cv::norm(dist.m, cv::NORM_INF) <= .10 * face.span)
    throw Unchanged{"Empty candidate contour"};
  return ramp(dist / face.span, .10, .28);
}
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
inline bool relax(V &v, double span, const F &support, int iterations = 4) {
  double step = max(1., span / 200);
  F bad(support.size());
  for (int i = 0; i < iterations; i++) {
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
