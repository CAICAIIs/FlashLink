/**
 * @file src/platform/macos/display.mm
 * @brief Definitions for display capture on macOS.
 */

// standard includes
#include <IOKit/IOKitLib.h>
#include <algorithm>
#include <charconv>
#include <chrono>
#include <mutex>
#include <optional>
#include <string_view>
#include <vector>

// local includes
#include "src/config.h"
#include "src/display_device.h"
#include "src/logging.h"
#include "src/platform/common.h"
#include "src/platform/macos/av_img_t.h"
#include "src/platform/macos/av_video.h"
#include "src/platform/macos/misc.h"
#include "src/platform/macos/nv12_zero_device.h"

// Avoid conflict between AVFoundation and libavutil both defining AVMediaType
/**
 * @def AVMediaType
 * @brief Macro for AV media type.
 */
#define AVMediaType AVMediaType_FFmpeg
#include "src/video.h"
#undef AVMediaType

namespace platf {
  using namespace std::literals;

  namespace {
    std::optional<CGDirectDisplayID> parse_display_id(std::string_view display_name) {
      if (display_name.empty()) {
        return std::nullopt;
      }

      CGDirectDisplayID display_id {};
      const auto *const begin {display_name.data()};
      const auto *const end {display_name.data() + display_name.size()};
      const auto [ptr, ec] {std::from_chars(begin, end, display_id)};
      if (ec != std::errc {} || ptr != end) {
        return std::nullopt;
      }

      return display_id;
    }

    videotoolbox_surface_t videotoolbox_surface(const video::config_t &config) {
      const auto colorspace {video::colorspace_from_client_config(config, false)};
      return {config.width, config.height, colorspace.bit_depth == 10 ? pix_fmt_e::p010 : pix_fmt_e::nv12};
    }
  }  // namespace

  /**
   * @brief macOS display capture source and image buffers.
   */
  struct av_display_t: public display_t {
    AVVideo *av_capture {};  ///< AV capture.
    CGDirectDisplayID display_id {};  ///< Display ID.
    std::unique_ptr<display_device::DisplayPowerGuardInterface> display_power_guard;  ///< Display power guard.

    std::optional<videotoolbox_surface_t> surface;

    bool can_share_capture(const video::config_t &config) const override {
      return !surface || *surface == videotoolbox_surface(config);
    }

    ~av_display_t() override {
      [av_capture release];
    }

    capture_e capture(const push_captured_image_cb_t &push_captured_image_cb, const pull_free_image_cb_t &pull_free_image_cb, bool *cursor) override {
      auto signal = [av_capture capture:^(CMSampleBufferRef sampleBuffer) {
        std::shared_ptr<img_t> img_out;
        if (!pull_free_image_cb(img_out)) {
          return false;
        }

        // The delegate keeps sampleBuffer valid while we wait for a pool slot.
        // A missing or unusable image must never republish the previous frame.
        const bool captured = static_cast<av_img_t &>(*img_out).assign(sampleBuffer);
        return push_captured_image_cb(std::move(img_out), captured);
      }];
      if (!signal) {
        return capture_e::error;
      }

      // FIXME: We should time out if an image isn't returned for a while
      dispatch_semaphore_wait(signal, DISPATCH_TIME_FOREVER);

      return capture_e::ok;
    }

    /**
     * @brief Allocate an image buffer compatible with this display backend.
     *
     * @return Allocated img object, or null when unavailable.
     */
    std::shared_ptr<img_t> alloc_img() override {
      return std::make_shared<av_img_t>();
    }

    /**
     * @brief Create AVCodec encode device.
     *
     * @param pix_fmt Sunshine pixel format to convert or allocate for.
     * @return Constructed AVCodec encode device object.
     */
    std::unique_ptr<avcodec_encode_device_t> make_avcodec_encode_device(pix_fmt_e pix_fmt) override {
      if (!surface && pix_fmt == pix_fmt_e::yuv420p) {
        return std::make_unique<avcodec_encode_device_t>();
      } else if (surface && surface->format == pix_fmt) {
        return std::make_unique<nv12_zero_device>(*surface);
      } else {
        BOOST_LOG(error) << "Unsupported Pixel Format."sv;
        return nullptr;
      }
    }

    /**
     * @brief Populate a fallback image when real capture data is unavailable.
     *
     * @param img Image or frame object to read from or populate.
     * @return Capture status reported to the streaming pipeline.
     */
    int dummy_img(img_t *img) override {
      if (!platf::is_screen_capture_allowed()) {
        // If we don't have the screen capture permission, this function will hang
        // indefinitely without doing anything useful. Exit instead to avoid this.
        // A non-zero return value indicates failure to the calling function.
        return 1;
      }

      __block bool captured = false;
      auto signal = [av_capture capture:^(CMSampleBufferRef sampleBuffer) {
        captured = static_cast<av_img_t *>(img)->assign(sampleBuffer);
        return false;
      }];
      if (!signal) {
        return 1;
      }

      dispatch_semaphore_wait(signal, DISPATCH_TIME_FOREVER);
      return captured ? 0 : 1;
    }
  };

  std::shared_ptr<display_t> display(platf::mem_type_e hwdevice_type, const std::string &display_name, const video::config_t &config) {
    if (hwdevice_type != platf::mem_type_e::system && hwdevice_type != platf::mem_type_e::videotoolbox) {
      BOOST_LOG(error) << "Could not initialize display with the given hw device type."sv;
      return nullptr;
    }

    auto display = std::make_shared<av_display_t>();

    BOOST_LOG(debug) << "Waking display for capture selector ["sv << display_name << ']';
    if (!display_device::wake_display(display_name, 1s)) {
      BOOST_LOG(debug) << "Display wake attempt did not expose the requested display ["sv << display_name << ']';
    }

    display->display_power_guard = display_device::keep_display_awake("Sunshine display capture");
    if (display->display_power_guard) {
      BOOST_LOG(debug) << "Keeping display awake for capture"sv;
    } else {
      BOOST_LOG(debug) << "Unable to create display sleep prevention assertion"sv;
    }

    // Default to main display
    display->display_id = CGMainDisplayID();

    if (const auto configured_display_id {parse_display_id(display_name)}) {
      display->display_id = *configured_display_id;
    } else if (!display_name.empty()) {
      BOOST_LOG(warning) << "Configured display ["sv << display_name
                         << "] is not a valid macOS capture display id. Falling back to main display ["sv
                         << display->display_id << "]."sv;
    }

    // Print all displays available with their names and ids
    BOOST_LOG(debug) << "Detecting displays"sv;
    for (const auto &device : display_device::enumerate_devices()) {
      if (device.m_display_name.empty()) {
        continue;
      }

      BOOST_LOG(debug) << "Detected display: "sv << device.m_friendly_name
                       << " (id: "sv << device.m_display_name << ") connected: true"sv;
    }

    BOOST_LOG(info) << "Configuring selected display ("sv << display->display_id << ") to stream"sv;

    display->av_capture = [[AVVideo alloc] initWithDisplay:display->display_id frameRate:config.framerate];

    if (!display->av_capture) {
      BOOST_LOG(error) << "Video setup failed."sv;
      return nullptr;
    }

    display->width = display->av_capture.frameWidth;
    display->height = display->av_capture.frameHeight;
    // We also need set env_width and env_height for absolute mouse coordinates
    display->env_width = display->width;
    display->env_height = display->height;

    if (hwdevice_type == platf::mem_type_e::videotoolbox) {
      display->surface = videotoolbox_surface(config);
      [display->av_capture setFrameWidth:config.width frameHeight:config.height];
      display->av_capture.pixelFormat = display->surface->pixel_format();
    }

    return display;
  }

  std::vector<std::string> display_names(mem_type_e hwdevice_type) {
    std::vector<std::string> display_names;
    if (hwdevice_type != platf::mem_type_e::system && hwdevice_type != platf::mem_type_e::videotoolbox) {
      return display_names;
    }

    const auto devices {display_device::enumerate_devices()};
    display_names.reserve(devices.size());
    for (const auto &device : devices) {
      if (!device.m_display_name.empty()) {
        display_names.emplace_back(device.m_display_name);
      }
    }

    return display_names;
  }

  /**
   * @brief Report whether encoder backends should be probed again before streaming.
   *
   * Tracks both CoreGraphics online display topology and IOKit IOAccelerator
   * GPU registry entries so unchanged macOS sessions reuse validated encoder
   * capabilities while GPU/eGPU or display changes trigger re-probing.
   */
  bool needs_encoder_reenumeration() {
    struct display_fingerprint_t {
      CGDirectDisplayID id;
      uint32_t vendor;
      uint32_t model;
      uint32_t serial;
      uint32_t unit;
      bool active;
      bool builtin;

      bool operator==(const display_fingerprint_t &) const = default;
    };

    struct system_fingerprint_t {
      CGDirectDisplayID main_display;
      std::vector<display_fingerprint_t> displays;
      std::vector<uint64_t> accelerators;

      bool operator==(const system_fingerprint_t &) const = default;
    };

    static std::mutex state_lock;
    static std::optional<system_fingerprint_t> last_snapshot;

    auto fail_open = [&]() {
      std::lock_guard lg {state_lock};
      last_snapshot.reset();
      return true;
    };

    uint32_t count = 0;
    if (CGGetOnlineDisplayList(0, nullptr, &count) != kCGErrorSuccess) {
      return fail_open();
    }

    std::vector<CGDirectDisplayID> ids(count);
    if (count > 0 && CGGetOnlineDisplayList(count, ids.data(), &count) != kCGErrorSuccess) {
      return fail_open();
    }
    ids.resize(count);

    system_fingerprint_t current;
    // The default capture target can change even when the sorted IDs do not.
    current.main_display = CGMainDisplayID();
    if (current.main_display == kCGNullDirectDisplay ||
        std::find(ids.begin(), ids.end(), current.main_display) == ids.end()) {
      return fail_open();
    }
    current.displays.reserve(ids.size());
    for (CGDirectDisplayID id : ids) {
      current.displays.push_back({
        id,
        CGDisplayVendorNumber(id),
        CGDisplayModelNumber(id),
        CGDisplaySerialNumber(id),
        CGDisplayUnitNumber(id),
        CGDisplayIsActive(id) != 0,
        CGDisplayIsBuiltin(id) != 0,
      });
    }
    std::sort(current.displays.begin(), current.displays.end(), [](const auto &a, const auto &b) {
      return a.id < b.id;
    });

    CFMutableDictionaryRef matching = IOServiceMatching("IOAccelerator");
    if (!matching) {
      return fail_open();
    }
    io_iterator_t iter = IO_OBJECT_NULL;
    if (IOServiceGetMatchingServices(MACH_PORT_NULL, matching, &iter) != KERN_SUCCESS) {
      return fail_open();
    }
    bool io_ok = true;
    while (io_object_t service = IOIteratorNext(iter)) {
      uint64_t reg_id = 0;
      if (IORegistryEntryGetRegistryEntryID(service, &reg_id) == KERN_SUCCESS) {
        current.accelerators.push_back(reg_id);
      } else {
        io_ok = false;
      }
      IOObjectRelease(service);
    }
    IOObjectRelease(iter);
    if (!io_ok || current.accelerators.empty()) {
      return fail_open();
    }
    std::sort(current.accelerators.begin(), current.accelerators.end());

    std::lock_guard lg {state_lock};
    if (!last_snapshot || *last_snapshot != current) {
      last_snapshot = std::move(current);
      return true;
    }
    return false;
  }
}  // namespace platf
