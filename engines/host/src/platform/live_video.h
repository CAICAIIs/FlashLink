#pragma once

namespace platf {
  // These are in-session controls only. A true flag lets the active backend
  // decide whether a request is supported. It does not guarantee success.
  struct live_video_caps_t {
    bool bitrate {};
    bool framerate {};
    bool resolution {};
    bool cursor {};
  };

  inline constexpr live_video_caps_t live_video {
#ifdef _WIN32
    .bitrate = true,
    .framerate = true,
    .resolution = true,
    .cursor = true,
#endif
  };
}  // namespace platf
