#pragma once
#include "lids.hpp"
#include "optics.hpp"
#include "outline.hpp"
namespace mini {
// The caller owns both RGB buffers. Only publish the ROI after all checks pass.
inline double predict(Mat native, Mat candidate, const Face &face,
                      const Model &model, F inside) {
  auto a = resized(native, candidate.size(), cubic);
  if (cv::norm(a, candidate, cv::NORM_INF) == 0)
    throw Unchanged{"Identical pair"};
  Frame ref(a, candidate, face);
  double ratio = double(candidate.cols) / native.cols;
  checkResolution(ref, native, candidate, ratio);
  auto focus = measureFocus(ref, ratio);
  auto view = focus.matchingView(ref);
  const double evidence = alignment(view);
  if (evidence < .25)
    throw Unchanged{"Insufficient alignment between original and candidate"};
  double width = 0;
  auto [motion, trust] =
      registration(ref, view, focus.radius ? 1 : ratio, model, width);
  double exposure = refineMotion(ref, view, motion, focus, ratio);
  auto [v, tonal] = smoothBoundary(ref, view, std::move(motion), inside);
  if (!valid(v, face.span))
    throw runtime_error("Unsafe deformation");
  auto detail =
      detailPolicy(view, native, ratio, focus, exposure, width, trust, tonal);
  Renderer adjust{detail.transfer ? signal(ref, native, candidate.size()) : F{},
                  view.region * (.45 + .55 * face.mask(.115, 0, 4)),
                  face.detailScale(), detail, model};
  auto preview = warp(view.b, v, lanczos), pic = preview.clone();
  adjust(pic);
  view.b.copyTo(pic, view.region.m <= 0);
  eyelids(ref, view, v, preview, pic, adjust);
  applyNativeGain(view, pic, candidate, native, detail.nativeGain);
  for (int y = 0, i = 0; y < pic.rows; y++)
    for (int x = 0; x < pic.cols; x++, i++) {
      if ((ref.region[i] <= 0 || view.region[i] <= 0) &&
          pic.at<cv::Vec3b>(y, x) != view.b.at<cv::Vec3b>(y, x))
        throw runtime_error("Output escaped face mask");
    }
  pic.copyTo(candidate(face.box));
  return evidence;
}
} // namespace mini
