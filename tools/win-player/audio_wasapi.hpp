// SPDX-License-Identifier: GPL-3.0-only
#pragma once

#include <Limelight.h>
#include <audioclient.h>
#include <mmdeviceapi.h>
#include <opus_multistream.h>
#include <wrl/client.h>

#include <atomic>
#include <mutex>
#include <vector>

class WasapiAudioRenderer {
public:
    WasapiAudioRenderer() = default;
    ~WasapiAudioRenderer();

    bool initialize(const OPUS_MULTISTREAM_CONFIGURATION* opus_config);
    void start();
    void stop();
    void cleanup();
    void decode_and_play(const char* sample_data, int sample_length);

    void set_muted(bool muted);
    bool muted() const;
    void set_volume(float volume);
    float volume() const;

private:
    std::mutex mutex_;
    OpusMSDecoder* decoder_ = nullptr;
    int sample_rate_ = 48000;
    int channels_ = 2;
    int samples_per_frame_ = 240;
    UINT32 buffer_frames_ = 0;
    bool started_ = false;
    std::atomic<bool> muted_{false};
    std::atomic<float> volume_{1.0f};

    Microsoft::WRL::ComPtr<IMMDeviceEnumerator> enumerator_;
    Microsoft::WRL::ComPtr<IMMDevice> device_;
    Microsoft::WRL::ComPtr<IAudioClient> client_;
    Microsoft::WRL::ComPtr<IAudioRenderClient> render_;
    std::vector<float> pcm_;
};
