// SPDX-License-Identifier: GPL-3.0-only
#pragma once

#include <optional>
#include <utility>

namespace input {
  // Combine host-order wheel deltas only within one direction. Otherwise a
  // partial reverse step could cancel a full tick before it reaches the OS.
  inline std::optional<short> batch_scroll(short current, short next) {
    if ((current > 0 && next < 0) || (current < 0 && next > 0)) {
      return std::nullopt;
    }
    const int sum = current + next;
    if (!std::in_range<short>(sum)) {
      return std::nullopt;
    }
    return static_cast<short>(sum);
  }
}  // namespace input
