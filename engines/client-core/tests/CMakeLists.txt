# SPDX-License-Identifier: GPL-3.0-only
cmake_minimum_required(VERSION 3.18)
project(flashlink_client_tests LANGUAGES C)

enable_testing()
set(CMAKE_C_STANDARD 11)
add_subdirectory(.. client-core)

# Each test compiles one implementation unit directly for access to its private
# helpers. The static library supplies the rest of the unmodified client core.
foreach(name IN ITEMS control rtsp video video_queue connection audio)
    add_executable(test-${name} test_${name}.c)
    target_compile_definitions(test-${name} PRIVATE $<TARGET_PROPERTY:flashlink-client-core,COMPILE_DEFINITIONS>)
    target_include_directories(test-${name} PRIVATE ../reedsolomon)
    target_link_libraries(test-${name} PRIVATE flashlink-client-core enet)
    add_test(NAME client-core-${name} COMMAND test-${name})
    set_tests_properties(client-core-${name} PROPERTIES TIMEOUT 10)
endforeach()
