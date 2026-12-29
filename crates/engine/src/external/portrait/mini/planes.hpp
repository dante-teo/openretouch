#pragma once
#include <algorithm>
#include <array>
#include <cmath>
#include <opencv2/imgproc.hpp>
#include <opencv2/photo.hpp>
#include <stdexcept>
#include <vector>
namespace mini {
using namespace std;
using cv::Mat;
using cv::Rect;
using cv::Size;
using P = cv::Point2d;
using Points = vector<P>;
constexpr int cubic = cv::INTER_CUBIC, area = cv::INTER_AREA,
              lanczos = cv::INTER_LANCZOS4;
// All arithmetic is element-wise in float32. Materialize each operation to
// avoid OpenCV MatExpr fusing, saturating or treating products as GEMM.
struct F {
  Mat m;
  F() = default;
  F(Mat a) : m(a) { CV_Assert(m.type() == CV_32F && m.isContinuous()); }
  explicit F(Size s) : m(s, CV_32F) {}
  Size size() const { return m.size(); }
  int n() const { return int(m.total()); }
  float *data() { return m.ptr<float>(); }
  const float *data() const { return m.ptr<float>(); }
  float operator[](int i) const { return data()[i]; }
  float &operator[](int i) { return data()[i]; }
};
using List = vector<F>;
template <class Fn> F generate(Size s, Fn fn) {
  F out(s);
  auto p = out.data();
  int n = out.n();
  for (int i = 0; i < n; ++i)
    p[i] = fn(i);
  return out;
}
template <class Fn> F map(const F &a, Fn fn) {
  auto x = a.data();
  return generate(a.size(), [&](int i) { return fn(x[i]); });
}
template <class Fn> F zip(const F &a, const F &b, Fn fn) {
  CV_Assert(a.size() == b.size());
  auto x = a.data(), y = b.data();
  return generate(a.size(), [&](int i) { return fn(x[i], y[i]); });
}
#define BINARY(op)                                                             \
  inline F operator op(const F &a, const F &b) {                               \
    return zip(a, b, [](float x, float y) { return x op y; });                 \
  }                                                                            \
  inline F operator op(const F &a, float b) {                                  \
    return map(a, [=](float x) { return x op b; });                            \
  }                                                                            \
  inline F operator op(float a, const F &b) {                                  \
    return map(b, [=](float y) { return a op y; });                            \
  }
BINARY(+)
BINARY(-)
BINARY(*)
BINARY(/)
#undef BINARY
inline F sq(const F &a) { return a * a; }
inline F root(const F &a) {
  return map(a, [](float v) { return sqrtf(v); });
}
inline F absolute(const F &a) {
  return map(a, [](float v) { return abs(v); });
}
inline F clip(const F &a, float l = 0, float h = 1) {
  return map(a, [=](float v) { return clamp(v, l, h); });
}
inline F high(const F &a, const F &b) {
  return zip(a, b, [](float x, float y) { return max(x, y); });
}
inline F low(const F &a, const F &b) {
  return zip(a, b, [](float x, float y) { return min(x, y); });
}
inline F tanhPlane(const F &a) {
  return map(a, [](float v) { return tanhf(v); });
}
inline F ramp(const F &a, float l, float h) {
  auto t = clip((a - l) / (h - l));
  return t * t * (3 - 2 * t);
}
inline double ramp(double a, double l, double h) {
  double t = clamp((a - l) / (h - l), 0., 1.);
  return t * t * (3 - 2 * t);
}
inline Mat gaussian(const Mat &a, double s) {
  if (s <= 0)
    return a;
  Mat b;
  cv::GaussianBlur(a, b, {}, s, s,
                   cv::BORDER_REFLECT_101 | cv::BORDER_ISOLATED);
  return b;
}
inline F blur(const F &a, double s) { return gaussian(a.m, s); }
inline Mat resized(const Mat &a, Size size, int mode) {
  Mat b;
  cv::resize(a, b, size, 0, 0, mode);
  return b;
}
inline F resize(const F &a, Size size, int mode = cv::INTER_LINEAR) {
  return resized(a.m, size, mode);
}
inline Size scaled(Size s, double k) {
  return {max(1, cvRound(s.width * k)), max(1, cvRound(s.height * k))};
}
inline F luma(const Mat &a) {
  Mat v, out;
  a.convertTo(v, CV_32F);
  cv::cvtColor(v, out, cv::COLOR_RGB2GRAY);
  return out;
}
struct V {
  F x, y;
};
inline V operator+(const V &a, const V &b) { return {a.x + b.x, a.y + b.y}; }
inline V operator-(const V &a, const V &b) { return {a.x - b.x, a.y - b.y}; }
template <class T> V operator*(const V &a, const T &v) {
  return {a.x * v, a.y * v};
}
template <class T> V operator/(const V &a, const T &v) {
  return {a.x / v, a.y / v};
}
inline F dot(const V &a, const V &b) { return a.x * b.x + a.y * b.y; }
inline F length(const V &a) { return root(dot(a, a)); }
inline F hypotPlane(const V &a) {
  return zip(a.x, a.y, [](float x, float y) { return hypotf(x, y); });
}
inline V blur(const V &a, double s) { return {blur(a.x, s), blur(a.y, s)}; }
inline V resize(const V &a, Size s, int mode = cv::INTER_LINEAR) {
  return {resize(a.x, s, mode), resize(a.y, s, mode)};
}
inline V grad(const F &a, double s = 1) {
  auto one = [&](int i) {
    Mat b;
    cv::Scharr(a.m, b, CV_32F, i, 1 - i);
    return F(b) * float(s / 32);
  };
  return {one(1), one(0)};
}
inline F gradient(const F &a, double s = 1) { return hypotPlane(grad(a, s)); }
inline Mat warp(const Mat &a, const V &v, int mode) {
  auto size = v.x.size();
  Mat out, coords(size, CV_32FC2);
  for (int y = 0, i = 0; y < size.height; ++y)
    for (int x = 0; x < size.width; ++x, ++i)
      coords.at<cv::Vec2f>(y, x) = {x + v.x[i], y + v.y[i]};
  cv::remap(a, out, coords, {}, mode, cv::BORDER_REFLECT_101);
  return out;
}
inline F warp(const F &a, const V &v, int mode = cv::INTER_LINEAR) {
  return warp(a.m, v, mode);
}
inline V warp(const V &a, const V &v) { return {warp(a.x, v), warp(a.y, v)}; }
inline void apply(Mat rgb, const F &delta) {
  CV_Assert(rgb.size() == delta.size());
  for (int y = 0, i = 0; y < rgb.rows; ++y)
    for (int x = 0; x < rgb.cols; ++x, ++i) {
      auto &p = rgb.at<cv::Vec3b>(y, x);
      int d = clamp(cvRound(delta[i]), -int(min({p[0], p[1], p[2]})),
                    255 - int(max({p[0], p[1], p[2]})));
      for (int j = 0; j < 3; j++)
        p[j] += d;
    }
}
template <class T> double median(vector<T> a) {
  CV_Assert(!a.empty());
  auto i = a.begin() + a.size() / 2;
  nth_element(a.begin(), i, a.end());
  return a.size() % 2 ? *i : (double(*i) + *max_element(a.begin(), i)) * .5;
}
} // namespace mini
