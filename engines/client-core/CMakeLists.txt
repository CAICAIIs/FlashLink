# SPDX-License-Identifier: GPL-3.0-only
cmake_minimum_required(VERSION 3.18)
project(flashlink-client-core LANGUAGES C)

option(USE_MBEDTLS "Link the player's Mbed TLS target instead of OpenSSL" OFF)

# ENet's pinned CMake project predates CMake 4.
set(CMAKE_POLICY_VERSION_MINIMUM 3.5)
set(CMAKE_C_STANDARD 11)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)
add_subdirectory(enet EXCLUDE_FROM_ALL)

file(GLOB core_sources CONFIGURE_DEPENDS src/*.c)
add_library(flashlink-client-core STATIC ${core_sources} reedsolomon/rs.c)
target_include_directories(flashlink-client-core SYSTEM PUBLIC src)
target_include_directories(flashlink-client-core PRIVATE reedsolomon)
target_link_libraries(flashlink-client-core PRIVATE enet)
target_compile_definitions(flashlink-client-core PRIVATE
    HAS_SOCKLEN_T
    $<$<CONFIG:Debug>:LC_DEBUG>
    $<$<NOT:$<CONFIG:Debug>>:NDEBUG>)

if(MSVC)
    target_compile_options(flashlink-client-core PRIVATE /W3 /wd4100 /wd4232 /wd4267 /wd5105 /WX)
elseif(NOT MINGW)
    target_compile_options(flashlink-client-core PRIVATE -Wall -Wextra -Wno-unused-parameter -Werror)
    if(CMAKE_C_COMPILER_ID STREQUAL "GNU")
        target_compile_options(flashlink-client-core PRIVATE -Wno-maybe-uninitialized)
    endif()
endif()

if(WIN32)
    target_link_libraries(flashlink-client-core PRIVATE ws2_32 winmm)
else()
    find_package(Threads REQUIRED)
    target_link_libraries(flashlink-client-core PRIVATE Threads::Threads)
endif()

if(USE_MBEDTLS)
    # Use the exact library configured by the Windows player.
    if(NOT TARGET mbedcrypto)
        message(FATAL_ERROR "Configure mbedcrypto before adding the FlashLink client core")
    endif()
    target_compile_definitions(flashlink-client-core PRIVATE USE_MBEDTLS)
    target_link_libraries(flashlink-client-core PRIVATE mbedcrypto)
else()
    find_package(OpenSSL REQUIRED COMPONENTS Crypto)
    target_link_libraries(flashlink-client-core PRIVATE OpenSSL::Crypto)
endif()
