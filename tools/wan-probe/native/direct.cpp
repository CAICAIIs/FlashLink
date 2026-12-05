// SPDX-License-Identifier: GPL-3.0-only
#include "probe.hpp"
#include <fstream>
#include <sstream>

static void validate_candidates(const rtc::Description &description) {
    const auto candidates = description.candidates();
    check(!candidates.empty(), "SDP has no candidates");
    for (const auto &c : candidates) {
        check(c.type() == rtc::Candidate::Type::Host || c.type() == rtc::Candidate::Type::PeerReflexive ||
                  c.type() == rtc::Candidate::Type::ServerReflexive,
              "non-direct ICE candidate");
    }
}

void negotiate(rtc::PeerConnection &peer, bool offerer, const fs::path &directory, Channels &result,
               const std::string &prefix, std::function<void(Channel)> on_extra) {
    struct Incoming {
        std::mutex mutex;
        Channels channels;
    };
    auto incoming = std::make_shared<Incoming>();
    if (offerer) {
        result.control = peer.createDataChannel(prefix + "control");
        rtc::DataChannelInit init;
        init.reliability.unordered = true;
        init.reliability.maxRetransmits = 0;
        result.media = peer.createDataChannel(prefix + "media", init);
        peer.setLocalDescription();
    } else {
        peer.onDataChannel([incoming, prefix, on_extra](Channel ch) {
            std::lock_guard<std::mutex> lock(incoming->mutex);
            if (ch->label() == prefix + "control" && !incoming->channels.control) incoming->channels.control = ch;
            else if (ch->label() == prefix + "media" && !incoming->channels.media) incoming->channels.media = ch;
            else if (on_extra) on_extra(ch);
            else ch->close();
        });
    }
    const auto deadline = Clock::now() + 120s;
    bool received = false, published = false;
    auto remote = directory / "remote.sdp";
    while (Clock::now() < deadline) {
        if (!received && fs::exists(remote)) {
            check(fs::file_size(remote) <= 32768, "remote SDP too large");
            std::ifstream stream(remote, std::ios::binary);
            std::string sdp(std::istreambuf_iterator<char>{stream}, {});
            auto desc = rtc::Description(sdp, offerer ? "answer" : "offer");
            validate_candidates(desc);
            peer.setRemoteDescription(desc);
            if (!offerer) peer.setLocalDescription();
            received = true;
        }
        if (!published && peer.gatheringState() == rtc::PeerConnection::GatheringState::Complete) {
            auto desc = peer.localDescription().value();
            validate_candidates(desc);
            auto temp = directory / "local.sdp.tmp";
            std::ofstream stream(temp, std::ios::binary);
            stream << std::string(desc);
            stream.close();
            check(stream.good(), "could not write local SDP");
            fs::rename(temp, directory / "local.sdp");
            published = true;
        }
        if (!offerer) {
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
