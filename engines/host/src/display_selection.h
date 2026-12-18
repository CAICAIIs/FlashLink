#pragma once

#include <algorithm>
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <cstdint>
#include <memory>
#include <mutex>
#include <optional>
#include <string>
#include <utility>
#include <vector>

namespace video {
  struct display_target_t {
    std::string name;
    std::string device_id;
  };

  // The capture thread owns the display. An HTTP request is completed by the
  // requesting viewer's encoder only after it sends a picture from that display.
  class display_switch_t {
  public:
    struct request_t {
      display_target_t target;
      uint32_t session_id;
      bool applied {};
    };
    using request_ptr = std::shared_ptr<request_t>;

    display_target_t current_target() {
      std::lock_guard lock {mutex};
      return current;
    }

    bool request(display_target_t target, uint32_t session_id, std::chrono::milliseconds timeout) {
      std::unique_lock lock {mutex};
      if (pending || current.name.empty() || target.device_id.empty()) {
        return false;
      }
      if (target.device_id == current.device_id && target.name == current.name) {
        return true;
      }
      auto command = std::make_shared<request_t>(request_t {std::move(target), session_id});
      pending = command;
      refresh = true;
      if (!changed.wait_for(lock, timeout, [&] { return pending != command; })) {
        finish(false);
        refresh = true;  // Restore the last committed preference if capture already started.
      }
      return command->applied;
    }

    // One atomic read per frame; display enumeration stays off the frame path.
    bool needs_refresh() const { return refresh.load(std::memory_order_relaxed); }

    // A manual switch only has three seconds for the requesting encoder to send its IDR.
    // Other streams, automatic topology changes and a fallback backend retain the full startup budget.
    std::chrono::milliseconds idr_budget(const void *display, uint32_t session_id, bool preferred_backend) {
      std::lock_guard lock {mutex};
      const bool requested = preferred_backend && source == display && candidate &&
                             candidate == pending && candidate->session_id == session_id;
      return requested ? std::chrono::milliseconds(1500) : std::chrono::seconds(5);
    }

    request_ptr begin_refresh() {
      std::lock_guard lock {mutex};
      refresh = false;
      source = nullptr;
      candidate.reset();
      current = {};
      return pending;
    }

    display_target_t preferred_target() {
      std::lock_guard lock {mutex};
      return preferred;
    }

    void prefer(display_target_t target) {
      std::lock_guard lock {mutex};
      preferred = std::move(target);
    }

    void attach(const void *display, display_target_t target, const request_ptr &command) {
      std::lock_guard lock {mutex};
      if (command && (pending != command || command->target.device_id != target.device_id)) {
        if (pending == command) {
          finish(false);
        }
        refresh = true;
        return;
      }
      source = display;
      candidate_target = std::move(target);
      candidate = command;
    }

    void cancel(const request_ptr &command) {
      std::lock_guard lock {mutex};
      if (command && pending == command) {
        finish(false);
      }
    }

    template<class Publish>
    bool confirm(const void *display, uint32_t session_id, Publish publish) {
      std::lock_guard lock {mutex};
      if (!source || source != display || refresh || (candidate && candidate != pending)) {
        return false;
      }
      // The picture and its input coordinates belong to the same generation.
      // A timed-out switch must not send a late picture or move the pointer.
      if (!publish()) {
        return false;
      }
      if (candidate && candidate->session_id != session_id) {
        return true;
      }
      current = candidate_target;
      failures.clear();
      first_failure.reset();
      if (candidate) {
        preferred = candidate->target;
        finish(true);
        candidate.reset();
      }
      return true;
    }

    void reject(const void *display, uint32_t session_id) {
      std::lock_guard lock {mutex};
      if (!source || source != display || !current.name.empty() || refresh ||
          (candidate && candidate->session_id != session_id)) {
        return;
      }
      if (std::find(failures.begin(), failures.end(), candidate_target.name) == failures.end()) {
        failures.push_back(candidate_target.name);
      }
      if (!first_failure) {
        first_failure = std::chrono::steady_clock::now();
      }
      if (candidate && candidate == pending) {
        finish(false);
      }
      refresh = true;
    }

    std::vector<std::string> failed_outputs() {
      std::lock_guard lock {mutex};
      return failures;
    }

    bool recovery_expired() {
      std::lock_guard lock {mutex};
      return first_failure && std::chrono::steady_clock::now() - *first_failure >= std::chrono::seconds(20);
    }

    void stop() {
      std::lock_guard lock {mutex};
      finish(false);
      refresh = false;
      current = {};
      preferred = {};
      candidate.reset();
      failures.clear();
      first_failure.reset();
      source = nullptr;
    }

  private:
    void finish(bool applied) {
      if (pending) {
        pending->applied = applied;
        pending.reset();
        changed.notify_all();
      }
    }

    std::mutex mutex;
    std::condition_variable changed;
    std::atomic<bool> refresh {};
    display_target_t current;
    display_target_t preferred;
    request_ptr pending, candidate;
    const void *source {};
    display_target_t candidate_target;
    std::vector<std::string> failures;
    std::optional<std::chrono::steady_clock::time_point> first_failure;
  };

  display_target_t current_display();
  bool request_display(const std::string &name, const std::string &device_id, uint32_t session_id);
} // namespace video
