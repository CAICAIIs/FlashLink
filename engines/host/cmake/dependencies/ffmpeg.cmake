# Set platform-specific libraries
if(NOT DEFINED FFMPEG_PLATFORM_LIBRARIES)
    if(WIN32)
        set(FFMPEG_PLATFORM_LIBRARIES mfplat ole32 strmiids mfuuid vpl)
    endif()
endif()

# Set base FFmpeg libraries (always required)
set(FFMPEG_LIBRARIES
    "${FFMPEG_PREPARED_BINARIES}/lib/libavcodec.a"
    "${FFMPEG_PREPARED_BINARIES}/lib/libswscale.a"
    "${FFMPEG_PREPARED_BINARIES}/lib/libavutil.a"
    "${FFMPEG_PREPARED_BINARIES}/lib/libcbs.a"
)

# Add optional libraries if they exist (e.g., from prebuilt packages)
if(EXISTS "${FFMPEG_PREPARED_BINARIES}/lib/libSvtAv1Enc.a")
    list(APPEND FFMPEG_LIBRARIES "${FFMPEG_PREPARED_BINARIES}/lib/libSvtAv1Enc.a")
endif()
if(EXISTS "${FFMPEG_PREPARED_BINARIES}/lib/libx264.a")
    list(APPEND FFMPEG_LIBRARIES "${FFMPEG_PREPARED_BINARIES}/lib/libx264.a")
endif()
if(EXISTS "${FFMPEG_PREPARED_BINARIES}/lib/libx265.a")
    list(APPEND FFMPEG_LIBRARIES "${FFMPEG_PREPARED_BINARIES}/lib/libx265.a")
endif()
if(EXISTS "${FFMPEG_PREPARED_BINARIES}/lib/libhdr10plus.a")
    list(APPEND FFMPEG_LIBRARIES "${FFMPEG_PREPARED_BINARIES}/lib/libhdr10plus.a")
endif()

# Add platform libraries
list(APPEND FFMPEG_LIBRARIES ${FFMPEG_PLATFORM_LIBRARIES})

set(FFMPEG_INCLUDE_DIRS "${FFMPEG_PREPARED_BINARIES}/include")
