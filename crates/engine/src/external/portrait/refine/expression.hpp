#pragma once
using Plane = vector<float>;
using Pixels = vector<unsigned char>;

Plane smooth(Plane data, int w, int h, double sigma) {
  Plane temp(data.size());
  int r = max(1, int(round(sigma - .5)));
  for (int pass = 0; pass < 3; ++pass) {
    for (int axis = 0; axis < 2; axis++) {
      int length = axis ? h : w, stride = axis ? w : 1;
      for (int line = 0; line < (axis ? w : h); line++) {
        int start = axis ? line : line * w;
        auto at = [&](int t) {
          return data[start + stride * clamp(t, 0, length - 1)];
        };
        double sum = 0;
        for (int t = -r; t <= r; t++)
          sum += at(t);
        for (int t = 0; t < length; t++) {
          temp[start + stride * t] = sum / (2 * r + 1);
          sum += at(t + r + 1) - at(t - r);
        }
      }
      swap(data, temp);
    }
  }
  return data;
}
Plane luminance(const Pixels &image) {
  Plane light(image.size() / 3);
  for (size_t i = 0; i < light.size(); i++)
    light[i] = .2126 * image[3 * i] + .7152 * image[3 * i + 1] +
               .0722 * image[3 * i + 2];
  return light;
}
#include "feature.hpp"
void restoreExpression(Pixels &image, int w, int h, double scale,
                       const vector<Mark> &src, const vector<Match> &support,
                       const Pixels &source, const Pixels &before, double *metrics) {
  Plane strength(w * h);
  auto region = [&](Plane &strength, initializer_list<int> ids, double radius,
                    double weight) {
    double r = scale * radius;
    for (int id : ids) {
      auto p = src[id];
      double confidence =
          support[id].reliability * exp(-pow(p.error / (scale * .025), 2));
      for (int y = max(0, int(p.y - r)); y < min(h, int(p.y + r + 1)); y++)
        for (int x = max(0, int(p.x - r)); x < min(w, int(p.x + r + 1)); x++) {
          double d = hypot(x - p.x, y - p.y) / r;
          double t = clamp(1 - d * d, 0., 1.);
          strength[y * w + x] =
              max(strength[y * w + x],
                  float(weight * confidence * t * t * (3 - 2 * t)));
        }
    }
  };
  region(strength, {168, 6, 197, 193, 417, 122, 351, 55, 285}, .245, 1.0);
  region(strength, {33, 133, 159, 145, 362, 263, 386, 374, 468, 473}, .225,
         .98);
  region(strength, {98, 327, 129, 358, 2, 64, 294}, .21, .91);
  region(strength, {61, 291, 78, 308, 13, 14, 0, 17, 37, 267, 84, 314}, .22,
         .98);
  region(strength, {205, 425, 206, 426, 92, 322}, .245, .86);
  region(strength, {70, 63, 105, 66, 107, 336, 296, 334, 293, 300}, .19, .72);
  region(strength, {152, 148, 377, 176, 400, 172, 397, 150, 379}, .22, .60);
  auto srcY = luminance(source);
  auto genY = luminance(image);
  Plane feature(w * h);
  region(feature,
         {33, 160, 159, 158, 133, 145, 144, 153, 362, 385, 386, 387, 263, 373,
          374, 380, 468, 473},
         .175, 1);
  region(feature, {1, 2, 48, 98, 97, 326, 327, 278, 294, 64, 5, 4}, .19, 1);
  region(
      feature,
      {61, 78, 81, 13, 311, 308, 291, 317, 14, 87, 0, 17, 37, 267, 84, 314},
      .185, 1);
  refineEdges(image, w, h, scale, srcY, genY, feature, metrics[1]);
  auto srcFine = smooth(srcY, w, h, .005 * scale),
       genFine = smooth(genY, w, h, .009 * scale);
  auto srcBase = smooth(srcY, w, h, .19 * scale),
       genBase = smooth(genY, w, h, .19 * scale);
  auto alignedY = luminance(image);
  auto alignedFine = smooth(alignedY, w, h, .009 * scale);
  for (int i = 0; i < w * h; i++) {
    if (strength[i] <= 0)
      continue;
    double residual = (srcFine[i] - srcBase[i]) - (genFine[i] - genBase[i]);
    double highlight = clamp((genY[i] - 195.) / 50., 0., 1.);
    double edge = clamp(abs(srcFine[i] - srcBase[i]) / 32., 0., 1.);
    double weight = strength[i] * (1 - .35 * highlight);
    double detail = (srcY[i] - srcFine[i]) - (genY[i] - genFine[i]);
    double shift = weight * (70 * tanh(residual / 70) + .20 * edge * detail);
    double focus = feature[i] * .93;
    if (focus > 0) {
      double target =
          srcFine[i] - alignedFine[i] - .20 * (srcBase[i] - genBase[i]);
      double local = target + .25 * (srcY[i] - srcFine[i]) -
                     .07 * (alignedY[i] - alignedFine[i]);
      shift += focus * clamp(local - shift, -32., 32.);
    }
    for (int c = 0; c < 3; c++) {
      double chroma = (source[3 * i + c] - srcY[i]) -
                      (image[3 * i + c] - alignedY[i]);
      double value = image[3 * i + c] + shift +
                     (.38 * weight * edge + .14 * focus) * chroma;
      image[3 * i + c] = clamp(lround(value), 0L, 255L);
    }
  }

  auto error = [&](const Plane &fine, const Plane &base) {
    double sum = 0, mass = 0;
    for (int i = 0; i < w * h; i++) {
      sum += strength[i] * abs((srcFine[i] - srcBase[i]) - (fine[i] - base[i]));
      mass += strength[i];
    }
    return sum / max(1., mass);
  };
  auto measure = [&](const Pixels &frame) {
    auto y = luminance(frame);
    return error(smooth(y, w, h, .009 * scale), smooth(y, w, h, .19 * scale));
  };
  metrics[2] = measure(before);
  metrics[3] = error(genFine, genBase);
  metrics[4] = measure(image);
}
