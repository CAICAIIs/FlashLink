# Some dependency projects search for Boost again. Reuse the exact revision
# already selected by Boost_Sunshine.cmake, including its imported targets.
macro(find_package)
    string(TOLOWER "${ARGV0}" package_name_lower)
    if(NOT (package_name_lower STREQUAL "boost" AND FETCH_CONTENT_BOOST_USED))
        _find_package(${ARGV})
    endif()
endmacro()
