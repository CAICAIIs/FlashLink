// SPDX-License-Identifier: GPL-3.0-only

#include "CFlashLinkClientCore.h"

#include <Limelight.h>
#include <opus/opus.h>
#include <opus/opus_multistream.h>

#include <math.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdatomic.h>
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
_Static_assert(FL_AUDIO_MAX_CHANNELS == AUDIO_CONFIGURATION_MAX_CHANNEL_COUNT, "AUDIO_MAX_CHANNELS mismatch");
_Static_assert(FL_BUTTON_ACTION_PRESS == BUTTON_ACTION_PRESS, "BUTTON_ACTION_PRESS mismatch");
_Static_assert(FL_BUTTON_ACTION_RELEASE == BUTTON_ACTION_RELEASE, "BUTTON_ACTION_RELEASE mismatch");
_Static_assert(FL_BUTTON_LEFT == BUTTON_LEFT, "BUTTON_LEFT mismatch");
_Static_assert(FL_BUTTON_RIGHT == BUTTON_RIGHT, "BUTTON_RIGHT mismatch");
_Static_assert(FL_KEY_ACTION_DOWN == KEY_ACTION_DOWN, "KEY_ACTION_DOWN mismatch");
_Static_assert(FL_KEY_ACTION_UP == KEY_ACTION_UP, "KEY_ACTION_UP mismatch");
_Static_assert(FL_TOUCH_EVENT_DOWN == LI_TOUCH_EVENT_DOWN, "LI_TOUCH_EVENT_DOWN mismatch");
_Static_assert(FL_TOUCH_EVENT_CANCEL_ALL == LI_TOUCH_EVENT_CANCEL_ALL, "LI_TOUCH_EVENT_CANCEL_ALL mismatch");
_Static_assert(FL_ERR_UNSUPPORTED == LI_ERR_UNSUPPORTED, "LI_ERR_UNSUPPORTED mismatch");
_Static_assert(FL_FF_PEN_TOUCH_EVENTS == LI_FF_PEN_TOUCH_EVENTS, "LI_FF_PEN_TOUCH_EVENTS mismatch");
_Static_assert(sizeof(FlClientSessionSnapshot) == 64, "FlClientSessionSnapshot layout mismatch");

typedef struct FLBridgeSlot {
    uint64_t token;
    bool active;
    int32_t in_flight;
    FLCoreCallbacks callbacks;
    struct FLBridgeSlot* next_retiring;
} FLBridgeSlot;

static pthread_mutex_t g_bridge_mutex = PTHREAD_MUTEX_INITIALIZER;
static FLBridgeSlot* g_active_slot = NULL;
static FLBridgeSlot* g_retiring_slots = NULL;
static _Atomic int32_t g_in_flight_callbacks = 0;

// Scratch buffer used exclusively by the single video submit callback thread.
static pthread_mutex_t g_decode_buf_mutex = PTHREAD_MUTEX_INITIALIZER;
static uint8_t* g_decode_buf = NULL;
static size_t g_decode_buf_capacity = 0;

static void release_context_if_present(const FLCoreCallbacks* cb) {
    if (cb && cb->context && cb->release_context) {
        cb->release_context(cb->context);
    }
}

static void retire_active_slot_locked(FLCoreCallbacks* out_detached_cb,
                                      bool* out_had_detached,
                                      FLBridgeSlot** out_slot_to_free) {
    FLBridgeSlot* prev = g_active_slot;
    if (!prev) {
        return;
    }
    g_active_slot = NULL;
    prev->active = false;
    *out_detached_cb = prev->callbacks;
    *out_had_detached = true;

    if (prev->in_flight == 0) {
        *out_slot_to_free = prev;
    } else {
        prev->next_retiring = g_retiring_slots;
        g_retiring_slots = prev;
    }
}

static bool install_bridge_callbacks(uint64_t token, const FLCoreCallbacks* callbacks) {
    FLBridgeSlot* slot = (FLBridgeSlot*)calloc(1, sizeof(FLBridgeSlot));
    if (!slot) {
        release_context_if_present(callbacks);
        return false;
    }
    slot->token = token;
    slot->active = true;
    slot->in_flight = 0;
    if (callbacks) {
        slot->callbacks = *callbacks;
    }

    FLCoreCallbacks previous = {0};
    bool had_previous = false;
    FLBridgeSlot* slot_to_free = NULL;

    pthread_mutex_lock(&g_bridge_mutex);
    retire_active_slot_locked(&previous, &had_previous, &slot_to_free);
    g_active_slot = slot;
    pthread_mutex_unlock(&g_bridge_mutex);

    if (had_previous) {
        release_context_if_present(&previous);
    }
    if (slot_to_free) {
        free(slot_to_free);
    }
    return true;
}

static FLBridgeSlot* snapshot_bridge(uint64_t* out_token, FLCoreCallbacks* out_callbacks) {
    pthread_mutex_lock(&g_bridge_mutex);
    FLBridgeSlot* slot = g_active_slot;
    if (slot && slot->active) {
        *out_token = slot->token;
        *out_callbacks = slot->callbacks;
        if (out_callbacks->context && out_callbacks->retain_context) {
            out_callbacks->retain_context(out_callbacks->context);
        }
        slot->in_flight += 1;
        atomic_fetch_add_explicit(&g_in_flight_callbacks, 1, memory_order_relaxed);
    } else {
        slot = NULL;
    }
    pthread_mutex_unlock(&g_bridge_mutex);
    return slot;
}

static void release_bridge_snapshot(FLBridgeSlot* slot, const FLCoreCallbacks* cb) {
    release_context_if_present(cb);

    FLBridgeSlot* slot_to_free = NULL;
    pthread_mutex_lock(&g_bridge_mutex);
    if (slot) {
        slot->in_flight -= 1;
        if (!slot->active && slot->in_flight <= 0) {
            FLBridgeSlot** cursor = &g_retiring_slots;
            while (*cursor) {
                if (*cursor == slot) {
                    *cursor = slot->next_retiring;
                    slot->next_retiring = NULL;
                    break;
                }
                cursor = &(*cursor)->next_retiring;
            }
            slot_to_free = slot;
        }
    }
    atomic_fetch_sub_explicit(&g_in_flight_callbacks, 1, memory_order_relaxed);
    pthread_mutex_unlock(&g_bridge_mutex);

    if (slot_to_free) {
        free(slot_to_free);
    }
}

// MARK: - Connection listener bridge callbacks

static void bridge_stage_starting(int stage) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    FLBridgeSlot* slot = snapshot_bridge(&token, &cb);
    if (slot) {
        if (cb.stage_starting) {
            cb.stage_starting(cb.context, token, (int32_t)stage);
        }
        release_bridge_snapshot(slot, &cb);
    }
}

static void bridge_stage_complete(int stage) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    FLBridgeSlot* slot = snapshot_bridge(&token, &cb);
    if (slot) {
        if (cb.stage_complete) {
            cb.stage_complete(cb.context, token, (int32_t)stage);
        }
        release_bridge_snapshot(slot, &cb);
    }
}

static void bridge_stage_failed(int stage, int error_code) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    FLBridgeSlot* slot = snapshot_bridge(&token, &cb);
    if (slot) {
        if (cb.stage_failed) {
            cb.stage_failed(cb.context, token, (int32_t)stage, (int32_t)error_code);
        }
        release_bridge_snapshot(slot, &cb);
    }
}

static void bridge_connection_started(void) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    FLBridgeSlot* slot = snapshot_bridge(&token, &cb);
    if (slot) {
        if (cb.connection_started) {
            cb.connection_started(cb.context, token);
        }
        release_bridge_snapshot(slot, &cb);
    }
}

static void bridge_connection_terminated(int error_code) {
    bool control_lost = LiWasControlStreamLost();
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    FLBridgeSlot* slot = snapshot_bridge(&token, &cb);
    if (slot) {
        if (cb.connection_terminated) {
            cb.connection_terminated(cb.context, token, (int32_t)error_code, control_lost);
        }
        release_bridge_snapshot(slot, &cb);
    }
}

static void bridge_log_message(const char* format, ...) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    if (!format) {
        return;
    }
    FLBridgeSlot* slot = snapshot_bridge(&token, &cb);
    if (!slot) {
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
    release_bridge_snapshot(slot, &cb);
}

// MARK: - Video decoder renderer bridge callbacks

static int bridge_dr_setup(int video_format, int width, int height, int redraw_rate, void* context, int dr_flags) {
    (void)context;
    (void)dr_flags;
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    FLBridgeSlot* slot = snapshot_bridge(&token, &cb);
    if (!slot) {
        return 0;
    }
    int result = 0;
    if (cb.video_setup) {
        result = (int)cb.video_setup(cb.context, token, (int32_t)video_format, (int32_t)width, (int32_t)height, (int32_t)redraw_rate);
    }
    release_bridge_snapshot(slot, &cb);
    return result;
}

static void bridge_dr_start(void) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    FLBridgeSlot* slot = snapshot_bridge(&token, &cb);
    if (slot) {
        if (cb.video_start) {
            cb.video_start(cb.context, token);
        }
        release_bridge_snapshot(slot, &cb);
    }
}

static void bridge_dr_stop(void) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    FLBridgeSlot* slot = snapshot_bridge(&token, &cb);
    if (slot) {
        if (cb.video_stop) {
            cb.video_stop(cb.context, token);
        }
        release_bridge_snapshot(slot, &cb);
    }
}

static void bridge_dr_cleanup(void) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    FLBridgeSlot* slot = snapshot_bridge(&token, &cb);
    if (slot) {
        if (cb.video_cleanup) {
            cb.video_cleanup(cb.context, token);
        }
        release_bridge_snapshot(slot, &cb);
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
    FLBridgeSlot* slot = snapshot_bridge(&token, &cb);
    if (!slot) {
        return DR_OK;
    }
    if (!cb.video_submit_decode_unit) {
        release_bridge_snapshot(slot, &cb);
        return DR_OK;
    }

    size_t total_len = (size_t)du->fullLength;
    pthread_mutex_lock(&g_decode_buf_mutex);
    if (g_decode_buf_capacity < total_len) {
        uint8_t* next = (uint8_t*)realloc(g_decode_buf, total_len);
        if (!next) {
            pthread_mutex_unlock(&g_decode_buf_mutex);
            release_bridge_snapshot(slot, &cb);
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
                release_bridge_snapshot(slot, &cb);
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
    release_bridge_snapshot(slot, &cb);
    return (int)result;
}

// MARK: - Audio renderer bridge callbacks

static int bridge_ar_init(int audio_configuration,
                          const POPUS_MULTISTREAM_CONFIGURATION opus_config,
                          void* context,
                          int ar_flags) {
    (void)context;
    (void)ar_flags;
    if (!opus_config) {
        return -1;
    }
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    FLBridgeSlot* slot = snapshot_bridge(&token, &cb);
    if (!slot) {
        return 0;
    }
    int result = 0;
    if (cb.audio_init) {
        FLOpusConfig cfg = {0};
        cfg.sample_rate = (int32_t)opus_config->sampleRate;
        cfg.channel_count = (int32_t)opus_config->channelCount;
        cfg.streams = (int32_t)opus_config->streams;
        cfg.coupled_streams = (int32_t)opus_config->coupledStreams;
        cfg.samples_per_frame = (int32_t)opus_config->samplesPerFrame;
        memcpy(cfg.mapping, opus_config->mapping, FL_AUDIO_MAX_CHANNELS);
        result = (int)cb.audio_init(cb.context, token, (int32_t)audio_configuration, &cfg);
    }
    release_bridge_snapshot(slot, &cb);
    return result;
}

static void bridge_ar_start(void) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    FLBridgeSlot* slot = snapshot_bridge(&token, &cb);
    if (slot) {
        if (cb.audio_start) {
            cb.audio_start(cb.context, token);
        }
        release_bridge_snapshot(slot, &cb);
    }
}

static void bridge_ar_stop(void) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    FLBridgeSlot* slot = snapshot_bridge(&token, &cb);
    if (slot) {
        if (cb.audio_stop) {
            cb.audio_stop(cb.context, token);
        }
        release_bridge_snapshot(slot, &cb);
    }
}

static void bridge_ar_cleanup(void) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    FLBridgeSlot* slot = snapshot_bridge(&token, &cb);
    if (slot) {
        if (cb.audio_cleanup) {
            cb.audio_cleanup(cb.context, token);
        }
        release_bridge_snapshot(slot, &cb);
    }
}

static void bridge_ar_decode_and_play(char* sample_data, int sample_length) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    FLBridgeSlot* slot = snapshot_bridge(&token, &cb);
    if (slot) {
        if (cb.audio_decode_and_play) {
            cb.audio_decode_and_play(cb.context, token, (const uint8_t*)sample_data, (int32_t)sample_length);
        }
        release_bridge_snapshot(slot, &cb);
    }
}

// MARK: - Public lifecycle API

int32_t fl_core_start_connection(uint64_t token,
                                 const FLCoreStreamParams* params,
                                 const FLCoreCallbacks* callbacks) {
    if (!params || !params->address || !params->server_info_app_version) {
        release_context_if_present(callbacks);
        return -1;
    }

    if (!install_bridge_callbacks(token, callbacks)) {
        return -1;
    }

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

    AUDIO_RENDERER_CALLBACKS ar_cb;
    LiInitializeAudioCallbacks(&ar_cb);
    PAUDIO_RENDERER_CALLBACKS ar_ptr = NULL;
    if (callbacks && callbacks->audio_init) {
        ar_cb.init = bridge_ar_init;
        ar_cb.start = bridge_ar_start;
        ar_cb.stop = bridge_ar_stop;
        ar_cb.cleanup = bridge_ar_cleanup;
        ar_cb.decodeAndPlaySample = bridge_ar_decode_and_play;
        ar_cb.capabilities = CAPABILITY_DIRECT_SUBMIT | CAPABILITY_SUPPORTS_ARBITRARY_AUDIO_DURATION;
        ar_ptr = &ar_cb;
    }

    LiSetPortOffset((int)params->port_offset);

    int result = LiStartConnection(&server_info, &stream_cfg, &cl_cb, &dr_cb, ar_ptr, NULL, 0, NULL, 0);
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
    FLBridgeSlot* slot_to_free = NULL;

    pthread_mutex_lock(&g_bridge_mutex);
    if (g_active_slot && g_active_slot->active && g_active_slot->token == token) {
        retire_active_slot_locked(&detached, &did_detach, &slot_to_free);
    }
    pthread_mutex_unlock(&g_bridge_mutex);

    if (did_detach) {
        release_context_if_present(&detached);
    }
    if (slot_to_free) {
        free(slot_to_free);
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
    return LiGetStageName(STAGE_RTSP_HANDSHAKE) != NULL &&
           opus_get_version_string() != NULL &&
           fl_client_abi_version() == 1 &&
           fl_client_session_abi_version() == 1;
}

bool fl_core_has_active_callback_slot(void) {
    pthread_mutex_lock(&g_bridge_mutex);
    bool active = (g_active_slot != NULL && g_active_slot->active);
    pthread_mutex_unlock(&g_bridge_mutex);
    return active;
}

int32_t fl_core_in_flight_callback_count(void) {
    return atomic_load_explicit(&g_in_flight_callbacks, memory_order_relaxed);
}

bool fl_core_is_callback_slot_active_for_token(uint64_t token) {
    pthread_mutex_lock(&g_bridge_mutex);
    bool active = (g_active_slot != NULL && g_active_slot->active && g_active_slot->token == token);
    pthread_mutex_unlock(&g_bridge_mutex);
    return active;
}

int32_t fl_core_in_flight_callback_count_for_token(uint64_t token) {
    int32_t total = 0;
    pthread_mutex_lock(&g_bridge_mutex);
    if (g_active_slot && g_active_slot->token == token) {
        total += g_active_slot->in_flight;
    }
    for (FLBridgeSlot* cur = g_retiring_slots; cur != NULL; cur = cur->next_retiring) {
        if (cur->token == token) {
            total += cur->in_flight;
        }
    }
    pthread_mutex_unlock(&g_bridge_mutex);
    return total;
}

// MARK: - Opus multistream decoder wrapper

FLOpusDecoderRef fl_opus_decoder_create(const FLOpusConfig* config, int32_t* out_error) {
    if (!config || config->sample_rate <= 0 || config->channel_count <= 0 || config->channel_count > FL_AUDIO_MAX_CHANNELS) {
        if (out_error) *out_error = OPUS_BAD_ARG;
        return NULL;
    }
    int err = OPUS_OK;
    OpusMSDecoder* dec = opus_multistream_decoder_create(
        (opus_int32)config->sample_rate,
        (int)config->channel_count,
        (int)config->streams,
        (int)config->coupled_streams,
        config->mapping,
        &err
    );
    if (out_error) {
        *out_error = (int32_t)err;
    }
    if (!dec || err != OPUS_OK) {
        return NULL;
    }
    return (FLOpusDecoderRef)dec;
}

int32_t fl_opus_decoder_decode_float(FLOpusDecoderRef decoder,
                                     const uint8_t* data,
                                     int32_t length,
                                     float* pcm_out,
                                     int32_t max_frame_size,
                                     bool decode_fec) {
    if (!decoder || !pcm_out || max_frame_size <= 0) {
        return OPUS_BAD_ARG;
    }
    int decoded = opus_multistream_decode_float(
        (OpusMSDecoder*)decoder,
        data,
        (opus_int32)length,
        pcm_out,
        (int)max_frame_size,
        decode_fec ? 1 : 0
    );
    return (int32_t)decoded;
}

void fl_opus_decoder_destroy(FLOpusDecoderRef decoder) {
    if (decoder) {
        opus_multistream_decoder_destroy((OpusMSDecoder*)decoder);
    }
}

// MARK: - Lock-free SPSC Float32 PCM ring buffer

struct FLAudioRingBufferOpaque {
    float* storage;
    uint32_t capacity_frames;
    uint32_t max_queued_frames;
    uint32_t channel_count;
    _Atomic uint64_t write_pos;
    _Atomic uint64_t read_pos;
    _Atomic uint64_t reset_epoch;
    uint64_t consumer_seen_epoch;
    bool consumer_in_underrun;
    _Atomic uint64_t rendered_frames;
    _Atomic uint64_t underrun_interruptions;
    _Atomic uint64_t overflow_drops;
};

FLAudioRingBufferRef fl_audio_ring_create(uint32_t sample_rate,
                                          uint32_t channel_count,
                                          uint32_t capacity_ms,
                                          uint32_t max_latency_ms) {
    if (channel_count == 0 || channel_count > FL_AUDIO_MAX_CHANNELS) {
        return NULL;
    }
    uint32_t cap_frames = (uint32_t)(((uint64_t)sample_rate * (uint64_t)capacity_ms) / 1000ULL);
    if (cap_frames < 480) cap_frames = 480;
    uint32_t max_q = (uint32_t)(((uint64_t)sample_rate * (uint64_t)max_latency_ms) / 1000ULL);
    if (max_q < 240) max_q = 240;
    if (max_q > cap_frames) max_q = cap_frames;

    struct FLAudioRingBufferOpaque* ring = (struct FLAudioRingBufferOpaque*)calloc(1, sizeof(*ring));
    if (!ring) {
        return NULL;
    }
    ring->storage = (float*)calloc((size_t)cap_frames * (size_t)channel_count, sizeof(float));
    if (!ring->storage) {
        free(ring);
        return NULL;
    }
    ring->capacity_frames = cap_frames;
    ring->max_queued_frames = max_q;
    ring->channel_count = channel_count;
    atomic_init(&ring->write_pos, 0);
    atomic_init(&ring->read_pos, 0);
    atomic_init(&ring->reset_epoch, 0);
    ring->consumer_seen_epoch = 0;
    ring->consumer_in_underrun = false;
    atomic_init(&ring->rendered_frames, 0);
    atomic_init(&ring->underrun_interruptions, 0);
    atomic_init(&ring->overflow_drops, 0);
    return ring;
}

void fl_audio_ring_destroy(FLAudioRingBufferRef ring) {
    if (!ring) return;
    free(ring->storage);
    free(ring);
}

void fl_audio_ring_clear(FLAudioRingBufferRef ring, bool consumer_stopped) {
    if (!ring) return;
    if (consumer_stopped) {
        uint64_t w = atomic_load_explicit(&ring->write_pos, memory_order_acquire);
        atomic_store_explicit(&ring->read_pos, w, memory_order_release);
        ring->consumer_in_underrun = false;
        uint64_t epoch = atomic_load_explicit(&ring->reset_epoch, memory_order_relaxed);
        ring->consumer_seen_epoch = epoch;
    } else {
        atomic_fetch_add_explicit(&ring->reset_epoch, 1, memory_order_release);
    }
}

uint32_t fl_audio_ring_queued_frames(FLAudioRingBufferRef ring) {
    if (!ring) return 0;
    uint64_t r = atomic_load_explicit(&ring->read_pos, memory_order_acquire);
    uint64_t w = atomic_load_explicit(&ring->write_pos, memory_order_acquire);
    return (w >= r) ? (uint32_t)(w - r) : 0;
}

uint64_t fl_audio_ring_rendered_frames(FLAudioRingBufferRef ring) {
    if (!ring) return 0;
    return atomic_load_explicit(&ring->rendered_frames, memory_order_relaxed);
}

uint64_t fl_audio_ring_underrun_interruptions(FLAudioRingBufferRef ring) {
    if (!ring) return 0;
    return atomic_load_explicit(&ring->underrun_interruptions, memory_order_relaxed);
}

uint64_t fl_audio_ring_overflow_drops(FLAudioRingBufferRef ring) {
    if (!ring) return 0;
    return atomic_load_explicit(&ring->overflow_drops, memory_order_relaxed);
}

static void copy_gain_samples(float* dst, const float* src, size_t count, float gain) {
    if (gain <= 0.0001f) {
        memset(dst, 0, count * sizeof(float));
    } else if (gain >= 0.999f) {
        memcpy(dst, src, count * sizeof(float));
    } else {
        for (size_t i = 0; i < count; ++i) {
            dst[i] = src[i] * gain;
        }
    }
}

bool fl_audio_ring_write_interleaved(FLAudioRingBufferRef ring,
                                     const float* samples,
                                     uint32_t frame_count,
                                     float gain,
                                     void (*mid_write_hook)(void* hook_ctx),
                                     void* hook_ctx) {
    if (!ring || !samples || frame_count == 0) {
        return false;
    }

    uint64_t r = atomic_load_explicit(&ring->read_pos, memory_order_acquire);
    uint64_t w = atomic_load_explicit(&ring->write_pos, memory_order_relaxed);
    uint64_t queued = (w >= r) ? (w - r) : 0;

    if (queued + (uint64_t)frame_count > (uint64_t)ring->max_queued_frames ||
        queued + (uint64_t)frame_count > (uint64_t)ring->capacity_frames) {
        atomic_fetch_add_explicit(&ring->overflow_drops, 1, memory_order_relaxed);
        return false;
    }

    uint32_t write_idx = (uint32_t)(w % (uint64_t)ring->capacity_frames);
    uint32_t first_frames = frame_count;
    if (first_frames > ring->capacity_frames - write_idx) {
        first_frames = ring->capacity_frames - write_idx;
    }
    uint32_t second_frames = frame_count - first_frames;
    uint32_t ch = ring->channel_count;

    copy_gain_samples(
        ring->storage + ((size_t)write_idx * ch),
        samples,
        (size_t)first_frames * ch,
        gain
    );
    if (second_frames > 0) {
        copy_gain_samples(
            ring->storage,
            samples + ((size_t)first_frames * ch),
            (size_t)second_frames * ch,
            gain
        );
    }

    if (mid_write_hook) {
        mid_write_hook(hook_ctx);
    }

    atomic_store_explicit(&ring->write_pos, w + (uint64_t)frame_count, memory_order_release);
    return true;
}

static uint32_t ring_consumer_begin_read(struct FLAudioRingBufferOpaque* ring,
                                         uint32_t requested_frames,
                                         uint64_t* out_read_pos) {
    uint64_t req_epoch = atomic_load_explicit(&ring->reset_epoch, memory_order_acquire);
    if (req_epoch != ring->consumer_seen_epoch) {
        uint64_t w_now = atomic_load_explicit(&ring->write_pos, memory_order_acquire);
        atomic_store_explicit(&ring->read_pos, w_now, memory_order_release);
        ring->consumer_seen_epoch = req_epoch;
        ring->consumer_in_underrun = false;
    }

    uint64_t r = atomic_load_explicit(&ring->read_pos, memory_order_relaxed);
    uint64_t w = atomic_load_explicit(&ring->write_pos, memory_order_acquire);
    uint64_t avail_u64 = (w >= r) ? (w - r) : 0;
    uint32_t avail = (avail_u64 < (uint64_t)requested_frames) ? (uint32_t)avail_u64 : requested_frames;

    if (avail < requested_frames) {
        if (!ring->consumer_in_underrun) {
            atomic_fetch_add_explicit(&ring->underrun_interruptions, 1, memory_order_relaxed);
            ring->consumer_in_underrun = true;
        }
    } else {
        ring->consumer_in_underrun = false;
    }

    *out_read_pos = r;
    return avail;
}

void fl_audio_ring_read_interleaved(FLAudioRingBufferRef ring,
                                    float* dst,
                                    uint32_t frame_count) {
    if (!ring || !dst || frame_count == 0) return;

    uint64_t r = 0;
    uint32_t avail = ring_consumer_begin_read(ring, frame_count, &r);
    uint32_t ch = ring->channel_count;

    if (avail > 0) {
        uint32_t read_idx = (uint32_t)(r % (uint64_t)ring->capacity_frames);
        uint32_t first = avail;
        if (first > ring->capacity_frames - read_idx) {
            first = ring->capacity_frames - read_idx;
        }
        uint32_t second = avail - first;

        memcpy(dst, ring->storage + ((size_t)read_idx * ch), (size_t)first * ch * sizeof(float));
        if (second > 0) {
            memcpy(dst + ((size_t)first * ch), ring->storage, (size_t)second * ch * sizeof(float));
        }
        atomic_fetch_add_explicit(&ring->rendered_frames, avail, memory_order_relaxed);
        atomic_store_explicit(&ring->read_pos, r + (uint64_t)avail, memory_order_release);
    }

    if (avail < frame_count) {
        memset(dst + ((size_t)avail * ch), 0, (size_t)(frame_count - avail) * ch * sizeof(float));
    }
}

void fl_audio_ring_read_planar(FLAudioRingBufferRef ring,
                               float* const* channel_ptrs,
                               uint32_t output_channel_count,
                               uint32_t frame_count) {
    if (!ring || !channel_ptrs || output_channel_count == 0 || frame_count == 0) return;

    uint64_t r = 0;
    uint32_t avail = ring_consumer_begin_read(ring, frame_count, &r);
    uint32_t ch = ring->channel_count;
    uint32_t active_ch = (output_channel_count < ch) ? output_channel_count : ch;

    bool has_output = false;
    for (uint32_t c = 0; c < output_channel_count; ++c) {
        if (channel_ptrs[c]) {
            if (c < active_ch) has_output = true;
            memset(channel_ptrs[c], 0, (size_t)frame_count * sizeof(float));
        }
    }

    if (avail > 0) {
        uint32_t read_idx = (uint32_t)(r % (uint64_t)ring->capacity_frames);
        for (uint32_t f = 0; f < avail; ++f) {
            uint32_t slot = read_idx + f;
            if (slot >= ring->capacity_frames) {
                slot -= ring->capacity_frames;
            }
            const float* frame_src = ring->storage + ((size_t)slot * ch);
            for (uint32_t c = 0; c < active_ch; ++c) {
                if (channel_ptrs[c]) {
                    channel_ptrs[c][f] = frame_src[c];
                }
            }
        }
        if (has_output) {
            atomic_fetch_add_explicit(&ring->rendered_frames, avail, memory_order_relaxed);
        }
        atomic_store_explicit(&ring->read_pos, r + (uint64_t)avail, memory_order_release);
    }
}

// MARK: - Input forwarding

int32_t fl_core_send_mouse_position(int16_t x, int16_t y, int16_t reference_width, int16_t reference_height) {
    return (int32_t)LiSendMousePositionEvent(x, y, reference_width, reference_height);
}

int32_t fl_core_send_mouse_move(int16_t delta_x, int16_t delta_y) {
    return (int32_t)LiSendMouseMoveEvent(delta_x, delta_y);
}

int32_t fl_core_send_mouse_button(int8_t action, int32_t button) {
    return (int32_t)LiSendMouseButtonEvent((char)action, (int)button);
}

int32_t fl_core_send_high_res_scroll(int16_t scroll_amount) {
    return (int32_t)LiSendHighResScrollEvent(scroll_amount);
}

int32_t fl_core_send_high_res_hscroll(int16_t scroll_amount) {
    return (int32_t)LiSendHighResHScrollEvent(scroll_amount);
}

int32_t fl_core_send_touch_event(uint8_t event_type,
                                 uint32_t pointer_id,
                                 float x,
                                 float y,
                                 float pressure_or_distance,
                                 float contact_area_major,
                                 float contact_area_minor,
                                 uint16_t rotation) {
    return (int32_t)LiSendTouchEvent(
        event_type,
        pointer_id,
        x,
        y,
        pressure_or_distance,
        contact_area_major,
        contact_area_minor,
        rotation
    );
}

int32_t fl_core_send_keyboard_event(int16_t key_code, int8_t action, int8_t modifiers, int8_t flags) {
    return (int32_t)LiSendKeyboardEvent2(key_code, (char)action, (char)modifiers, (char)flags);
}

int32_t fl_core_send_utf8_text(const char* text, uint32_t length) {
    if (!text || length == 0) {
        return 0;
    }
    return (int32_t)LiSendUtf8TextEvent(text, (unsigned int)length);
}

int32_t fl_core_send_multi_controller_event(int16_t controller_number,
                                            int16_t active_gamepad_mask,
                                            int32_t button_flags,
                                            uint8_t left_trigger,
                                            uint8_t right_trigger,
                                            int16_t left_stick_x,
                                            int16_t left_stick_y,
                                            int16_t right_stick_x,
                                            int16_t right_stick_y) {
    return (int32_t)LiSendMultiControllerEvent(
        controller_number,
        active_gamepad_mask,
        button_flags,
        left_trigger,
        right_trigger,
        left_stick_x,
        left_stick_y,
        right_stick_x,
        right_stick_y
    );
}

uint32_t fl_core_get_host_feature_flags(void) {
    return LiGetHostFeatureFlags();
}

// MARK: - Test helpers

void fl_core_test_register_callbacks(uint64_t token, const FLCoreCallbacks* callbacks) {
    install_bridge_callbacks(token, callbacks);
}

void fl_core_test_dispatch_stage_starting_with_hook(
    int32_t stage,
    void (*after_snapshot_before_callback)(void* hook_ctx),
    void* hook_ctx) {
    uint64_t token = 0;
    FLCoreCallbacks cb = {0};
    FLBridgeSlot* slot = snapshot_bridge(&token, &cb);
    if (!slot) {
        return;
    }
    if (after_snapshot_before_callback) {
        after_snapshot_before_callback(hook_ctx);
    }
    if (cb.stage_starting) {
        cb.stage_starting(cb.context, token, stage);
    }
    release_bridge_snapshot(slot, &cb);
}

int32_t fl_opus_test_encode_stereo_sine(int32_t sample_rate,
                                        int32_t frame_size,
                                        float frequency_hz,
                                        uint8_t* out_packet,
                                        int32_t out_capacity) {
    if (!out_packet || out_capacity <= 0 || sample_rate <= 0 || frame_size <= 0) {
        return OPUS_BAD_ARG;
    }
    int err = OPUS_OK;
    OpusEncoder* enc = opus_encoder_create((opus_int32)sample_rate, 2, OPUS_APPLICATION_RESTRICTED_LOWDELAY, &err);
    if (!enc || err != OPUS_OK) {
        return err != OPUS_OK ? (int32_t)err : OPUS_ALLOC_FAIL;
    }

    size_t sample_count = (size_t)frame_size * 2;
    float* pcm = (float*)malloc(sample_count * sizeof(float));
    if (!pcm) {
        opus_encoder_destroy(enc);
        return OPUS_ALLOC_FAIL;
    }

    const float two_pi = 6.28318530718f;
    for (int32_t i = 0; i < frame_size; ++i) {
        float s = 0.5f * sinf(two_pi * frequency_hz * ((float)i / (float)sample_rate));
        pcm[i * 2] = s;
        pcm[i * 2 + 1] = s;
    }

    opus_int32 encoded = opus_encode_float(enc, pcm, (int)frame_size, out_packet, (opus_int32)out_capacity);
    free(pcm);
    opus_encoder_destroy(enc);
    return (int32_t)encoded;
}
