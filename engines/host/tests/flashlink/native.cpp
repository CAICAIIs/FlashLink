// Host regression tests. Run via --test-native in a management test build.
#include <array>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <future>
#include <optional>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>

#include <src/config.h>
#include <src/display_encoder.h>
#include <src/display_selection.h>
#include <src/platform/windows/flashlink_loopback_timeline.h>
#include <src/platform/windows/pointer_viewport.h>
#include <src/video.h>
#include <src/live_setting.h>

#ifdef _WIN32
namespace platf::audio::tests {
  capture_e sample_after_route_update(bool opened_controller_route, bool current_controller_route);
}
#endif

namespace {
  using namespace std::chrono_literals;

  // Some checks invoke the operation being tested. Always evaluate them in Release builds.
#define FL_CHECK(expr) \
  do { \
    if (!(expr)) { \
      throw std::runtime_error(std::string(__func__) + " at line " + std::to_string(__LINE__) + ": " #expr); \
    } \
  } while (false)

  struct display_fixture {
    video::display_switch_t control;
    int external = 0, internal = 0;
    const video::display_target_t hdmi {"HDMI", "monitor-a"}, panel {"Panel", "monitor-b"};

    display_fixture() {
      control.prefer(hdmi);
      control.attach(&external, hdmi, {});
      FL_CHECK(control.confirm(&external, 17, [] { return true; }));
    }

    std::future<bool> select(std::chrono::milliseconds timeout = 2s) {
      return std::async(std::launch::async, [this, timeout] {
        return control.request({"Panel", "monitor-b"}, 17, timeout);
      });
    }

    void await_request() {
      const auto deadline = std::chrono::steady_clock::now() + 1s;
      while (!control.needs_refresh() && std::chrono::steady_clock::now() < deadline) {
        std::this_thread::yield();
      }
      FL_CHECK(control.needs_refresh());
    }

    void manual_switch_idr_deadline() {
      FL_CHECK(control.idr_budget(&external, 17, true) == 5s);
      control.begin_refresh();
      control.attach(&internal, panel, {});
      FL_CHECK(control.idr_budget(&internal, 17, true) == 5s);
      FL_CHECK(control.confirm(&internal, 17, [] { return true; }));

      auto request = std::async(std::launch::async, [&] { return control.request(hdmi, 17, 2s); });
      await_request();
      const auto command = control.begin_refresh();
      control.attach(&external, hdmi, command);
      FL_CHECK(control.idr_budget(&external, 17, true) == 1500ms);
      FL_CHECK(control.idr_budget(&external, 17, false) == 5s);
      FL_CHECK(control.idr_budget(&external, 18, true) == 5s);
      FL_CHECK(control.idr_budget(&internal, 17, true) == 5s);
      FL_CHECK(control.confirm(&external, 17, [] { return true; }));
      FL_CHECK(request.get());
      FL_CHECK(control.idr_budget(&external, 17, true) == 5s);
    }

    void temporary_display_keeps_preference() {
      control.begin_refresh();
      control.attach(&internal, panel, {});
      FL_CHECK(control.confirm(&internal, 17, [] { return true; }));
      FL_CHECK(control.current_target().name == "Panel");
      FL_CHECK(control.preferred_target().device_id == "monitor-a");
    }

    void commit_after_requesting_viewer_frame() {
      auto result = select();
      await_request();
      auto command = control.begin_refresh();
      FL_CHECK(command);
      control.attach(&internal, panel, command);
      FL_CHECK(!control.confirm(&internal, 17, [] { return false; }));
      FL_CHECK(control.confirm(&internal, 18, [] { return true; }));
      FL_CHECK(control.current_target().name.empty());
      FL_CHECK(result.wait_for(0ms) == std::future_status::timeout);
      FL_CHECK(control.confirm(&internal, 17, [] { return true; }));
      FL_CHECK(result.get());
      FL_CHECK(control.current_target().name == "Panel");
      FL_CHECK(control.preferred_target().device_id == "monitor-b");
    }

    void hotplug_reuses_output_name() {
      const video::display_target_t replacement {"HDMI", "new-monitor"};
      auto result = std::async(std::launch::async, [&] { return control.request(replacement, 17, 2s); });
      await_request();
      auto command = control.begin_refresh();
      FL_CHECK(command);
      control.attach(&internal, replacement, command);
      FL_CHECK(control.confirm(&internal, 17, [] { return true; }));
      FL_CHECK(result.get());
      FL_CHECK(control.current_target().device_id == replacement.device_id);
    }

    void late_keyframe_after_timeout() {
      auto result = select(200ms);
      await_request();
      auto command = control.begin_refresh();
      control.attach(&internal, panel, command);
      FL_CHECK(!result.get());
      bool published = false;
      FL_CHECK(!control.confirm(&internal, 17, [&] { published = true; return true; }));
      FL_CHECK(!published);
      FL_CHECK(control.needs_refresh());
      FL_CHECK(control.preferred_target().name == "HDMI");
    }

    void rejection_and_teardown() {
      auto result = select();
      await_request();
      auto command = control.begin_refresh();
      control.attach(&internal, panel, command);
      control.reject(&internal, 18);
      FL_CHECK(!control.needs_refresh());
      control.reject(&internal, 17);
      FL_CHECK(!result.get());
      FL_CHECK(control.failed_outputs() == std::vector<std::string>{"Panel"});
      control.begin_refresh();
      control.attach(&external, hdmi, {});
      FL_CHECK(control.confirm(&external, 17, [] { return true; }));
      FL_CHECK(control.failed_outputs().empty());
      auto next = select();
      await_request();
      control.stop();
      FL_CHECK(!next.get());
      FL_CHECK(control.current_target().name.empty());
    }
  };

  void retry_compatible_encoder() {
    const int unavailable = 1, preferred = 2, fallback = 3;
    const std::array backends {&unavailable, &preferred, &fallback};
    std::vector<int> attempts;
    const auto result = video::try_display_encoders(preferred, backends,
      [&](int backend) { return backend != unavailable; },
      [&](int backend) {
        attempts.push_back(backend);
        return backend == preferred ? video::display_encode_result_e::retry_encoder : video::display_encode_result_e::finished;
      });
    FL_CHECK(result == video::display_encode_result_e::finished);
    FL_CHECK(attempts == (std::vector<int> {2, 3}));
  }

  void no_retry_after_publication() {
    const int preferred = 1, alternate = 2;
    const std::array backends {&preferred, &alternate};
    for (const auto outcome : {video::display_encode_result_e::failed, video::display_encode_result_e::finished}) {
      int attempts = 0;
      const auto result = video::try_display_encoders(preferred, backends,
        [](int) { return true; },
        [&](int) { ++attempts; return outcome; });
      FL_CHECK(result == outcome);
      FL_CHECK(attempts == 1);
    }
  }

  // No capture or encoder worker runs during this probe. A disabled setting
  // must reply immediately, even if the first image never arrives.
  template<class Request, class Result, bool Supported>
  void check_live_channel(stream::live_setting_channel_t<Request, Result, Supported> channel, Request update) {
    using status = video::bitrate_status_e;
    auto mail = std::make_shared<safe::mail_raw_t>();
    channel.requests = mail->event<Request>("request");
    channel.results = mail->event<Result>("result");
    Request probe {};
    probe.id = 41;
    const auto later = std::chrono::steady_clock::now() + 10s;

#ifdef _WIN32
    FL_CHECK(!channel.submit(probe));
    FL_CHECK(channel.submit(update) == status::failed);
    auto pending = channel.requests->try_pop();
    FL_CHECK(pending && pending->id == probe.id);
    // The active Windows backend remains authoritative for each query.
    channel.results->raise(Result {probe.id, status::unsupported, 0});
    auto reply = channel.poll(later);
    FL_CHECK(reply && reply->id == probe.id && reply->status == status::unsupported);
    FL_CHECK(!channel.submit(update));
    reply = channel.poll(later);
    FL_CHECK(reply && reply->id == update.id && reply->status == status::failed);
#else
    FL_CHECK(channel.submit(probe) == status::unsupported);
    FL_CHECK(channel.submit(update) == status::unsupported);
#endif
    FL_CHECK(!channel.requests->peek());
    FL_CHECK(!channel.deadline);
    FL_CHECK(!channel.poll(later));
  }

  void live_settings_without_frames() {
    check_live_channel(stream::bitrate_channel_t {}, video::bitrate_request_t {42, 8000, 5708});
    check_live_channel(stream::framerate_channel_t {}, video::framerate_request_t {42, 60});
    check_live_channel(stream::resolution_channel_t {}, video::resolution_request_t {42, video::pack_resolution(1920, 1080)});
    check_live_channel(stream::cursor_channel_t {}, video::cursor_request_t {42, 2});
  }

  void per_viewer_cursor() {
    bool show = true;
    const auto set = [&](uint32_t value, bool shared = false, bool supported = true) {
      auto result = video::apply_cursor_request(show, {42, value}, supported, shared);
      FL_CHECK(result.id == 42u);
      return result;
    };
    FL_CHECK(set(0).value == 1u);
    FL_CHECK(set(2).value == 2u);
    FL_CHECK(set(0, true).value == 1u);
    FL_CHECK(set(2, true).status == video::bitrate_status_e::failed);
    FL_CHECK(set(0).value == 2u);
    FL_CHECK(set(42).status == video::bitrate_status_e::invalid);
    FL_CHECK(set(1).value == 1u);
    FL_CHECK(set(2, false, false).status == video::bitrate_status_e::unsupported);
    FL_CHECK(set(0).value == 1u);
  }

  void live_resolution_bounds() {
    FL_CHECK(video::valid_live_resolution(video::pack_resolution(2560, 1440)));
    FL_CHECK(video::valid_live_resolution(video::pack_resolution(2160, 4096)));
    FL_CHECK(!video::valid_live_resolution(0));
    FL_CHECK(!video::valid_live_resolution(video::pack_resolution(1921, 1080)));
    FL_CHECK(!video::valid_live_resolution(video::pack_resolution(4096, 4096)));
    FL_CHECK(!video::valid_live_resolution(video::pack_resolution(8192, 64)));
  }

  struct test_encoder: video::encode_session_t {
    video::bitrate_status_e status = video::bitrate_status_e::unsupported;
    std::vector<int> budgets;
    std::vector<int> rates;

    video::bitrate_status_e set_video_bitrate(int kbps) override {
      budgets.push_back(kbps);
      return status;
    }

    video::bitrate_status_e set_framerate(int fps) override {
      rates.push_back(fps);
      return status;
    }

    int convert(platf::img_t &) override { return 0; }
    void request_idr_frame() override {}
    void request_normal_frame() override {}
    void invalidate_ref_frames(int64_t, int64_t) override {}
  };

  void live_bitrate_commit() {
    test_encoder encoder;

    video::config_t config {};
    config.configured_bitrate = 8000;
    config.bitrate = 5708;
    const auto request = [&](uint32_t total, int video_kbps) {
      const auto result = video::apply_live_bitrate(encoder, config, {42, total, video_kbps});
      FL_CHECK(42u == result.id);
      return result;
    };

    FL_CHECK(request(0, 0).status == video::bitrate_status_e::unsupported);
    encoder.status = video::bitrate_status_e::applied;
    FL_CHECK(request(0, 0).total_kbps == 8000u);
    FL_CHECK(request(24000, 18508).total_kbps == 24000u);
    FL_CHECK(config.bitrate == 18508);
    FL_CHECK(request(24000, 18508).total_kbps == 24000u);  // Retry just queries the encoder.
    encoder.status = video::bitrate_status_e::failed;
    auto result = request(8000, 5708);
    FL_CHECK(result.status == video::bitrate_status_e::failed);
    FL_CHECK(result.total_kbps == 24000u);
    FL_CHECK(config.bitrate == 18508);
    FL_CHECK(encoder.budgets == (std::vector<int> {0, 0, 18508, 0, 5708}));
  }

  void live_framerate_commit() {
    test_encoder encoder;
    encoder.status = video::bitrate_status_e::applied;

    video::config_t config {};
    config.framerate = 60;
    config.framerateX100 = 5994;
    config.bitrate = 5708;
    const auto request = [&](uint32_t fps, bool dynamic_capture = true) {
      auto result = video::apply_live_framerate(encoder, config, dynamic_capture, {55, fps});
      FL_CHECK(result.id == 55u);
      return result;
    };
    FL_CHECK(request(30, false).status == video::bitrate_status_e::unsupported);
    FL_CHECK(request(0).fps == 60u);
    FL_CHECK(request(60).fps == 60u);
    FL_CHECK(config.framerateX100 == 5994);
    encoder.status = video::bitrate_status_e::failed;
    FL_CHECK(request(120).fps == 60u);
    FL_CHECK(config.framerateX100 == 5994);
    encoder.status = video::bitrate_status_e::applied;
    FL_CHECK(request(30).fps == 30u);
    FL_CHECK(config.framerateX100 == 0);
    FL_CHECK(request(120).fps == 120u);
    FL_CHECK(config.bitrate == 5708);
    FL_CHECK(encoder.rates == (std::vector<int> {0, 0, 120, 30, 120}));
  }

  void per_peer_cadence() {
    using clock = std::chrono::steady_clock;
    const auto fastest = std::chrono::nanoseconds(1s) / 120;
    for (int rate : {30, 60, 90, 120}) {
      std::optional<clock::time_point> phase;
      int frames = 0;
      for (int i = 0; i < 120; ++i) {
        frames += video::capture_frame_due(phase, clock::time_point {} + fastest * i, std::chrono::nanoseconds(1s) / rate, fastest);
      }
      FL_CHECK(frames == rate);
    }
  }

  void shared_capture_phase() {
    using clock = std::chrono::steady_clock;
    const auto tick = std::chrono::nanoseconds(1s) / 120;
    const auto observer_interval = std::chrono::nanoseconds(1s) / 30;
    std::optional<clock::time_point> phase;
    int frames = 0;
    // The other peer switches every 50 ms. Each new capture pacing group can
    // produce its first picture immediately, even just after the last group ended.
    for (int i = 0; i < 120; ++i) {
      const int capture_ticks = (i / 6) % 2 == 0 ? 2 : 4;
      if ((i % 6) % capture_ticks == 0) {
        const auto fastest = capture_ticks == 4 ? observer_interval : std::chrono::nanoseconds(1s) / 60;
        frames += video::capture_frame_due(phase, clock::time_point {} + i * tick, observer_interval, fastest);
      }
    }
    FL_CHECK(frames == 30);
  }

  struct screen_rect {
    int left, top, right, bottom;
  };

  struct cursor_point {
    int x, y;
  };

  void pointer_across_displays() {
    screen_rect screen {-1920, -540, 0, 540};
    cursor_point cursor {50, 20};
    unsigned moves = 0;
    auto read = [&] { return std::optional<cursor_point> {cursor}; };
    auto move = [&](int x, int y) {
      ++moves;
      cursor = {x, y};
      return true;
    };
    FL_CHECK(platf::ensure_pointer_in_rect(screen, false, read, move));
    FL_CHECK(cursor.x == -960);
    FL_CHECK(cursor.y == 0);
    cursor = {-10, 530};
    FL_CHECK(platf::ensure_pointer_in_rect(screen, true, read, move));
    FL_CHECK(moves == 1u);
    // Another viewer or the local user moved the one shared Windows cursor.
    cursor.x = 0;
    FL_CHECK(!platf::ensure_pointer_in_rect(screen, true, read, move));
    FL_CHECK(moves == 1u);
    FL_CHECK(platf::ensure_pointer_in_rect(screen, false, read, move));
    FL_CHECK(moves == 2u);
  }

  void unreachable_pointer() {
    screen_rect screen {0, 1080, 1920, 2160};
    auto outside = [] { return std::optional<cursor_point> {cursor_point {50, 30}}; };
    auto unavailable = [] { return std::optional<cursor_point> {}; };
    auto clipped = [](int, int) { return true; };  // OS reports success but the cursor stayed outside.
    auto denied = [](int, int) { return false; };
    FL_CHECK(!platf::ensure_pointer_in_rect(screen, false, unavailable, clipped));
    FL_CHECK(!platf::ensure_pointer_in_rect(screen, false, outside, denied));
    FL_CHECK(!platf::ensure_pointer_in_rect(screen, false, outside, clipped));
  }

#ifdef _WIN32
  void route_change_before_buffered_audio() {
    using platf::audio::tests::sample_after_route_update;
    FL_CHECK(sample_after_route_update(false, true) == platf::capture_e::reinit);
    FL_CHECK(sample_after_route_update(true, false) == platf::capture_e::reinit);
    // Even a controller route on fallback retains its requested route, so it stays open.
    FL_CHECK(sample_after_route_update(true, true) == platf::capture_e::ok);
    FL_CHECK(sample_after_route_update(false, false) == platf::capture_e::ok);
  }
#endif

  void mix_endpoint_clocks() {
    platf::audio::loopback_timeline_t timeline(2);
    timeline.reserve(8);
    std::vector<float> output(6);
    const float a[] = {0.25f, 0.5f, 0.5f, 0.25f, 0.75f, -0.75f};
    const float b[] = {0.75f, -0.5f, 0.5f, -0.5f};
    timeline.add(10, 11, 3, a, 3);
    timeline.add(10, 12, 2, b, 2);
    FL_CHECK(timeline.read(10, output));
    FL_CHECK(output == (std::vector<float> {0, 0, 0.25f, 0.5f, 1.0f, -0.25f}));
    timeline.reserve(16);
    FL_CHECK(timeline.read(13, output));
    FL_CHECK(output == (std::vector<float> {1.0f, -1.0f, 0, 0, 0, 0}));
    FL_CHECK(!timeline.read(16, output));
  }

  void stale_packet_timestamps() {
    platf::audio::loopback_packet_clock_t clock(48000);
    auto first = clock.place(50, 480, 1000, 2920, true, false, false);
    FL_CHECK(first.start == 2440);
    auto stale = clock.place(100, 480, 1480, 3400, true, false, true);
    FL_CHECK(stale.start == 2920);
    auto backwards = clock.place(3210, 480, 1960, 3880, true, false, false);
    FL_CHECK(backwards.start == 3210);
    FL_CHECK(backwards.mix_from == 3400);
    FL_CHECK(backwards.duration == 480u);
    auto contiguous = clock.place(4000, 480, 2440, 4360, true, false, true);
    FL_CHECK(contiguous.start == 3690);
  }

  void resample_clock_drift() {
    platf::audio::loopback_timeline_t timeline(2);
    timeline.reserve(8);
    const float packet[] = {0.0f, 0.5f, 1.0f, -0.5f};
    timeline.add(0, 0, 2, packet, 3);
    std::vector<float> output(6);
    FL_CHECK(timeline.read(0, output));
    FL_CHECK(output == (std::vector<float> {0.0f, 0.5f, 0.5f, 0.0f, 1.0f, -0.5f}));
  }

  void silent_and_late_packets() {
    platf::audio::loopback_timeline_t timeline(1);
    timeline.reserve(4);
    std::vector<float> output(4);
    const float samples[] = {0.75f, 0.5f, 0.25f, 0.125f};
    timeline.add(19, 17, 4, samples, 4);
    timeline.add(19, 19, 4, nullptr, 4);
    FL_CHECK(timeline.read(19, output));
    FL_CHECK(output == (std::vector<float> {0.25f, 0.125f, 0, 0}));
    FL_CHECK(!timeline.read(23, output));
    FL_CHECK(output == std::vector<float>(4, 0));
  }

#undef FL_CHECK
}  // namespace

int flashlink_native_tests() {
  static constexpr void (*cases[])() = {
    [] { display_fixture {}.manual_switch_idr_deadline(); },
    [] { display_fixture {}.temporary_display_keeps_preference(); },
    [] { display_fixture {}.commit_after_requesting_viewer_frame(); },
    [] { display_fixture {}.hotplug_reuses_output_name(); },
    [] { display_fixture {}.late_keyframe_after_timeout(); },
    [] { display_fixture {}.rejection_and_teardown(); },
    retry_compatible_encoder,
    no_retry_after_publication,
    live_settings_without_frames,
    per_viewer_cursor,
    live_resolution_bounds,
    live_bitrate_commit,
    live_framerate_commit,
    per_peer_cadence,
    shared_capture_phase,
    pointer_across_displays,
    unreachable_pointer,
#ifdef _WIN32
    route_change_before_buffered_audio,
#endif
    mix_endpoint_clocks,
    stale_packet_timestamps,
    resample_clock_drift,
    silent_and_late_packets,
  };

  try {
    for (auto test : cases) {
      test();
    }
  } catch (const std::exception &error) {
    std::fprintf(stderr, "Native host test failed: %s\n", error.what());
    return 1;
  }
  std::printf("Native host tests passed (%zu)\n", std::size(cases));
  return 0;
}
