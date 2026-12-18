#pragma once

namespace platf {
  // The cursor is shared by all clients and the local user. Read its real
  // position at input time, not a cached position for this session.
  template<class Rect, class ReadCursor, class MoveCursor>
  bool ensure_pointer_in_rect(const Rect &rect, bool dragging, ReadCursor read, MoveCursor move) {
    const auto contains = [&rect](const auto &p) {
      return p.x >= rect.left && p.x < rect.right && p.y >= rect.top && p.y < rect.bottom;
    };
    const auto point = read();
    if (!point) {
      return false;
    }
    if (contains(*point)) {
      return true;
    }
    if (dragging) {
      return false;  // Let the original button-up finish on its original screen.
    }
    if (!move(rect.left + (rect.right - rect.left) / 2, rect.top + (rect.bottom - rect.top) / 2)) {
      return false;
    }
    const auto actual = read();  // Windows may clip the requested position.
    return actual && contains(*actual);
  }

  bool position_mouse_in_viewport(int offset_x, int offset_y, int width, int height, bool dragging);
}  // namespace platf
