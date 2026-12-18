// SPDX-License-Identifier: GPL-3.0-only

#include "CFlashLinkClientCore.h"

#include <Limelight.h>

#include <pthread.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

_Static_assert(FL_VIDEO_FORMAT_H264 == VIDEO_FORMAT_H264, "VIDEO_FORMAT_H264 mismatch");
_Static_assert(FL_VIDEO_FORMAT_H265 == VIDEO_FORMAT_H265, "VIDEO_FORMAT_H265 mismatch");
_Static_assert(FL_VIDEO_FORMAT_H265_MAIN10 == VIDEO_FORMAT_H265_MAIN10, "VIDEO_FORMAT_H265_MAIN10 mismatch");
_Static_assert(FL_FRAME_TYPE_PFRAME == FRAME_TYPE_PFRAME, "FRAME_TYPE_PFRAME mismatch");
_Static_assert(FL_FRAME_TYPE_IDR == FRAME_TYPE_IDR, "FRAME_TYPE_IDR mismatch");
_Static_assert(FL_DR_OK == DR_OK, "DR_OK mismatch");
_Static_assert(FL_DR_NEED_IDR == DR_NEED_IDR, "DR_NEED_IDR mismatch");
_Static_assert(FL_ML_ERROR_NO_VIDEO_TRAFFIC == ML_ERROR_NO_VIDEO_TRAFFIC, "ML_ERROR_NO_VIDEO_TRAFFIC mismatch");
_Static_assert(FL_ML_ERROR_NO_VIDEO_FRAME == ML_ERROR_NO_VIDEO_FRAME, "ML_ERROR_NO_VIDEO_FRAME mismatch");
_Static_assert(FL_STAGE_RTSP_HANDSHAKE == STAGE_RTSP_HANDSHAKE, "STAGE_RTSP_HANDSHAKE mismatch");
_Static_assert(FL_STAGE_CONTROL_STREAM_START == STAGE_CONTROL_STREAM_START, "STAGE_CONTROL_STREAM_START mismatch");

typedef struct FLBridgeState {
    uint64_t token;
    bool active;
    FLCoreCallbacks callbacks;
} FLBridgeState;

static pthread_mutex_t g_bridge_mutex = PTHREAD_MUTEX_INITIALIZER;
static FLBridgeState g_bridge_state = {0};

// Scratch buffer used exclusively by the single video submit callback thread.
static pthread_mutex_t g_decode_buf_mutex = PTHREAD_MUTEX_INITIALIZER;
static uint8_t* g_decode_buf = NULL;
static size_t g_decode_buf_capacity = 0;

static void release_context_if_present(const FLCoreCallbacks* cb) {
    if (cb && cb->context && cb->release_context) {
        cb->release_context(cb->context);
    }
}

static void install_bridge_callbacks(uint64_t token, const FLCoreCallbacks* callbacks) {
    FLCoreCallbacks previous = {0};
    bool had_previous = false;

    pthread_mutex_lock(&g_bridge_mutex);
    if (g_bridge_state.active) {
        previous = g_bridge_state.callbacks;
        had_previous = true;
    }
    g_bridge_state.token = token;
    g_bridge_state.active = true;
    if (callbacks) {
        g_bridge_state.callbacks = *callbacks;
    } else {
        memset(&g_bridge_state.callbacks, 0, sizeof(g_bridge_state.callbacks));
    }
    pthread_mutex_unlock(&g_bridge_mutex);

    // Release any previously registered slot reference outside the mutex.
    if (had_previous) {
        release_context_if_present(&previous);
    }
}

static bool snapshot_bridge(uint64_t* out_token, FLCoreCallbacks* out_callbacks) {
    pthread_mutex_lock(&g_bridge_mutex);
    bool active = g_bridge_state.active;
    if (active) {
        *out_token = g_bridge_state.token;
        *out_callbacks = g_bridge_state.callbacks;
        // Retain the callback context while still holding g_bridge_mutex so a concurrent
        // fl_core_detach_callbacks() cannot drop the last reference while this callback is in flight.
        if (out_callbacks->context && out_callbacks->retain_context) {
            out_callbacks->retain_context(out_callbacks->context);
        }
    }
    pthread_mutex_unlock(&g_bridge_mutex);
    return active;
}

static void release_bridge_snapshot(const FLCoreCallbacks* cb) {
    release_context_if_present(cb);
}

static void bridge_stage_starting(int stage) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    if (snapshot_bridge(&token, &cb)) {
        if (cb.stage_starting) {
            cb.stage_starting(cb.context, token, (int32_t)stage);
        }
        release_bridge_snapshot(&cb);
    }
}

static void bridge_stage_complete(int stage) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    if (snapshot_bridge(&token, &cb)) {
        if (cb.stage_complete) {
            cb.stage_complete(cb.context, token, (int32_t)stage);
        }
        release_bridge_snapshot(&cb);
    }
}

static void bridge_stage_failed(int stage, int error_code) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    if (snapshot_bridge(&token, &cb)) {
        if (cb.stage_failed) {
            cb.stage_failed(cb.context, token, (int32_t)stage, (int32_t)error_code);
        }
        release_bridge_snapshot(&cb);
    }
}

static void bridge_connection_started(void) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    if (snapshot_bridge(&token, &cb)) {
        if (cb.connection_started) {
            cb.connection_started(cb.context, token);
        }
        release_bridge_snapshot(&cb);
    }
}

static void bridge_connection_terminated(int error_code) {
    // LiWasControlStreamLost() is only valid inside the connectionTerminated callback.
    bool control_lost = LiWasControlStreamLost();
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    if (snapshot_bridge(&token, &cb)) {
        if (cb.connection_terminated) {
            cb.connection_terminated(cb.context, token, (int32_t)error_code, control_lost);
        }
        release_bridge_snapshot(&cb);
    }
}

static void bridge_log_message(const char* format, ...) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    if (!format || !snapshot_bridge(&token, &cb)) {
        return;
    }
    if (cb.log_message) {
        char buffer[1024];
        va_list args;
        va_start(args, format);
        vsnprintf(buffer, sizeof(buffer), format, args);
        va_end(args);
        cb.log_message(cb.context, token, buffer);
    }
    release_bridge_snapshot(&cb);
}

static int bridge_dr_setup(int video_format, int width, int height, int redraw_rate, void* context, int dr_flags) {
    (void)context;
    (void)dr_flags;
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    if (!snapshot_bridge(&token, &cb)) {
        return 0;
    }
    int result = 0;
    if (cb.video_setup) {
        result = (int)cb.video_setup(cb.context, token, (int32_t)video_format, (int32_t)width, (int32_t)height, (int32_t)redraw_rate);
    }
    release_bridge_snapshot(&cb);
    return result;
}

static void bridge_dr_start(void) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    if (snapshot_bridge(&token, &cb)) {
        if (cb.video_start) {
            cb.video_start(cb.context, token);
        }
        release_bridge_snapshot(&cb);
    }
}

static void bridge_dr_stop(void) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    if (snapshot_bridge(&token, &cb)) {
        if (cb.video_stop) {
            cb.video_stop(cb.context, token);
        }
        release_bridge_snapshot(&cb);
    }
}

static void bridge_dr_cleanup(void) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    if (snapshot_bridge(&token, &cb)) {
        if (cb.video_cleanup) {
            cb.video_cleanup(cb.context, token);
        }
        release_bridge_snapshot(&cb);
    }
    pthread_mutex_lock(&g_decode_buf_mutex);
    free(g_decode_buf);
    g_decode_buf = NULL;
    g_decode_buf_capacity = 0;
    pthread_mutex_unlock(&g_decode_buf_mutex);
}

static int bridge_dr_submit_decode_unit(PDECODE_UNIT du) {
    if (!du || du->fullLength <= 0 || !du->bufferList) {
        return DR_OK;
    }

    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    if (!snapshot_bridge(&token, &cb)) {
        return DR_OK;
    }
    if (!cb.video_submit_decode_unit) {
        release_bridge_snapshot(&cb);
        return DR_OK;
    }

    size_t total_len = (size_t)du->fullLength;
    pthread_mutex_lock(&g_decode_buf_mutex);
    if (g_decode_buf_capacity < total_len) {
        uint8_t* next = (uint8_t*)realloc(g_decode_buf, total_len);
        if (!next) {
            pthread_mutex_unlock(&g_decode_buf_mutex);
            release_bridge_snapshot(&cb);
            return DR_NEED_IDR;
        }
        g_decode_buf = next;
        g_decode_buf_capacity = total_len;
    }

    size_t offset = 0;
    for (PLENTRY entry = du->bufferList; entry != NULL; entry = entry->next) {
        if (entry->data && entry->length > 0) {
            size_t chunk = (size_t)entry->length;
            if (offset + chunk > total_len) {
                pthread_mutex_unlock(&g_decode_buf_mutex);
                release_bridge_snapshot(&cb);
                return DR_NEED_IDR;
            }
            memcpy(g_decode_buf + offset, entry->data, chunk);
            offset += chunk;
        }
    }

    FLCoreDecodeUnit unit = {0};
    unit.frame_number = (int32_t)du->frameNumber;
    unit.frame_type = (int32_t)du->frameType;
    unit.host_processing_latency_tenths_ms = du->frameHostProcessingLatency;
    unit.receive_time_ms = du->receiveTimeMs;
    unit.enqueue_time_ms = du->enqueueTimeMs;
    unit.presentation_time_ms = (uint32_t)du->presentationTimeMs;
    unit.hdr_active = du->hdrActive;
    unit.colorspace = du->colorspace;
    unit.data = g_decode_buf;
    unit.length = offset;

    int32_t result = cb.video_submit_decode_unit(cb.context, token, &unit);
    pthread_mutex_unlock(&g_decode_buf_mutex);
    release_bridge_snapshot(&cb);
    return (int)result;
}

int32_t fl_core_start_connection(uint64_t token,
                                 const FLCoreStreamParams* params,
                                 const FLCoreCallbacks* callbacks) {
    if (!params || !params->address || !params->server_info_app_version) {
        release_context_if_present(callbacks);
        return -1;
    }

    install_bridge_callbacks(token, callbacks);

    SERVER_INFORMATION server_info;
    LiInitializeServerInformation(&server_info);
    server_info.address = params->address;
    server_info.serverInfoAppVersion = params->server_info_app_version;
    server_info.serverInfoGfeVersion = params->server_info_gfe_version;
    server_info.rtspSessionUrl = params->rtsp_session_url;
    server_info.serverCodecModeSupport = (int)params->server_codec_mode_support;

    STREAM_CONFIGURATION stream_cfg;
    LiInitializeStreamConfiguration(&stream_cfg);
    stream_cfg.width = (int)params->width;
    stream_cfg.height = (int)params->height;
    stream_cfg.fps = (int)params->fps;
    stream_cfg.bitrate = (int)params->bitrate_kbps;
    stream_cfg.packetSize = params->packet_size > 0 ? (int)params->packet_size : 1024;
    stream_cfg.streamingRemotely = (int)params->streaming_remotely;
    stream_cfg.audioConfiguration = AUDIO_CONFIGURATION_STEREO;
    stream_cfg.supportedVideoFormats = (int)params->supported_video_formats;
    stream_cfg.clientRefreshRateX100 = (int)params->client_refresh_rate_x100;
    stream_cfg.colorSpace = (int)params->color_space;
    stream_cfg.colorRange = (int)params->color_range;
    stream_cfg.encryptionFlags = (int)params->encryption_flags;
    memcpy(stream_cfg.remoteInputAesKey, params->remote_input_aes_key, 16);
    memcpy(stream_cfg.remoteInputAesIv, params->remote_input_aes_iv, 16);

    CONNECTION_LISTENER_CALLBACKS cl_cb;
    LiInitializeConnectionCallbacks(&cl_cb);
    cl_cb.stageStarting = bridge_stage_starting;
    cl_cb.stageComplete = bridge_stage_complete;
    cl_cb.stageFailed = bridge_stage_failed;
    cl_cb.connectionStarted = bridge_connection_started;
    cl_cb.connectionTerminated = bridge_connection_terminated;
    cl_cb.logMessage = bridge_log_message;

    DECODER_RENDERER_CALLBACKS dr_cb;
    LiInitializeVideoCallbacks(&dr_cb);
    dr_cb.setup = bridge_dr_setup;
    dr_cb.start = bridge_dr_start;
    dr_cb.stop = bridge_dr_stop;
    dr_cb.cleanup = bridge_dr_cleanup;
    dr_cb.submitDecodeUnit = bridge_dr_submit_decode_unit;
    dr_cb.capabilities = CAPABILITY_DIRECT_SUBMIT;

    LiSetPortOffset((int)params->port_offset);

    // PR 1: audio callbacks are intentionally NULL until PR 2 integrates Opus + native audio.
    int result = LiStartConnection(&server_info, &stream_cfg, &cl_cb, &dr_cb, NULL, NULL, 0, NULL, 0);
    return (int32_t)result;
}

void fl_core_interrupt_connection(void) {
    LiInterruptConnection();
}

void fl_core_stop_connection(void) {
    LiStopConnection();
}

void fl_core_detach_callbacks(uint64_t token) {
    FLCoreCallbacks detached = {0};
    bool did_detach = false;

    pthread_mutex_lock(&g_bridge_mutex);
    if (g_bridge_state.active && g_bridge_state.token == token) {
        detached = g_bridge_state.callbacks;
        g_bridge_state.active = false;
        memset(&g_bridge_state.callbacks, 0, sizeof(g_bridge_state.callbacks));
        did_detach = true;
    }
    pthread_mutex_unlock(&g_bridge_mutex);

    // Release the slot's reference outside the lock. Any in-flight callback that already
    // passed snapshot_bridge() holds its own retained reference until it returns.
    if (did_detach) {
        release_context_if_present(&detached);
    }
}

void fl_core_request_idr_frame(void) {
    LiRequestIdrFrame();
}

const char* fl_core_get_stage_name(int32_t stage) {
    const char* name = LiGetStageName((int)stage);
    return name ? name : "unknown";
}

bool fl_core_abi_self_check(void) {
    return LiGetStageName(STAGE_RTSP_HANDSHAKE) != NULL;
}

void fl_core_test_register_callbacks(uint64_t token, const FLCoreCallbacks* callbacks) {
    install_bridge_callbacks(token, callbacks);
}

void fl_core_test_dispatch_stage_starting_with_hook(
    int32_t stage,
    void (*after_snapshot_before_callback)(void* hook_ctx),
    void* hook_ctx) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    if (!snapshot_bridge(&token, &cb)) {
        return;
    }
    if (after_snapshot_before_callback) {
        after_snapshot_before_callback(hook_ctx);
    }
    if (cb.stage_starting) {
        cb.stage_starting(cb.context, token, stage);
    }
    release_bridge_snapshot(&cb);
}
