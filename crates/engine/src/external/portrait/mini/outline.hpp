#pragma once
#include "jaw.hpp"
namespace mini {
inline pair<V, F> profileEdge(const Frame &f, const Frame &view, F distance,
                              V flow, V field) {
  double span = f.face.span, s = max(.6, span / 180);
  auto pos = distance / span + Face::profileInset;
  auto normal = grad(blur(distance, .032 * span));
  normal = normal / clip(length(normal), .2, FLT_MAX);
  auto a = grad(blur(luma(f.a), 1.18 * s)) * float(s);
  auto b = warp(grad(blur(luma(f.b), 1.18 * s)), field) * float(s);
  auto aligned = dot(a, b) / (length(a) * length(b) + 1);
  auto envelope = [&](float r) {
    return map(-.5 * sq(pos / r), [](float x) { return expf(x); });
  };
  auto weight = envelope(.018) *
                (ramp(aligned, .18, .84) * ramp(length(a), 1, 5) * view.region);
  auto mean = [&](F x) { return blur(x * weight, .052 * span); };
  auto slope = dot(normal, b);
  auto update = mean(slope * dot(flow - field, b)) / (mean(sq(slope)) + 1);
  update = update / root(1 + sq(update / (.011 * span)));
  auto extent = (1 - ramp(absolute(pos), .027, .118)) * view.region;
  auto result = field + blur(normal * (update * extent), .015 * span) * 1.18f;
  Mat rgb;
  f.b.convertTo(rgb, CV_32F);
  vector<Mat> channels;
  cv::split(rgb, channels);
  auto energy = [&](int i) {
    return blur(sq(length(grad(blur(F(channels[i]) - F(channels[1]), .88 * s)) *
                          float(s))),
                2.2 * s);
  };
  auto strength = warp(ramp(root(energy(0) + energy(2)), 5, 23), result);
  return {result, 1 - .50 * strength * envelope(.023)};
}
inline pair<V, F> smoothBoundary(const Frame &f, Frame &view, V flow,
                                 F inside) {
  const Face &face = f.face;
  double span = face.span, s = face.detailScale();
  bool profile = face.profile != 0;
  Mat pad;
  cv::copyMakeBorder(inside.m > 0, pad, 1, 1, 1, 1, cv::BORDER_CONSTANT);
  F dist(distanceInside(pad).m(Rect({1, 1}, inside.size())).clone());
  auto d = blur(dist - distanceInside(inside.m <= 0), max(1., .007 * span));
  auto zone = clip(1.15 * face.mask(.185, 0, 5));
  F extent, local, tonal, jaw;
  if (profile) {
    extent = ramp(d, -.16 * span, -.065 * span);
    local = ramp(d, 0, .085 * span);
    tonal = .90 + .10 * ramp(d, -.058 * span, -.003 * span);
  } else {
    auto near = face.mask(.13, 0, 4);
    extent = high(near, ramp(d, 0, .038 * span));
    local = high(ramp(d, 0, .04 * span), near * ramp(d, -.055 * span, 0));
    jaw = face.mask(.185, 5);
  }
  auto support = zone * extent;
  auto weight =
      (.75 + clip(gradient(blur(luma(f.b), s), s), 0, 22)) * view.region;
  double r = max(2., (profile ? .054 : .037) * span);
  auto pooled = blur(flow * weight, r) / (blur(weight, r) + .08);
  auto field = pooled + (flow - pooled) * local;
  if (profile)
    field = field * (.84 + .16 * ramp(d, 0, .1 * span));
  field = field * support;
  auto detail = view.region * support;
  view.region = detail;
  Jaw path(face);
  bool adjust = !profile && cv::countNonZero(jaw.m);
  if (adjust) {
    auto [shift, region] = path.motion(f, flow, jaw);
    field = cap(field + shift * (1 - ramp(detail, .01, 1)), span, 1e-5f);
    view.region = high(detail, region);
    tonal = detail / clip(view.region, 1e-6, FLT_MAX);
  } else if (!profile)
    tonal = F(Mat(d.size(), CV_32F, cv::Scalar(1)));
  auto active = map(view.region, [](float v) { return float(v > 0); });
  field = field * active;
  if (!relax(field, span, active, 8)) {
    for (int i = 0; i < 12 && !valid(field, span); i++)
      field = blur(field, 1.5) * .92f * active;
    if (!valid(field, span))
      field = field * 0;
  }
  if (profile || adjust) {
    V next;
    F extra;
    if (profile)
      tie(next, extra) = profileEdge(f, view, d, flow, field);
    else
      next = path.fair(f, field);
    next = cap(next, span, 1e-5f) * active;
    if (relax(next, span, active, 8)) {
      field = next;
      if (profile)
        tonal = tonal * extra;
    }
  }
  return {field, tonal};
}
} // namespace mini
