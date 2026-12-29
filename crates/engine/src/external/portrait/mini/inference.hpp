#pragma once
#include "lids.hpp"
#include "registration.hpp"
namespace mini {
// The caller owns both RGB buffers. Only publish the ROI after all checks pass.
inline double predict(Mat native, Mat candidate, const Face &face,
                      const Model &model) {
  auto a = resized(native, candidate.size(), cubic);
  if (cv::norm(a, candidate, cv::NORM_INF) == 0)
    throw Unchanged{"Identical pair"};
  Frame ref(a, candidate, face), view = ref;
  const double evidence = alignment(ref);
  if (evidence < .25)
    throw Unchanged{"Insufficient alignment between original and candidate"};
  double width = 0;
  auto [v, trust] = registration(
      ref, view, double(candidate.cols) / native.cols, model, width);
  if (!valid(v, face.span))
    throw runtime_error("Unsafe deformation");
  Renderer adjust{signal(ref, native, candidate.size()),
                  view.region * (.45 + .55 * face.mask(.115, 0, 4)),
                  trust,
                  max(.5, face.span / 208),
                  width,
                  model};
  auto preview = warp(view.b, v, lanczos), pic = preview.clone();
  adjust(pic);
  view.b.copyTo(pic, view.region.m <= 0);
  eyelids(ref, view, v, preview, pic, adjust);
  for (int y = 0, i = 0; y < pic.rows; y++)
    for (int x = 0; x < pic.cols; x++, i++) {
      if (ref.region[i] <= 0 &&
          pic.at<cv::Vec3b>(y, x) != view.b.at<cv::Vec3b>(y, x))
        throw runtime_error("Output escaped face mask");
    }
  pic.copyTo(candidate(face.box));
  return evidence;
}
} // namespace mini
