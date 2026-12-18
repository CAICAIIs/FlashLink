# SPDX-License-Identifier: GPL-3.0-only
cmake_minimum_required(VERSION 3.18)

# Check registrations without starting a host or needing platform SDKs.
file(STRINGS "${source}" registrations REGEX "^[ \t]*server\\.(resource|config\\.address)")
set(routes)
set(loopback FALSE)
foreach(line IN LISTS registrations)
    string(REGEX REPLACE "[ \t]" "" line "${line}")
    if(line MATCHES [=[^server\.config\.address="127\.0\.0\.1";]=])
        set(loopback TRUE)
    elseif(line MATCHES [=[^server\.config\.address=]=])
        message(FATAL_ERROR "Unexpected host management bind address: ${line}")
    elseif(line MATCHES [=[^server\.resource\["\^([^"]+)"\]\["([A-Z]+)"\]=.+]=])
        set(path "${CMAKE_MATCH_1}")
        list(APPEND routes "${CMAKE_MATCH_2} ${path}")
        # Keep new FlashLink APIs possible without exposing the legacy console.
        if(path STREQUAL "/$" OR line MATCHES "page_handler"
           OR path MATCHES "^/(assets|images|apps|clients|config|featured|logout|password|pin|troubleshooting|welcome)"
           OR path MATCHES "^/api/(apps|browse|clients/unpair-all|config|covers|csrf-token|logs|password|reset-|restart|virtual-input)")
            message(FATAL_ERROR "Legacy management route registered: ${path}")
        endif()
    endif()
endforeach()
if(NOT loopback)
    message(FATAL_ERROR "Host management must bind to 127.0.0.1")
endif()

# See crates/host-core/src/management.rs.
foreach(route IN ITEMS "GET /api/pin" "POST /api/pin" "DELETE /api/pin"
                       "GET /api/clients/list" "POST /api/clients/update" "POST /api/clients/unpair"
                       "POST /api/flashlink/displays")
    if(NOT "${route}$" IN_LIST routes)
        message(FATAL_ERROR "Missing host management route: ${route}")
    endif()
endforeach()
