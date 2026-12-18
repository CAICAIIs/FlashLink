#pragma once

#include <algorithm>
#include <array>
#include <cstdint>
#include <cstdlib>
#include <vector>

namespace platf::audio {
  class loopback_packet_clock_t {
    int rate;
    std::int64_t previous_end = 0;
    double clock_error = 0.0;

  public:
    struct span_t {
      std::int64_t start;
      std::int64_t mix_from;
      std::uint32_t duration;
    };

    explicit loopback_packet_clock_t(int rate): rate(rate) {}

    span_t place(std::int64_t start, std::uint32_t frames, std::int64_t cursor, std::int64_t now,
                 bool timestamp_valid, bool discontinuity, bool position_contiguous) {
      // Resampled virtual endpoints can report stale QPC without flagging it.
      timestamp_valid = timestamp_valid && start >= cursor && start <= now + rate / 200;
      if (!timestamp_valid) {
        start = now - frames;
      }
      auto delta = start - previous_end;
      auto duration = frames;
      if (previous_end >= cursor && previous_end <= now + rate / 100 &&
          !discontinuity && (position_contiguous || !timestamp_valid || std::abs(delta) <= rate / 500)) {
        // Stitch consecutive packets through timestamp jitter. Follow sustained
        // clock drift by gently resampling one extra or one fewer frame.
        start = previous_end;
        if (timestamp_valid && frames > 1) {
          clock_error += (static_cast<double>(delta) - clock_error) / 64.0;
          if (clock_error > rate / 2000) {
            ++duration;
          } else if (clock_error < -rate / 2000) {
            --duration;
          }
        }
      } else {
        clock_error = 0.0;
      }
      // A backwards correction must not mix this endpoint with itself.
      auto mix_from = std::max(cursor, previous_end);
      previous_end = std::max(previous_end, start + duration);
      return {start, mix_from, duration};
    }
  };

  // Each slot carries its absolute 48 kHz frame number. The capture thread drains
  // WASAPI immediately, then emits each Opus frame after the alignment delay.
  class loopback_timeline_t {
    struct slot_t {
      std::int64_t frame = -1;
      std::array<float, 8> values {};
    };
    std::vector<slot_t> slots;
    int channels;

  public:
    explicit loopback_timeline_t(int channels): channels(channels) {}

    void reserve(std::size_t frames) {
      if (frames <= slots.size()) {
        return;
      }
      std::vector<slot_t> enlarged(frames);
      for (auto &slot : slots) {
        if (slot.frame >= 0 && enlarged[slot.frame % frames].frame < slot.frame) {
          enlarged[slot.frame % frames] = slot;
        }
      }
      slots.swap(enlarged);
    }

    void add(std::int64_t cursor, std::int64_t start, std::uint32_t frames, const float *data, std::uint32_t duration) {
      auto first = std::max(cursor, start);
      auto limit = std::min(cursor + static_cast<std::int64_t>(slots.size()), start + duration);
      for (auto frame = first; frame < limit; ++frame) {
        auto &slot = slots[frame % slots.size()];
        if (slot.frame != frame) {
          slot = {frame, {}};
        }
        if (data) {
          if (duration != frames) {
            auto position = static_cast<double>(frame - start) * (frames - 1) / std::max(1u, duration - 1);
            auto left = static_cast<std::uint32_t>(position);
            auto right = std::min(left + 1, frames - 1);
            auto fraction = static_cast<float>(position - left);
            for (int channel = 0; channel < channels; ++channel) {
              auto a = data[left * channels + channel];
              auto b = data[right * channels + channel];
              slot.values[channel] += a + fraction * (b - a);
            }
            continue;
          }
          auto src = data + (frame - start) * channels;
          for (int channel = 0; channel < channels; ++channel) {
            slot.values[channel] += src[channel];
          }
        }
      }
    }

    bool read(std::int64_t begin, std::vector<float> &out) const {
      bool received = false;
      for (std::size_t index = 0; index < out.size(); index += channels) {
        const auto &slot = slots[begin % slots.size()];
        bool present = slot.frame == begin;
        ++begin;
        received |= present;
        for (int channel = 0; channel < channels; ++channel) {
          out[index + channel] = present ? std::clamp(slot.values[channel], -1.0f, 1.0f) : 0.0f;
        }
      }
      return received;
    }
  };
}  // namespace platf::audio
