// SPDX-License-Identifier: GPL-3.0-only
// Loopback TURN/UDP fixture for test_bridge.py. The parent supplies a fresh
// password over stdin and owns this process for the duration of the test.
#include <juice/juice.h>
#include <iostream>
#include <string>

int main() {
    std::string password;
    if (!std::getline(std::cin, password) || password.size() != 64) return 1;
    // Exactly enough for two simultaneous bridge pairs under the same user.
    juice_server_credentials_t credentials{"flashlink-test", password.c_str(), 4};
    juice_server_config_t config{};
    config.credentials = &credentials;
    config.credentials_count = 1;
    config.max_allocations = 4;
    config.max_peers = 16;
    config.bind_address = config.external_address = "127.0.0.1";
    config.realm = "flashlink-test";
    juice_set_log_level(JUICE_LOG_LEVEL_NONE);
    auto *server = juice_server_create(&config);
    if (!server) return 1;
    std::cout << juice_server_get_port(server) << std::endl;
    std::string stop;
    std::getline(std::cin, stop);
    juice_server_destroy(server);
}
