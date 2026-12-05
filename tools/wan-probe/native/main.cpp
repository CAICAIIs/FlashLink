// SPDX-License-Identifier: GPL-3.0-only
#include "probe.hpp"
#include <fstream>
#include <sstream>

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

static void validate_candidates(const rtc::Description &description) {
    const auto candidates = description.candidates();
    check(!candidates.empty(), "SDP has no candidates");
    for (const auto &c : candidates) {
        check(c.type() == rtc::Candidate::Type::Host || c.type() == rtc::Candidate::Type::PeerReflexive ||
                  c.type() == rtc::Candidate::Type::ServerReflexive,
              "non-direct ICE candidate");
    }
}

void negotiate(rtc::PeerConnection &peer, const Options &o, Channels &result) {
    struct Incoming {
        std::mutex mutex;
        Channels channels;
    };
    auto incoming = std::make_shared<Incoming>();
    if (o.host) {
        result.control = peer.createDataChannel("control");
        rtc::DataChannelInit init;
        init.reliability.unordered = true;
        init.reliability.maxRetransmits = 0;
        result.media = peer.createDataChannel("media", init);
        peer.setLocalDescription();
    } else {
        peer.onDataChannel([incoming](Channel ch) {
            std::lock_guard<std::mutex> lock(incoming->mutex);
            if (ch->label() == "control") incoming->channels.control = ch;
            if (ch->label() == "media") incoming->channels.media = ch;
        });
    }
    const auto deadline = Clock::now() + 120s;
    bool received = false, published = false;
    auto remote = o.directory / "remote.sdp";
    while (Clock::now() < deadline) {
        if (!received && fs::exists(remote)) {
            check(fs::file_size(remote) <= 32768, "remote SDP too large");
            std::ifstream stream(remote, std::ios::binary);
            std::string sdp(std::istreambuf_iterator<char>{stream}, {});
            auto desc = rtc::Description(sdp, o.host ? "answer" : "offer");
            validate_candidates(desc);
            peer.setRemoteDescription(desc);
            if (!o.host) peer.setLocalDescription();
            received = true;
        }
        if (!published && peer.gatheringState() == rtc::PeerConnection::GatheringState::Complete) {
            auto desc = peer.localDescription().value();
            validate_candidates(desc);
            auto temp = o.directory / "local.sdp.tmp";
            std::ofstream stream(temp, std::ios::binary);
            stream << std::string(desc);
            stream.close();
            check(stream.good(), "could not write local SDP");
            fs::rename(temp, o.directory / "local.sdp");
            published = true;
        }
        if (!o.host) {
            std::lock_guard<std::mutex> lock(incoming->mutex);
            result = incoming->channels;
        }
        if (published && received && result.media && result.control && result.media->isOpen() &&
            result.control->isOpen()) {
            rtc::Candidate local, other;
            check(peer.getSelectedCandidatePair(&local, &other), "missing selected candidate pair");
            check(local.type() != rtc::Candidate::Type::Relayed &&
                      other.type() != rtc::Candidate::Type::Relayed &&
                      local.type() != rtc::Candidate::Type::Unknown &&
                      other.type() != rtc::Candidate::Type::Unknown,
                  "selected pair is not direct");
            check(result.media->reliability().unordered &&
                      result.media->reliability().maxRetransmits == 0 &&
                      !result.control->reliability().unordered &&
                      !result.control->reliability().maxRetransmits &&
                      !result.control->reliability().maxPacketLifeTime,
                  "unexpected channel reliability");
            std::ostringstream local_type, remote_type;
            local_type << local.type();
            remote_type << other.type();
            const auto family = [](const rtc::Candidate &c) {
                switch (c.family()) {
                case rtc::Candidate::Family::Ipv4:
                    return "IPv4";
                case rtc::Candidate::Family::Ipv6:
                    return "IPv6";
                default:
                    return "unresolved";
                }
            };
            emit({{"event", "connected"},
                  {"local_candidate", local_type.str()},
                  {"remote_candidate", remote_type.str()},
                  {"local_family", family(local)},
                  {"remote_family", family(other)}});
            return;
        }
        check(peer.state() != rtc::PeerConnection::State::Failed &&
                  peer.state() != rtc::PeerConnection::State::Closed,
              "direct connection failed");
        std::this_thread::sleep_for(10ms);
    }
    throw std::runtime_error("timed out waiting for direct connection");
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
        negotiate(peer, o, channels);
        measure(o, channels);
        peer.close();
        return 0;
    } catch (const std::exception &error) {
        emit({{"event", "error"}, {"message", error.what()}});
        return 1;
    }
}
