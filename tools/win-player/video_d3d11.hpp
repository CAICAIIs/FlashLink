// SPDX-License-Identifier: GPL-3.0-only
#pragma once

#include <windows.h>
#include <d2d1_1.h>
#include <d3d11.h>
#include <dwrite.h>
#include <dxgi1_2.h>
#include <mfapi.h>
#include <mfidl.h>
#include <mftransform.h>
#include <wrl/client.h>

#include <atomic>
#include <chrono>
#include <condition_variable>
#include <cstdint>
#include <functional>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

struct VideoRect {
    int left = 0;
    int top = 0;
    int width = 1;
    int height = 1;
};

enum class ScaleMode : int {
    Fit = 0,
    Fill = 1,
    Original = 2,
};

struct VideoStats {
    uint64_t presented_frames = 0;
    int rendered_fps = 0;
    int bitrate_kbps = 0;
    int stream_width = 0;
    int stream_height = 0;
    bool hw_decoder = false;
    std::string codec_name;
};

using OverlayDrawCallback = std::function<void(
    ID2D1DeviceContext* dc, IDWriteFactory* dwrite, int width, int height, float dpi_scale)>;

class D3D11VideoRenderer {
public:
    D3D11VideoRenderer() = default;
    ~D3D11VideoRenderer();

    static int probe_supported_video_formats();

    bool initialize(HWND hwnd, int video_format, int width, int height, int fps,
                    std::function<void()> on_first_frame,
                    std::function<void(const std::string&)> on_fatal_error = nullptr);
    void shutdown();
    void resize(int client_width, int client_height);
    int submit_frame(const uint8_t* data, size_t size, int64_t pts_hns, bool is_idr);
    VideoRect current_video_rect() const;

    void set_scale_mode(ScaleMode mode);
    ScaleMode scale_mode() const;
    void set_overlay_callback(OverlayDrawCallback cb);
    void redraw_overlay();
    VideoStats stats() const;

private:
    enum class OutputResult {
        GotFrame,
        NeedMoreInput,
        StreamChange,
        Error,
    };

    bool create_device_and_swapchain(HWND hwnd, int width, int height);
    bool init_d2d();
    bool ensure_d2d_target();
    void draw_overlay_locked();
    void record_rendered_frame_locked();
    bool create_video_processor(int in_width, int in_height, int out_width, int out_height);
    bool create_decoder(int video_format, int width, int height, int fps, bool software_only = false);
    void teardown_decoder_only();
    bool recover_decoder();
    bool configure_decoder_types(bool hw_enabled);
    bool configure_output_type();
    OutputResult process_one_output_locked();
    bool drain_and_render();
    void async_event_loop(Microsoft::WRL::ComPtr<IMFMediaEventGenerator> event_gen);
    bool render_texture(ID3D11Texture2D* tex, UINT subresource_index, int src_width, int src_height);
    bool upload_nv12_and_render(const uint8_t* src, DWORD len, int src_width, int src_height, int stride);
    void release_swapchain_views();
    bool apply_pending_resize();
    int input_failed();

    std::mutex lifecycle_mutex_;
    std::mutex mutex_;
    std::atomic<SIZE> window_size_{SIZE{0, 0}};
    std::atomic<SIZE> content_size_{SIZE{1920, 1080}};
    std::atomic<int> scale_mode_{static_cast<int>(ScaleMode::Fit)};
    unsigned consecutive_input_failures_ = 0; // Moonlight serializes decode submissions.
    HWND hwnd_ = nullptr;
    int video_format_ = 0;
    int stream_width_ = 1920;
    int stream_height_ = 1080;
    int stream_fps_ = 60;
    int client_width_ = 1280;
    int client_height_ = 720;
    int decoded_width_ = 1920;
    int decoded_height_ = 1080;
    int decoded_stride_ = 1920;
    bool hw_decoder_ = false;
    bool mf_started_ = false;
    std::atomic<bool> shutting_down_{false};
    std::atomic<bool> fatal_error_{false};
    std::atomic<int> recovery_attempts_{0};
    std::atomic<bool> first_frame_emitted_{false};
    std::function<void()> on_first_frame_;
    std::function<void(const std::string&)> on_fatal_error_;

    mutable std::mutex overlay_mutex_;
    OverlayDrawCallback overlay_cb_;

    mutable std::mutex stats_mutex_;
    std::chrono::steady_clock::time_point stats_window_start_{std::chrono::steady_clock::now()};
    int stats_frames_in_window_ = 0;
    uint64_t presented_frames_ = 0;
    uint64_t stats_bytes_in_window_ = 0;
    int last_rendered_fps_ = 0;
    int last_bitrate_kbps_ = 0;
    std::chrono::steady_clock::time_point last_frame_at_{};
    bool has_last_frame_ = false;

    Microsoft::WRL::ComPtr<ID3D11Device> device_;
    Microsoft::WRL::ComPtr<ID3D11DeviceContext> context_;
    Microsoft::WRL::ComPtr<ID3D11VideoDevice> video_device_;
    Microsoft::WRL::ComPtr<ID3D11VideoContext> video_context_;
    Microsoft::WRL::ComPtr<IDXGISwapChain1> swapchain_;
    Microsoft::WRL::ComPtr<ID3D11VideoProcessorEnumerator> vp_enum_;
    Microsoft::WRL::ComPtr<ID3D11VideoProcessor> vp_;
    Microsoft::WRL::ComPtr<ID3D11VideoProcessorOutputView> vp_output_view_;
    Microsoft::WRL::ComPtr<ID3D11Texture2D> last_frame_copy_;
    Microsoft::WRL::ComPtr<ID3D11Texture2D> staging_nv12_;
    int staging_width_ = 0;
    int staging_height_ = 0;
    int vp_in_width_ = 0;
    int vp_in_height_ = 0;
    int vp_out_width_ = 0;
    int vp_out_height_ = 0;

    Microsoft::WRL::ComPtr<ID2D1Factory1> d2d_factory_;
    Microsoft::WRL::ComPtr<ID2D1Device> d2d_device_;
    Microsoft::WRL::ComPtr<ID2D1DeviceContext> d2d_context_;
    Microsoft::WRL::ComPtr<ID2D1Bitmap1> d2d_target_;
    Microsoft::WRL::ComPtr<IDWriteFactory> dwrite_factory_;

    Microsoft::WRL::ComPtr<IMFDXGIDeviceManager> dxgi_manager_;
    UINT dxgi_reset_token_ = 0;
    Microsoft::WRL::ComPtr<IMFTransform> decoder_;
    Microsoft::WRL::ComPtr<IMFMediaEventGenerator> decoder_event_gen_;
    Microsoft::WRL::ComPtr<IMFShutdown> decoder_shutdown_;
    std::atomic<bool> is_async_{false};
    std::mutex async_mutex_;
    std::condition_variable async_cv_;
    size_t need_input_count_ = 0;
    bool async_error_ = false;
    std::atomic<bool> async_stopping_{false};
    std::thread async_event_thread_;
    DWORD input_stream_id_ = 0;
    DWORD output_stream_id_ = 0;
    MFT_OUTPUT_STREAM_INFO output_info_{};
    bool decoder_provides_samples_ = false;
    std::vector<uint8_t> frame_scratch_;
};
