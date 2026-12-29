#include "inference.hpp"
#include <fstream>
#include <future>
#include <iostream>

using namespace mini;
void verify(const Model &model) {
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
  cv::Size size(160, 160);
  Mat a(size, CV_8UC3), b(size, CV_8UC3);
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
  for (auto &group : g)
    for (auto &p : group)
      p /= 160.;
  Face face(g, 0, .7, size);
  auto pic = b.clone();
  const double evidence = predict(a, pic, face, model);
  CV_Assert(abs(evidence - .914693892) < .00001);
  Mat diff;
  cv::absdiff(pic, b, diff);
  auto support = face.mask(.195);
  int changed = 0;
  for (int i = 0; i < support.n(); i++)
    if (pic.ptr<cv::Vec3b>()[i] != b.ptr<cv::Vec3b>()[i]) {
      CV_Assert(support[i] > 0);
      changed++;
    }
  CV_Assert(changed == 2907 && cv::norm(diff, cv::NORM_L1) == 76643);
  CV_Assert(pic.at<cv::Vec3b>(60, 50) == cv::Vec3b(176, 185, 194));
  auto flat = Mat(size, CV_8UC3, cv::Scalar::all(155));
  try {
    predict(a, flat, face, model);
    CV_Error(cv::Error::StsError, "accepted an unaligned pair");
  } catch (Unchanged e) {
    CV_Assert(string(e.reason).find("Insufficient alignment") == 0);
  }
}
int main(int argc, char **argv) {
  CV_Assert(argc == 2);
  ifstream file(argv[1], ios::binary);
  vector<uint8_t> bytes((istreambuf_iterator<char>(file)), {});
  auto job = [&] { verify(Model::get(bytes.data(), bytes.size())); };
  auto batch = async(launch::async, job);
  job();
  batch.get();
  cout << "Mini V4 numerical and mask checks passed\n";
}
