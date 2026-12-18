# SPDX-License-Identifier: GPL-3.0-only
# Extract into the build directory. Let the host add subdirectories in dependency
# order, without building the upstream projects' standalone apps or tests.
include(FetchContent)
set(HOST_DEPS "${CMAKE_BINARY_DIR}/third-party")
function(host_archive name url sha256)
    FetchContent_Declare(flashlink_${name}
        URL "${url}" URL_HASH "SHA256=${sha256}"
        SOURCE_DIR "${HOST_DEPS}/${name}"
        SOURCE_SUBDIR flashlink-no-automatic-subdir
        DOWNLOAD_EXTRACT_TIMESTAMP FALSE)
    FetchContent_MakeAvailable(flashlink_${name})
endfunction()

function(host_dependency name repo commit sha256)
    host_archive(${name} "https://codeload.github.com/${repo}/tar.gz/${commit}" ${sha256})
endfunction()

# Gitlinks in Sunshine 63d35f70. Both display and input use this common revision.
host_dependency(Simple-Web-Server LizardByte-infrastructure/Simple-Web-Server 546895a93a29062bb178367b46c7afb72da9881e
    de46eeceb87f6d8ff30a494ed9d3b915844a179b32067f8347ee854a07fd3c8c)
host_dependency(lizardbyte-common LizardByte/lizardbyte-common f9d91e1d29b7473f58e43acde4579da4e56c4abe
    b85d29c3df62d2297863ab506dffc631ecc60620f12435a3112f20cb9770028c)
host_dependency(libdisplaydevice LizardByte/libdisplaydevice 6e9722f89103320c948dc1199066c9e17a69e88a
    7c9255ef40e9ac3c316f54e3c027fdc660c30e6d994167007788cb57eb337d87)
host_dependency(libvirtualhid LizardByte/libvirtualhid 53e1a949fc0784af716b782ddfa6c647cafd1f05
    a06ebe8aafa1fbcec9753d6df56598f1461cab63a5ac3fadb51426a3783a0390)

if(WIN32)
    host_dependency(ViGEmClient LizardByte/Virtual-Gamepad-Emulation-Client 8d71f6740ffff4671cdadbca255ce528e3cd3fef
        27907cba8c017de220b66e036ed04a39f5eacb9182846700047420aef2f5cd0e)
    # libvirtualhid compiles env.cpp directly from its nested gitlink (same SHA).
    file(COPY "${HOST_DEPS}/lizardbyte-common/src"
        DESTINATION "${HOST_DEPS}/libvirtualhid/third-party/lizardbyte-common")

    # NVENC revisions from build-deps a1fe2841, pinned to commits rather than tags.
    host_dependency(nv_codec_headers_11 FFmpeg/nv-codec-headers 625b3199e94db49e3bb0dc797fc4cffbf7115d81
        7f45d3e0afd1fc57edc76c414246354258fe2a5a0c6c6c97e499ed3bc267443b)
    host_dependency(nv_codec_headers_12 FFmpeg/nv-codec-headers 956b49b0d3a19465e8eb997b7e39c548ad9dd4b2
        6461271a1032ee9f0c1b5e83c8dd14aec643aa0a5b555b123b031fbc3c75a1ae)
    host_dependency(nv_codec_headers_13 FFmpeg/nv-codec-headers 88fee5c37318c991a8762d423530f91681e32e3a
        a5f838f82e6208505102c2ce257673288846b18092f1f66368340b1338cd93f4)
    host_dependency(nv_codec_headers_13_1 FFmpeg/nv-codec-headers 0a6fba9a2820628b8103464f4c8753ee05838baa
        1d2070546de622fd6074a99d4b283e727988b7c3624ef85f97b88962264314d2)
    set(ffmpeg_platform Windows-AMD64)
    set(ffmpeg_sha ee79a7a295e8fbd24305a3f4ec94a06f550e0b52f49cb1c4535f649e2dd8b234)
elseif(APPLE)
    host_dependency(TPCircularBuffer michaeltyson/TPCircularBuffer cc520397504bb72bc6df79ff03eb72988a6dc50d
        fa5538697e2dde0262cdab273baf9e1bc6568226e9cb2c24c89ce8edd0b64fe3)
    set(ffmpeg_platform "Darwin-${CMAKE_SYSTEM_PROCESSOR}")
    if(CMAKE_SYSTEM_PROCESSOR STREQUAL "arm64")
        set(ffmpeg_sha dac277b307498011e747019941e794514b2824ef73a574fec33f0cf85fbcd291)
    elseif(CMAKE_SYSTEM_PROCESSOR STREQUAL "x86_64")
        set(ffmpeg_sha cb63a85c4599d94b547d68b240d96c6cc146eba33e6bf22b4d591a1bf52ecfc7)
    else()
        message(FATAL_ERROR "No FFmpeg package for ${ffmpeg_platform}")
    endif()
endif()

host_archive(ffmpeg
    "https://github.com/LizardByte/build-deps/releases/download/v2026.910.121303/${ffmpeg_platform}-ffmpeg.tar.gz"
    ${ffmpeg_sha})
set(FFMPEG_PREPARED_BINARIES "${HOST_DEPS}/ffmpeg")
if(NOT EXISTS "${FFMPEG_PREPARED_BINARIES}/lib/libavcodec.a")
    message(FATAL_ERROR "Incomplete ${ffmpeg_platform} FFmpeg archive")
endif()
