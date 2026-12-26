# SPDX-License-Identifier: GPL-3.0-only
cmake_minimum_required(VERSION 3.18)
project(flashlink_host_wire_tests LANGUAGES C CXX)
enable_testing()
set(CMAKE_C_STANDARD 11)
set(CMAKE_C_STANDARD_REQUIRED ON)
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

set(host "${CMAKE_CURRENT_SOURCE_DIR}/../../third-party/moonlight-common-c")
set(client "${CMAKE_CURRENT_SOURCE_DIR}/../../../client-core")
set(obl "${host}/nanors/deps/obl")

# These revisions export identically named functions with incompatible RS types.
# Keep them in separate executables and exchange only the parity bytes.
foreach(side IN ITEMS host client)
    add_executable(${side}-wire wire.c "${${side}}/src/RtspParser.c")
    target_include_directories(${side}-wire PRIVATE "${${side}}/src")
    add_test(NAME ${side}-wire COMMAND ${side}-wire "${CMAKE_CURRENT_BINARY_DIR}/parity-$<CONFIG>.bin")
endforeach()

target_compile_definitions(host-wire PRIVATE FLASHLINK_HOST_VECTOR)
target_include_directories(host-wire PRIVATE "${host}/nanors" "${obl}")
target_sources(host-wire PRIVATE "${host}/nanors/rs.c" "${obl}/oblas_common.c" "${obl}/oblas_lite.c")
target_include_directories(client-wire PRIVATE "${client}/reedsolomon")
target_sources(client-wire PRIVATE "${client}/reedsolomon/rs.c")
set_tests_properties(host-wire PROPERTIES FIXTURES_SETUP encoded)
set_tests_properties(client-wire PROPERTIES FIXTURES_REQUIRED encoded)

add_test(NAME host-management
    COMMAND "${CMAKE_COMMAND}" "-Dsource=${CMAKE_CURRENT_SOURCE_DIR}/../../src/confighttp.cpp"
            -P "${CMAKE_CURRENT_SOURCE_DIR}/management.cmake")

add_executable(host-fastpath test_host_fastpath.cpp)
target_include_directories(host-fastpath PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/../../src")
find_package(Threads REQUIRED)
target_link_libraries(host-fastpath PRIVATE Threads::Threads)
add_test(NAME host-fastpath COMMAND host-fastpath)
