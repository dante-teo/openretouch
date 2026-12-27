#pragma once
void refineEdges(Pixels &image, int w, int h, double scale, const Plane &guide,
                 const Plane &gen, const Plane &features, double &maximum) {
  int x0 = w, y0 = h, x1 = 0, y1 = 0;
  for (int y = 0; y < h; y++)
    for (int x = 0; x < w; x++) {
      if (features[y * w + x] > .001) {
        x0 = min(x0, x);
        y0 = min(y0, y);
        x1 = max(x1, x + 1);
        y1 = max(y1, y + 1);
      }
    }
  if (x1 <= x0 || y1 <= y0)
    return;
  auto gs = smooth(gen, w, h, .012 * scale);
  auto qs = smooth(guide, w, h, .009 * scale);
  auto gb = smooth(gen, w, h, .05 * scale);
  auto qb = smooth(guide, w, h, .05 * scale);
  int pad = ceil(scale * .17);
  x0 = max(1, x0 - pad);
  x1 = min(w - 1, x1 + pad);
  y0 = max(1, y0 - pad);
  y1 = min(h - 1, y1 + pad);
  int width = x1 - x0, height = y1 - y0;
  Plane xx(width * height), xy(xx), yy(xx), xt(xx), yt(xx);
  for (int y = y0; y < y1; y++)
    for (int x = x0; x < x1; x++) {
      int i = y * w + x, k = (y - y0) * width + x - x0;
      double gx = (gs[i + 1] - gs[i - 1] + qs[i + 1] - qs[i - 1]) * .25;
      double gy = (gs[i + w] - gs[i - w] + qs[i + w] - qs[i - w]) * .25;
      double residual = (qs[i] - qb[i]) - (gs[i] - gb[i]);
      double agreement =
          max(0., double((gs[i + 1] - gs[i - 1]) * (qs[i + 1] - qs[i - 1]) +
                         (gs[i + w] - gs[i - w]) * (qs[i + w] - qs[i - w])));
      double weight = agreement / (agreement + 12);
      xx[k] = weight * gx * gx;
      xy[k] = weight * gx * gy;
      yy[k] = weight * gy * gy;
      xt[k] = weight * gx * residual;
      yt[k] = weight * gy * residual;
    }
  for (auto plane : {&xx, &xy, &yy, &xt, &yt})
    *plane = smooth(std::move(*plane), width, height, .032 * scale);
  Plane dx(width * height), dy(dx);
  double limit = scale * .018;
  for (int y = y0; y < y1; y++)
    for (int x = x0; x < x1; x++) {
      int i = y * w + x, k = (y - y0) * width + x - x0;
      if (features[i] <= 0)
        continue;
      double a = xx[k] + 4, b = xy[k], c = yy[k] + 4;
      double det = a * c - b * b;
      double u = (xt[k] * c - yt[k] * b) / det;
      double v = (yt[k] * a - xt[k] * b) / det;
      double weight = features[i] * limit / hypot(limit, hypot(u, v));
      dx[k] = weight * u;
      dy[k] = weight * v;
    }
  dx = smooth(std::move(dx), width, height, scale * .016);
  dy = smooth(std::move(dy), width, height, scale * .016);
  Pixels base = image;
  for (int y = y0; y < y1; y++)
    for (int x = x0; x < x1; x++) {
      int i = y * w + x, k = (y - y0) * width + x - x0;
      if (features[i] <= 0 || hypot(dx[k], dy[k]) < .02)
        continue;
      double u = x + dx[k], v = y + dy[k];
      if (u < 1 || v < 1 || u >= w - 2 || v >= h - 2)
        continue;
      maximum = max(maximum, hypot(double(dx[k]), double(dy[k])) / scale);
      samplePixel(base, w, u, v, &image[3 * i]);
    }
}
