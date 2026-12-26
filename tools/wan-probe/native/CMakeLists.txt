# SPDX-License-Identifier: GPL-3.0-only
cmake_minimum_required(VERSION 3.24)
project(flashlink_wan_probe LANGUAGES C CXX)

include(FetchContent)
# The native executables link their dependencies statically.
set(CMAKE_SKIP_INSTALL_RULES ON)
set(CMAKE_POLICY_VERSION_MINIMUM 3.5)
option(FLASHLINK_LEGACY_BRIDGE "Build WebRTC compatibility bridge and probe" ON)
set(BUILD_SHARED_LIBS OFF CACHE BOOL "" FORCE)
set(NO_TESTS ON CACHE BOOL "" FORCE)
if(FLASHLINK_LEGACY_BRIDGE)
    # Build the same DTLS and ICE stacks for the host and the Android executable.
    set(ENABLE_TESTING OFF CACHE BOOL "" FORCE)
    set(ENABLE_PROGRAMS OFF CACHE BOOL "" FORCE)
    set(USE_MBEDTLS ON CACHE BOOL "" FORCE)
    set(NO_WEBSOCKET ON CACHE BOOL "" FORCE)
    set(NO_MEDIA ON CACHE BOOL "" FORCE)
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
    set(juice_src "${libdatachannel_SOURCE_DIR}/deps/libjuice")

    add_library(wan_direct STATIC direct.cpp)
    target_compile_features(wan_direct PUBLIC cxx_std_17)
    target_include_directories(wan_direct PUBLIC "${libdatachannel_SOURCE_DIR}/deps/json/single_include")
    target_link_libraries(wan_direct PUBLIC LibDataChannel::LibDataChannel)

    add_executable(wan_probe main.cpp measurement.cpp)
    target_link_libraries(wan_probe PRIVATE wan_direct)

    add_executable(wan_bridge bridge.cpp)
    target_link_libraries(wan_bridge PRIVATE wan_direct LibJuice::LibJuice)
else()
    # Same revision as the submodule in the pinned libdatachannel, without
    # pulling WebRTC, usrsctp or Mbed TLS into an ICE-only build.
    FetchContent_Declare(libjuice
        GIT_REPOSITORY https://github.com/paullouisageneau/libjuice.git
        GIT_TAG 9924b454794e00237192c799b7d07d9c7b00af2e)
    FetchContent_MakeAvailable(libjuice)
    set(juice_src "${libjuice_SOURCE_DIR}")
endif()
include(stun-observer.cmake)
get_target_property(juice_dir juice BINARY_DIR)
file(RELATIVE_PATH juice_path "${CMAKE_BINARY_DIR}" "${juice_dir}")
file(CONFIGURE OUTPUT "${CMAKE_BINARY_DIR}/juice-path.txt" CONTENT "@juice_path@" @ONLY)

# Shared by the opt-in direct transport and the isolated loopback benchmark.
# Both must use the same patched config layout as the static ICE agent.
add_library(ice_lab STATIC EXCLUDE_FROM_ALL ice_lab.c)
target_include_directories(ice_lab BEFORE PRIVATE "${juice_overlay}/include")
target_link_libraries(ice_lab PRIVATE LibJuice::LibJuice)
if(DISABLE_CONSENT_FRESHNESS)
    target_compile_definitions(ice_lab PRIVATE JUICE_DISABLE_CONSENT_FRESHNESS=1)
endif()
add_executable(test_turn_server EXCLUDE_FROM_ALL tests/turn_server.cpp)
target_link_libraries(test_turn_server PRIVATE LibJuice::LibJuice)
add_executable(test_ice_relay EXCLUDE_FROM_ALL tests/ice_relay.cpp)
target_compile_features(test_ice_relay PRIVATE cxx_std_17)
target_include_directories(test_ice_relay BEFORE PRIVATE "${juice_overlay}/include" "${CMAKE_CURRENT_SOURCE_DIR}")
target_link_libraries(test_ice_relay PRIVATE ice_lab LibJuice::LibJuice)
if(WIN32)
    target_link_libraries(test_ice_relay PRIVATE winmm)
endif()
if(WIN32 OR APPLE)
    set(PLUM_NO_EXAMPLE ON CACHE BOOL "" FORCE)
    if(WIN32)
        set(PLUM_STATIC_RUNTIME ON CACHE BOOL "" FORCE)
    endif()
    FetchContent_Declare(libplum
        GIT_REPOSITORY https://github.com/paullouisageneau/libplum.git
        GIT_TAG e4be508aad4297b190498c7e26552e0f495a9aa1 # 0.6.0
        PATCH_COMMAND ${GIT_EXECUTABLE} apply --ignore-space-change
                      ${CMAKE_CURRENT_SOURCE_DIR}/libplum-session-leases.patch)
    FetchContent_MakeAvailable(libplum)
    # libjuice and libplum use the same names for private C helpers. Both are
    # statically linked into one executable; keep their implementations distinct.
    foreach(symbol IN ITEMS
        addr_get_len addr_get_port addr_is_any addr_is_equal addr_is_local
        addr_map_inet6_v4mapped addr_record_is_equal addr_record_to_string
        addr_resolve addr_set_port addr_to_string addr_unmap_inet6_v4mapped
        current_timestamp udp_create_socket udp_get_bound_addr udp_get_local_addr
        udp_get_port udp_recvfrom udp_sendto udp_sendto_self udp_set_diffserv)
        target_compile_definitions(plum-static PRIVATE "${symbol}=plum_private_${symbol}")
    endforeach()
    # Also check pre-populated FetchContent source trees, which skip PATCH_COMMAND.
    execute_process(COMMAND ${GIT_EXECUTABLE} apply --ignore-space-change --reverse --check
                    ${CMAKE_CURRENT_SOURCE_DIR}/libplum-session-leases.patch
                    WORKING_DIRECTORY ${libplum_SOURCE_DIR} COMMAND_ERROR_IS_FATAL ANY)
    # Shared session lease helper. Mobile ICE does not link router discovery.
    add_library(router_lease STATIC router_lease.c)
    target_link_libraries(router_lease PRIVATE LibPlum::LibPlumStatic)
    target_link_libraries(ice_lab PRIVATE router_lease)
    if(TARGET wan_bridge)
        target_sources(wan_bridge PRIVATE router_mapping.cpp)
        target_compile_definitions(wan_bridge PRIVATE FLASHLINK_HAS_ROUTER_MAPPING=1)
        target_link_libraries(wan_bridge PRIVATE router_lease)
        if(WIN32)
            target_link_libraries(wan_bridge PRIVATE ws2_32 winmm shell32)
        endif()
    endif()
    if(WIN32)
        add_executable(test_windows_ipv6 EXCLUDE_FROM_ALL tests/windows_ipv6.c)
        target_include_directories(test_windows_ipv6 PRIVATE "${juice_overlay}/src")
        target_link_libraries(test_windows_ipv6 PRIVATE LibJuice::LibJuice ws2_32)
    endif()
    configure_file("${libplum_SOURCE_DIR}/LICENSE" "${CMAKE_BINARY_DIR}/wan-licenses/libplum.txt" COPYONLY)
    if(TARGET wan_direct)
        add_executable(test_router_mapping EXCLUDE_FROM_ALL tests/router_mapping.cpp router_mapping.cpp router_lease.c)
        target_include_directories(test_router_mapping PRIVATE "${libplum_SOURCE_DIR}/include" "${CMAKE_CURRENT_SOURCE_DIR}")
        target_compile_definitions(test_router_mapping PRIVATE PLUM_STATIC)
        target_link_libraries(test_router_mapping PRIVATE wan_direct)
        if(WIN32)
            target_link_libraries(test_router_mapping PRIVATE ws2_32 winmm)
        endif()
    endif()
endif()

# Both application packagers ship the notices matching the actual native build.
set(notices "${CMAKE_BINARY_DIR}/wan-licenses")
configure_file("${juice_src}/LICENSE" "${notices}/libjuice.txt" COPYONLY)
configure_file(libjuice-stun-observer.patch "${notices}/libjuice-stun-observer.patch" COPYONLY)
if(FLASHLINK_LEGACY_BRIDGE)
    configure_file(libdatachannel-stun-observer.patch "${notices}/libdatachannel-stun-observer.patch" COPYONLY)
    configure_file("${libdatachannel_SOURCE_DIR}/LICENSE" "${notices}/libdatachannel.txt" COPYONLY)
    configure_file("${libdatachannel_SOURCE_DIR}/deps/plog/LICENSE" "${notices}/plog.txt" COPYONLY)
    configure_file("${libdatachannel_SOURCE_DIR}/deps/usrsctp/LICENSE.md" "${notices}/usrsctp.txt" COPYONLY)
    configure_file("${libdatachannel_SOURCE_DIR}/deps/json/LICENSE.MIT" "${notices}/nlohmann-json.txt" COPYONLY)
    configure_file("${mbedtls_SOURCE_DIR}/LICENSE" "${notices}/mbedtls.txt" COPYONLY)
endif()
