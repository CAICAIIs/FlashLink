/**
 * @file src/platform/macos/nv12_zero_device.h
 * @brief Declarations for NV12 zero copy device on macOS.
 */
#pragma once

// local includes
#include "src/platform/common.h"

struct AVFrame;

namespace platf {
  /**
   * @brief Release an FFmpeg frame allocated by the capture or conversion backend.
   *
   * @param frame Video or graphics frame being processed.
   */
  void free_frame(AVFrame *frame);

  // AVFoundation configures one output for all viewers of a display.
  struct videotoolbox_surface_t {
    int width;
    int height;
    pix_fmt_e format;

    bool operator==(const videotoolbox_surface_t &) const = default;
    std::uint32_t pixel_format() const;
  };

  class nv12_zero_device: public avcodec_encode_device_t {
  public:
    explicit nv12_zero_device(videotoolbox_surface_t surface);
    int convert(img_t &img) override;
    int set_frame(AVFrame *frame, AVBufferRef *hw_frames_ctx) override;

  private:
    const videotoolbox_surface_t surface;
    util::safe_ptr<AVFrame, free_frame> av_frame;
  };
}  // namespace platf
