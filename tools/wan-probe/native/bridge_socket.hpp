// SPDX-License-Identifier: GPL-3.0-only
#pragma once

#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#include <mmsystem.h>
#else
#include <arpa/inet.h>
#include <cerrno>
#include <fcntl.h>
#include <netinet/tcp.h>
#include <sys/socket.h>
#include <unistd.h>
#endif
#include <stdexcept>
#include <string>
#include <utility>

namespace net {
#ifdef _WIN32
using Handle = SOCKET;
using Length = int;
constexpr auto invalid = INVALID_SOCKET;
inline int error() { return WSAGetLastError(); }
inline bool pending(int code) { return code == WSAEWOULDBLOCK || code == WSAEINPROGRESS; }
inline void close_socket(Handle s) { closesocket(s); }
constexpr int shut_write = SD_SEND;
#else
using Handle = int;
using Length = socklen_t;
constexpr auto invalid = -1;
inline int error() { return errno; }
inline bool pending(int code) { return code == EAGAIN || code == EWOULDBLOCK || code == EINPROGRESS || code == EINTR; }
inline void close_socket(Handle s) { ::close(s); }
constexpr int shut_write = SHUT_WR;
#endif

struct Runtime {
    Runtime() {
#ifdef _WIN32
        WSADATA data;
        if (WSAStartup(MAKEWORD(2, 2), &data)) throw std::runtime_error("Winsock startup failed");
        timeBeginPeriod(1);
#endif
    }
    ~Runtime() {
#ifdef _WIN32
        timeEndPeriod(1);
        WSACleanup();
#endif
    }
};

inline sockaddr_in loopback(int port, bool host_source = false) {
    sockaddr_in addr{};
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(host_source ? 0x7f000002 : INADDR_LOOPBACK);
    addr.sin_port = htons(static_cast<unsigned short>(port));
    return addr;
}

class Socket {
    Handle handle = invalid;

public:
    explicit Socket(Handle value = invalid) : handle(value) {
        if (handle == invalid) return;
#ifdef _WIN32
        unsigned long on = 1;
        if (ioctlsocket(handle, FIONBIO, &on) == 0) return;
#else
        if (fcntl(handle, F_SETFL, O_NONBLOCK) == 0) return;
#endif
        close_socket(handle);
        throw std::runtime_error("could not configure nonblocking socket");
    }
    Socket(Socket &&other) noexcept : handle(std::exchange(other.handle, invalid)) {}
    Socket(const Socket &) = delete;
    ~Socket() { if (handle != invalid) close_socket(handle); }
    Handle get() const { return handle; }
};

inline Socket create(int type) {
    Socket s(::socket(AF_INET, type, 0));
    if (s.get() == invalid) throw std::runtime_error("could not create socket");
    return s;
}

inline void bind_local(const Socket &s, int port, bool host_source = false) {
    auto address = loopback(port, host_source);
#ifdef _WIN32
    BOOL exclusive = TRUE;
    if (setsockopt(s.get(), SOL_SOCKET, SO_EXCLUSIVEADDRUSE, reinterpret_cast<char *>(&exclusive),
                   sizeof(exclusive)) != 0) throw std::runtime_error("could not reserve socket");
#endif
    if (bind(s.get(), reinterpret_cast<sockaddr *>(&address), sizeof(address)) != 0) {
#ifdef __APPLE__
        if (host_source && errno == EADDRNOTAVAIL) {
            address = loopback(port, false);
            if (bind(s.get(), reinterpret_cast<sockaddr *>(&address), sizeof(address)) == 0) return;
        }
#endif
        throw std::runtime_error("could not bind loopback port " + std::to_string(port));
    }
}

inline void tcp_options(const Socket &s) {
    int one = 1;
    setsockopt(s.get(), IPPROTO_TCP, TCP_NODELAY, reinterpret_cast<const char *>(&one), sizeof(one));
}

inline int send_stream(Handle s, const char *bytes, size_t count) {
#ifdef _WIN32
    return send(s, bytes, static_cast<int>(count), 0);
#else
    return send(s, bytes, count, MSG_NOSIGNAL);
#endif
}
} // namespace net
