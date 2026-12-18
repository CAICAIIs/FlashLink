add_executable(sunshinesvc sunshinesvc.cpp)
target_compile_definitions(sunshinesvc PRIVATE FLASHLINK_BUILD_ID="${FLASHLINK_ENGINE_BUILD_ID}")
target_include_directories(sunshinesvc PRIVATE "${CMAKE_SOURCE_DIR}")
target_link_libraries(sunshinesvc
        ${CMAKE_THREAD_LIBS_INIT}
        wtsapi32
        ${PLATFORM_LIBRARIES})
target_compile_options(sunshinesvc PRIVATE ${SUNSHINE_COMPILE_OPTIONS})
