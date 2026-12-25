// SPDX-License-Identifier: GPL-3.0-only
#include "bridge_socket.hpp"
#include "probe.hpp"
#include <juice/juice.h>
#include <array>
#include <atomic>
#include <deque>
#include <fstream>
#include <future>
#include <list>
#include <string_view>
#ifndef _WIN32
#include <netdb.h>
#endif
#ifdef _WIN32
#include <shellapi.h>
#endif
#ifdef FLASHLINK_HAS_ROUTER_MAPPING
#include "router_mapping.hpp"
#endif

namespace {
constexpr char prefix[] = "flashlink/stream/v1/";
struct Route { const char *name; int offset; };
// Only the pinned host APIs and GameStream's negotiated transports are reachable.
constexpr std::array<Route, 3> paired_tcp_routes{{{"session", -8}, {"https", -5}, {"rtsp", 21}}};
constexpr std::array<Route, 4> pairing_tcp_routes{{{"session", -8}, {"https", -5}, {"http", 0}, {"rtsp", 21}}};
constexpr std::array<int, 3> udp_offsets{{9, 10, 11}};
constexpr size_t max_flows = 24;
constexpr size_t tcp_chunk = 8192;
constexpr size_t max_datagram = 16384;
constexpr size_t queue_limit = 256 * 1024;

// Each bridge process handles one peer. Only forward fixed events from the pinned ICE
// backend: its original log messages can contain addresses and ICE credentials.
void observe_ice_checks(rtc::LogLevel level, const std::string &message) {
    if (level != rtc::LogLevel::Verbose || message.find(": juice: ") == std::string::npos) return;
    struct Event { std::string_view suffix; const char *stage; };
    static constexpr std::array<Event, 9> events{{
        {"Primary IPv4 mapping observed", "stun_primary_observed"},
        {"Alternate IPv4 mapping observed", "stun_alternate_observed"},
        {"IPv4 mappings match", "stun_mapping_same"},
        {"IPv4 mappings differ", "stun_mapping_changed"},
        {"IPv4 srflx peer check sent", "ice_peer_check_sent"},
        {"IPv4 srflx peer check send failed", "ice_peer_check_send_failed"},
        {"Received STUN Binding request", "ice_peer_request_received"},
        {"Candidate pair check succeeded", "ice_pair_response_received"},
        {"Candidate pair check failed", "ice_pair_check_failed"},
    }};
    static std::array<std::atomic<bool>, events.size()> reported{};
    for (size_t i = 0; i < events.size(); ++i) {
        const auto suffix = events[i].suffix;
        if (message.size() >= suffix.size() &&
            message.compare(message.size() - suffix.size(), suffix.size(), suffix) == 0 &&
            !reported[i].exchange(true)) {
            trace(events[i].stage);
        }
    }
}

struct Settings {
    bool client;
    bool allow_pair = false;
    int base = 0;
    int local_base = 0;
    int sidecar = 0;
    fs::path directory;
    std::string stun;
    std::string alternate_stun;
};

int port(const std::string &value) {
    check(!value.empty() && value.size() <= 5 && value.find_first_not_of("0123456789") == std::string::npos,
          "invalid port");
    int number = std::stoi(value);
    check(number >= 1024 && number <= 65535, "port outside valid range");
    return number;
}

Settings arguments(const std::vector<std::string> &args) {
    Settings s{};
    std::string role;
    for (size_t i = 1; i < args.size(); i += 2) {
        check(i + 1 < args.size(), "missing option value");
        const auto &key = args[i], &value = args[i + 1];
        if (key == "--role") role = value;
        else if (key == "--base") s.base = port(value);
        else if (key == "--local-base") s.local_base = port(value);
        else if (key == "--sidecar-port") s.sidecar = port(value);
        else if (key == "--allow-pair") s.allow_pair = (value == "1" || value == "true");
        else if (key == "--signal-dir") s.directory = fs::u8path(value);
        else if (key == "--stun") s.stun = value;
        else if (key == "--stun-alternate") s.alternate_stun = value;
        else throw std::runtime_error("unknown bridge option");
    }
    check(role == "client" || role == "host", "--role must be client or host");
    s.client = role == "client";
    check(s.base >= 1032 && s.base <= 65514, "base outside valid range");
    if (s.local_base == 0) s.local_base = s.base;
    check(s.local_base >= 1032 && s.local_base <= 65514, "local-base outside valid range");
    check(s.client || s.local_base == s.base, "--local-base is client only");
    check(s.client == (s.sidecar == 0), "--sidecar-port required on host only");
    check(fs::is_directory(s.directory), "signal directory missing");
    check(!fs::exists(s.directory / "local.sdp") && !fs::exists(s.directory / "ready"), "reused signaling directory");
    check(s.stun.empty() || s.stun.rfind("stun:", 0) == 0, "only STUN is supported");
    check(s.alternate_stun.empty() || (!s.stun.empty() && s.alternate_stun.rfind("stun:", 0) == 0),
          "alternate requires a primary STUN server");
    return s;
}

// The optional observer must not hold up the main route on slow or failed DNS.
// Pass a numeric result to the ICE library so it never repeats the lookup.
std::string resolve_observer_ipv4(const std::string &host) {
    in_addr numeric{};
    if (inet_pton(AF_INET, host.c_str(), &numeric) == 1) return host;
    std::packaged_task<std::string()> task([host] {
        addrinfo hints{}, *addresses = nullptr;
        hints.ai_family = AF_INET;
        hints.ai_socktype = SOCK_DGRAM;
        if (getaddrinfo(host.c_str(), nullptr, &hints, &addresses) != 0) return std::string{};
        char ip[INET_ADDRSTRLEN]{};
        if (addresses) {
            const auto *first = reinterpret_cast<const sockaddr_in *>(addresses->ai_addr);
            inet_ntop(AF_INET, &first->sin_addr, ip, sizeof(ip));
            freeaddrinfo(addresses);
        }
        return std::string(ip);
    });
    auto answer = task.get_future();
    std::thread(std::move(task)).detach();
    return answer.wait_for(600ms) == std::future_status::ready ? answer.get() : std::string{};
}

bool reliable(const Channel &channel) {
    auto r = channel->reliability();
    return !r.unordered && !r.maxPacketLifeTime && !r.maxRetransmits;
}

IceMode configure_turn(const fs::path &dir, rtc::Configuration &config) {
    auto path = dir / "turn.json";
    if (!fs::exists(path)) return IceMode::Paired;
    check(fs::file_size(path) <= 8192, "invalid TURN configuration");
    std::ifstream file(path, std::ios::binary);
    auto item = Json::parse(file, nullptr, false);
    file.close();
    fs::remove(path);
    check(item.is_object() && item.contains("host") && item["host"].is_string() &&
          item.contains("port") && item["port"].is_number_unsigned() &&
          item.contains("username") && item["username"].is_string() &&
          item.contains("password") && item["password"].is_string() &&
          (!item.contains("relayOnly") || item["relayOnly"].is_boolean()), "invalid TURN configuration");
    auto host = item["host"].get<std::string>();
    auto port = item["port"].get<uint64_t>();
    auto user = item["username"].get<std::string>();
    auto password = item["password"].get<std::string>();
    check(!host.empty() && host.size() <= 253 &&
          host.find_first_not_of("0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ.:-") == std::string::npos &&
          port > 0 && port <= 65535 && !user.empty() && user.size() <= 255 &&
          !password.empty() && password.size() <= 255 &&
          user.find('\0') == std::string::npos && password.find('\0') == std::string::npos,
          "invalid TURN configuration");
    config.iceServers.emplace_back(host, static_cast<uint16_t>(port), user, password);
    if (!item.value("relayOnly", false)) return IceMode::Paired;
    config.iceTransportPolicy = rtc::TransportPolicy::Relay;
    return IceMode::RelayRequired;
}

class TcpFlow {
    net::Socket socket;
    Channel channel;
    bool connecting;
    const Clock::time_point expires = Clock::now() + 15s;
    bool sent_fin = false, received_fin = false, acknowledged = false;
    rtc::binary pending;
    size_t offset = 0;
    enum : uint8_t { data, fin, ack };

    void send_flag(uint8_t flag) {
        std::byte byte{flag};
        channel->send(&byte, 1);
    }

    bool connected() {
        if (!connecting) return true;
        fd_set writable, failed;
        FD_ZERO(&writable);
        FD_ZERO(&failed);
        FD_SET(socket.get(), &writable);
        FD_SET(socket.get(), &failed);
        timeval poll{};
        int rc = select(static_cast<int>(socket.get() + 1), nullptr, &writable, &failed, &poll);
        check(rc >= 0, "could not poll service socket");
        if (rc == 0) return false;
        int error = 0;
        net::Length len = sizeof(error);
        check(getsockopt(socket.get(), SOL_SOCKET, SO_ERROR, reinterpret_cast<char *>(&error), &len) == 0 &&
              error == 0 && !FD_ISSET(socket.get(), &failed), "host service unavailable");
        connecting = false;
        return true;
    }

    bool transmit() {
        if (sent_fin || channel->bufferedAmount() >= queue_limit) return false;
        std::array<std::byte, 1 + tcp_chunk> packet;
        packet[0] = std::byte{data};
        int n = recv(socket.get(), reinterpret_cast<char *>(packet.data() + 1), tcp_chunk, 0);
        if (n < 0) {
            check(net::pending(net::error()), "service read failed");
            return false;
        }
        if (n == 0) {
            sent_fin = true;
            send_flag(fin);
        } else {
            channel->send(packet.data(), n + 1);
        }
        return true;
    }

    bool deliver() {
        if (pending.empty()) {
            auto msg = channel->receive();
            if (!msg) return false;
            auto bytes = std::get_if<rtc::binary>(&*msg);
            check(bytes && !bytes->empty(), "invalid TCP message");
            auto kind = std::to_integer<uint8_t>(bytes->front());
            if (kind == fin && bytes->size() == 1 && !received_fin) {
                shutdown(socket.get(), net::shut_write);
                received_fin = true;
                send_flag(ack);
                return true;
            }
            if (kind == ack && bytes->size() == 1 && sent_fin && !acknowledged) {
                acknowledged = true;
                return true;
            }
            check(kind == data && !received_fin && bytes->size() > 1 && bytes->size() <= tcp_chunk + 1,
                  "invalid TCP data");
            pending = std::move(*bytes);
            offset = 1;
        }
        int n = net::send_stream(socket.get(), reinterpret_cast<char *>(pending.data() + offset), pending.size() - offset);
        if (n < 0 && net::pending(net::error())) return false;
        check(n > 0, "service write failed");
        offset += n;
        if (offset == pending.size()) pending.clear();
        return true;
    }

public:
    TcpFlow(net::Socket s, Channel ch, bool opening) :
        socket(std::move(s)), channel(std::move(ch)), connecting(opening) { net::tcp_options(socket); }
    ~TcpFlow() { try { channel->close(); } catch (...) {} }
    bool tick(bool &work) {
        if (channel->isClosed()) return false;
        if (!connected() || !channel->isOpen()) return Clock::now() < expires;
        for (int i = 0; i < 8; ++i) {
            bool wrote = deliver(), read = transmit();
            if (!wrote && !read) break;
            work = true;
        }
        return !(sent_fin && received_fin && acknowledged && channel->bufferedAmount() == 0);
    }
};

class UdpRoute {
    net::Socket socket;
    bool client;
    sockaddr_in receiver{};
public:
    UdpRoute(bool is_client, int port) : socket(net::create(SOCK_DGRAM)), client(is_client) {
        int bytes = 1024 * 1024;
        setsockopt(socket.get(), SOL_SOCKET, SO_RCVBUF, reinterpret_cast<char *>(&bytes), sizeof(bytes));
        net::bind_local(socket, client ? port : 0, !client);
        if (!client) {
            auto addr = net::loopback(port);
            check(connect(socket.get(), reinterpret_cast<sockaddr *>(&addr), sizeof(addr)) == 0, "could not initialize media socket");
        }
    }

    bool transmit(const Channel &channel, uint8_t route) {
        std::array<std::byte, max_datagram + 2> packet;
        packet[0] = std::byte{route};
        bool work = false;
        for (int i = 0; i < 128; ++i) {
            sockaddr_in origin{};
            net::Length len = sizeof(origin);
            int n = recvfrom(socket.get(), reinterpret_cast<char *>(packet.data() + 1), max_datagram + 1, 0,
                             reinterpret_cast<sockaddr *>(&origin), &len);
            if (n < 0) break; // UDP also reports ICMP when a local service stops.
            work = true;
            if (n == 0 || n > static_cast<int>(max_datagram)) continue;
            if (client) {
                if (origin.sin_addr.s_addr != htonl(INADDR_LOOPBACK)) continue;
                receiver = origin;
            }
            // A congested link drops stale media instead of building an unbounded queue.
            if (channel->bufferedAmount() < queue_limit) channel->send(packet.data(), n + 1);
        }
        return work;
    }

    void deliver(const std::byte *bytes, size_t size) {
        auto buffer = reinterpret_cast<const char *>(bytes);
        if (client) {
            if (receiver.sin_port != 0)
                sendto(socket.get(), buffer, static_cast<int>(size), 0,
                       reinterpret_cast<sockaddr *>(&receiver), sizeof(receiver));
        } else {
            send(socket.get(), buffer, static_cast<int>(size), 0);
        }
    }
};

struct Incoming {
    std::mutex mutex;
    std::deque<Channel> pending;
    void push(Channel ch) {
        std::lock_guard<std::mutex> lock(mutex);
        if (pending.size() < max_flows) pending.push_back(std::move(ch));
        else ch->close();
    }
    std::deque<Channel> take() {
        std::lock_guard<std::mutex> lock(mutex);
        std::deque<Channel> batch;
        batch.swap(pending);
        return batch;
    }
};

void run(const Settings &s) {
    net::Runtime sockets;
    std::vector<Route> tcp_routes;
    if (s.allow_pair) {
        tcp_routes.assign(pairing_tcp_routes.begin(), pairing_tcp_routes.end());
    } else {
        tcp_routes.assign(paired_tcp_routes.begin(), paired_tcp_routes.end());
    }
    const int bind_base = s.client ? s.local_base : s.base;
    std::vector<net::Socket> listeners;
    if (s.client) {
        for (auto &route : tcp_routes) {
            auto sock = net::create(SOCK_STREAM);
#ifdef __ANDROID__
            // Accepted sockets may outlive the previous player's listener in TIME_WAIT.
            int reuse = 1;
            check(setsockopt(sock.get(), SOL_SOCKET, SO_REUSEADDR, &reuse, sizeof(reuse)) == 0,
                  "could not configure loopback TCP listener");
#endif
            net::bind_local(sock, bind_base + route.offset);
            check(listen(sock.get(), 8) == 0, "could not listen on client port");
            listeners.emplace_back(std::move(sock));
        }
    }
    std::vector<UdpRoute> udp;
    for (int offset : udp_offsets) udp.emplace_back(s.client, bind_base + offset);

    rtc::Configuration config;
    config.disableAutoNegotiation = true;
    config.mtu = 1200;
    config.maxMessageSize = max_datagram + 1;
    const auto mode = configure_turn(s.directory, config);
    // A relay-only retry must not wait for unrelated STUN servers or gateway mappings.
    const bool use_stun = mode != IceMode::RelayRequired && !s.stun.empty();
    if (use_stun) {
        config.iceServers.emplace_back(s.stun);
        if (!s.alternate_stun.empty() && s.alternate_stun != s.stun) {
            const rtc::IceServer observer(s.alternate_stun);
            const auto ip = resolve_observer_ipv4(observer.hostname);
            if (!ip.empty()) config.iceServers.emplace_back(ip, observer.port);
        }
    }
    rtc::InitLogger(rtc::LogLevel::Verbose, observe_ice_checks);
    auto incoming = std::make_shared<Incoming>();
    rtc::PeerConnection peer(config);
    Channels channels;
    std::function<void(rtc::Description &, bool)> prepare_local;
#ifdef FLASHLINK_HAS_ROUTER_MAPPING
    RouterMapping router(s.directory);
    if (use_stun) {
        // Local STUN fixtures must not create mappings on a physical gateway.
        const auto host = rtc::IceServer(s.stun).hostname;
        if (host != "127.0.0.1" && host != "::1" && host != "localhost") {
            prepare_local = [&router](rtc::Description &desc, bool complete) { router.prepare(desc, complete); };
        }
    }
#endif
    negotiate(peer, s.client, s.directory, channels, prefix,
              [incoming](Channel ch) { incoming->push(std::move(ch)); }, prepare_local, mode);
    juice_set_log_level(JUICE_LOG_LEVEL_WARN);
    rtc::InitLogger(rtc::LogLevel::Warning, observe_ice_checks);
    auto route_tmp = s.directory / "route.tmp";
    std::ofstream route(route_tmp, std::ios::binary);
    route << channels.route;
    route.close();
    check(route.good(), "could not publish selected route");
    fs::rename(route_tmp, s.directory / "route");
    auto tmp = s.directory / "ready.tmp";
    std::ofstream marker(tmp, std::ios::binary);
    marker << "127.0.0.1:" << bind_base;
    marker.close();
    check(marker.good(), "could not publish readiness");
    fs::rename(tmp, s.directory / "ready");

    std::list<TcpFlow> flows;
    auto last_connected = Clock::now();
    auto next_stop_check = last_connected;
    while (!channels.control->isClosed() && !channels.media->isClosed()) {
        auto now = Clock::now();
        if (now >= next_stop_check) {
            if (fs::exists(s.directory / "stop")) break;
            next_stop_check = now + 100ms;
        }
#ifdef FLASHLINK_HAS_ROUTER_MAPPING
        router.refresh(now);
#endif
        auto state = peer.state();
        if (state == rtc::PeerConnection::State::Failed || state == rtc::PeerConnection::State::Closed) break;
        if (state == rtc::PeerConnection::State::Connected) last_connected = Clock::now();
        if (Clock::now() - last_connected > 15s) break;
        bool work = false;
        for (size_t i = 0; i < listeners.size(); ++i) {
            net::Socket socket(accept(listeners[i].get(), nullptr, nullptr));
            if (socket.get() == net::invalid || flows.size() >= max_flows) continue;
            auto channel = peer.createDataChannel(std::string(prefix) + tcp_routes[i].name);
            flows.emplace_back(std::move(socket), std::move(channel), false);
            work = true;
        }
        for (auto &channel : incoming->take()) {
            auto route = std::find_if(tcp_routes.begin(), tcp_routes.end(), [&](auto &r) {
                return channel->label() == std::string(prefix) + r.name;
            });
            if (route == tcp_routes.end() || s.client || !reliable(channel) || flows.size() >= max_flows) {
                channel->close();
                continue;
            }
            auto socket = net::create(SOCK_STREAM);
            // Normal WAN sessions bind 127.0.0.2 so Sunshine rejects /pair over WAN.
            // Host-authorized temporary pairing sessions (--allow-pair 1) bind 127.0.0.1
            // so Sunshine /pair (HTTP & HTTPS pairchallenge) and the host consent inbox
            // see the same loopback peer and require explicit local confirmation.
            net::bind_local(socket, 0, !s.allow_pair);
            auto addr = net::loopback(route->offset == -8 ? s.sidecar : s.base + route->offset);
            int rc = connect(socket.get(), reinterpret_cast<sockaddr *>(&addr), sizeof(addr));
            if (rc != 0 && !net::pending(net::error())) { channel->close(); continue; }
            flows.emplace_back(std::move(socket), channel, rc != 0);
            work = true;
        }
        for (auto flow = flows.begin(); flow != flows.end();) {
            bool alive = false;
            try { alive = flow->tick(work); } catch (const std::exception &) { /* Only this TCP stream failed. */ }
            if (alive) ++flow;
            else flow = flows.erase(flow);
        }
        for (size_t i = 0; i < udp.size(); ++i) work |= udp[i].transmit(channels.media, static_cast<uint8_t>(i));
        for (int i = 0; i < 384; ++i) {
            auto msg = channels.media->receive();
            if (!msg) break;
            work = true;
            auto bytes = std::get_if<rtc::binary>(&*msg);
            if (!bytes || bytes->size() < 2 || bytes->size() > max_datagram + 1) continue;
            auto route = std::to_integer<uint8_t>(bytes->front());
            if (route < udp.size()) udp[route].deliver(bytes->data() + 1, bytes->size() - 1);
        }
        check(channels.control->availableAmount() == 0, "unexpected session control message");
        if (!work) std::this_thread::sleep_for(1ms);
    }
    flows.clear();
    peer.close();
}
} // namespace

int main(int argc, char **argv) {
    int result = 0;
    try {
#ifdef __ANDROID__
        // ProcessBuilder can run on a short-lived Java worker thread. PR_SET_PDEATHSIG
        // observes that thread's lifetime, whereas the whole app owns this bridge.
        const auto parent = getppid();
        check(parent != 1, "parent unavailable");
        std::thread([parent] {
            while (getppid() == parent) std::this_thread::sleep_for(1s);
            _exit(0);
        }).detach();
#endif
#ifdef _WIN32
        int count;
        wchar_t **wide = CommandLineToArgvW(GetCommandLineW(), &count);
        check(wide != nullptr, "invalid command line");
        std::vector<std::string> args;
        for (int i = 0; i < count; ++i) args.push_back(fs::path(wide[i]).u8string());
        LocalFree(wide);
#else
        std::vector<std::string> args(argv, argv + argc);
#endif
        run(arguments(args));
    } catch (const std::exception &) {
        // Parser and transport exceptions can include data from the remote description.
        emit({{"event", "error"}, {"message", "bridge_error"}});
        result = 1;
    }
    // PeerConnection destroys its transports on a worker. Let ICE release
    // its TURN allocations before this one-session process exits.
    rtc::Cleanup().wait_for(1200ms);
    return result;
}
