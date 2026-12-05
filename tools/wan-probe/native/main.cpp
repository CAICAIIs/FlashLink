// SPDX-License-Identifier: GPL-3.0-only
#include "probe.hpp"

static Options arguments(int argc, char **argv) {
    Options o{};
    std::string role;
    for (int i = 1; i < argc; i += 2) {
        check(i + 1 < argc, "missing option value");
        std::string key = argv[i], value = argv[i + 1];
        if (key == "--role")
            role = value;
        else if (key == "--signal-dir")
            o.directory = fs::u8path(value);
        else if (key == "--stun")
            o.stun = value;
        else if (key == "--mbps" || key == "--seconds") {
            check(value.find_first_not_of("0123456789") == std::string::npos, "invalid number");
            (key == "--mbps" ? o.mbps : o.seconds) = std::stoi(value);
        } else
            throw std::runtime_error("unknown option");
    }
    check(role == "host" || role == "client", "--role must be host or client");
    o.host = role == "host";
    check(fs::is_directory(o.directory), "--signal-dir must exist");
    check(!fs::exists(o.directory / "local.sdp"), "reuse of old signaling directory");
    check(o.mbps >= 1 && o.mbps <= 100 && o.seconds >= 1 && o.seconds <= 120,
          "probe bounds: 1..100 Mbps and 1..120 seconds");
    check(o.stun.empty() || o.stun.rfind("stun:", 0) == 0, "only STUN is supported");
    return o;
}

int main(int argc, char **argv) {
    try {
        auto o = arguments(argc, argv);
        rtc::Configuration config;
        config.disableAutoNegotiation = true;
        config.mtu = 1200;
        config.maxMessageSize = 4096;
        if (!o.stun.empty()) config.iceServers.emplace_back(o.stun);
        rtc::InitLogger(rtc::LogLevel::Warning);
        rtc::PeerConnection peer(config);
        Channels channels;
        negotiate(peer, o.host, o.directory, channels);
        measure(o, channels);
        peer.close();
        return 0;
    } catch (const std::exception &error) {
        emit({{"event", "error"}, {"message", error.what()}});
        return 1;
    }
}
