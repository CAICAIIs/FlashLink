// SPDX-License-Identifier: GPL-3.0-only
#include "probe.hpp"
#include <array>
#include <cmath>
#include <deque>
#ifdef _WIN32
#include <windows.h>
#endif

namespace {
constexpr size_t packet_size = 1000;
constexpr uint32_t max_packets = 100 * 1000000ULL * 120 / (packet_size * 8);

// Both ports use this wire format: eight-byte sequence, eight-byte sender clock,
// then synthetic payload. The clocks need not be synchronized.
uint64_t read_u64(const std::byte *src) {
    uint64_t n = 0;
    for (int i = 0; i < 8; ++i)
        n = (n << 8) | std::to_integer<uint8_t>(src[i]);
    return n;
}
void write_u64(std::byte *dest, uint64_t n) {
    for (int i = 7; i >= 0; --i) {
        dest[i] = std::byte(n & 0xff);
        n >>= 8;
    }
}

struct Receiver {
    std::mutex mutex;
    std::vector<bool> seen;
    uint32_t count = 0;
    int64_t prev_arrival = 0, prev_sent = 0;
    double jitter_us = 0;

    void record(rtc::message_variant message) {
        const auto *packet = std::get_if<rtc::binary>(&message);
        if (!packet || packet->size() != packet_size) return;
        const auto seq = read_u64(packet->data());
        const auto sent = read_u64(packet->data() + 8);
        if (seq >= max_packets || sent > uint64_t(INT64_MAX / 4)) return;
        std::lock_guard<std::mutex> lock(mutex);
        if (seen.size() <= seq) seen.resize(seq + 1);
        if (seen[seq]) return;
        seen[seq] = true;
        const auto arrival = now_us();
        if (count > 0) {
            const double variation =
                std::abs(double(arrival - prev_arrival) - (double(sent) - double(prev_sent)));
            jitter_us += (variation - jitter_us) / 16;
        }
        ++count;
        prev_arrival = arrival;
        prev_sent = static_cast<int64_t>(sent);
    }
};

class Controls {
  public:
    explicit Controls(Channel channel) : ch(std::move(channel)) {}
    ~Controls() {
#ifdef _WIN32
        if (timer) CloseHandle(timer);
#endif
    }
    void tick() {
#ifdef _WIN32
        // Windows' default sleep granularity can exceed a whole video frame.
        LARGE_INTEGER delay;
        delay.QuadPart = -10000; // relative milliseconds in 100-ns units
        if (timer && SetWaitableTimer(timer, &delay, 0, nullptr, nullptr, FALSE)) {
            WaitForSingleObject(timer, INFINITE);
            return;
        }
#endif
        std::this_thread::sleep_for(1ms);
    }
    void send(const Json &msg) {
        check(ch->bufferedAmount() < 65536, "control channel congested");
        ch->send(msg.dump());
    }
    void poll() {
        for (int i = 0; i < 64; ++i) {
            auto data = ch->receive();
            if (!data) break;
            const auto *text = std::get_if<std::string>(&*data);
            check(text && text->size() <= 4096, "invalid control packet");
            const auto m = Json::parse(*text);
            const auto op = m.at("op").get<std::string>();
            if (op == "ping") {
                send({{"op", "pong"}, {"t", m.at("t").get<int64_t>()}});
            } else if (op == "pong") {
                const auto t = m.at("t").get<int64_t>();
                auto it = std::find(in_flight.begin(), in_flight.end(), t);
                if (it != in_flight.end()) {
                    rtts.push_back(double(now_us() - t) / 1000);
                    in_flight.erase(it);
                }
            } else {
                check(!pending.contains(op) && pending.size() < 8, "unexpected control traffic");
                pending[op] = m;
            }
        }
        if (ch->isOpen() && now_us() - last_ping >= 250000) {
            last_ping = now_us();
            if (in_flight.size() >= 64) {
                in_flight.pop_front();
                ++expired;
            }
            in_flight.push_back(last_ping);
            send({{"op", "ping"}, {"t", last_ping}});
        }
    }
    bool has(const char *op) const { return pending.contains(op); }
    Json wait_for(const char *op, Clock::time_point deadline) {
        while (Clock::now() < deadline) {
            poll();
            if (has(op)) return pending.at(op);
            check(!ch->isClosed(), "control channel closed");
            tick();
        }
        throw std::runtime_error(std::string("timed out waiting for ") + op);
    }
    Json rtt_summary() const {
        Json summary = {{"samples", rtts.size()}, {"outstanding", in_flight.size()}, {"expired", expired}};
        if (rtts.empty()) return summary;
        auto sorted = rtts;
        std::sort(sorted.begin(), sorted.end());
        summary["p50_ms"] = sorted[(sorted.size() - 1) / 2];
        summary["p95_ms"] = sorted[static_cast<size_t>(std::ceil(0.95 * sorted.size())) - 1];
        return summary;
    }

  private:
    Channel ch;
#ifdef _WIN32
    HANDLE timer = CreateWaitableTimerExW(nullptr, nullptr, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                                          TIMER_MODIFY_STATE | SYNCHRONIZE);
#endif
    Json pending = Json::object();
    std::vector<double> rtts;
    std::deque<int64_t> in_flight;
    int64_t last_ping = 0;
    unsigned expired = 0;
};
} // namespace

void measure(const Options &o, const Channels &channels) {
    Controls controls(channels.control);
    if (!o.host) {
        auto receiver = std::make_shared<Receiver>();
        channels.media->onMessage(
            [receiver](rtc::message_variant packet) { receiver->record(std::move(packet)); });
        controls.send({{"op", "ready"}});
        const auto finished = controls.wait_for("finish", Clock::now() + 140s);
        // Receipt of the ordered control message may precede the last unordered packets.
        const auto settle = Clock::now() + 1s;
        while (Clock::now() < settle) {
            controls.poll();
            controls.tick();
        }
        const auto submitted = finished.at("submitted").get<uint32_t>();
        const auto duration = finished.at("duration_us").get<int64_t>();
        check(submitted > 0 && submitted <= max_packets && duration > 0, "invalid sender summary");
        Json result;
        {
            std::lock_guard<std::mutex> lock(receiver->mutex);
            check(receiver->count <= submitted, "invalid receiver count");
            result = {{"received_packets", receiver->count},
                      {"received_bytes", receiver->count * packet_size},
                      {"lost_packets", submitted - receiver->count},
                      {"jitter_ms", receiver->jitter_us / 1000},
                      {"goodput_mbps", double(receiver->count) * packet_size * 8 / duration},
                      {"rtt", controls.rtt_summary()}};
        }
        controls.send({{"op", "summary"}, {"result", result}});
        controls.wait_for("ack", Clock::now() + 5s);
        controls.send({{"op", "done"}});
        std::this_thread::sleep_for(200ms);
        result["event"] = "result";
        result["role"] = "client";
        emit(result);
        check(result.at("received_packets") != 0 && result["rtt"]["samples"] != 0,
              "no media or control response");
        return;
    }

    controls.wait_for("ready", Clock::now() + 15s);
    const int64_t rate = int64_t(o.mbps) * 1000000;
    const uint32_t expected = static_cast<uint32_t>(rate * o.seconds / (8 * packet_size));
    std::array<std::byte, packet_size> packet{};
    uint32_t scheduled = 0, submitted = 0, missed_deadlines = 0;
    const auto start = now_us();
    while (scheduled < expected) {
        controls.poll();
        check(channels.media->isOpen(), "media channel closed");
        const auto elapsed = now_us() - start;
        const auto due = static_cast<uint32_t>(
            std::min<int64_t>(expected, elapsed * rate / (int64_t(packet_size) * 8 * 1000000)));
        // Avoid a burst after a scheduling stall. Count missed slots separately
        // from packets lost after submission to the transport.
        if (due > scheduled + 64) {
            missed_deadlines += due - 64 - scheduled;
            scheduled = due - 64;
        }
        for (; scheduled < due; ++scheduled) {
            if (channels.media->bufferedAmount() >= 64 * packet_size) continue;
            write_u64(packet.data(), submitted);
            write_u64(packet.data() + 8, now_us());
            channels.media->send(packet.data(), packet.size());
            ++submitted;
        }
        controls.tick();
    }
    const auto duration = now_us() - start;
    controls.send({{"op", "finish"}, {"submitted", submitted}, {"duration_us", duration}});
    auto remote = controls.wait_for("summary", Clock::now() + 10s).at("result");
    controls.send({{"op", "ack"}});
    controls.wait_for("done", Clock::now() + 5s);
    emit({{"event", "result"},
          {"role", "host"},
          {"target_mbps", o.mbps},
          {"duration_us", duration},
          {"submitted_packets", submitted},
          {"submitted_bytes", submitted * packet_size},
          {"sender_skipped_packets", expected - submitted},
          {"deadline_skipped_packets", missed_deadlines},
          {"backpressure_skipped_packets", expected - submitted - missed_deadlines},
          {"receiver", remote},
          {"rtt", controls.rtt_summary()}});
    check(remote.at("received_packets") != 0 && remote.at("rtt").at("samples") != 0 &&
              controls.rtt_summary().at("samples") != 0,
          "no media or control response");
}
