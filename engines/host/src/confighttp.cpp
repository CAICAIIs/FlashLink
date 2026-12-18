/**
 * @file src/confighttp.cpp
 * @brief Local HTTPS pairing and device management for FlashLink host-core.
 */
#define BOOST_BIND_GLOBAL_PLACEHOLDERS

// standard includes
#include <algorithm>
#include <filesystem>
#include <memory>
#include <optional>
#include <utility>
#include <vector>
#include <string>
#include <string_view>
#include <thread>

// lib includes
#include <boost/algorithm/string.hpp>
#include <nlohmann/json.hpp>
#include <openssl/crypto.h>
#include <Simple-Web-Server/crypto.hpp>
#include <Simple-Web-Server/server_https.hpp>

// local includes
#include "config.h"
#include "confighttp.h"
#include "crypto.h"
#include "file_handler.h"
#include "globals.h"
#include "httpcommon.h"
#include "logging.h"
#include "network.h"
#include "nvhttp.h"
#include "platform/common.h"
#include "process.h"
#include "rtsp.h"
#include "utility.h"
#ifdef _WIN32
  #include <windows.h>
  #include "display_device.h"
  #include "display_selection.h"
#endif

using namespace std::literals;

namespace confighttp {
  namespace {
    using https_server_t = SimpleWeb::Server<SimpleWeb::HTTPS>;
    using resp_https_t = std::shared_ptr<https_server_t::Response>;
    using req_https_t = std::shared_ptr<https_server_t::Request>;
    using SimpleWeb::StatusCode;
    using nlohmann::json;

    void send_response(const resp_https_t &response, const json &body, StatusCode code = StatusCode::success_ok) {
      SimpleWeb::CaseInsensitiveMultimap headers {
        {"Content-Type", "application/json"},
        {"Cache-Control", "no-store"},
        {"X-Frame-Options", "DENY"},
        {"Content-Security-Policy", "frame-ancestors 'none';"}
      };
      if (code == StatusCode::client_error_unauthorized) {
        headers.emplace("WWW-Authenticate", R"(Basic realm="FlashLink Host", charset="UTF-8")");
      }
      response->write(code, body.dump(), headers);
    }

    void bad_request(const resp_https_t &response, const char *message = "Bad Request") {
      constexpr auto code = StatusCode::client_error_bad_request;
      send_response(response, {{"status_code", code}, {"status", false}, {"error", message}}, code);
    }

    bool credentials_match(const req_https_t &request) {
      const auto auth = request->header.find("Authorization");
      constexpr auto prefix = "Basic "sv;
      if (config::sunshine.username.empty() || auth == request->header.end() ||
          !auth->second.starts_with(prefix) || auth->second.size() == prefix.size()) {
        return false;
      }

      const auto credentials = SimpleWeb::Crypto::Base64::decode(auth->second.substr(prefix.size()));
      const auto separator = credentials.find(':');
      if (separator == std::string::npos || separator + 1 == credentials.size()) {
        return false;
      }

      const auto hash = util::hex(crypto::hash(credentials.substr(separator + 1) + config::sunshine.salt)).to_string();
      const auto &expected = config::sunshine.password;
      return boost::iequals(credentials.substr(0, separator), config::sunshine.username) &&
             hash.size() == expected.size() && CRYPTO_memcmp(hash.data(), expected.data(), hash.size()) == 0;
    }

    bool authenticate(const resp_https_t &response, const req_https_t &request) {
      // host-core uses a loopback TLS socket and never sends browser headers.
      // Deny browser-originated requests instead of issuing Web UI CSRF tokens.
      const auto peer = request->remote_endpoint().address();
      if (!peer.is_loopback() || request->header.count("Origin") || request->header.count("Referer")) {
        BOOST_LOG(info) << "Host management: access denied for "sv << peer;
        response->write(StatusCode::client_error_forbidden);
        return false;
      }
      if (!credentials_match(request)) {
        BOOST_LOG(info) << "Host management: unauthorized request from "sv << peer;
        constexpr auto code = StatusCode::client_error_unauthorized;
        send_response(response, {{"status_code", code}, {"status", false}, {"error", "Unauthorized"}}, code);
        return false;
      }
      return true;
    }

    // All management mutations share the same authentication and JSON boundary.
    template<class Handler>
    auto json_request(Handler handler, std::optional<std::string> enrollment = std::nullopt) {
      return [handler, enrollment = std::move(enrollment)](const resp_https_t &response, const req_https_t &request) {
        if (!authenticate(response, request)) {
          return;
        }
        if (enrollment) {
          const auto supplied = request->header.find("X-FlashLink-Enrollment");
          if (enrollment->size() != 64 || supplied == request->header.end() ||
              supplied->second.size() != enrollment->size() ||
              CRYPTO_memcmp(enrollment->data(), supplied->second.data(), enrollment->size()) != 0) {
            response->write(StatusCode::client_error_forbidden);
            return;
          }
        }
        const auto type = request->header.find("Content-Type");
        if (type == request->header.end()) {
          bad_request(response, "Content type not provided");
          return;
        }
        const auto media_type = type->second.substr(0, type->second.find(';'));
        if (!boost::iequals(boost::trim_copy(media_type), "application/json")) {
          bad_request(response, "Content type mismatch");
          return;
        }
        try {
          const auto body = json::parse(request->content);
          if (!body.is_object()) {
            bad_request(response, "Expected a JSON object");
            return;
          }
          handler(response, body);
        } catch (const json::exception &) {
          // Parser diagnostics may include part of the PIN or other private data.
          bad_request(response, "Invalid management request");
        }
      };
    }

    void getClients(const resp_https_t &response, const req_https_t &request, bool secure_desktop) {
      if (!authenticate(response, request)) {
        return;
      }
      json result = {{"named_certs", nvhttp::get_all_clients()}, {"status", true},
                     {"secure_desktop", secure_desktop}, {"active_sessions", json::array()}};
#ifdef _WIN32
      if (secure_desktop) {
        result["process_id"] = GetCurrentProcessId();
      }
#endif
      for (const auto &session : rtsp_stream::active_sessions()) {
        result["active_sessions"].push_back({{"cert", session.cert}, {"id", session.id}, {"age_ms", session.age_ms}});
      }
      send_response(response, result);
    }

    void flashlinkDisplays(const resp_https_t &response, const json &body) {
#ifdef _WIN32
      const auto &session = body.at("session");
      if (!session.is_number_unsigned() || session.get<uint64_t>() > UINT32_MAX) {
        bad_request(response, "Invalid session");
        return;
      }
      const auto id = session.get<uint32_t>();
      if (std::ranges::none_of(rtsp_stream::active_sessions(), [id](const auto &item) { return item.id == id; })) {
        bad_request(response, "Stream ended");
        return;
      }
      if (body.contains("id")) {
        const auto device_id = body.at("id").get<std::string>();
        if (device_id.empty() || device_id.size() > 96) {
          bad_request(response, "Invalid display ID");
          return;
        }
        const auto name = display_device::map_output_name(device_id);
        if (name.empty() || !video::request_display(name, device_id, id)) {
          bad_request(response, "Display is no longer available");
          return;
        }
      }

      const auto current = video::current_display();
      json result = {{"current", current.device_id}, {"displays", json::array()}};
      if (!current.name.empty()) {
        // Include hot-plugged devices, leaving encoder probing to the capture thread.
        std::vector<std::string> sources;
        for (const auto &device : display_device::enumerate_devices()) {
          if (!device.m_info || device.m_display_name.empty() || device.m_device_id.empty() ||
              std::ranges::find(sources, device.m_display_name) != sources.end()) {
            continue;
          }
          sources.push_back(device.m_display_name);
          result["displays"].push_back({{"id", device.m_device_id}, {"name", device.m_friendly_name}});
        }
      }
      send_response(response, result);
#else
      send_response(response, {{"error", "Display switching unavailable"}}, StatusCode::server_error_not_implemented);
#endif
    }

    void updateClient(const resp_https_t &response, const json &body, bool allow_enable) {
      const auto uuid = body.at("uuid").get<std::string>();
      const auto enabled = body.at("enabled").get<bool>();
      if (enabled && !allow_enable) {
        bad_request(response, "Device enrollment requires local authorization");
        return;
      }
      const bool updated = nvhttp::set_client_enabled(uuid, enabled);
      if (updated && !enabled) {
        const auto cert = nvhttp::get_cert_by_uuid(uuid);
        if (!cert.empty()) {
          rtsp_stream::terminate_sessions_by_cert(cert);
        }

        if (rtsp_stream::session_count() == 0 && proc::proc.running() > 0) {
          proc::proc.terminate();
        }
      }
      send_response(response, {{"status", updated}});
    }

    void unpair(const resp_https_t &response, const json &body) {
      const auto uuid = body.at("uuid").get<std::string>();
      const auto cert = nvhttp::get_cert_by_uuid(uuid);
      const bool removed = nvhttp::unpair_client(uuid);
      if (removed && !cert.empty()) {
        rtsp_stream::terminate_sessions_by_cert(cert);
      }
      if (removed && nvhttp::get_all_clients().empty()) {
        proc::proc.terminate();
      }
      send_response(response, {{"status", removed}});
    }

    void getPendingPairings(const resp_https_t &response, const req_https_t &request) {
      if (!authenticate(response, request)) {
        return;
      }
      auto pairings = json::array();
      for (const auto &pairing : nvhttp::get_pending_pairings()) {
        pairings.push_back({{"id", pairing.id}, {"name", pairing.name}, {"address", pairing.address}});
      }
      send_response(response, {{"pairings", pairings}});
    }

    void cancelPairing(const resp_https_t &response, const json &body) {
      const auto pairing_id = body.at("pairing_id").get<std::string>();
      if (!nvhttp::is_valid_pairing_id(pairing_id)) {
        bad_request(response, "pairing_id must contain exactly 32 hexadecimal characters");
        return;
      }
      send_response(response, {{"status", nvhttp::cancel_pairing(pairing_id)}});
    }

    void savePin(const resp_https_t &response, const json &body) {
      const auto name = body.at("name").get<std::string>();
      const auto pairing_id = body.at("pairing_id").get<std::string>();
      const auto pin = body.at("pin").get<std::string>();
      if (!nvhttp::is_valid_pairing_id(pairing_id)) {
        bad_request(response, "pairing_id must contain exactly 32 hexadecimal characters");
        return;
      }
      if (!nvhttp::is_valid_pairing_pin(pin)) {
        bad_request(response, "PIN must contain exactly 4 numeric digits");
        return;
      }
      if (!nvhttp::is_valid_pairing_name(name)) {
        bad_request(response, "Client name must contain between 1 and 128 bytes");
        return;
      }
      send_response(response, {{"status", nvhttp::pin(pairing_id, pin, name)}});
    }
  }  // namespace

  // Check the process token itself, never a thread's impersonation token.
  engine_account current_engine_account() {
#ifdef _WIN32
    HANDLE token {};
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token)) {
      return engine_account::unknown;
    }
    alignas(TOKEN_USER) BYTE buffer[sizeof(TOKEN_USER) + SECURITY_MAX_SID_SIZE] {};
    DWORD size {};
    const bool queried = GetTokenInformation(token, TokenUser, buffer, sizeof(buffer), &size);
    CloseHandle(token);
    if (!queried) {
      return engine_account::unknown;
    }
    const auto user = reinterpret_cast<const TOKEN_USER *>(buffer)->User.Sid;
    if (!IsValidSid(user)) {
      return engine_account::unknown;
    }
    return IsWellKnownSid(user, WinLocalSystemSid) ? engine_account::system : engine_account::user;
#else
    return engine_account::user;
#endif
  }

  void start() try {
    platf::set_thread_name("confighttp");
    const auto shutdown_event = mail::man->event<bool>(mail::shutdown);
    const auto port_https = net::map_port(PORT_HTTPS);

    const auto account = current_engine_account();
    if (account == engine_account::unknown) {
      BOOST_LOG(fatal) << "Cannot verify the host process identity"sv;
      shutdown_event->raise(true);
      return;
    }
    const bool user_management = account == engine_account::user;
    const bool secure_desktop = !user_management && config::video.capture == "ddx";
    auto management_cert = config::nvhttp.cert;
    auto management_key = config::nvhttp.pkey;
    if (!user_management) {
      // The machine runtime must never authenticate management requests with
      // the GameStream key imported from the user's portable profile.
      const auto directory = platf::appdata();
      const auto key = directory / "enrollment" / "manager.key";
      const auto cert = directory / "manager.pem";
      management_key = file_handler::utf8_string(key);
      management_cert = file_handler::utf8_string(cert);
      if ((!std::filesystem::exists(key) || !std::filesystem::exists(cert)) &&
          http::create_creds(management_key, management_cert)) {
        shutdown_event->raise(true);
        return;
      }
    }

    https_server_t server {management_cert, management_key};
    server.default_resource["GET"] = [](const auto &response, const auto &) {
      constexpr auto code = StatusCode::client_error_not_found;
      send_response(response, {{"status_code", code}, {"error", "Not Found"}}, code);
    };
    for (const auto *method : {"DELETE", "PATCH", "POST", "PUT"}) {
      server.default_resource[method] = [](const auto &response, const auto &) {
        bad_request(response);
      };
    }

    server.resource["^/api/clients/list$"]["GET"] = [secure_desktop](const auto &response, const auto &request) {
      getClients(response, request, secure_desktop);
    };
    server.resource["^/api/flashlink/displays$"]["POST"] = json_request(flashlinkDisplays);
    server.resource["^/api/clients/unpair$"]["POST"] = json_request(unpair);
    server.resource["^/api/clients/update$"]["POST"] = json_request([user_management](const auto &response, const auto &body) {
      updateClient(response, body, user_management);
    });
    server.resource["^/api/pin$"]["DELETE"] = json_request(cancelPairing);
    server.resource["^/api/pin$"]["GET"] = getPendingPairings;
    if (user_management) {
      server.resource["^/api/pin$"]["POST"] = json_request(savePin);
    } else if (secure_desktop) {
      const auto path = file_handler::utf8_string(platf::appdata() / "enrollment" / "token");
      server.resource["^/api/pin$"]["POST"] = json_request(savePin, file_handler::read_file(path.c_str()));
    }

    server.config.reuse_address = true;
    server.config.address = "127.0.0.1";
    server.config.port = port_https;
    server.config.max_request_streambuf_size = 16 * 1024;

    std::jthread tcp {[&]() {
      try {
        platf::set_thread_name("confighttp::tcp");
        server.start([](const unsigned short port) {
          BOOST_LOG(info) << "Host management listening on 127.0.0.1:"sv << port;
        });
      } catch (const boost::system::system_error &err) {
        if (!shutdown_event->peek()) {
          BOOST_LOG(fatal) << "Couldn't start host management on port ["sv << port_https << "]: "sv << err.what();
          shutdown_event->raise(true);
        }
      }
    }};

    shutdown_event->view();
    server.stop();
    tcp.join();
  } catch (const std::exception &err) {
    BOOST_LOG(fatal) << "Host management initialization failed: "sv << err.what();
    mail::man->event<bool>(mail::shutdown)->raise(true);
  }
}  // namespace confighttp
