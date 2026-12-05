# SPDX-License-Identifier: GPL-3.0-only
cmake_minimum_required(VERSION 3.24)
project(flashlink_wan_probe LANGUAGES C CXX)

include(FetchContent)
# This standalone experiment only builds an executable. Its static dependencies
# are not installed as independent CMake packages.
set(CMAKE_SKIP_INSTALL_RULES ON)
set(CMAKE_POLICY_VERSION_MINIMUM 3.5)
# Build the same DTLS and ICE stacks for the host and the Android executable.
set(BUILD_SHARED_LIBS OFF CACHE BOOL "" FORCE)
set(ENABLE_TESTING OFF CACHE BOOL "" FORCE)
set(ENABLE_PROGRAMS OFF CACHE BOOL "" FORCE)
set(USE_MBEDTLS ON CACHE BOOL "" FORCE)
set(NO_WEBSOCKET ON CACHE BOOL "" FORCE)
set(NO_MEDIA ON CACHE BOOL "" FORCE)
set(NO_TESTS ON CACHE BOOL "" FORCE)
set(NO_EXAMPLES ON CACHE BOOL "" FORCE)
# libdatachannel's Mbed TLS backend negotiates the use_srtp DTLS extension
# even in data-channel-only builds; both sides of the C ABI need this setting.
add_compile_definitions(MBEDTLS_SSL_DTLS_SRTP)

FetchContent_Declare(mbedtls
    GIT_REPOSITORY https://github.com/Mbed-TLS/mbedtls.git
    GIT_TAG 82e69999f91126589a28b70dd75b69fbcabe2711) # 3.6.8
FetchContent_MakeAvailable(mbedtls)
# The upstream consumer uses the case used by its find module.
add_library(MbedTLS::MbedTLS ALIAS mbedtls)
FetchContent_Declare(libdatachannel
    GIT_REPOSITORY https://github.com/paullouisageneau/libdatachannel.git
    GIT_SUBMODULES deps/json deps/libjuice deps/plog deps/usrsctp
    GIT_TAG bdd115e4f8f303591cb8d1932efed4375036a112) # 0.24.9
FetchContent_MakeAvailable(libdatachannel)

add_executable(wan_probe main.cpp measurement.cpp)
target_compile_features(wan_probe PRIVATE cxx_std_17)
target_include_directories(wan_probe PRIVATE "${libdatachannel_SOURCE_DIR}/deps/json/single_include")
target_link_libraries(wan_probe PRIVATE LibDataChannel::LibDataChannel)
