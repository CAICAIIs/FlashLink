// SPDX-License-Identifier: GPL-3.0-only
#include "audio_wasapi.hpp"

#include <ksmedia.h>

#include <algorithm>
#include <cstring>

WasapiAudioRenderer::~WasapiAudioRenderer() {
    cleanup();
}

bool WasapiAudioRenderer::initialize(const OPUS_MULTISTREAM_CONFIGURATION* opus_config) {
    std::lock_guard<std::mutex> lock(mutex_);
    if (!opus_config || opus_config->sampleRate <= 0 || opus_config->channelCount <= 0) {
        return false;
    }
    sample_rate_ = opus_config->sampleRate;
    channels_ = opus_config->channelCount;
    samples_per_frame_ = std::max(120, opus_config->samplesPerFrame);

    int opus_err = OPUS_OK;
    decoder_ = opus_multistream_decoder_create(
        sample_rate_, channels_, opus_config->streams, opus_config->coupledStreams,
        opus_config->mapping, &opus_err);
    if (!decoder_ || opus_err != OPUS_OK) {
        decoder_ = nullptr;
        return false;
    }
    pcm_.resize(static_cast<size_t>(samples_per_frame_) * static_cast<size_t>(channels_) * 2);

    if (FAILED(CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL,
                                IID_PPV_ARGS(&enumerator_)))) {
        return false;
    }
    if (FAILED(enumerator_->GetDefaultAudioEndpoint(eRender, eConsole, &device_))) {
        // Headless or muted machines without audio endpoints should still allow video streaming.
        return true;
    }
    if (FAILED(device_->Activate(__uuidof(IAudioClient), CLSCTX_ALL, nullptr,
                                 reinterpret_cast<void**>(client_.GetAddressOf())))) {
        return true;
    }

    WAVEFORMATEXTENSIBLE fmt{};
    fmt.Format.wFormatTag = WAVE_FORMAT_EXTENSIBLE;
    fmt.Format.nChannels = static_cast<WORD>(channels_);
    fmt.Format.nSamplesPerSec = static_cast<DWORD>(sample_rate_);
    fmt.Format.wBitsPerSample = 32;
    fmt.Format.nBlockAlign = static_cast<WORD>(channels_ * 4);
    fmt.Format.nAvgBytesPerSec = fmt.Format.nSamplesPerSec * fmt.Format.nBlockAlign;
    fmt.Format.cbSize = sizeof(WAVEFORMATEXTENSIBLE) - sizeof(WAVEFORMATEX);
    fmt.Samples.wValidBitsPerSample = 32;
    fmt.SubFormat = KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
    fmt.dwChannelMask = (channels_ == 2) ? (SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT) : 0;

    // 80ms shared-mode ring buffer with automatic OS format conversion.
    const REFERENCE_TIME buffer_duration = 80 * 10000;
    const DWORD flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    if (FAILED(client_->Initialize(AUDCLNT_SHAREMODE_SHARED, flags, buffer_duration, 0,
                                   &fmt.Format, nullptr))) {
        client_.Reset();
        return true;
    }
    if (FAILED(client_->GetBufferSize(&buffer_frames_)) ||
        FAILED(client_->GetService(IID_PPV_ARGS(&render_)))) {
        client_.Reset();
        render_.Reset();
        return true;
    }
    return true;
}

void WasapiAudioRenderer::start() {
    std::lock_guard<std::mutex> lock(mutex_);
    if (client_ && !started_) {
        if (SUCCEEDED(client_->Start())) {
            started_ = true;
        }
    }
}

void WasapiAudioRenderer::stop() {
    std::lock_guard<std::mutex> lock(mutex_);
    if (client_ && started_) {
        client_->Stop();
        started_ = false;
    }
}

void WasapiAudioRenderer::cleanup() {
    std::lock_guard<std::mutex> lock(mutex_);
    if (client_ && started_) {
        client_->Stop();
        started_ = false;
    }
    render_.Reset();
    client_.Reset();
    device_.Reset();
    enumerator_.Reset();
    if (decoder_) {
        opus_multistream_decoder_destroy(decoder_);
        decoder_ = nullptr;
    }
}

void WasapiAudioRenderer::set_muted(bool muted) {
    muted_.store(muted, std::memory_order_release);
}

bool WasapiAudioRenderer::muted() const {
    return muted_.load(std::memory_order_acquire);
}

void WasapiAudioRenderer::set_volume(float volume) {
    const float clamped = std::max(0.0f, std::min(1.0f, volume));
    volume_.store(clamped, std::memory_order_release);
}

float WasapiAudioRenderer::volume() const {
    return volume_.load(std::memory_order_acquire);
}

void WasapiAudioRenderer::decode_and_play(const char* sample_data, int sample_length) {
    std::lock_guard<std::mutex> lock(mutex_);
    if (!decoder_ || !client_ || !render_ || !started_) {
        return;
    }
    const int max_frames = static_cast<int>(pcm_.size()) / channels_;
    const int decoded = opus_multistream_decode_float(
        decoder_, reinterpret_cast<const unsigned char*>(sample_data), sample_length,
        pcm_.data(), max_frames, 0);
    if (decoded <= 0) {
        return;
    }

    UINT32 padding = 0;
    if (FAILED(client_->GetCurrentPadding(&padding))) {
        return;
    }
    // Cap queued audio latency at ~60ms so audio stays locked to video.
    const UINT32 max_queued = static_cast<UINT32>(sample_rate_ / 16);
    if (padding > max_queued) {
        return;
    }
    if (padding + static_cast<UINT32>(decoded) > buffer_frames_) {
        return;
    }

    BYTE* out_buf = nullptr;
    if (SUCCEEDED(render_->GetBuffer(static_cast<UINT32>(decoded), &out_buf)) && out_buf) {
        const size_t sample_count = static_cast<size_t>(decoded) * static_cast<size_t>(channels_);
        const size_t byte_count = sample_count * sizeof(float);
        const bool is_muted = muted_.load(std::memory_order_acquire);
        const float gain = is_muted ? 0.0f : volume_.load(std::memory_order_acquire);
        if (gain <= 0.0001f) {
            std::memset(out_buf, 0, byte_count);
        } else if (gain >= 0.999f) {
            std::memcpy(out_buf, pcm_.data(), byte_count);
        } else {
            auto* dst = reinterpret_cast<float*>(out_buf);
            for (size_t i = 0; i < sample_count; ++i) {
                dst[i] = pcm_[i] * gain;
            }
        }
        render_->ReleaseBuffer(static_cast<UINT32>(decoded), 0);
    }
}
