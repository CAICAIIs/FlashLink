// SPDX-License-Identifier: GPL-3.0-only
// Observe actual checks on a second, higher priority loopback candidate.
// Filtering only the SDP would still allow direct and peer-reflexive checks.
#include "bridge_socket.hpp"
#include <juice/juice.h>
#include <chrono>
#include <iostream>
#include <memory>
#include <random>
#include <thread>

extern "C" {
juice_agent_t *ice_lab_turn_start(juice_cb_recv_t, void *, const char *, uint16_t, const char *, const char *);
juice_agent_t *ice_lab_relay_answer(juice_cb_recv_t, void *, const char *, const char *, uint16_t);
int ice_lab_status(juice_agent_t *, char *, char *, size_t);
}

using namespace std::chrono_literals;
using Clock = std::chrono::steady_clock;
using Agent = std::unique_ptr<juice_agent_t, decltype(&juice_destroy)>;

static void check(bool ok, const char *error) {
    if (!ok) throw std::runtime_error(error);
}

static std::string description(const Agent &agent) {
    char sdp[JUICE_MAX_SDP_STRING_LEN];
    const auto deadline = Clock::now() + 5s;
    do {
        check(juice_get_local_description(agent.get(), sdp, sizeof(sdp)) == 0, "gather failed");
        if (std::string(sdp).find("a=end-of-candidates") != std::string::npos) return sdp;
        std::this_thread::sleep_for(10ms);
    } while (Clock::now() < deadline);
    throw std::runtime_error("gather timeout");
}

static int port(const std::string &sdp, const char *type) {
    auto end = sdp.find(type);
    check(end != std::string::npos, "missing candidate");
    return std::stoi(sdp.substr(sdp.rfind(' ', end - 1) + 1));
}

int main() try {
    net::Runtime sockets;
    juice_set_log_level(JUICE_LOG_LEVEL_NONE);
    std::random_device random;
    auto password = std::to_string(random()) + std::to_string(random()) + std::to_string(random());
    juice_server_credentials_t credentials{"test", password.c_str(), 1};
    juice_server_config_t config{};
    config.credentials = &credentials;
    config.credentials_count = config.max_allocations = 1;
    config.max_peers = 4;
    config.bind_address = config.external_address = "127.0.0.1";
    config.realm = "test";
    std::unique_ptr<juice_server_t, decltype(&juice_server_destroy)> server(
        juice_server_create(&config), juice_server_destroy);
    check(server != nullptr, "local TURN server failed");
    Agent client(ice_lab_turn_start(nullptr, nullptr, config.bind_address,
                                    juice_server_get_port(server.get()), "test", password.c_str()),
                 juice_destroy);
    auto offer = description(client);
    const auto relay = port(offer, " typ relay");
    check(offer.find("a=candidate:") == offer.rfind("a=candidate:"), "client leaked extra candidates");
    auto direct = offer.substr(0, offer.find(" typ relay")) + " typ host\r\na=end-of-candidates\r\n";
    Agent invalid(ice_lab_relay_answer(nullptr, nullptr, direct.c_str(), nullptr, 0), juice_destroy);
    check(!invalid, "relay host accepted a direct candidate");
    Agent host(ice_lab_relay_answer(nullptr, nullptr, offer.c_str(), nullptr, 0), juice_destroy);
    auto answer = description(host);
    const auto peer = net::loopback(port(answer, " typ host"));
    const auto monitor = net::create(SOCK_DGRAM);
    net::bind_local(monitor, 0);
    sockaddr_in observer{};
    net::Length length = sizeof(observer);
    check(getsockname(monitor.get(), reinterpret_cast<sockaddr *>(&observer), &length) == 0,
          "observer address unavailable");
    // Keep the host credentials and real socket port. Override addresses to
    // loopback so this fixture cannot contact any external interface.
    answer.resize(answer.find("a=candidate:"));
    answer += "a=candidate:1 1 UDP 2130706431 127.0.0.1 " + std::to_string(ntohs(observer.sin_port)) +
              " typ host\r\na=candidate:2 1 UDP 2130706430 127.0.0.1 " + std::to_string(ntohs(peer.sin_port)) +
              " typ host\r\na=end-of-candidates\r\na=ice-options:ice2\r\n";
    const auto start = Clock::now();
    check(juice_set_remote_description(client.get(), answer.c_str()) == 0, "answer rejected");
    bool checked = false;
    const auto deadline = start + 8s;
    auto completed = Clock::time_point::max();
    while (Clock::now() < deadline) {
        char packet[2048];
        sockaddr_in src{};
        length = sizeof(src);
        auto n = recvfrom(monitor.get(), packet, sizeof(packet), 0, reinterpret_cast<sockaddr *>(&src), &length);
        if (n >= 0) {
            check(ntohs(src.sin_port) == relay, "direct ICE packet bypassed TURN");
            if (!checked) {
                // Replay the authentic request from an unlisted source. The
                // host must not respond or probe this address directly.
                check(n >= 20 && packet[0] == 0 && packet[1] == 1, "expected Binding request");
                check(sendto(monitor.get(), packet, n, 0, reinterpret_cast<const sockaddr *>(&peer),
                             sizeof(peer)) == n, "replay failed");
                checked = true;
            }
        } else {
            check(net::pending(net::error()), "observer failed");
            std::this_thread::sleep_for(5ms);
        }
        if (completed == Clock::time_point::max() && checked &&
            juice_get_state(client.get()) == JUICE_STATE_COMPLETED &&
            juice_get_state(host.get()) == JUICE_STATE_COMPLETED)
            completed = Clock::now();
        if (completed != Clock::time_point::max() && Clock::now() - completed >= 250ms) break;
    }
    check(completed != Clock::time_point::max(), "relay checks or nomination timed out");
    char local[64], remote[64];
    auto expected = "127.0.0.1:" + std::to_string(relay);
    check(ice_lab_status(client.get(), local, remote, sizeof(local)) == 1 && local == expected &&
          ice_lab_status(host.get(), local, remote, sizeof(local)) == 1 && remote == expected,
          "nominated pair lost its allocation");
    std::cout << "Relay-only checks and pinned host OK, nomination_ms="
              << std::chrono::duration_cast<std::chrono::milliseconds>(completed - start).count() << '\n';
    return 0;
} catch (const std::exception &error) {
    std::cerr << error.what() << '\n';
    return 1;
}
