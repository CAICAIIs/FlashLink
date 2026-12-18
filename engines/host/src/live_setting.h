#pragma once

#include <chrono>
#include <optional>

#include "platform/live_video.h"
#include "thread_safe.h"
#include "video.h"

namespace stream {
  /// At most one request per setting and per authenticated peer may be in flight.
  template<class Request, class Result, bool Supported>
  struct live_setting_channel_t {
    safe::mail_raw_t::event_t<Request> requests;
    safe::mail_raw_t::event_t<Result> results;
    std::optional<std::chrono::steady_clock::time_point> deadline;

    // An empty result means the capture or encoder thread will reply. Unsupported
    // probes must not wait for a frame or turn into a transient timeout.
    [[nodiscard]] std::optional<video::bitrate_status_e> submit(Request request) {
      if constexpr (!Supported) {
        return video::bitrate_status_e::unsupported;
      }
      if (deadline) {
        return video::bitrate_status_e::failed;
      }
      deadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(1500);
      requests->raise(request);
      return std::nullopt;
    }

    std::optional<Result> poll(std::chrono::steady_clock::time_point now) {
      if constexpr (!Supported) {
        return std::nullopt;
      }
      if (deadline) {
        if (auto result = results->try_pop()) {
          deadline.reset();
          return result;
        }
        if (now >= *deadline) {
          // Cancel only a request that the encoder hasn't claimed yet.
          if (auto stale = requests->try_pop()) {
            deadline.reset();
            return Result {stale->id, video::bitrate_status_e::failed, 0};
          }
        }
      }
      return {};
    }
  };

  using bitrate_channel_t = live_setting_channel_t<video::bitrate_request_t, video::bitrate_result_t, platf::live_video.bitrate>;
  using framerate_channel_t = live_setting_channel_t<video::framerate_request_t, video::framerate_result_t, platf::live_video.framerate>;
  using resolution_channel_t = live_setting_channel_t<video::resolution_request_t, video::resolution_result_t, platf::live_video.resolution>;
  using cursor_channel_t = live_setting_channel_t<video::cursor_request_t, video::cursor_result_t, platf::live_video.cursor>;
}  // namespace stream
