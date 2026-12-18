# SPDX-License-Identifier: GPL-3.0-only
cmake_minimum_required(VERSION 3.24)
project(flashlink_apple_client_core LANGUAGES C)

# Build engines/client-core statically for Apple platforms (macOS, iOS, iOS Simulator)
# using the same pinned Mbed TLS revision as tools/win-player, or OpenSSL on macOS.
option(FLASHLINK_APPLE_USE_MBEDTLS "Build with Mbed TLS (recommended for iOS/iPadOS/macOS parity)" ON)
set(FLASHLINK_MBEDTLS_DIR "" CACHE PATH "Optional local Mbed TLS source tree for offline builds")
set(FLASHLINK_CLIENT_CORE_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../../client-core" CACHE PATH "Path to engines/client-core")

set(CMAKE_C_STANDARD 11)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)
set(CMAKE_SKIP_INSTALL_RULES ON)
set(CMAKE_POLICY_VERSION_MINIMUM 3.5)
set(BUILD_SHARED_LIBS OFF CACHE BOOL "" FORCE)

# Pre-seed POSIX/BSD socket feature checks for Apple SDKs so iOS cross-compilation
# with CMAKE_TRY_COMPILE_TARGET_TYPE=STATIC_LIBRARY never mis-detects Windows or GNU-only APIs.
if(APPLE)
    set(HAS_FCNTL 1 CACHE INTERNAL "")
    set(HAS_IOCTL 1 CACHE INTERNAL "")
    set(HAS_POLL 1 CACHE INTERNAL "")
    set(HAS_GETADDRINFO 1 CACHE INTERNAL "")
    set(HAS_GETNAMEINFO 1 CACHE INTERNAL "")
    set(HAS_GETHOSTBYNAME_R 0 CACHE INTERNAL "")
    set(HAS_GETHOSTBYADDR_R 0 CACHE INTERNAL "")
    set(HAS_INET_PTON 1 CACHE INTERNAL "")
    set(HAS_INET_NTOP 1 CACHE INTERNAL "")
    set(HAS_MSGHDR_FLAGS 1 CACHE INTERNAL "")
    set(HAS_SOCKLEN_T 4 CACHE INTERNAL "")
    set(HAVE_HAS_SOCKLEN_T TRUE CACHE INTERNAL "")
    set(HAS_QOS_FLOWID 0 CACHE INTERNAL "")
    set(HAVE_HAS_QOS_FLOWID FALSE CACHE INTERNAL "")
    set(HAS_PQOS_FLOWID 0 CACHE INTERNAL "")
    set(HAVE_HAS_PQOS_FLOWID FALSE CACHE INTERNAL "")
endif()

if(FLASHLINK_APPLE_USE_MBEDTLS)
    include(FetchContent)
    set(ENABLE_TESTING OFF CACHE BOOL "" FORCE)
    set(ENABLE_PROGRAMS OFF CACHE BOOL "" FORCE)

    if(FLASHLINK_MBEDTLS_DIR AND EXISTS "${FLASHLINK_MBEDTLS_DIR}/CMakeLists.txt")
        FetchContent_Declare(mbedtls SOURCE_DIR "${FLASHLINK_MBEDTLS_DIR}")
    else()
        FetchContent_Declare(mbedtls
            GIT_REPOSITORY https://github.com/Mbed-TLS/mbedtls.git
            GIT_TAG 82e69999f91126589a28b70dd75b69fbcabe2711) # 3.6.8 (aligned with tools/win-player)
    endif()
    FetchContent_MakeAvailable(mbedtls)

    set(USE_MBEDTLS ON CACHE BOOL "" FORCE)
else()
    set(USE_MBEDTLS OFF CACHE BOOL "" FORCE)
endif()

add_subdirectory("${FLASHLINK_CLIENT_CORE_DIR}" client-core)

# Collect third-party notices alongside build outputs.
set(notices "${CMAKE_BINARY_DIR}/player-licenses")
file(MAKE_DIRECTORY "${notices}")
configure_file("${FLASHLINK_CLIENT_CORE_DIR}/LICENSE.txt" "${notices}/moonlight-common-c.txt" COPYONLY)
configure_file("${FLASHLINK_CLIENT_CORE_DIR}/enet/LICENSE" "${notices}/enet.txt" COPYONLY)
configure_file("${FLASHLINK_CLIENT_CORE_DIR}/reedsolomon/LICENSE" "${notices}/reedsolomon.txt" COPYONLY)
configure_file("${FLASHLINK_CLIENT_CORE_DIR}/UPSTREAM.md" "${notices}/client-core-UPSTREAM.md" COPYONLY)
if(FLASHLINK_APPLE_USE_MBEDTLS AND DEFINED mbedtls_SOURCE_DIR AND EXISTS "${mbedtls_SOURCE_DIR}/LICENSE")
    configure_file("${mbedtls_SOURCE_DIR}/LICENSE" "${notices}/mbedtls.txt" COPYONLY)
endif()
