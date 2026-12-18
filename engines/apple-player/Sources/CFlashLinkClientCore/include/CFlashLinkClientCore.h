// SPDX-License-Identifier: GPL-3.0-only
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Mirror the subset of Limelight constants needed by the Swift layer so the
// Swift package consumes a single C bridge ABI backed by engines/client-core/src/Limelight.h.

#define FL_VIDEO_FORMAT_H264        0x0001
#define FL_VIDEO_FORMAT_H265        0x0100
#define FL_VIDEO_FORMAT_H265_MAIN10 0x0200
#define FL_VIDEO_FORMAT_AV1_MAIN8   0x1000
#define FL_VIDEO_FORMAT_AV1_MAIN10  0x2000

#define FL_FRAME_TYPE_PFRAME 0x00
#define FL_FRAME_TYPE_IDR    0x01

#define FL_DR_OK       0
#define FL_DR_NEED_IDR (-1)

#define FL_ML_ERROR_GRACEFUL_TERMINATION       0
#define FL_ML_ERROR_NO_VIDEO_TRAFFIC           (-100)
#define FL_ML_ERROR_NO_VIDEO_FRAME             (-101)
#define FL_ML_ERROR_UNEXPECTED_EARLY_TERM      (-102)
#define FL_ML_ERROR_PROTECTED_CONTENT          (-103)
#define FL_ML_ERROR_FRAME_CONVERSION           (-104)

#define FL_STAGE_NONE                 0
#define FL_STAGE_PLATFORM_INIT        1
#define FL_STAGE_NAME_RESOLUTION      2
#define FL_STAGE_AUDIO_STREAM_INIT    3
#define FL_STAGE_RTSP_HANDSHAKE       4
#define FL_STAGE_CONTROL_STREAM_INIT  5
#define FL_STAGE_VIDEO_STREAM_INIT    6
#define FL_STAGE_INPUT_STREAM_INIT    7
#define FL_STAGE_CONTROL_STREAM_START 8
#define FL_STAGE_VIDEO_STREAM_START   9
#define FL_STAGE_AUDIO_STREAM_START   10
#define FL_STAGE_INPUT_STREAM_START   11

#define FL_STREAM_CFG_LOCAL  0
#define FL_STREAM_CFG_REMOTE 1
#define FL_STREAM_CFG_AUTO   2

#define FL_ENCFLG_NONE  0x00000000
#define FL_ENCFLG_AUDIO 0x00000001
#define FL_ENCFLG_VIDEO 0x00000002
#define FL_ENCFLG_ALL   0xFFFFFFFF

#define FL_COLORSPACE_REC_601  0
#define FL_COLORSPACE_REC_709  1
#define FL_COLORSPACE_REC_2020 2

#define FL_COLOR_RANGE_LIMITED 0
#define FL_COLOR_RANGE_FULL    1

typedef struct FLCoreStreamParams {
    const char* address;
    const char* server_info_app_version;
    const char* server_info_gfe_version;
    const char* rtsp_session_url;
    int32_t server_codec_mode_support;

    int32_t width;
    int32_t height;
    int32_t fps;
    int32_t bitrate_kbps;
    int32_t packet_size;
    int32_t streaming_remotely;
    int32_t supported_video_formats;
    int32_t client_refresh_rate_x100;
    int32_t color_space;
    int32_t color_range;
    uint32_t encryption_flags;
    int32_t port_offset;

    uint8_t remote_input_aes_key[16];
    uint8_t remote_input_aes_iv[16];
} FLCoreStreamParams;

typedef struct FLCoreDecodeUnit {
    int32_t frame_number;
    int32_t frame_type;
    uint16_t host_processing_latency_tenths_ms;
    uint64_t receive_time_ms;
    uint64_t enqueue_time_ms;
    uint32_t presentation_time_ms;
    bool hdr_active;
    uint8_t colorspace;
    const uint8_t* data;
    size_t length;
} FLCoreDecodeUnit;

typedef void (*FLContextRetainFn)(void* context);
typedef void (*FLContextReleaseFn)(void* context);

typedef void (*FLStageStartingFn)(void* context, uint64_t token, int32_t stage);
typedef void (*FLStageCompleteFn)(void* context, uint64_t token, int32_t stage);
typedef void (*FLStageFailedFn)(void* context, uint64_t token, int32_t stage, int32_t error_code);
typedef void (*FLConnectionStartedFn)(void* context, uint64_t token);
typedef void (*FLConnectionTerminatedFn)(void* context, uint64_t token, int32_t error_code, bool control_stream_lost);
typedef void (*FLLogMessageFn)(void* context, uint64_t token, const char* message);

typedef int32_t (*FLVideoSetupFn)(void* context, uint64_t token, int32_t video_format, int32_t width, int32_t height, int32_t redraw_rate);
typedef void (*FLVideoStartFn)(void* context, uint64_t token);
typedef void (*FLVideoStopFn)(void* context, uint64_t token);
typedef void (*FLVideoCleanupFn)(void* context, uint64_t token);
typedef int32_t (*FLVideoSubmitDecodeUnitFn)(void* context, uint64_t token, const FLCoreDecodeUnit* unit);

typedef struct FLCoreCallbacks {
    // Context passed to callbacks. When retain_context/release_context are supplied,
    // the bridge takes ownership of one initial reference on registration, retains a
    // reference under the bridge mutex for every in-flight callback snapshot, and
    // releases each reference after the callback returns or on detach.
    void* context;
    FLContextRetainFn retain_context;
    FLContextReleaseFn release_context;

    FLStageStartingFn stage_starting;
    FLStageCompleteFn stage_complete;
    FLStageFailedFn stage_failed;
    FLConnectionStartedFn connection_started;
    FLConnectionTerminatedFn connection_terminated;
    FLLogMessageFn log_message;

    FLVideoSetupFn video_setup;
    FLVideoStartFn video_start;
    FLVideoStopFn video_stop;
    FLVideoCleanupFn video_cleanup;
    FLVideoSubmitDecodeUnitFn video_submit_decode_unit;
} FLCoreCallbacks;

// Returns 0 on success, non-zero on failure. Blocking until startup completes or fails/is interrupted.
int32_t fl_core_start_connection(uint64_t token,
                                 const FLCoreStreamParams* params,
                                 const FLCoreCallbacks* callbacks);

// Interrupts an in-flight LiStartConnection call asynchronously.
void fl_core_interrupt_connection(void);

// Stops an established connection. Must be serialized and never called concurrently with start/stop.
void fl_core_stop_connection(void);

// Detaches callbacks for `token` so no new C callbacks are dispatched. In-flight callbacks
// retain their own reference to `context` until they exit, preventing UAF without blocking.
void fl_core_detach_callbacks(uint64_t token);

// Requests an IDR keyframe from the host on the active stream.
void fl_core_request_idr_frame(void);

// Returns a human-readable stage name from engines/client-core.
const char* fl_core_get_stage_name(int32_t stage);

// Returns true if the current client-core header matches this bridge ABI.
bool fl_core_abi_self_check(void);

// Test-only hooks to verify snapshot-vs-detach callback lifetime safety deterministically.
void fl_core_test_register_callbacks(uint64_t token, const FLCoreCallbacks* callbacks);
void fl_core_test_dispatch_stage_starting_with_hook(
    int32_t stage,
    void (*after_snapshot_before_callback)(void* hook_ctx),
    void* hook_ctx);

#ifdef __cplusplus
}
#endif
