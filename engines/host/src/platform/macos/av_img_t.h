/**
 * @file src/platform/macos/av_img_t.h
 * @brief Capture pool slot backed by a Core Video pixel buffer.
 */
#pragma once

#include <cstdint>

#include <CoreMedia/CoreMedia.h>
#include <CoreVideo/CoreVideo.h>

#include "src/platform/common.h"

namespace platf {
  // Readers share the image itself. Only replace its buffer after the capture
  // loop has reclaimed the slot from every consumer.
  struct av_img_t: img_t {
    ~av_img_t() override {
      release();
    }

    // Borrowed until the next assignment. FFmpeg takes its own reference.
    [[nodiscard]] CVPixelBufferRef pixel_buffer() const noexcept {
      return pixel_;
    }

    [[nodiscard]] OSType pixel_format() const noexcept {
      return format_;
    }

    // Called from AVCaptureVideoDataOutput's didOutput callback. The sample
    // format describes the pixel buffer's actual dimensions and FourCC.
    [[nodiscard]] bool assign(CMSampleBufferRef sample) noexcept {
      // The accessor returns null on error, including invalidated samples.
      // A separate validity query cannot protect against concurrent invalidation.
      auto pixel = sample ? CMSampleBufferGetImageBuffer(sample) : nullptr;
      if (!pixel) {
        return false;
      }
      if (pixel == pixel_) {
        return true;
      }

      // Read the immutable video description once. Avoid querying Core Video
      // again for every viewer of this same image.
      auto description = CMSampleBufferGetFormatDescription(sample);
      if (!description) {
        return false;
      }
      const auto size = CMVideoFormatDescriptionGetDimensions(description);
      const auto format = CMFormatDescriptionGetMediaSubType(description);
      if (size.width <= 0 || size.height <= 0) {
        return false;
      }

      // Only software encoding reads CPU memory. Never map VideoToolbox
      // surfaces or treat their two planes as a contiguous byte buffer.
      void *base = nullptr;
      std::size_t stride = 0;
      int pitch;
      switch (format) {
        case kCVPixelFormatType_32BGRA:
          pitch = 4;
          if (CVPixelBufferLockBaseAddress(pixel, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
            return false;
          }
          base = CVPixelBufferGetBaseAddress(pixel);
          stride = CVPixelBufferGetBytesPerRow(pixel);
          if (!base || stride < static_cast<std::size_t>(size.width) * pitch || stride > INT32_MAX) {
            CVPixelBufferUnlockBaseAddress(pixel, kCVPixelBufferLock_ReadOnly);
            return false;
          }
          break;
        case kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange:
          pitch = 1;
          break;
        case kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange:
          pitch = 2;
          break;
        default:
          return false;
      }

      CVPixelBufferRetain(pixel);
      release();
      pixel_ = pixel;
      format_ = format;
      data = static_cast<std::uint8_t *>(base);
      width = size.width;
      height = size.height;
      row_pitch = static_cast<std::int32_t>(stride);
      pixel_pitch = pitch;
      return true;
    }

  private:
    void release() noexcept {
      if (pixel_) {
        if (data) {
          CVPixelBufferUnlockBaseAddress(pixel_, kCVPixelBufferLock_ReadOnly);
        }
        CVPixelBufferRelease(pixel_);
      }
    }

    CVPixelBufferRef pixel_ {};
    OSType format_ {};
  };
}  // namespace platf
