#include <algorithm>
#include <cmath>
#include <vector>

namespace {
using namespace std;
constexpr int landmarkCount = 478;
constexpr int rowWidth = 11;
struct Mark {
  double x, y, error;
};
vector<Mark> landmarks(const double *rows, int w, int h) {
  vector<Mark> points;
  for (int i = 0; i < landmarkCount; ++i) {
    const double *p = rows + i * rowWidth;
    points.push_back({p[0] * w, p[1] * h, hypot(p[2] * w, p[3] * h)});
  }
  return points;
}
double distance(Mark a, Mark b) { return hypot(a.x - b.x, a.y - b.y); }
double cubic(double t) {
  t = abs(t);
  return t < 1 ? 1 + t * t * (1.5 * t - 2.5) : .5 * (2 - t) * (2 - t) * (1 - t);
}
struct Match {
  double x, y, reliability;
};
struct Anchor {
  double x, y, dx, dy, confidence;
};
void samplePixel(const vector<unsigned char> &image, int w, double u, double v,
                 unsigned char *output) {
  for (int c = 0; c < 3; c++) {
    double value = 0;
    for (int j = int(v) - 1; j <= int(v) + 2; j++)
      for (int i = int(u) - 1; i <= int(u) + 2; i++)
        value += image[3 * (j * w + i) + c] * cubic(i - u) * cubic(j - v);
    output[c] = clamp(lround(value), 0L, 255L);
  }
}
#include "expression.hpp"
}

extern "C" int portrait_refine(int w, int h, const double *rows,
                               const unsigned char *guide, unsigned char *rgb,
                               double *metrics) noexcept try {
  auto src = landmarks(rows, w, h), gen = landmarks(rows + 4, w, h);
  double scale = distance(src[33], src[263]);
  if (scale < 35 || abs(distance(gen[33], gen[263]) / scale - 1) > .2 ||
      distance(src[1], gen[1]) > .18 * scale)
    return 1;
  vector<Anchor> anchors;
  vector<Match> support(landmarkCount);
  for (int i = 0; i < landmarkCount; ++i) {
    const double *p = rows + i * rowWidth + 8;
    support[i] = {p[0], p[1], p[2]};
  }
  for (int i : {33,  160, 159, 158, 133, 145, 144, 153, 362, 385, 386, 387, 263,
                373, 374, 380, 468, 473, 70,  105, 107, 336, 334, 300, 168, 6,
                197, 5,   1,   2,   98,  327, 129, 358, 61,  40,  37,  0,   267,
                270, 291, 321, 314, 17,  84,  91,  78,  81,  13,  311, 308, 317,
                14,  87,  234, 93,  132, 58,  172, 136, 150, 176, 148, 152, 377,
                400, 379, 365, 397, 288, 361, 323, 454}) {
    auto a = src[i], b = gen[i];
    double noise = hypot(a.error, b.error) / scale;
    if (noise > .032 || distance(a, b) > .105 * scale)
      continue;
    double confidence = 1 / (1 + pow(noise / .014, 2));
    anchors.push_back({a.x, a.y, support[i].x, support[i].y, confidence});
  }
  if (anchors.size() < 40)
    return 2;
  size_t count = size_t(w) * h * 3;
  Pixels data(rgb, rgb + count);
  auto out = data;
  double sigma = scale * .077, minDet = 1, maxDet = 1;
  vector<double> prevX(w), prevY(w);
  metrics[0] = scale;
  for (int y = 0; y < h; y++) {
    double lastX = 0, lastY = 0;
    for (int x = 0; x < w; x++) {
      double dx = 0, dy = 0, total = .16;
      if (abs(x - src[1].x) < 2 * scale && abs(y - src[1].y) < 2 * scale) {
        for (auto p : anchors) {
          double d =
              ((x - p.x) * (x - p.x) + (y - p.y) * (y - p.y)) / (sigma * sigma);
          if (d > 25)
            continue;
          double weight = p.confidence * exp(-.5 * d);
          dx += weight * p.dx;
          dy += weight * p.dy;
          total += weight;
        }
      }
      dx /= total;
      dy /= total;
      double det = (1 + dx - lastX) * (1 + dy - prevY[x]) -
                   (dx - prevX[x]) * (dy - lastY);
      minDet = min(det, minDet);
      maxDet = max(det, maxDet);
      lastX = prevX[x] = dx;
      lastY = prevY[x] = dy;
      double length = hypot(dx, dy);
      double u = x + dx, v = y + dy;
      if (length < .03 || u < 1 || v < 1 || u >= w - 2 || v >= h - 2)
        continue;
      samplePixel(data, w, u, v, &out[3 * (y * w + x)]);
    }
  }
  if (minDet < .5 || maxDet > 1.7)
    return 4;
  restoreExpression(out, w, h, scale, src, support, Pixels(guide, guide + count),
                    data, metrics);
  copy(out.begin(), out.end(), rgb);
  return 0;
} catch (...) {
  return 3;
}
