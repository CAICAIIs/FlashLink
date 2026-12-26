// SPDX-License-Identifier: GPL-3.0-only
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "FlashLinkRustClient.h"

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

// Audio & input constants mirrored from Limelight.h and verified by _Static_assert.
#define FL_AUDIO_MAX_CHANNELS 8

#define FL_BUTTON_ACTION_PRESS   0x07
#define FL_BUTTON_ACTION_RELEASE 0x08
#define FL_BUTTON_LEFT           0x01
#define FL_BUTTON_MIDDLE         0x02
#define FL_BUTTON_RIGHT          0x03
#define FL_BUTTON_X1             0x04
#define FL_BUTTON_X2             0x05

#define FL_KEY_ACTION_DOWN 0x03
#define FL_KEY_ACTION_UP   0x04
#define FL_MODIFIER_SHIFT  0x01
#define FL_MODIFIER_CTRL   0x02
#define FL_MODIFIER_ALT    0x04
#define FL_MODIFIER_META   0x08

#define FL_TOUCH_EVENT_HOVER       0x00
#define FL_TOUCH_EVENT_DOWN        0x01
#define FL_TOUCH_EVENT_UP          0x02
#define FL_TOUCH_EVENT_MOVE        0x03
#define FL_TOUCH_EVENT_CANCEL      0x04
#define FL_TOUCH_EVENT_BUTTON_ONLY 0x05
#define FL_TOUCH_EVENT_HOVER_LEAVE 0x06
#define FL_TOUCH_EVENT_CANCEL_ALL  0x07
#define FL_ROT_UNKNOWN             0xFFFF

// InputStream.c returns LBQ_BOUND_EXCEEDED when a packet was not queued.
#define FL_INPUT_QUEUE_FULL         2
#define FL_ERR_UNSUPPORTED         (-5501)
#define FL_FF_PEN_TOUCH_EVENTS     0x01
#define FL_FF_CONTROLLER_TOUCH     0x02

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

typedef struct FLOpusConfig {
    int32_t sample_rate;
    int32_t channel_count;
    int32_t streams;
    int32_t coupled_streams;
    int32_t samples_per_frame;
    uint8_t mapping[FL_AUDIO_MAX_CHANNELS];
} FLOpusConfig;

typedef struct FLOpusDecoderOpaque* FLOpusDecoderRef;
typedef struct FLAudioRingBufferOpaque* FLAudioRingBufferRef;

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

typedef int32_t (*FLAudioInitFn)(void* context, uint64_t token, int32_t audio_configuration, const FLOpusConfig* opus_config);
typedef void (*FLAudioStartFn)(void* context, uint64_t token);
typedef void (*FLAudioStopFn)(void* context, uint64_t token);
typedef void (*FLAudioCleanupFn)(void* context, uint64_t token);
typedef void (*FLAudioDecodeAndPlayFn)(void* context, uint64_t token, const uint8_t* sample_data, int32_t sample_length);

typedef struct FLCoreCallbacks {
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

    FLAudioInitFn audio_init;
    FLAudioStartFn audio_start;
    FLAudioStopFn audio_stop;
    FLAudioCleanupFn audio_cleanup;
    FLAudioDecodeAndPlayFn audio_decode_and_play;
} FLCoreCallbacks;

// Connection lifecycle
int32_t fl_core_start_connection(uint64_t token,
                                 const FLCoreStreamParams* params,
                                 const FLCoreCallbacks* callbacks);
void fl_core_interrupt_connection(void);
void fl_core_stop_connection(void);
void fl_core_detach_callbacks(uint64_t token);
void fl_core_request_idr_frame(void);
const char* fl_core_get_stage_name(int32_t stage);
bool fl_core_abi_self_check(void);
bool fl_core_has_active_callback_slot(void);
int32_t fl_core_in_flight_callback_count(void);
bool fl_core_is_callback_slot_active_for_token(uint64_t token);
int32_t fl_core_in_flight_callback_count_for_token(uint64_t token);

// Opus multistream decoder wrapper backed by libopus
FLOpusDecoderRef fl_opus_decoder_create(const FLOpusConfig* config, int32_t* out_error);
int32_t fl_opus_decoder_decode_float(FLOpusDecoderRef decoder,
                                     const uint8_t* data,
                                     int32_t length,
                                     float* pcm_out,
                                     int32_t max_frame_size,
                                     bool decode_fec);
void fl_opus_decoder_destroy(FLOpusDecoderRef decoder);

// Lock-free wait-free SPSC Float32 PCM ring buffer for real-time AVAudioSourceNode rendering.
FLAudioRingBufferRef fl_audio_ring_create(uint32_t sample_rate,
                                          uint32_t channel_count,
                                          uint32_t capacity_ms,
                                          uint32_t max_latency_ms);
void fl_audio_ring_destroy(FLAudioRingBufferRef ring);
void fl_audio_ring_clear(FLAudioRingBufferRef ring, bool consumer_stopped);
uint32_t fl_audio_ring_queued_frames(FLAudioRingBufferRef ring);
// Frames copied to an output buffer, including muted PCM but excluding underrun padding.
uint64_t fl_audio_ring_rendered_frames(FLAudioRingBufferRef ring);
uint64_t fl_audio_ring_underrun_interruptions(FLAudioRingBufferRef ring);
uint64_t fl_audio_ring_overflow_drops(FLAudioRingBufferRef ring);
bool fl_audio_ring_write_interleaved(FLAudioRingBufferRef ring,
                                     const float* samples,
                                     uint32_t frame_count,
                                     float gain,
                                     void (*mid_write_hook)(void* hook_ctx),
                                     void* hook_ctx);
void fl_audio_ring_read_interleaved(FLAudioRingBufferRef ring,
                                    float* dst,
                                    uint32_t frame_count);
void fl_audio_ring_read_planar(FLAudioRingBufferRef ring,
                               float* const* channel_ptrs,
                               uint32_t output_channel_count,
                               uint32_t frame_count);

// Remote input forwarding (Limelight.h)
int32_t fl_core_send_mouse_position(int16_t x, int16_t y, int16_t reference_width, int16_t reference_height);
int32_t fl_core_send_mouse_move(int16_t delta_x, int16_t delta_y);
int32_t fl_core_send_mouse_button(int8_t action, int32_t button);
int32_t fl_core_send_high_res_scroll(int16_t scroll_amount);
int32_t fl_core_send_high_res_hscroll(int16_t scroll_amount);
int32_t fl_core_send_touch_event(uint8_t event_type,
                                 uint32_t pointer_id,
                                 float x,
                                 float y,
                                 float pressure_or_distance,
                                 float contact_area_major,
                                 float contact_area_minor,
                                 uint16_t rotation);
int32_t fl_core_send_keyboard_event(int16_t key_code, int8_t action, int8_t modifiers, int8_t flags);
int32_t fl_core_send_utf8_text(const char* text, uint32_t length);
int32_t fl_core_send_multi_controller_event(int16_t controller_number,
                                            int16_t active_gamepad_mask,
                                            int32_t button_flags,
                                            uint8_t left_trigger,
                                            uint8_t right_trigger,
                                            int16_t left_stick_x,
                                            int16_t left_stick_y,
                                            int16_t right_stick_x,
                                            int16_t right_stick_y);
uint32_t fl_core_get_host_feature_flags(void);

// Test helpers
void fl_core_test_register_callbacks(uint64_t token, const FLCoreCallbacks* callbacks);
void fl_core_test_dispatch_stage_starting_with_hook(
    int32_t stage,
    void (*after_snapshot_before_callback)(void* hook_ctx),
    void* hook_ctx);
int32_t fl_opus_test_encode_stereo_sine(int32_t sample_rate,
                                        int32_t frame_size,
                                        float frequency_hz,
                                        uint8_t* out_packet,
                                        int32_t out_capacity);

#ifdef __cplusplus
}
#endif
