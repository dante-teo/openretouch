#include "inference.hpp"
#import <CoreVideo/CoreVideo.h>
#import <Vision/Vision.h>
#include <opencv2/imgcodecs.hpp>
namespace mini {
static Face detect(NSData *data, int orientation, Size size,
                   const Face *ref = nullptr) {
  VNDetectFaceLandmarksRequest *request = [VNDetectFaceLandmarksRequest new];
  VNImageRequestHandler *handler = [[VNImageRequestHandler alloc]
      initWithData:data
       orientation:(CGImagePropertyOrientation)orientation
           options:@{}];
  NSError *error = nil;
  if (![handler performRequests:@[ request ] error:&error])
    throw runtime_error("Apple Vision failed to perform face detection");
  NSArray<VNFaceObservation *> *faces = [request.results
      sortedArrayUsingComparator:^NSComparisonResult(VNFaceObservation *a,
                                                     VNFaceObservation *b) {
        auto p = a.boundingBox.size, q = b.boundingBox.size;
        return [@(q.width * q.height) compare:@(p.width * p.height)];
      }];
  VNFaceObservation *face = faces.firstObject;
  auto l = face.landmarks;
  if (!l)
    throw Unchanged{"No face landmarks"};
  if (faces.count > 1 &&
      faces[1].boundingBox.size.width > .60 * face.boundingBox.size.width)
    throw Unchanged{"Ambiguous principal face"};
  array<Points, 9> groups;
  int i = 0;
  for (auto group :
       {l.leftEye, l.rightEye, l.nose, l.noseCrest, l.outerLips, l.innerLips,
        l.leftEyebrow, l.rightEyebrow, l.faceContour}) {
    auto p = [group pointsInImageOfSize:CGSizeMake(1, 1)];
    for (NSUInteger j = 0; j < group.pointCount; j++)
      groups[i].emplace_back(p[j].x, 1 - p[j].y);
    ++i;
  }
  return Face(groups, face.yaw.doubleValue, face.boundingBox.size.width, size,
              ref);
}
static Mat silhouette(NSData *png, Size size) {
  if (@available(macOS 12.0, *)) {
    auto request = [VNGeneratePersonSegmentationRequest new];
    request.qualityLevel =
        VNGeneratePersonSegmentationRequestQualityLevelAccurate;
    request.outputPixelFormat = kCVPixelFormatType_OneComponent8;
    auto handler = [[VNImageRequestHandler alloc] initWithData:png options:@{}];
    if (![handler performRequests:@[ request ] error:nil])
      return {};
    CVPixelBufferRef buffer = request.results.firstObject.pixelBuffer;
    if (!buffer ||
        CVPixelBufferGetPixelFormatType(buffer) !=
            kCVPixelFormatType_OneComponent8 ||
        CVPixelBufferLockBaseAddress(buffer, kCVPixelBufferLock_ReadOnly) !=
            kCVReturnSuccess)
      return {};
    struct Unlock {
      CVPixelBufferRef buffer;
      ~Unlock() {
        CVPixelBufferUnlockBaseAddress(buffer, kCVPixelBufferLock_ReadOnly);
      }
    } unlock{buffer};
    Mat matte(CVPixelBufferGetHeight(buffer), CVPixelBufferGetWidth(buffer),
              CV_8U, CVPixelBufferGetBaseAddress(buffer),
              CVPixelBufferGetBytesPerRow(buffer));
    return resizeSilhouette(matte, size);
  }
  return {};
}
} // namespace mini
extern "C" bool mini_jpeg(const uint8_t *data, int len, uint8_t *out, int width,
                          int height) noexcept try {
  auto pic = cv::imdecode(cv::Mat(1, len, CV_8U, const_cast<uint8_t *>(data)),
                          cv::IMREAD_COLOR_RGB | cv::IMREAD_IGNORE_ORIENTATION);
  if (pic.size() != cv::Size(width, height) || pic.type() != CV_8UC3)
    return false;
  pic.copyTo(cv::Mat(height, width, CV_8UC3, out));
  return true;
} catch (...) {
  return false;
}
extern "C" int mini_run(const uint8_t *weights, size_t length,
                        const uint8_t *encoded, size_t bytes,
                        const uint8_t *png, size_t pngLen, int orientation,
                        const uint8_t *rgb, int w, int h, uint8_t *out,
                        int width, int height, uint64_t workspace, double *span,
                        char *message) noexcept {
  using namespace mini;
  try {
    @autoreleasepool {
      auto &model = Model::get(weights, length);
      auto data = [NSData dataWithBytesNoCopy:const_cast<uint8_t *>(encoded)
                                       length:bytes
                                 freeWhenDone:NO];
      auto face = detect(data, orientation, {width, height});
      // Fixed 128/208-span pyramids plus live float buffers on the native ROI.
      uint64_t pixels = uint64_t(face.box.width) * face.box.height;
      if (pixels * 256 + 240000000 > workspace)
        throw runtime_error(
            "Portrait workspace exceeds the configured memory budget");
      auto image = [NSData dataWithBytesNoCopy:const_cast<uint8_t *>(png)
                                        length:pngLen
                                  freeWhenDone:NO];
      auto other = detect(image, 1, {width, height}, &face);
      auto inside = candidateInterior(
          face, other, [&] { return silhouette(image, {width, height}); });
      predict(Mat(h, w, CV_8UC3, const_cast<uint8_t *>(rgb)),
              Mat(height, width, CV_8UC3, out), face, model, inside);
      *span = face.span;
      return 0;
    }
  } catch (Unchanged e) {
    snprintf(message, 256, "%s", e.reason);
    return 1;
  } catch (const std::exception &e) {
    snprintf(message, 256, "%s", e.what());
    return -1;
  } catch (...) {
    snprintf(message, 256, "Native inference failed");
    return -1;
  }
}
