#include "inference.hpp"
#include <fstream>
#include <future>
#include <iostream>

using namespace mini;
void verifyNetworks(const Model &model) {
  auto check = [&](const Network &net, int channels, float expected,
                   float border) {
    List inputs;
    for (int k = 0; k < channels; ++k)
      inputs.push_back(generate(
          {7, 7}, [&](int i) { return ((i * channels + k) % 13 - 6) / 8.f; }));
    auto raw = net(inputs, false);
    CV_Assert(abs(raw[0][24] - expected) < .00002 &&
              abs(raw[0][0] - border) < .00002);
  };
  check(model.flow, 20, .02285807, -.019306481);
  check(model.edge, 12, 6.3505726, .3558519);
  check(model.selector, 21, 3.551155, .38905716);
}
Face makePair(Mat a, Mat b) {
  auto size = a.size();

  for (int y = 0; y < 160; ++y)
    for (int x = 0; x < 160; ++x)
      for (int c = 0; c < 3; ++c)
        a.at<cv::Vec3b>(y, x)[c] = b.at<cv::Vec3b>((y + 1) % 160, x)[c] =
            (x / 8 * 27 + y / 12 * 31 + c * 9) % 180 + 40;
  array<Points, 9> g;
  g[0] = {{36, 60}, {50, 56}, {62, 60}, {50, 64}};
  g[1] = {{98, 60}, {110, 56}, {124, 60}, {110, 64}};
  g[2] = {{70, 87}, {80, 78}, {90, 87}};
  g[4] = {{60, 110}, {80, 103}, {100, 110}, {80, 116}};
  g[8] = {{14, 52},   {19, 92},  {39, 130}, {80, 148},
          {120, 130}, {141, 92}, {146, 52}};
  for (auto &group : g)
    for (auto &p : group)
      p /= 160.;
  return Face(g, 0, .7, size);
}
F verifyInterior(const Face &face) {
  auto unexpectedMatte = []() -> Mat {
    CV_Error(cv::Error::StsError, "unexpected segmentation");
  };
  auto inside = candidateInterior(face, face, unexpectedMatte);
  Face profile = face;
  profile.profile = -1;
  for (int side : {0, 1}) {
    Face other = face;
    other.profile = side;
    try {
      candidateInterior(profile, other, unexpectedMatte);
      CV_Error(cv::Error::StsError, "accepted conflicting orientations");
    } catch (Unchanged e) {
      CV_Assert(string(e.reason) == "Inconsistent profile orientation");
    }
  }
  try {
    candidateInterior(profile, profile, [] { return Mat{}; });
    CV_Error(cv::Error::StsError, "accepted a profile without a silhouette");
  } catch (Unchanged e) {
    CV_Assert(string(e.reason) == "Missing profile silhouette");
  }
  Mat matte = Mat::zeros(face.box.size(), CV_8U);
  matte.colRange(20, 140).setTo(255);
  auto mask = candidateInterior(profile, profile, [&] { return matte; });
  CV_Assert(mask.m.at<float>(80, 80) == 1 && mask.m.at<float>(80, 20) == 0);
  return inside;
}
void verifySilhouetteResize() {
  Mat matte(16, 16, CV_8U);
  for (int y = 0; y < matte.rows; ++y)
    for (int x = 0; x < matte.cols; ++x)
      matte.at<uchar>(y, x) = 148 + 2 * (y % 2) + x % 2;
  auto mask = resizeSilhouette(matte, {12, 12});
  constexpr uchar expected[3][3] = {
      {148, 149, 149}, {149, 150, 150}, {150, 151, 151}};
  for (int y = 0; y < mask.rows; ++y)
    for (int x = 0; x < mask.cols; ++x)
      CV_Assert(mask.at<uchar>(y, x) == expected[y % 3][x % 3]);
  matte.setTo(150);
  matte.at<uchar>(0, 0) = 151;
  CV_Assert(cv::countNonZero(resizeSilhouette(matte, {8, 8}) != 150) == 0);
}
void verifyMaskedLimits() {
  F errors = generate({5, 1}, [](int i) { return 2.f * i; });
  MaskedSamples samples(errors, errors.m < 8);
  CV_Assert(samples.percentile(.25) == 1.5);
  CV_Assert(samples.below(.5, 4, 7));
  CV_Assert(!samples.below(.5, 3, 7));
  CV_Assert(!samples.below(.5, 4, 6));
}
void verifyDetail(Mat a, Mat b, const Face &face) {
  Mat blocks(a.size(), CV_8UC3);
  for (int y = 0; y < blocks.rows; ++y)
    for (int x = 0; x < blocks.cols; ++x)
      blocks.at<cv::Vec3b>(y, x) =
          cv::Vec3b::all(80 + 20 * ((x / 8 + y / 8) % 2));
  CV_Assert(blocking(blocks, 1) == 0);
  CV_Assert(blocking(blocks(cv::Rect(3, 5, 145, 145)), 2) > .99);
  Frame frame(a, b, face);
  auto policy = [&](double strength) {
    return detailPolicy(frame, a, 1, Focus{0, strength, 0}, 0, 0, frame.region,
                        frame.region);
  };
  CV_Assert(policy(.5).lashes && !policy(.51).lashes);
  CV_Assert(policy(.99).transfer && !policy(1).transfer);
}
void verifyPrediction(const Model &model, Mat a, Mat b, const Face &face,
                      F inside) {
  auto pic = b.clone();
  const double evidence = predict(a, pic, face, model, inside);
  CV_Assert(abs(evidence - .915720344) < .00001);
  Mat diff;
  cv::absdiff(pic, b, diff);
  auto support = face.mask(.195);
  int changed = 0;
  for (int i = 0; i < support.n(); i++)
    if (pic.ptr<cv::Vec3b>()[i] != b.ptr<cv::Vec3b>()[i]) {
      CV_Assert(support[i] > 0);
      changed++;
    }
  CV_Assert(changed == 5800 && cv::norm(diff, cv::NORM_L1) == 135782);
  CV_Assert(pic.at<cv::Vec3b>(60, 50) == cv::Vec3b(176, 185, 194));
  auto flat = Mat(a.size(), CV_8UC3, cv::Scalar::all(155));
  try {
    predict(a, flat, face, model, inside);
    CV_Error(cv::Error::StsError, "accepted an unaligned pair");
  } catch (Unchanged e) {
    CV_Assert(string(e.reason).find("Insufficient alignment") == 0);
  }
}
int main(int argc, char **argv) {
  CV_Assert(argc == 2);
  ifstream file(argv[1], ios::binary);
  vector<uint8_t> bytes((istreambuf_iterator<char>(file)), {});
  Mat a(160, 160, CV_8UC3), b(a.size(), a.type());
  auto face = makePair(a, b);
  auto inside = verifyInterior(face);
  verifySilhouetteResize();
  verifyMaskedLimits();
  verifyDetail(a, b, face);
  auto job = [&] {
    verifyPrediction(Model::get(bytes.data(), bytes.size()), a, b, face,
                     inside);
  };
  auto batch = async(launch::async, job);
  job();
  batch.get();
  verifyNetworks(Model::get(bytes.data(), bytes.size()));
  cout << "Mini V5 numerical and mask checks passed\n";
}
