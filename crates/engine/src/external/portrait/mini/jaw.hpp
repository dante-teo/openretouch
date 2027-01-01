#pragma once
#include "face.hpp"
namespace mini {
using XY = cv::Point2f;
using Curve = vector<XY>;
template <class T>
vector<T> smoothLine(const vector<T> &line, double sigma, int window = 0) {
  vector<T> out(line.size());
  cv::GaussianBlur(Mat(line).reshape(1), Mat(out).reshape(1), {1, window},
                   sigma, sigma, cv::BORDER_REPLICATE);
  return out;
}
struct Arc {
  vector<double> length{0};
  double span, step;
  template <class T>
  Arc(const vector<cv::Point_<T>> &p, double span, int samples)
      : span(span), step(span / samples) {
    T total = 0;
    for (size_t i = 1; i < p.size(); i++) {
      auto d = p[i] - p[i - 1];
      total += sqrt(d.dot(d));
      length.push_back(total);
    }
  }
  template <class T> auto uniform(const vector<T> &v) const {
    vector<conditional_t<is_same_v<T, P>, XY, T>> out;
    if (length.back() <= .4 * span || length.back() >= 10 * span)
      return out;
    for (size_t i = 0; i * step < length.back(); ++i) {
      double t = i * step;
      auto j = upper_bound(length.begin(), length.end(), t) - length.begin();
      double a = (t - length[j - 1]) / (length[j] - length[j - 1]);
      if constexpr (is_same_v<T, XY> || is_same_v<T, P>)
        out.emplace_back(P(v[j - 1]) * (1 - a) + P(v[j]) * a);
      else
        out.push_back(v[j - 1] * (1 - a) + v[j] * a);
    }
    return out;
  }
};
inline Curve normals(const Curve &line, bool resampled = false) {
  Curve out;
  for (int i = 0; i < int(line.size()); i++) {
    auto d = line[min(i + 1, int(line.size()) - 1)] - line[max(i - 1, 0)];
    if (i && i + 1 < int(line.size()))
      d *= .5f;
    float scale =
        resampled ? max(.02f, sqrtf(d.dot(d))) : max(.0001f, hypotf(d.x, d.y));
    out.emplace_back(d.y / scale, -d.x / scale);
  }
  return out;
}
inline Curve sampleField(const V &v, const Curve &path) {
  Mat x, y;
  cv::remap(v.x.m, x, Mat(path), {}, cv::INTER_LINEAR);
  cv::remap(v.y.m, y, Mat(path), {}, cv::INTER_LINEAR);
  Curve out;
  for (int i = 0; i < x.rows; i++)
    out.emplace_back(x.at<float>(i), y.at<float>(i));
  return out;
}
struct Jaw {
  double span;
  Curve line, axis;
  Jaw(const Face &face) : span(face.span) {
    const auto &points = face.parts[5];
    line = Arc(points, span, 150).uniform(points);
    if (line.empty())
      return;
    line = smoothLine(line, 5.4, 35);
    axis = normals(line);
  }
  Mat steps(Mat image, const vector<float> &offsets, float radius) const {
    auto sample = [&](float distance) {
      Mat grid(line.size(), offsets.size(), CV_32FC2), result;
      for (int i = 0; i < grid.rows; i++)
        for (int j = 0; j < grid.cols; j++)
          grid.at<XY>(i, j) =
              line[i] + axis[i] * offsets[j] + axis[i] * distance;
      cv::remap(image, result, grid, {}, cv::INTER_LINEAR,
                cv::BORDER_REPLICATE);
      result.convertTo(result, CV_32F);
      return result;
    };
    Mat delta = sample(radius) - sample(-radius);
    return delta;
  }
  struct Edge {
    float offset = 0, contrast = 0;
    cv::Vec3f color{};
  };
  vector<Edge> edge(Mat image) const {
    vector<float> offsets;
    for (int i = -59; i <= 59; i++)
      offsets.push_back(float(.145 * i / 59) * float(span));
    double sigma = max(1.25, .008 * span);
    auto delta = steps(gaussian(image, sigma), offsets, sigma);
    vector<Edge> result(line.size());
    for (int i = 0; i < delta.rows; i++) {
      double best = -1;
      for (int j = 0; j < delta.cols; j++) {
        auto c = delta.at<cv::Vec3f>(i, j);
        float contrast = sqrtf(c.dot(c)) / sqrtf(3);
        double score =
            min(contrast, 60.f) * exp(-.5 * pow(offsets[j] / (.074 * span), 2));
        if (score > best) {
          best = score;
          result[i] = {offsets[j], contrast, c};
        }
      }
    }
    return result;
  }
  V update(const Frame &f, V motion) const {
    if (line.empty())
      return motion * 0;
    auto a = edge(f.a), b = edge(f.b);
    vector<float> target, weight, weighted;
    Curve center;
    for (size_t i = 0; i < line.size(); i++) {
      auto u = a[i].color, v = b[i].color;
      double angle = u.dot(v) / (cv::norm(u) * cv::norm(v) + .5);
      float d = b[i].offset - a[i].offset;
      float w = ramp(min(a[i].contrast, b[i].contrast), 4, 18) *
                (.5 + .5 * ramp(angle, -.3, .45)) *
                (1 - ramp(abs(d) / span, .055, .085));
      target.push_back(d);
      weight.push_back(w);
      weighted.push_back(w * d);
      center.push_back(line[i] + axis[i] * a[i].offset);
    }
    auto mean = smoothLine(weighted, 12, 85),
         total = smoothLine(weight, 12, 85);
    auto predicted = sampleField(motion, center);
    float factor = 90 / span;
    Mat buf = Mat::zeros(scaled(f.b.size(), factor), CV_32FC3);
    for (size_t i = 0; i < line.size(); i++) {
      cv::Point p = center[i] * factor;
      if (!Rect({}, buf.size()).contains(p))
        continue;
      float mu = mean[i] / (total[i] + .015f);
      float w = weight[i] / (1 + pow((target[i] - mu) / (.012 * span), 2));
      auto delta = axis[i] * (target[i] - axis[i].dot(predicted[i]));
      buf.at<cv::Vec3f>(p) += cv::Vec3f(delta.x, delta.y, 1) * w;
    }
    vector<Mat> moments;
    cv::split(gaussian(buf, 7.65), moments);
    double k = 7.65 * sqrt(2 * CV_PI) * 90 / 150;
    auto correction = [&](int i) {
      return generate(buf.size(), [&](int j) {
        return moments[i].ptr<float>()[j] * k /
               (moments[2].ptr<float>()[j] * k + .075);
      });
    };
    auto spread = resize(V{correction(0), correction(1)}, f.b.size(), cubic);
    return spread * ramp(mismatch(f, motion, .045), 2, 9);
  }
  F mismatch(const Frame &f, V field, double radius) const {
    return root(blur(sq(blur(luma(f.a) - warp(luma(f.b), field), .018 * span)),
                     radius * span));
  }
  V fair(const Frame &f, V field) const;
  pair<V, F> motion(const Frame &f, V flow, F jaw) const;
};
// Trace one continuous edge along the jaw, penalizing sudden changes of slope.
inline V Jaw::fair(const Frame &f, V field) const {
  if (line.empty())
    return field;
  double sigma = max(.75, span / 270), step = span / 520;
  vector<float> offsets;
  for (int i = -65; i <= 65; i++)
    offsets.push_back(i * float(step));
  Mat soft;
  f.b.convertTo(soft, CV_32F);
  soft = gaussian(soft, sigma);
  auto strength = [&](float r) {
    auto delta = steps(soft, offsets, r);
    return generate(delta.size(), [&](int i) {
      auto c = delta.ptr<cv::Vec3f>()[i];
      return sqrtf(c.dot(c)) / sqrtf(3);
    });
  };
  auto edge = strength(sigma), wide = strength(3 * sigma);
  int n = line.size(), m = offsets.size();
  vector<int> links(n * m);
  vector<double> value(m), next(m);
  for (int i = 0; i < n; i++) {
    for (int j = 0; j < m; j++) {
      double best = -DBL_MAX;
      int k = i * m + j;
      for (int d = -4; d <= 4; d++) {
        int prev = clamp(j + d, 0, m - 1);
        double score = value[prev] - .07 * d * d;
        if (score > best) {
          best = score;
          links[k] = prev;
        }
      }
      next[j] = best + logf(edge[k] + 3) + .2f * logf(wide[k] + 8) -
                .5 * pow(offsets[j] / (.06 * span), 2);
    }
    value.swap(next);
  }
  int j = max_element(value.begin(), value.end()) - value.begin();
  Curve source(n);
  vector<float> contrast(n), offset(n);
  for (int i = n - 1; i >= 0; i--) {
    int k = i * m + clamp(j, 1, m - 2);
    float a = edge[k - 1], b = edge[k], c = edge[k + 1];
    float lag = .5f * (c - a) / max(.001f, 2 * b - a - c);
    contrast[i] = b;
    offset[i] = offsets[j] + float(step) * clamp(lag, -.8f, .8f);
    source[i] = line[i] + axis[i] * offset[i];
    j = links[i * m + j];
  }
  auto dest = source;
  for (int i = 0; i < 4; i++) {
    auto sample = sampleField(field, dest);
    for (int k = 0; k < n; k++)
      dest[k] = source[k] - sample[k];
  }
  Arc arc(dest, span, 220);
  auto q = arc.uniform(dest);
  if (q.empty())
    return field;
  auto weights = arc.uniform(contrast), d = arc.uniform(offset);
  for (size_t i = 0; i < q.size(); i++) {
    double t = i * arc.step;
    weights[i] = ramp(weights[i], 3.2, 11.5) *
                 (1 - ramp(abs(d[i]) / span, .073, .113)) *
                 ramp(min(t, arc.length.back() - t) / span, .055, .25);
  }
  auto reliability = smoothLine(weights, 7);
  auto mid = smoothLine(q, 27.5), twice = smoothLine(mid, 27.5),
       normal = normals(smoothLine(q, 4.5), true);
  Mat mask(f.b.size(), CV_8U, cv::Scalar(1)), dist, labels;
  vector<pair<cv::Point, XY>> changes;
  Rect inner(1, 1, mask.cols - 2, mask.rows - 2);
  for (size_t i = 0; i < q.size(); i++) {
    cv::Point p = q[i];
    if (!inner.contains(p))
      continue;
    auto residual = q[i] - mid[i] * 2.f + twice[i];
    float limit = .011 * span,
          shift = limit * tanhf(residual.dot(normal[i]) / limit);
    changes.emplace_back(
        p, normal[i] * float(shift * ramp(reliability[i], .2, .8) * 1.06));
    mask.at<uchar>(p) = 0;
  }
  if (changes.size() < 24)
    return field;
  cv::distanceTransform(mask, dist, labels, cv::DIST_L2, 5,
                        cv::DIST_LABEL_PIXEL);
  Curve table(changes.size() + 1);
  for (auto [p, v] : changes)
    table.at(labels.at<int>(p)) = v;
  V spread{F(mask.size()), F(mask.size())};
  for (int i = 0; i < spread.x.n(); i++) {
    auto v = table.at(labels.ptr<int>()[i]);
    spread.x[i] = v.x;
    spread.y[i] = v.y;
  }
  auto influence = (1 - ramp(F(dist), .018 * span, .095 * span)) * f.region *
                   ramp(mismatch(f, field, .065), 2, 7);
  return field + blur(spread, max(1.3, .01 * span)) * influence;
}
inline pair<V, F> Jaw::motion(const Frame &f, V flow, F jaw) const {
  double s = max(.58, span / 160);
  auto edge = [&](Mat image) { return grad(blur(luma(image), s)) * float(s); };
  auto a = edge(f.a), b = warp(edge(f.b), flow);
  auto energy = length(a) * length(b);
  auto evidence =
      clip(root(energy) / 8, 0, 3) * ramp(dot(a, b) / (energy + 1), .35, .86);
  auto weight = jaw * jaw * jaw * (.10 + evidence);
  Mat features, small;
  cv::merge(vector<Mat>{(flow.x * weight).m, (flow.y * weight).m,
                        (dot(flow, flow) * weight).m, weight.m},
            features);
  double factor = .52 / s;
  cv::resize(features, small, {}, factor, factor, area);
  auto moments = [&](double r) {
    vector<Mat> m;
    cv::split(resized(gaussian(small, r * span * factor), jaw.size(), cubic),
              m);
    return List(m.begin(), m.end());
  };
  auto wide = moments(.13), near = moments(.064);
  auto support = clip(wide[3], 0, FLT_MAX);
  auto rms = root(clip(wide[2] * support, 0, FLT_MAX));
  V sum{wide[0], wide[1]};
  auto coherence = length(sum) / (rms + support * span * .0006 + .001);
  auto broad = sum / (support + .002),
       local = V{near[0], near[1]} / (clip(near[3], 0, FLT_MAX) + .002);
  auto shift = broad + (local - broad) * (1.50 * ramp(coherence, .70, .92));
  auto confidence = ramp(coherence, .20, .68) * support / (support + .002);
  auto region = ramp(jaw, .03, .70) * f.region;
  auto motion = shift * (region * confidence);
  return {motion + update(f, motion) * region, region};
}
} // namespace mini
