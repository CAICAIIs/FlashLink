// SPDX-License-Identifier: GPL-3.0-only
#include "probe.hpp"
#include <fstream>
#include <set>
#include <sstream>

static void trace_candidates(const char *stage, const rtc::Description &description) {
    std::set<std::pair<rtc::Candidate::Type, rtc::Candidate::Family>> seen;
    for (auto candidate : description.candidates()) {
        candidate.resolve(rtc::Candidate::ResolveMode::Simple); // Numeric literals only, no DNS.
        if (!seen.emplace(candidate.type(), candidate.family()).second) continue;
        std::ostringstream type;
        type << candidate.type();
        auto family = candidate.family() == rtc::Candidate::Family::Ipv4 ? "ipv4" :
                      candidate.family() == rtc::Candidate::Family::Ipv6 ? "ipv6" : "unknown";
        emit({{"event", "wan_trace"}, {"stage", stage}, {"type", type.str()}, {"family", family}});
    }
}

static void trace_ice(rtc::PeerConnection::IceState state) {
    using S = rtc::PeerConnection::IceState;
    switch (state) {
    case S::Checking: return trace("ice_checking");
    case S::Connected: return trace("ice_connected");
    case S::Completed: return trace("ice_completed");
    case S::Failed: return trace("ice_failed");
    case S::Disconnected: return trace("ice_disconnected");
    case S::Closed: return trace("ice_closed");
    default: return;
    }
}

static void trace_peer(rtc::PeerConnection::State state) {
    using S = rtc::PeerConnection::State;
    switch (state) {
    case S::Connecting: return trace("peer_connecting");
    case S::Connected: return trace("peer_connected");
    case S::Failed: return trace("peer_failed");
    case S::Disconnected: return trace("peer_disconnected");
    case S::Closed: return trace("peer_closed");
    default: return;
    }
}

static void validate_candidates(const rtc::Description &description, IceMode mode) {
    const auto candidates = description.candidates();
    check(!candidates.empty(), "SDP has no candidates");
    for (const auto &c : candidates) {
        check(c.type() == rtc::Candidate::Type::Host || c.type() == rtc::Candidate::Type::PeerReflexive ||
                  c.type() == rtc::Candidate::Type::ServerReflexive ||
                  (mode != IceMode::DirectProbe && c.type() == rtc::Candidate::Type::Relayed),
              "unexpected ICE candidate");
    }
}

void negotiate(rtc::PeerConnection &peer, bool offerer, const fs::path &directory, Channels &result,
               const std::string &prefix, std::function<void(Channel)> on_extra,
               std::function<void(rtc::Description &, bool)> prepare_local, IceMode mode) {
    struct Incoming {
        std::mutex mutex;
        Channels channels;
    };
    auto incoming = std::make_shared<Incoming>();
    peer.onIceStateChange(trace_ice);
    peer.onStateChange(trace_peer);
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
    auto deadline = Clock::now() + 120s;
    auto next_stop_check = Clock::now();
    bool received = false, published = false;
    auto remote = directory / "remote.sdp";
    while (Clock::now() < deadline) {
        if (Clock::now() >= next_stop_check) {
            check(!fs::exists(directory / "stop"), "negotiation stopped");
            next_stop_check = Clock::now() + 100ms;
        }
        if (!received && fs::exists(remote)) {
            trace("remote_applying");
            try {
                check(fs::file_size(remote) <= 32768, "remote SDP too large");
                std::ifstream stream(remote, std::ios::binary);
                std::string sdp(std::istreambuf_iterator<char>{stream}, {});
                auto desc = rtc::Description(sdp, offerer ? "answer" : "offer");
                trace_candidates("remote_candidate", desc);
                validate_candidates(desc, mode);
                peer.setRemoteDescription(desc);
            } catch (...) {
                trace("remote_rejected");
                throw;
            }
            trace("remote_applied");
            if (!offerer) peer.setLocalDescription();
            received = true;
            deadline = Clock::now() + 120s;
        }
        if (!published && peer.gatheringState() == rtc::PeerConnection::GatheringState::Complete) {
            auto desc = peer.localDescription().value();
            validate_candidates(desc, mode);
            if (prepare_local) prepare_local(desc, true);
            trace_candidates("local_candidate", desc);
            auto temp = directory / "local.sdp.tmp";
            std::ofstream stream(temp, std::ios::binary);
            stream << std::string(desc);
            stream.close();
            check(stream.good(), "could not write local SDP");
            fs::rename(temp, directory / "local.sdp");
            published = true;
            trace("local_published");
        } else if (!published && prepare_local) {
            if (auto desc = peer.localDescription()) prepare_local(*desc, false);
        }
        if (!offerer) {
            std::lock_guard<std::mutex> lock(incoming->mutex);
            result = incoming->channels;
        }
        // Open channels can still be using a provisional pair. Wait for ICE
        // nomination before enforcing relay policy and publishing the route.
        if (published && received && result.media && result.control && result.media->isOpen() &&
            result.control->isOpen() && peer.iceState() == rtc::PeerConnection::IceState::Completed) {
            rtc::Candidate local, other;
            if (!peer.getSelectedCandidatePair(&local, &other)) {
                trace("selected_pair_missing");
                throw std::runtime_error("missing selected candidate pair");
            }
            const bool relayed = local.type() == rtc::Candidate::Type::Relayed || other.type() == rtc::Candidate::Type::Relayed;
            if ((mode == IceMode::DirectProbe && relayed) || (mode == IceMode::RelayRequired && !relayed) ||
                local.type() == rtc::Candidate::Type::Unknown || other.type() == rtc::Candidate::Type::Unknown) {
                trace("direct_rejected");
                throw std::runtime_error("selected pair violates ICE policy");
            }
            check(result.media->reliability().unordered &&
                      result.media->reliability().maxRetransmits == 0 &&
                      !result.control->reliability().unordered &&
                      !result.control->reliability().maxRetransmits &&
                      !result.control->reliability().maxPacketLifeTime,
                  "unexpected channel reliability");
            trace("channels_open");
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
            result.route = relayed ? "relay" : "direct";
            if (!relayed && local.family() == other.family()) {
                if (local.family() == rtc::Candidate::Family::Ipv6) result.route = "ipv6";
                if (local.family() == rtc::Candidate::Family::Ipv4) result.route = "ipv4";
            }
            return;
        }
        check(peer.state() != rtc::PeerConnection::State::Failed &&
                  peer.state() != rtc::PeerConnection::State::Closed,
              "direct connection failed");
        std::this_thread::sleep_for(10ms);
    }
    trace("negotiation_timeout");
    throw std::runtime_error("timed out waiting for direct connection");
}
