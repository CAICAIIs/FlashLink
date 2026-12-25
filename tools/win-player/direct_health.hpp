// SPDX-License-Identifier: GPL-3.0-only
#pragma once

#include <cstdint>
#include <mutex>

namespace PlayerConnection {

// One instance per player. The UI samples completed frames from Moonlight
// and actual presents from D3D. A "poor" edge alone may be arbitrarily old.
class DirectHealth {
public:
    void first_frame(uint64_t now) {
        std::lock_guard<std::mutex> lock(mutex_);
        eligible_at_ = now + 15000;
        reset();
    }

    void network(bool poor) {
        std::lock_guard<std::mutex> lock(mutex_);
        poor_ = poor;
        if (!poor) reset();
    }

    void suspend() {
        std::lock_guard<std::mutex> lock(mutex_);
        reset();
    }

    // CAPABILITY_DIRECT_SUBMIT supplies one complete decode unit per frame.
    // A local decoder requesting an IDR can itself cause a sequence gap.
    void frame(uint32_t number, bool accepted, uint64_t submit_us) {
        std::lock_guard<std::mutex> lock(mutex_);
        if (!started_) return;
        if (!accepted || submit_us >= 100000) {
            reset();
            return;
        }
        if (has_previous_) {
            // Unsigned subtraction also handles a normal 32-bit wrap.
            const uint32_t delta = number - previous_;
            if (!delta || delta > max_step_) {
                reset();
                return;
            }
            lost_ += delta - 1;
        }
        previous_ = number;
        has_previous_ = true;
        ++received_;
        submit_us_ += submit_us;
    }

    bool tick(uint64_t now, uint64_t presented, int fps, bool foreground) {
        std::lock_guard<std::mutex> lock(mutex_);
        if (!foreground || !poor_ || !eligible_at_ || now < eligible_at_ || fps <= 0 ||
            (started_ && (now - started_ > 2500 || presented < presented_))) {
            reset();
            return false;
        }
        if (!started_) {
            max_step_ = static_cast<uint32_t>(fps);
            begin(now, presented);
            return false;
        }
        if (now - started_ < 1000) return false;

        // Match Android's sustained 20% frame loss and 80% presentation
        // criteria. The synchronous submit cost includes decoder backpressure.
        const bool impaired = received_ >= 5 && lost_ >= 2 && lost_ * 4 >= received_ &&
            (presented - presented_) * 5 >= received_ * 4 &&
            submit_us_ * fps <= received_ * 1000000;
        begin(now, presented);
        windows_ = impaired ? windows_ + 1 : 0;
        return windows_ >= 8;
    }

private:
    void begin(uint64_t now, uint64_t presented) {
        started_ = now;
        presented_ = presented;
        received_ = lost_ = submit_us_ = 0;
    }

    void reset() {
        has_previous_ = false;
        started_ = 0;
        windows_ = 0;
    }

    std::mutex mutex_;
    bool poor_ = false, has_previous_ = false;
    uint32_t previous_ = 0, max_step_ = 0;
    uint64_t eligible_at_ = 0, started_ = 0, presented_ = 0;
    uint64_t received_ = 0, lost_ = 0, submit_us_ = 0;
    int windows_ = 0;
};

} // namespace PlayerConnection
