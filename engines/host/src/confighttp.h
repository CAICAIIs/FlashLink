/**
 * @file src/confighttp.h
 * @brief Local FlashLink host management service.
 */
#pragma once

namespace confighttp {
  constexpr auto PORT_HTTPS = 1;  ///< Port offset used by flashlink_host_core::management::Api.

  enum class engine_account { user, system, unknown };
  engine_account current_engine_account();

  void start();
}  // namespace confighttp
