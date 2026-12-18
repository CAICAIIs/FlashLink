/**
 * @file src/platform/macos/nv12_zero_device.cpp
 * @brief Definitions for NV12 zero copy device on macOS.
 */
// local includes
#include "src/platform/macos/av_img_t.h"
#include "src/platform/macos/nv12_zero_device.h"
#include "src/video.h"

extern "C" {
#include "libavutil/imgutils.h"
}

namespace platf {

  /**
   * @brief Release an FFmpeg frame allocated by the capture or conversion backend.
   */
  void free_frame(AVFrame *frame) {
    av_frame_free(&frame);
  }

  /**
   * @brief Release a backend buffer allocated for capture or conversion.
   *
   * @param opaque Opaque user pointer provided to the callback.
   * @param data Payload or state data to serialize, deserialize, or forward.
   */
  void free_buffer(void *opaque, uint8_t *data) {
    CVPixelBufferRelease((CVPixelBufferRef) data);
  }

  std::uint32_t videotoolbox_surface_t::pixel_format() const {
    return format == pix_fmt_e::nv12 ? kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange : kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange;
  }

  nv12_zero_device::nv12_zero_device(videotoolbox_surface_t surface):
      surface(surface) {
    // The shared encoder setup uses this marker to select hardware conversion.
    data = this;
  }

  int nv12_zero_device::convert(platf::img_t &img) {
    auto &image = static_cast<av_img_t &>(img);
    auto pixel = image.pixel_buffer();
    if (!pixel || img.data || !av_frame || img.width != av_frame->width || img.height != av_frame->height ||
        image.pixel_format() != surface.pixel_format()) {
      return -1;
    }

    // FFmpeg can reference this pixel after the capture pool reuses its slot.
    // av_buffer_create leaves ownership with us if the allocation fails.
    CVPixelBufferRetain(pixel);
    auto next = av_buffer_create(reinterpret_cast<uint8_t *>(pixel), 0, free_buffer, nullptr, 0);
    if (!next) {
      CVPixelBufferRelease(pixel);
      return -1;
    }

    av_buffer_unref(&av_frame->buf[0]);
    av_frame->buf[0] = next;
    av_frame->data[3] = reinterpret_cast<uint8_t *>(pixel);
    return 0;
  }

  int nv12_zero_device::set_frame(AVFrame *frame, AVBufferRef *hw_frames_ctx) {
    if (!frame || frame->width != surface.width || frame->height != surface.height) {
      av_frame_free(&frame);
      return -1;
    }
    av_frame.reset(frame);
    this->frame = frame;
    return 0;
  }
}  // namespace platf
