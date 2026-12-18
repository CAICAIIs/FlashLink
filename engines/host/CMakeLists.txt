# SPDX-License-Identifier: GPL-3.0-only
cmake_minimum_required(VERSION 3.24)
project(FlashLinkHost VERSION 2026.914.233613 LANGUAGES C CXX)

if(NOT PROJECT_IS_TOP_LEVEL OR CMAKE_SOURCE_DIR STREQUAL CMAKE_BINARY_DIR)
    message(FATAL_ERROR "Configure engines/host as a standalone project with a separate -B directory")
endif()
if(WIN32 AND MINGW AND CMAKE_SYSTEM_PROCESSOR MATCHES "^(AMD64|x86_64)$")
    set(OPENSSL_USE_STATIC_LIBS TRUE)
    set(SUNSHINE_ICON_PATH "${CMAKE_SOURCE_DIR}/../../apps/flashlink_host/windows/runner/resources/app_icon.ico")
elseif(APPLE)
    # Command-line engine, not the upstream macOS application bundle.
    enable_language(OBJC OBJCXX)
    set(CMAKE_OBJCXX_STANDARD 23)
else()
    message(FATAL_ERROR "The native host baseline supports MSYS2 UCRT64 and macOS. See tests/flashlink for portable wire tests.")
endif()

set(CMAKE_CXX_STANDARD 23)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)
set(CMAKE_MODULE_PATH "${CMAKE_CURRENT_SOURCE_DIR}/cmake")
if(NOT CMAKE_BUILD_TYPE AND NOT CMAKE_CONFIGURATION_TYPES)
    set(CMAKE_BUILD_TYPE Release CACHE STRING "Build type" FORCE)
endif()

# Preserve the baseline wire and resource version independently of the application release.
set(GITHUB_COMMIT "63d35f702ee9e362e43263742981836ec0710384")
set(PROJECT_FQDN "io.github.ricardomin.flashlink.host")
set(PROJECT_LICENSE "GPL-3.0-only")

include(prep/build_version)
include(prep/options)
include(prep/constants)
include(macros/common)
include(dependencies/flashlink)
include(dependencies/common)
include(compile_definitions/common)
include(targets/common)
