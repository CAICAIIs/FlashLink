# SPDX-License-Identifier: GPL-3.0-only
cmake_minimum_required(VERSION 3.24)
project(flashlink_win_player LANGUAGES C CXX)

find_package(Git REQUIRED)
include(FetchContent)
set(CMAKE_SKIP_INSTALL_RULES ON)
set(CMAKE_POLICY_VERSION_MINIMUM 3.5)
set(BUILD_SHARED_LIBS OFF CACHE BOOL "" FORCE)
set(ENABLE_TESTING OFF CACHE BOOL "" FORCE)
set(ENABLE_PROGRAMS OFF CACHE BOOL "" FORCE)

# Optional local overrides for offline/pre-fetched builds.
set(FLASHLINK_MBEDTLS_DIR "" CACHE PATH "Optional local mbedtls source tree")
set(FLASHLINK_MOONLIGHT_COMMON_DIR "" CACHE PATH "Optional local moonlight-common-c source tree")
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
set(MOONLIGHT_PORT_OFFSET_PATCH "${CMAKE_CURRENT_SOURCE_DIR}/moonlight-common-c-port-offset.patch")
if(FLASHLINK_MOONLIGHT_COMMON_DIR AND EXISTS "${FLASHLINK_MOONLIGHT_COMMON_DIR}/CMakeLists.txt")
    # Copy local read-only checkout into the build tree before applying our port-offset patch.
    set(MOONLIGHT_STAGED_DIR "${CMAKE_BINARY_DIR}/moonlight-common-c-src")
    if(NOT EXISTS "${MOONLIGHT_STAGED_DIR}/CMakeLists.txt")
        file(COPY "${FLASHLINK_MOONLIGHT_COMMON_DIR}/"
             DESTINATION "${MOONLIGHT_STAGED_DIR}"
             PATTERN ".git" EXCLUDE)
        execute_process(COMMAND "${GIT_EXECUTABLE}" init -q
                        WORKING_DIRECTORY "${MOONLIGHT_STAGED_DIR}"
                        COMMAND_ERROR_IS_FATAL ANY)
    endif()
    FetchContent_Declare(moonlight_common_c SOURCE_DIR "${MOONLIGHT_STAGED_DIR}")
else()
    FetchContent_Declare(moonlight_common_c
        GIT_REPOSITORY https://github.com/moonlight-stream/moonlight-common-c.git
        GIT_TAG 8af4562af672dd6b9ed28553ead172984fd9a683
        GIT_SUBMODULES enet
        PATCH_COMMAND "${GIT_EXECUTABLE}" apply --ignore-space-change "${MOONLIGHT_PORT_OFFSET_PATCH}")
endif()
FetchContent_MakeAvailable(moonlight_common_c)
# Ensure the patch is applied even when FetchContent skips PATCH_COMMAND (e.g. pre-populated or local dir).
file(READ "${moonlight_common_c_SOURCE_DIR}/src/Limelight.h" moonlight_limelight_h)
if(NOT moonlight_limelight_h MATCHES "LiSetPortOffset")
    execute_process(COMMAND "${GIT_EXECUTABLE}" apply --ignore-space-change
                    "${MOONLIGHT_PORT_OFFSET_PATCH}"
                    WORKING_DIRECTORY "${moonlight_common_c_SOURCE_DIR}"
                    COMMAND_ERROR_IS_FATAL ANY)
    file(READ "${moonlight_common_c_SOURCE_DIR}/src/Limelight.h" moonlight_limelight_h)
    if(NOT moonlight_limelight_h MATCHES "LiSetPortOffset")
        message(FATAL_ERROR "moonlight-common-c-port-offset.patch did not apply cleanly")
    endif()
endif()
# An existing build tree may already contain the port-offset patch.
set(rtsp_patch "${CMAKE_CURRENT_SOURCE_DIR}/moonlight-common-c-rtsp-length.patch")
execute_process(COMMAND "${GIT_EXECUTABLE}" apply --reverse --check --ignore-space-change "${rtsp_patch}"
                WORKING_DIRECTORY "${moonlight_common_c_SOURCE_DIR}"
                RESULT_VARIABLE rtsp_patch_missing ERROR_QUIET)
if(rtsp_patch_missing)
    execute_process(COMMAND "${GIT_EXECUTABLE}" apply --ignore-space-change "${rtsp_patch}"
                    WORKING_DIRECTORY "${moonlight_common_c_SOURCE_DIR}"
                    COMMAND_ERROR_IS_FATAL ANY)
endif()
if(MSVC)
    target_compile_options(moonlight-common-c PRIVATE /wd4267)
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
target_include_directories(flashlink-player PRIVATE
    "${moonlight_common_c_SOURCE_DIR}/src"
    "${opus_SOURCE_DIR}/include"
)
target_link_libraries(flashlink-player PRIVATE
    moonlight-common-c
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
    gdi32
    shell32
)

set(notices "${CMAKE_BINARY_DIR}/player-licenses")
file(MAKE_DIRECTORY "${notices}")
if(EXISTS "${moonlight_common_c_SOURCE_DIR}/LICENSE.txt")
    configure_file("${moonlight_common_c_SOURCE_DIR}/LICENSE.txt" "${notices}/moonlight-common-c.txt" COPYONLY)
elseif(EXISTS "${moonlight_common_c_SOURCE_DIR}/LICENSE")
    configure_file("${moonlight_common_c_SOURCE_DIR}/LICENSE" "${notices}/moonlight-common-c.txt" COPYONLY)
endif()
if(EXISTS "${opus_SOURCE_DIR}/COPYING")
    configure_file("${opus_SOURCE_DIR}/COPYING" "${notices}/opus.txt" COPYONLY)
endif()
if(EXISTS "${mbedtls_SOURCE_DIR}/LICENSE")
    configure_file("${mbedtls_SOURCE_DIR}/LICENSE" "${notices}/mbedtls.txt" COPYONLY)
endif()
configure_file("${MOONLIGHT_PORT_OFFSET_PATCH}" "${notices}/moonlight-common-c-port-offset.patch" COPYONLY)
configure_file("${rtsp_patch}" "${notices}/moonlight-common-c-rtsp-length.patch" COPYONLY)
