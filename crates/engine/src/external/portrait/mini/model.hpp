#pragma once
#include <Availability.h>
#if __MAC_OS_X_VERSION_MIN_REQUIRED >= 130300
#define ACCELERATE_NEW_LAPACK
#endif
#include "planes.hpp"
#include <Accelerate/Accelerate.h>
#include <cstring>
namespace mini {
struct Reader {
  const uint8_t *p, *end;
  float half() {
    CV_Assert(end - p >= 2);
    __fp16 h;
    memcpy(&h, p, 2);
    p += 2;
    CV_Assert(isfinite(float(h)));
    return h;
  }
  vector<float> read(int n) {
    vector<float> out(n);
    for (auto &x : out)
      x = half();
    return out;
  }
};
inline float sigmoid(float x) {
  return 1.f / (1.f + expf(-clamp(x, -80.f, 80.f)));
}
struct Layer {
  int in, out, dilation;
  vector<float> weights, bias;
  Layer(Reader &r, int inputs, int outputs, int d, bool quantized)
      : in(inputs), out(outputs), dilation(d) {
    int count = in * (d ? 9 : 1);
    if (quantized) {
      auto scales = r.read(out);
      CV_Assert(r.end - r.p >= out * count);
      for (float s : scales) {
        CV_Assert(s > 0);
        for (int j = 0; j < count; j++)
          weights.push_back(int8_t(*r.p++) * s);
      }
    } else
      weights = r.read(count * out);
    bias = r.read(out);
  }
  List run(const List &input, bool swish) const {
    CV_Assert(int(input.size()) == in);
    auto size = input.front().size();
    List result;
    for (const auto &plane : input)
      CV_Assert(plane.size() == size);
    if (!dilation) {
      constexpr int tile = 1024;
      vector<float> x(in * tile), y(out * tile);
      for (int i = 0; i < out; i++)
        result.emplace_back(size);
      for (int start = 0; start < input[0].n(); start += tile) {
        int count = min(tile, input[0].n() - start);
        for (int k = 0; k < in; k++)
          memcpy(x.data() + k * count, input[k].data() + start,
                 count * sizeof(float));
        cblas_sgemm(CblasRowMajor, CblasNoTrans, CblasNoTrans, out, count, in,
                    1, weights.data(), in, x.data(), count, 0, y.data(), count);
        for (int o = 0; o < out; o++) {
          auto dst = result[o].data() + start;
          for (int i = 0; i < count; i++)
            dst[i] = y[o * count + i] + bias[o];
          if (swish)
            for (int i = 0; i < count; i++)
              dst[i] *= sigmoid(dst[i]);
        }
      }
      return result;
    }
    for (int o = 0; o < out; ++o) {
      F value(size);
      constexpr int taps = 9;
      for (int k = 0; k < taps; k++) {
        int dx = dilation * (k % 3 - 1), dy = dilation * (k / 3 - 1);
        F sum(Mat(size, CV_32F, cv::Scalar(0)));
        for (int c = 0; c < in; c++) {
          const float w = weights[(o * in + c) * taps + k];
          const auto &plane = input[c];
          CV_Assert(plane.size() == size);
          int left = max(0, -dx), right = size.width - max(0, dx);
          for (int y = max(0, -dy); y < size.height - max(0, dy); y++) {
            float *dst = sum.data() + y * size.width;
            const float *src = plane.data() + (y + dy) * size.width;
            for (int x = left; x < right; x++)
              dst[x] += src[x + dx] * w;
          }
        }
        value = k == 0 ? sum + bias[o] : value + sum;
      }
      if (swish)
        value = map(value, [](float x) { return x * sigmoid(x); });
      result.push_back(value);
    }
    return result;
  }
};
struct Network {
  vector<Layer> layers;
  Network(Reader &r, int in, int hidden, int out, bool conv = false) {
    layers.emplace_back(r, in, hidden, 0, conv);
    if (conv)
      for (int d : {1, 2, 1})
        layers.emplace_back(r, hidden, hidden, d, true);
    layers.emplace_back(r, hidden, out, 0, conv);
  }
  List operator()(List x, bool gate = true) const {
    for (auto &l : layers)
      x = l.run(x, &l != &layers.back());
    if (gate)
      for (auto &f : x)
        f = map(f, sigmoid);
    return x;
  }
};
struct Model {
  Network flow, edge, selector, contours, registration, evidence;
  explicit Model(Reader r)
      : flow(r, 20, 3, 3, true), edge(r, 12, 2, 1, true),
        selector(r, 21, 2, 1, true), contours(r, 38, 10, 7),
        registration(r, 24, 10, 4), evidence(r, 26, 8, 2) {
    CV_Assert(r.p == r.end);
  }
  static const Model &get(const uint8_t *p, size_t len) {
    CV_Assert(len == 2759 && memcmp(p, "ASRF\5\3\10", 7) == 0);
    static const Model model(Reader{p + 7, p + len - 32});
    return model;
  }
};
} // namespace mini
