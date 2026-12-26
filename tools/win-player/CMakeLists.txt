# SPDX-License-Identifier: GPL-3.0-only
cmake_minimum_required(VERSION 3.24)
project(flashlink_win_player LANGUAGES C CXX)

# Keep keyboard and connection handling testable on Windows without downloading
# codecs, starting a stream or installing a system keyboard hook.
option(FLASHLINK_KEYBOARD_TESTS_ONLY "Build just the lightweight Windows player tests" OFF)
set(client_core "${CMAKE_CURRENT_SOURCE_DIR}/../../engines/client-core")
add_executable(test_connection_events EXCLUDE_FROM_ALL test_connection_events.cpp)
target_compile_features(test_connection_events PRIVATE cxx_std_17)
target_include_directories(test_connection_events PRIVATE "${client_core}/src")
add_executable(test_keyboard EXCLUDE_FROM_ALL test_keyboard.cpp)
target_compile_features(test_keyboard PRIVATE cxx_std_17)
target_compile_definitions(test_keyboard PRIVATE UNICODE _UNICODE NOMINMAX WIN32_LEAN_AND_MEAN)
target_link_libraries(test_keyboard PRIVATE user32 imm32)
if(MSVC)
    target_compile_options(test_connection_events PRIVATE /utf-8)
    target_compile_options(test_keyboard PRIVATE /utf-8)
endif()
add_executable(test_overlay EXCLUDE_FROM_ALL test_overlay.cpp overlay_d2d.cpp)
target_compile_features(test_overlay PRIVATE cxx_std_17)
target_compile_definitions(test_overlay PRIVATE UNICODE _UNICODE NOMINMAX WIN32_LEAN_AND_MEAN)
target_link_libraries(test_overlay PRIVATE d2d1 dwrite user32)
if(MSVC)
    target_compile_options(test_overlay PRIVATE /utf-8)
endif()
if(FLASHLINK_KEYBOARD_TESTS_ONLY)
    return()
endif()

include(FetchContent)
set(CMAKE_SKIP_INSTALL_RULES ON)
set(CMAKE_POLICY_VERSION_MINIMUM 3.5)
set(BUILD_SHARED_LIBS OFF CACHE BOOL "" FORCE)
set(ENABLE_TESTING OFF CACHE BOOL "" FORCE)
set(ENABLE_PROGRAMS OFF CACHE BOOL "" FORCE)

# Optional local overrides for offline/pre-fetched builds.
set(FLASHLINK_MBEDTLS_DIR "" CACHE PATH "Optional local mbedtls source tree")
set(FLASHLINK_OPUS_DIR "" CACHE PATH "Optional local opus source tree")

if(FLASHLINK_MBEDTLS_DIR AND EXISTS "${FLASHLINK_MBEDTLS_DIR}/CMakeLists.txt")
    FetchContent_Declare(mbedtls SOURCE_DIR "${FLASHLINK_MBEDTLS_DIR}")
else()
    FetchContent_Declare(mbedtls
        GIT_REPOSITORY https://github.com/Mbed-TLS/mbedtls.git
        GIT_TAG 82e69999f91126589a28b70dd75b69fbcabe2711) # 3.6.8
endif()
FetchContent_MakeAvailable(mbedtls)

set(USE_MBEDTLS ON CACHE BOOL "" FORCE)
add_subdirectory("${client_core}" client-core)

# Run shared media regressions with the same client and crypto backend as the player.
foreach(test IN ITEMS audio video_queue)
    add_executable(test_${test} EXCLUDE_FROM_ALL "${client_core}/tests/test_${test}.c")
    target_compile_definitions(test_${test} PRIVATE $<TARGET_PROPERTY:flashlink-client-core,COMPILE_DEFINITIONS>)
    target_include_directories(test_${test} PRIVATE "${client_core}/reedsolomon")
    target_link_libraries(test_${test} PRIVATE flashlink-client-core enet mbedcrypto)
endforeach()

# Compile the optional AVX2 path with MSVC warnings as errors. Never link this
# object into the player or tests, which must still run on baseline x64 CPUs.
if(MSVC AND CMAKE_C_COMPILER_ARCHITECTURE_ID STREQUAL "x64")
    add_library(test_rs_avx2 OBJECT EXCLUDE_FROM_ALL "${client_core}/reedsolomon/rs.c")
    target_compile_features(test_rs_avx2 PRIVATE c_std_11)
    target_compile_options(test_rs_avx2 PRIVATE /arch:AVX2 /W3 /WX)
    add_dependencies(test_video_queue test_rs_avx2)
endif()

set(OPUS_BUILD_SHARED_LIBRARY OFF CACHE BOOL "" FORCE)
set(OPUS_STATIC_RUNTIME ON CACHE BOOL "" FORCE)
set(OPUS_BUILD_TESTING OFF CACHE BOOL "" FORCE)
set(OPUS_BUILD_PROGRAMS OFF CACHE BOOL "" FORCE)
set(OPUS_INSTALL_PKG_CONFIG_MODULE OFF CACHE BOOL "" FORCE)
set(OPUS_INSTALL_CMAKE_CONFIG_MODULE OFF CACHE BOOL "" FORCE)
if(FLASHLINK_OPUS_DIR AND EXISTS "${FLASHLINK_OPUS_DIR}/CMakeLists.txt")
    FetchContent_Declare(opus SOURCE_DIR "${FLASHLINK_OPUS_DIR}")
else()
    FetchContent_Declare(opus
        GIT_REPOSITORY https://github.com/xiph/opus.git
        GIT_TAG v1.5.2
        GIT_SHALLOW TRUE)
endif()
FetchContent_MakeAvailable(opus)

add_executable(flashlink-player WIN32
    main.cpp
    overlay_d2d.cpp
    video_d3d11.cpp
    audio_wasapi.cpp
)
target_compile_features(flashlink-player PRIVATE cxx_std_17)
if(MSVC)
    target_compile_options(flashlink-player PRIVATE /utf-8)
endif()
target_compile_definitions(flashlink-player PRIVATE UNICODE _UNICODE NOMINMAX WIN32_LEAN_AND_MEAN)
target_include_directories(flashlink-player PRIVATE "${opus_SOURCE_DIR}/include")
target_link_libraries(flashlink-player PRIVATE
    flashlink-client-core
    opus
    mbedcrypto
    d3d11
    d2d1
    dwrite
    dxgi
    mfplat
    mfuuid
    ole32
    avrt
    ws2_32
    winmm
    user32
    imm32
    gdi32
    shell32
)

set(notices "${CMAKE_BINARY_DIR}/player-licenses")
file(MAKE_DIRECTORY "${notices}")
configure_file("${client_core}/LICENSE.txt" "${notices}/moonlight-common-c.txt" COPYONLY)
configure_file("${client_core}/enet/LICENSE" "${notices}/enet.txt" COPYONLY)
configure_file("${client_core}/reedsolomon/LICENSE" "${notices}/reedsolomon.txt" COPYONLY)
configure_file("${client_core}/UPSTREAM.md" "${notices}/client-core-UPSTREAM.md" COPYONLY)
configure_file("${opus_SOURCE_DIR}/COPYING" "${notices}/opus.txt" COPYONLY)
configure_file("${mbedtls_SOURCE_DIR}/LICENSE" "${notices}/mbedtls.txt" COPYONLY)
