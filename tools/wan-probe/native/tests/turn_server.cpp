// SPDX-License-Identifier: GPL-3.0-only
// Local TURN/UDP fixture for test_bridge.py and QUIC. The parent supplies a fresh
// password over stdin and owns this process for the duration of the test.
#include <juice/juice.h>
#include <iostream>
#include <sstream>
#include <string>

// Permit an explicit local private interface for the emulator. Never bind
// wildcard, public addresses or names. The default stays loopback-only.
static bool private_ipv4(const std::string &ip) {
    std::istringstream in(ip);
    unsigned a, b, c, d;
    char x, y, z;
    if (!(in >> a >> x >> b >> y >> c >> z >> d) || b > 255 || c > 255 || d > 255)
        return false;
    if (ip != std::to_string(a) + "." + std::to_string(b) + "." +
              std::to_string(c) + "." + std::to_string(d))
        return false;
    return a == 10 || (a == 172 && b >= 16 && b <= 31) || (a == 192 && b == 168);
}

int main(int argc, char **argv) {
    if (argc > 2 || (argc == 2 && !private_ipv4(argv[1]))) return 1;
    std::string password;
    if (!std::getline(std::cin, password) || password.size() != 64) return 1;
    // Exactly enough for two simultaneous bridge pairs under the same user.
    juice_server_credentials_t credentials{"flashlink-test", password.c_str(), 4};
    juice_server_config_t config{};
    config.credentials = &credentials;
    config.credentials_count = 1;
    config.max_allocations = 4;
    config.max_peers = 16;
    config.bind_address = config.external_address = argc == 2 ? argv[1] : "127.0.0.1";
    config.realm = "flashlink-test";
    juice_set_log_level(JUICE_LOG_LEVEL_NONE);
    auto *server = juice_server_create(&config);
    if (!server) return 1;
    std::cout << juice_server_get_port(server) << std::endl;
    std::string stop;
    std::getline(std::cin, stop);
    juice_server_destroy(server);
}
