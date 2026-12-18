// SPDX-License-Identifier: GPL-3.0-only
// Core Video memory buffers only. No display, capture permission or encoder required.
#include <array>
#include <chrono>
#include <cstdio>
#include <memory>
#include <stdexcept>
#include <string>
#include <type_traits>
#include <vector>

#include "src/platform/macos/av_img_t.h"
#include "src/platform/macos/nv12_zero_device.h"

extern "C" {
#include <libavutil/frame.h>
}

namespace {
  // These checks must execute in Release builds.
#define FRAME_CHECK(expr) \
  do { \
    if (!(expr)) { \
      throw std::runtime_error(std::string(__func__) + ":" + std::to_string(__LINE__) + ": " #expr); \
    } \
  } while (false)

  using sample_t = std::unique_ptr<std::remove_pointer_t<CMSampleBufferRef>, decltype(&CFRelease)>;

  // Transfer the caller's +1 pixel ownership into the returned sample.
  sample_t make_sample(CVPixelBufferRef pixel) {
    CMVideoFormatDescriptionRef format = nullptr;
    CMSampleBufferRef sample = nullptr;
    const CMSampleTimingInfo timing {CMTimeMake(1, 60), kCMTimeZero, kCMTimeInvalid};
    auto status = CMVideoFormatDescriptionCreateForImageBuffer(kCFAllocatorDefault, pixel, &format);
    if (status == 0) {
      status = CMSampleBufferCreateReadyWithImageBuffer(kCFAllocatorDefault, pixel, format, &timing, &sample);
      CFRelease(format);
    }
    CVPixelBufferRelease(pixel);
    FRAME_CHECK(status == 0 && sample);
    return sample_t(sample, CFRelease);
  }

  // Caller-owned backing storage makes the last Core Video release observable.
  struct bgra_storage {
    std::vector<std::uint8_t> bytes;
    int releases = 0;

    sample_t make(std::size_t width, std::size_t height, std::size_t stride, std::uint8_t marker, OSType format = kCVPixelFormatType_32BGRA) {
      bytes.assign(height * stride, marker);
      CVPixelBufferRef pixel = nullptr;
      auto released = [](void *context, const void *) {
        ++static_cast<bgra_storage *>(context)->releases;
      };
      FRAME_CHECK(CVPixelBufferCreateWithBytes(kCFAllocatorDefault, width, height, format,
                                              bytes.data(), stride, released, this, nullptr, &pixel) == kCVReturnSuccess);
      return make_sample(pixel);
    }
  };

  void check_bgra() {
    bgra_storage a, b, unsupported;
    {
      platf::av_img_t image;
      auto first = a.make(50, 32, 256, 19);
      auto second = b.make(64, 32, 256, 23);
      FRAME_CHECK(image.assign(first.get()));
      FRAME_CHECK(image.assign(first.get()));
      first.reset();
      FRAME_CHECK(a.releases == 0 && image.data == a.bytes.data() && image.data[0] == 19);
      FRAME_CHECK(image.width == 50 && image.height == 32 && image.row_pitch == 256 && image.pixel_pitch == 4);

      FRAME_CHECK(!image.assign(nullptr));
      FRAME_CHECK(!image.assign(unsupported.make(64, 32, 256, 0, kCVPixelFormatType_32ARGB).get()));
      FRAME_CHECK(image.pixel_format() == kCVPixelFormatType_32BGRA);
      FRAME_CHECK(image.data == a.bytes.data() && image.width == 50 && a.releases == 0);
      FRAME_CHECK(image.assign(second.get()));
      second.reset();
      FRAME_CHECK(a.releases == 1 && b.releases == 0 && image.data[0] == 23);
    }
    FRAME_CHECK(a.releases == 1 && b.releases == 1);
  }

  sample_t planar_sample(OSType format, int width = 128, int height = 64) {
    CVPixelBufferRef pixel = nullptr;
    FRAME_CHECK(CVPixelBufferCreate(kCFAllocatorDefault, width, height, format, nullptr, &pixel) == kCVReturnSuccess);
    FRAME_CHECK(CVPixelBufferGetPlaneCount(pixel) == 2);
    return make_sample(pixel);
  }

  void check_planar(OSType format, int pitch, platf::pix_fmt_e encoder_format) {
    bgra_storage storage;
    platf::av_img_t image, empty;
    auto first = planar_sample(format);
    auto invalid = planar_sample(format);
    FRAME_CHECK(image.assign(first.get()));
    first.reset();
    auto pixel = image.pixel_buffer();
    FRAME_CHECK(image.pixel_pitch == pitch && image.width == 128 && image.height == 64);
    FRAME_CHECK(!image.data && !image.row_pitch && image.pixel_format() == format);
    FRAME_CHECK(CVPixelBufferGetPixelFormatType(pixel) == format);
    FRAME_CHECK(CVPixelBufferGetPlaneCount(pixel) == 2);
    FRAME_CHECK(CMSampleBufferInvalidate(invalid.get()) == 0);
    FRAME_CHECK(!image.assign(invalid.get()) && image.pixel_buffer() == pixel);

    // Exercise the actual FFmpeg handoff. A queued encoder frame can outlive
    // both the pool slot's previous sample and the device's reference.
    const platf::videotoolbox_surface_t surface {128, 64, encoder_format};
    FRAME_CHECK(surface.pixel_format() == format);
    platf::nv12_zero_device device(surface);
    FRAME_CHECK(device.convert(image) != 0);
    auto frame = av_frame_alloc();
    FRAME_CHECK(frame);
    frame->width = 128;
    frame->height = 64;
    FRAME_CHECK(device.set_frame(frame, nullptr) == 0);
    FRAME_CHECK(device.convert(image) == 0 && frame->data[3] == reinterpret_cast<uint8_t *>(pixel));
    auto queued = av_buffer_ref(frame->buf[0]);
    FRAME_CHECK(queued);
    FRAME_CHECK(device.convert(empty) != 0 && frame->buf[0]->data == queued->data);
    // Another viewer must not switch the active encoder's bit depth or size.
    auto wrong_frame = av_frame_alloc();
    FRAME_CHECK(wrong_frame);
    wrong_frame->width = 256;
    wrong_frame->height = 64;
    FRAME_CHECK(device.set_frame(wrong_frame, nullptr) != 0 && device.frame == frame);
    const auto other = encoder_format == platf::pix_fmt_e::nv12 ? platf::pix_fmt_e::p010 : platf::pix_fmt_e::nv12;
    const std::array<platf::videotoolbox_surface_t, 3> incompatible {{
      {128, 64, other},
      {256, 64, encoder_format},
      {128, 96, encoder_format},
    }};
    for (const auto &mismatch : incompatible) {
      FRAME_CHECK(mismatch != surface);
      FRAME_CHECK(image.assign(planar_sample(mismatch.pixel_format(), mismatch.width, mismatch.height).get()));
      FRAME_CHECK(device.convert(image) != 0);
      FRAME_CHECK(frame->data[3] == queued->data && frame->buf[0]->data == queued->data);
    }
    FRAME_CHECK(image.assign(planar_sample(format).get()));
    FRAME_CHECK(device.convert(image) == 0 && frame->data[3] != queued->data);
    FRAME_CHECK(CVPixelBufferGetPixelFormatType(reinterpret_cast<CVPixelBufferRef>(queued->data)) == format);
    av_buffer_unref(&queued);

    // Reusing a pool slot across backend changes must clear CPU mappings
    // when returning to VideoToolbox, and release the old BGRA lock exactly once.
    FRAME_CHECK(image.assign(storage.make(64, 32, 256, 41).get()));
    FRAME_CHECK(image.data && image.data[0] == 41 && device.convert(image) != 0);
    FRAME_CHECK(image.assign(planar_sample(format).get()));
    FRAME_CHECK(!image.data && !image.row_pitch && storage.releases == 1);
  }

  // Reproduce the three shared wrappers previously constructed by display.mm.
  // Keep the comparison in the test binary, outside the shipping capture path.
  struct retained_sample {
    CMSampleBufferRef ref;
    explicit retained_sample(CMSampleBufferRef sample): ref(sample) {
      CFRetain(ref);
    }
    ~retained_sample() {
      CFRelease(ref);
    }
  };

  struct locked_pixel {
    CVPixelBufferRef ref;
    explicit locked_pixel(CMSampleBufferRef sample): ref(CMSampleBufferGetImageBuffer(sample)) {
      FRAME_CHECK(CVPixelBufferLockBaseAddress(ref, kCVPixelBufferLock_ReadOnly) == kCVReturnSuccess);
    }
    ~locked_pixel() {
      CVPixelBufferUnlockBaseAddress(ref, kCVPixelBufferLock_ReadOnly);
    }
  };

  struct legacy_image: platf::img_t {
    struct ownership {
      std::shared_ptr<retained_sample> sample;
      std::shared_ptr<locked_pixel> pixel;
      uint8_t *data;
    };

    std::shared_ptr<retained_sample> sample;
    std::shared_ptr<locked_pixel> pixel;

    bool assign(CMSampleBufferRef next) {
      auto new_sample = std::make_shared<retained_sample>(next);
      auto new_pixel = std::make_shared<locked_pixel>(new_sample->ref);
      auto previous = std::make_shared<ownership>(ownership {sample, pixel, data});
      sample = new_sample;
      pixel = new_pixel;
      data = static_cast<uint8_t *>(CVPixelBufferGetBaseAddress(pixel->ref));
      width = static_cast<int>(CVPixelBufferGetWidth(pixel->ref));
      height = static_cast<int>(CVPixelBufferGetHeight(pixel->ref));
      row_pitch = static_cast<int>(CVPixelBufferGetBytesPerRow(pixel->ref));
      pixel_pitch = row_pitch / width;
      previous.reset();
      return true;
    }
  };

  template<class Image>
  double measure(const std::array<CMSampleBufferRef, 2> &frames, int count) {
    Image image;
    const auto pixel = CMSampleBufferGetImageBuffer(frames.front());
    const bool bgra = CVPixelBufferGetPixelFormatType(pixel) == kCVPixelFormatType_32BGRA;
    std::uint64_t checksum = 0;
    const auto start = std::chrono::steady_clock::now();
    for (int i = 0; i < count; ++i) {
      FRAME_CHECK(image.assign(frames[i % 2]));
      checksum += image.width + image.height;
      if (bgra) {
        FRAME_CHECK(image.data);
        checksum += image.data[0] + image.row_pitch + image.pixel_pitch;
      }
    }
    const auto elapsed = std::chrono::steady_clock::now() - start;
    FRAME_CHECK(checksum == static_cast<std::uint64_t>(count) * (1920 + 1080 + (bgra ? 7680 + 4 + 21 : 0)));
    return std::chrono::duration<double, std::nano>(elapsed).count() / count;
  }

  void benchmark(const char *name, sample_t first, sample_t second) {
    const std::array frames {first.get(), second.get()};
    measure<legacy_image>(frames, 5000);
    measure<platf::av_img_t>(frames, 5000);
    constexpr int count = 100000;
    for (int round = 0; round < 9; ++round) {
      std::array<double, 2> ns {};
      for (int i = 0; i < 2; ++i) {
        const int index = (i + round) % 2;
        ns[index] = index ? measure<platf::av_img_t>(frames, count) : measure<legacy_image>(frames, count);
      }
      std::printf("macOS %s frame reassignment round=%d frames=%d legacy_ns/frame=%.2f current_ns/frame=%.2f "
                  "explicit_wrapper_make_shared_calls/frame=3->0\n", name, round + 1, count, ns[0], ns[1]);
    }
  }
}  // namespace

int flashlink_macos_frame_tests() {
  try {
    check_bgra();
    check_planar(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, 1, platf::pix_fmt_e::nv12);
    check_planar(kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange, 2, platf::pix_fmt_e::p010);
    bgra_storage a, b;
    benchmark("BGRA", a.make(1920, 1080, 7680, 19), b.make(1920, 1080, 7680, 23));
    for (auto format : std::array<OSType, 2> {kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange}) {
      benchmark(format == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange ? "NV12" : "P010",
                planar_sample(format, 1920, 1080), planar_sample(format, 1920, 1080));
    }
  } catch (const std::exception &error) {
    std::fprintf(stderr, "macOS frame test failed: %s\n", error.what());
    return 1;
  }
  return 0;
}
