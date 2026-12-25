// SPDX-License-Identifier: GPL-3.0-only
#include "video_d3d11.hpp"

#include <Limelight.h>
#include <codecapi.h>
#include <d3d11_1.h>
#include <mferror.h>
#include <mfidl.h>

#include <algorithm>
#include <chrono>
#include <cstring>

using Microsoft::WRL::ComPtr;

namespace {

GUID codec_subtype(int video_format) {
    if (video_format & VIDEO_FORMAT_MASK_AV1) {
        return MFVideoFormat_AV1;
    }
    if (video_format & VIDEO_FORMAT_MASK_H265) {
        return MFVideoFormat_HEVC;
    }
    return MFVideoFormat_H264;
}

void shutdown_mft_instance(IMFTransform* mft, IMFActivate* activate) {
    if (mft) {
        ComPtr<IMFShutdown> shut;
        if (SUCCEEDED(mft->QueryInterface(IID_PPV_ARGS(&shut)))) {
            shut->Shutdown();
        }
    }
    if (activate) {
        activate->ShutdownObject();
    }
}

bool probe_decoder_subtype(const GUID& subtype) {
    MFT_REGISTER_TYPE_INFO in_info{MFMediaType_Video, subtype};
    UINT32 count = 0;
    IMFActivate** activates = nullptr;
    const UINT32 flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SYNCMFT |
                         MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER;
    HRESULT hr = MFTEnumEx(MFT_CATEGORY_VIDEO_DECODER, flags, &in_info, nullptr, &activates, &count);
    if (FAILED(hr) || count == 0 || !activates) {
        return false;
    }

    bool supported = false;
    for (UINT32 i = 0; i < count && !supported; ++i) {
        ComPtr<IMFTransform> mft;
        if (FAILED(activates[i]->ActivateObject(IID_PPV_ARGS(&mft)))) {
            continue;
        }
        bool usable = true;
        ComPtr<IMFAttributes> attrs;
        if (SUCCEEDED(mft->GetAttributes(&attrs))) {
            UINT32 is_async = 0;
            if (SUCCEEDED(attrs->GetUINT32(MF_TRANSFORM_ASYNC, &is_async)) && is_async != 0) {
                if (FAILED(attrs->SetUINT32(MF_TRANSFORM_ASYNC_UNLOCK, TRUE))) {
                    usable = false;
                } else {
                    ComPtr<IMFMediaEventGenerator> event_gen;
                    if (FAILED(mft.As(&event_gen))) {
                        usable = false;
                    }
                }
            }
        }
        DWORD in_count = 0, out_count = 0;
        if (usable && (FAILED(mft->GetStreamCount(&in_count, &out_count)) || in_count == 0 || out_count == 0)) {
            usable = false;
        }
        if (usable) {
            DWORD in_id = 0, out_id = 0;
            if (FAILED(mft->GetStreamIDs(1, &in_id, 1, &out_id))) {
                in_id = 0;
                out_id = 0;
            }
            ComPtr<IMFMediaType> input_type;
            if (SUCCEEDED(MFCreateMediaType(&input_type))) {
                input_type->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video);
                input_type->SetGUID(MF_MT_SUBTYPE, subtype);
                MFSetAttributeSize(input_type.Get(), MF_MT_FRAME_SIZE, 1920, 1080);
                MFSetAttributeRatio(input_type.Get(), MF_MT_FRAME_RATE, 60, 1);
                input_type->SetUINT32(MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive);
                if (SUCCEEDED(mft->SetInputType(in_id, input_type.Get(), 0))) {
                    for (DWORD idx = 0;; ++idx) {
                        ComPtr<IMFMediaType> out_type;
                        HRESULT out_hr = mft->GetOutputAvailableType(out_id, idx, &out_type);
                        if (out_hr == MF_E_NO_MORE_TYPES || FAILED(out_hr)) {
                            break;
                        }
                        GUID out_sub{};
                        if (SUCCEEDED(out_type->GetGUID(MF_MT_SUBTYPE, &out_sub)) &&
                            out_sub == MFVideoFormat_NV12) {
                            supported = true;
                            break;
                        }
                    }
                }
            }
        }
        shutdown_mft_instance(mft.Get(), activates[i]);
    }

    for (UINT32 i = 0; i < count; ++i) {
        activates[i]->Release();
    }
    CoTaskMemFree(activates);
    return supported;
}

VideoRect compute_video_rect(int canvas_w, int canvas_h, int content_w, int content_h, ScaleMode mode) {
    VideoRect r{};
    if (canvas_w <= 0 || canvas_h <= 0 || content_w <= 0 || content_h <= 0) {
        r.width = std::max(1, canvas_w);
        r.height = std::max(1, canvas_h);
        return r;
    }
    if (mode == ScaleMode::Fill) {
        r.left = 0;
        r.top = 0;
        r.width = canvas_w;
        r.height = canvas_h;
        return r;
    }
    if (mode == ScaleMode::Original && content_w <= canvas_w && content_h <= canvas_h) {
        r.width = content_w;
        r.height = content_h;
        r.left = (canvas_w - content_w) / 2;
        r.top = (canvas_h - content_h) / 2;
        return r;
    }
    const double canvas_aspect = static_cast<double>(canvas_w) / static_cast<double>(canvas_h);
    const double content_aspect = static_cast<double>(content_w) / static_cast<double>(content_h);
    if (canvas_aspect > content_aspect) {
        r.height = canvas_h;
        r.width = std::max(1, static_cast<int>(canvas_h * content_aspect + 0.5));
        r.left = (canvas_w - r.width) / 2;
        r.top = 0;
    } else {
        r.width = canvas_w;
        r.height = std::max(1, static_cast<int>(canvas_w / content_aspect + 0.5));
        r.left = 0;
        r.top = (canvas_h - r.height) / 2;
    }
    return r;
}

const char* codec_label(int video_format) {
    if (video_format & VIDEO_FORMAT_MASK_AV1) return "AV1";
    if (video_format & VIDEO_FORMAT_MASK_H265) return "HEVC";
    return "H.264";
}

} // namespace

D3D11VideoRenderer::~D3D11VideoRenderer() {
    shutdown();
}

int D3D11VideoRenderer::probe_supported_video_formats() {
    if (FAILED(MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET))) {
        return 0;
    }
    int formats = 0;
    if (probe_decoder_subtype(MFVideoFormat_H264)) {
        formats |= VIDEO_FORMAT_H264;
    }
    if (probe_decoder_subtype(MFVideoFormat_HEVC)) {
        formats |= VIDEO_FORMAT_H265;
    }
    MFShutdown();
    return formats;
}

bool D3D11VideoRenderer::initialize(HWND hwnd, int video_format, int width, int height, int fps,
                                    std::function<void()> on_first_frame,
                                    std::function<void(const std::string&)> on_fatal_error) {
    shutdown();

    bool ok = false;
    {
        std::lock_guard<std::mutex> lifecycle_lock(lifecycle_mutex_);
        std::lock_guard<std::mutex> lock(mutex_);
        shutting_down_.store(false, std::memory_order_release);
        fatal_error_.store(false, std::memory_order_release);
        recovery_attempts_.store(0, std::memory_order_release);
        {
            std::lock_guard<std::mutex> a_lock(async_mutex_);
            need_input_count_ = 0;
            async_error_ = false;
            async_stopping_.store(false, std::memory_order_release);
        }
        is_async_.store(false, std::memory_order_release);

        hwnd_ = hwnd;
        video_format_ = video_format;
        stream_width_ = std::max(64, width);
        stream_height_ = std::max(64, height);
        content_size_.store(SIZE{stream_width_, stream_height_});
        consecutive_input_failures_ = 0;
        decoded_width_ = stream_width_;
        decoded_height_ = stream_height_;
        decoded_stride_ = stream_width_;
        stream_fps_ = std::max(1, fps);
        on_first_frame_ = std::move(on_first_frame);
        on_fatal_error_ = std::move(on_fatal_error);
        first_frame_emitted_.store(false, std::memory_order_release);

        RECT rc{};
        GetClientRect(hwnd, &rc);
        client_width_ = std::max(1, static_cast<int>(rc.right - rc.left));
        client_height_ = std::max(1, static_cast<int>(rc.bottom - rc.top));
        window_size_.store(SIZE{client_width_, client_height_});
        has_last_frame_ = false;
        {
            std::lock_guard<std::mutex> s_lock(stats_mutex_);
            stats_window_start_ = std::chrono::steady_clock::now();
            stats_frames_in_window_ = 0;
            presented_frames_ = 0;
            stats_bytes_in_window_ = 0;
            last_rendered_fps_ = 0;
            last_bitrate_kbps_ = 0;
            last_frame_at_ = {};
        }

        if (SUCCEEDED(MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET))) {
            mf_started_ = true;
            if (create_device_and_swapchain(hwnd, client_width_, client_height_) &&
                create_decoder(video_format_, stream_width_, stream_height_, stream_fps_, false)) {
                init_d2d();
                ok = true;
            }
        }
    }
    if (!ok) {
        shutdown();
    }
    return ok;
}

void D3D11VideoRenderer::teardown_decoder_only() {
    {
        std::lock_guard<std::mutex> a_lock(async_mutex_);
        async_stopping_.store(true, std::memory_order_release);
    }
    async_cv_.notify_all();

    ComPtr<IMFTransform> dec;
    ComPtr<IMFShutdown> shut;
    bool was_async = false;
    {
        std::lock_guard<std::mutex> lock(mutex_);
        dec = decoder_;
        shut = decoder_shutdown_;
        was_async = is_async_.load(std::memory_order_acquire);
    }
    if (dec) {
        dec->ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        dec->ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
        if (was_async && !shut) {
            dec->ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
        }
    }
    if (shut) {
        shut->Shutdown();
    }
    dec.Reset();
    shut.Reset();

    if (async_event_thread_.joinable()) {
        async_event_thread_.join();
    }

    std::lock_guard<std::mutex> lock(mutex_);
    decoder_event_gen_.Reset();
    decoder_shutdown_.Reset();
    decoder_.Reset();
    is_async_.store(false, std::memory_order_release);
    {
        std::lock_guard<std::mutex> a_lock(async_mutex_);
        need_input_count_ = 0;
        async_error_ = false;
    }
}

bool D3D11VideoRenderer::recover_decoder() {
    std::function<void(const std::string&)> fatal_cb;
    {
        std::lock_guard<std::mutex> lifecycle_lock(lifecycle_mutex_);
        if (shutting_down_.load(std::memory_order_acquire) ||
            fatal_error_.load(std::memory_order_acquire)) {
            return false;
        }
        const int attempt = recovery_attempts_.fetch_add(1, std::memory_order_acq_rel) + 1;
        teardown_decoder_only();

        if (shutting_down_.load(std::memory_order_acquire)) {
            return false;
        }

        if (attempt <= 2) {
            {
                std::lock_guard<std::mutex> a_lock(async_mutex_);
                need_input_count_ = 0;
                async_error_ = false;
                async_stopping_.store(false, std::memory_order_release);
            }
            std::lock_guard<std::mutex> lock(mutex_);
            const bool prefer_software = (attempt >= 2);
            bool recreated = create_decoder(video_format_, stream_width_, stream_height_,
                                            stream_fps_, prefer_software);
            if (!recreated && prefer_software) {
                recreated = create_decoder(video_format_, stream_width_, stream_height_,
                                           stream_fps_, false);
            }
            if (recreated) {
                return true;
            }
        }

        fatal_error_.store(true, std::memory_order_release);
        fatal_cb = on_fatal_error_;
    }

    if (fatal_cb) {
        fatal_cb("视频解码器发生异常且恢复失败，已停止播放远程桌面。");
    }
    return false;
}

void D3D11VideoRenderer::shutdown() {
    shutting_down_.store(true, std::memory_order_release);
    {
        std::lock_guard<std::mutex> a_lock(async_mutex_);
        async_stopping_.store(true, std::memory_order_release);
    }
    async_cv_.notify_all();

    std::lock_guard<std::mutex> lifecycle_lock(lifecycle_mutex_);
    teardown_decoder_only();

    std::lock_guard<std::mutex> lock(mutex_);
    dxgi_manager_.Reset();
    staging_nv12_.Reset();
    release_swapchain_views();
    d2d_context_.Reset();
    d2d_device_.Reset();
    d2d_factory_.Reset();
    dwrite_factory_.Reset();
    vp_.Reset();
    vp_enum_.Reset();
    swapchain_.Reset();
    video_context_.Reset();
    video_device_.Reset();
    context_.Reset();
    device_.Reset();
    if (mf_started_) {
        MFShutdown();
        mf_started_ = false;
    }
}

void D3D11VideoRenderer::release_swapchain_views() {
    if (d2d_context_) {
        d2d_context_->SetTarget(nullptr);
    }
    d2d_target_.Reset();
    last_frame_copy_.Reset();
    has_last_frame_ = false;
    vp_output_view_.Reset();
}

void D3D11VideoRenderer::set_scale_mode(ScaleMode mode) {
    scale_mode_.store(static_cast<int>(mode), std::memory_order_release);
}

ScaleMode D3D11VideoRenderer::scale_mode() const {
    return static_cast<ScaleMode>(scale_mode_.load(std::memory_order_acquire));
}

void D3D11VideoRenderer::set_overlay_callback(OverlayDrawCallback cb) {
    std::lock_guard<std::mutex> lock(overlay_mutex_);
    overlay_cb_ = std::move(cb);
}

bool D3D11VideoRenderer::init_d2d() {
    if (!device_) return false;
    if (d2d_context_ && dwrite_factory_) return true;
    D2D1_FACTORY_OPTIONS opts{};
    if (FAILED(D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, __uuidof(ID2D1Factory1), &opts,
                                 reinterpret_cast<void**>(d2d_factory_.GetAddressOf())))) {
        return false;
    }
    ComPtr<IDXGIDevice> dxgi_device;
    if (FAILED(device_.As(&dxgi_device))) return false;
    if (FAILED(d2d_factory_->CreateDevice(dxgi_device.Get(), &d2d_device_))) return false;
    if (FAILED(d2d_device_->CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE, &d2d_context_))) {
        return false;
    }
    if (FAILED(DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED, __uuidof(IDWriteFactory),
                                   reinterpret_cast<IUnknown**>(dwrite_factory_.GetAddressOf())))) {
        return false;
    }
    return true;
}

bool D3D11VideoRenderer::ensure_d2d_target() {
    if (!d2d_context_ || !swapchain_) return false;
    if (d2d_target_) return true;
    ComPtr<IDXGISurface> surface;
    if (FAILED(swapchain_->GetBuffer(0, IID_PPV_ARGS(&surface)))) return false;
    D2D1_BITMAP_PROPERTIES1 props = D2D1::BitmapProperties1(
        D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED));
    if (FAILED(d2d_context_->CreateBitmapFromDxgiSurface(surface.Get(), &props, &d2d_target_))) {
        return false;
    }
    return true;
}

void D3D11VideoRenderer::draw_overlay_locked() {
    OverlayDrawCallback cb;
    {
        std::lock_guard<std::mutex> lock(overlay_mutex_);
        cb = overlay_cb_;
    }
    if (!cb || !d2d_context_ || !dwrite_factory_ || !ensure_d2d_target()) {
        return;
    }
    float dpi_scale = 1.0f;
    if (hwnd_) {
        const UINT dpi = GetDpiForWindow(hwnd_);
        if (dpi > 0) dpi_scale = static_cast<float>(dpi) / 96.0f;
    }
    d2d_context_->SetTarget(d2d_target_.Get());
    d2d_context_->SetDpi(96.0f * dpi_scale, 96.0f * dpi_scale);
    d2d_context_->BeginDraw();
    cb(d2d_context_.Get(), dwrite_factory_.Get(), client_width_, client_height_, dpi_scale);
    const HRESULT hr = d2d_context_->EndDraw();
    d2d_context_->SetTarget(nullptr);
    if (hr == D2DERR_RECREATE_TARGET) {
        d2d_target_.Reset();
    }
}

void D3D11VideoRenderer::redraw_overlay() {
    if (shutting_down_.load(std::memory_order_acquire)) return;
    std::lock_guard<std::mutex> lock(mutex_);
    if (!swapchain_ || !context_ || !device_ || !apply_pending_resize()) {
        return;
    }
    ComPtr<ID3D11Texture2D> backbuffer;
    if (FAILED(swapchain_->GetBuffer(0, IID_PPV_ARGS(&backbuffer)))) {
        return;
    }
    if (has_last_frame_ && last_frame_copy_) {
        context_->CopyResource(backbuffer.Get(), last_frame_copy_.Get());
    } else {
        ComPtr<ID3D11RenderTargetView> rtv;
        if (SUCCEEDED(device_->CreateRenderTargetView(backbuffer.Get(), nullptr, &rtv))) {
            const float bg[4] = {0.047f, 0.047f, 0.07f, 1.0f};
            context_->ClearRenderTargetView(rtv.Get(), bg);
        }
    }
    draw_overlay_locked();
    swapchain_->Present(0, 0);
}

void D3D11VideoRenderer::record_rendered_frame_locked() {
    const auto now = std::chrono::steady_clock::now();
    std::lock_guard<std::mutex> s_lock(stats_mutex_);
    ++stats_frames_in_window_;
    ++presented_frames_;
    last_frame_at_ = now;
    const auto elapsed_ms =
        std::chrono::duration_cast<std::chrono::milliseconds>(now - stats_window_start_).count();
    if (elapsed_ms >= 1000) {
        last_rendered_fps_ = static_cast<int>((stats_frames_in_window_ * 1000LL + elapsed_ms / 2) / elapsed_ms);
        last_bitrate_kbps_ = static_cast<int>((stats_bytes_in_window_ * 8ULL) / static_cast<uint64_t>(elapsed_ms));
        stats_frames_in_window_ = 0;
        stats_bytes_in_window_ = 0;
        stats_window_start_ = now;
    }
}

VideoStats D3D11VideoRenderer::stats() const {
    VideoStats out{};
    const auto now = std::chrono::steady_clock::now();
    {
        std::lock_guard<std::mutex> s_lock(stats_mutex_);
        const auto idle_ms = last_frame_at_.time_since_epoch().count() == 0
            ? 9999LL
            : std::chrono::duration_cast<std::chrono::milliseconds>(now - last_frame_at_).count();
        out.rendered_fps = (idle_ms > 2000) ? 0 : last_rendered_fps_;
        out.presented_frames = presented_frames_;
        out.bitrate_kbps = (idle_ms > 2000) ? 0 : last_bitrate_kbps_;
    }
    const SIZE content = content_size_.load();
    out.stream_width = content.cx;
    out.stream_height = content.cy;
    out.hw_decoder = hw_decoder_;
    out.codec_name = codec_label(video_format_);
    return out;
}

void D3D11VideoRenderer::resize(int client_width, int client_height) {
    if (client_width > 0 && client_height > 0) {
        window_size_.store(SIZE{client_width, client_height});
    }
}

// Called only by the rendering thread, with mutex_ held.
bool D3D11VideoRenderer::apply_pending_resize() {
    const SIZE size = window_size_.load();
    if (size.cx == 0 || (size.cx == client_width_ && size.cy == client_height_)) {
        return true;
    }
    release_swapchain_views();
    context_->ClearState();
    context_->Flush();
    if (FAILED(swapchain_->ResizeBuffers(0, size.cx, size.cy, DXGI_FORMAT_UNKNOWN, 0))) {
        return false;
    }
    client_width_ = size.cx;
    client_height_ = size.cy;
    vp_out_width_ = 0;
    vp_out_height_ = 0;
    return true;
}

VideoRect D3D11VideoRenderer::current_video_rect() const {
    const SIZE canvas = window_size_.load();
    const SIZE content = content_size_.load();
    return compute_video_rect(canvas.cx, canvas.cy, content.cx, content.cy, scale_mode());
}

bool D3D11VideoRenderer::create_device_and_swapchain(HWND hwnd, int width, int height) {
    D3D_FEATURE_LEVEL levels[] = {
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
    };
    UINT flags = D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT;
    HRESULT hr = D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, flags,
                                   levels, ARRAYSIZE(levels), D3D11_SDK_VERSION,
                                   &device_, nullptr, &context_);
    if (FAILED(hr)) {
        hr = D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_WARP, nullptr, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                               levels, ARRAYSIZE(levels), D3D11_SDK_VERSION,
                               &device_, nullptr, &context_);
        if (FAILED(hr)) {
            return false;
        }
    }

    ComPtr<ID3D10Multithread> mt;
    if (SUCCEEDED(device_.As(&mt))) {
        mt->SetMultithreadProtected(TRUE);
    }

    device_.As(&video_device_);
    context_.As(&video_context_);

    ComPtr<IDXGIDevice> dxgi_device;
    if (FAILED(device_.As(&dxgi_device))) {
        return false;
    }
    ComPtr<IDXGIAdapter> adapter;
    if (FAILED(dxgi_device->GetAdapter(&adapter))) {
        return false;
    }
    ComPtr<IDXGIFactory2> factory;
    if (FAILED(adapter->GetParent(IID_PPV_ARGS(&factory)))) {
        return false;
    }

    DXGI_SWAP_CHAIN_DESC1 desc{};
    desc.Width = static_cast<UINT>(std::max(1, width));
    desc.Height = static_cast<UINT>(std::max(1, height));
    desc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    desc.SampleDesc.Count = 1;
    desc.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    desc.BufferCount = 2;
    desc.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
    desc.Scaling = DXGI_SCALING_STRETCH;
    desc.AlphaMode = DXGI_ALPHA_MODE_IGNORE;

    hr = factory->CreateSwapChainForHwnd(device_.Get(), hwnd, &desc, nullptr, nullptr, &swapchain_);
    if (FAILED(hr)) {
        desc.SwapEffect = DXGI_SWAP_EFFECT_DISCARD;
        hr = factory->CreateSwapChainForHwnd(device_.Get(), hwnd, &desc, nullptr, nullptr, &swapchain_);
        if (FAILED(hr)) {
            return false;
        }
    }
    factory->MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);

    if (SUCCEEDED(MFCreateDXGIDeviceManager(&dxgi_reset_token_, &dxgi_manager_))) {
        dxgi_manager_->ResetDevice(device_.Get(), dxgi_reset_token_);
    }
    return true;
}

bool D3D11VideoRenderer::create_video_processor(int in_width, int in_height, int out_width, int out_height) {
    if (!video_device_ || !video_context_ || !swapchain_) {
        return false;
    }
    if (vp_ && vp_output_view_ && vp_in_width_ == in_width && vp_in_height_ == in_height &&
        vp_out_width_ == out_width && vp_out_height_ == out_height) {
        return true;
    }
    vp_output_view_.Reset();
    vp_.Reset();
    vp_enum_.Reset();

    D3D11_VIDEO_PROCESSOR_CONTENT_DESC content{};
    content.InputFrameFormat = D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE;
    content.InputWidth = static_cast<UINT>(std::max(1, in_width));
    content.InputHeight = static_cast<UINT>(std::max(1, in_height));
    content.OutputWidth = static_cast<UINT>(std::max(1, out_width));
    content.OutputHeight = static_cast<UINT>(std::max(1, out_height));
    content.Usage = D3D11_VIDEO_USAGE_PLAYBACK_NORMAL;

    if (FAILED(video_device_->CreateVideoProcessorEnumerator(&content, &vp_enum_))) {
        return false;
    }
    if (FAILED(video_device_->CreateVideoProcessor(vp_enum_.Get(), 0, &vp_))) {
        return false;
    }

    ComPtr<ID3D11Texture2D> backbuffer;
    if (FAILED(swapchain_->GetBuffer(0, IID_PPV_ARGS(&backbuffer)))) {
        return false;
    }
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC out_desc{};
    out_desc.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
    out_desc.Texture2D.MipSlice = 0;
    if (FAILED(video_device_->CreateVideoProcessorOutputView(backbuffer.Get(), vp_enum_.Get(),
                                                             &out_desc, &vp_output_view_))) {
        return false;
    }
    vp_in_width_ = in_width;
    vp_in_height_ = in_height;
    vp_out_width_ = out_width;
    vp_out_height_ = out_height;
    return true;
}

bool D3D11VideoRenderer::create_decoder(int video_format, int width, int height, int fps,
                                        bool software_only) {
    (void)width;
    (void)height;
    (void)fps;
    MFT_REGISTER_TYPE_INFO in_info{MFMediaType_Video, codec_subtype(video_format)};
    UINT32 count = 0;
    IMFActivate** activates = nullptr;

    // Prefer hardware/async decoders first, or synchronous software decoders when recovering
    // from repeated hardware/async decoder failures.
    const UINT32 flags = software_only
                             ? (MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER)
                             : (MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SYNCMFT |
                                MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER);
    HRESULT hr = MFTEnumEx(MFT_CATEGORY_VIDEO_DECODER, flags, &in_info, nullptr, &activates, &count);
    if (FAILED(hr) || count == 0) {
        return false;
    }

    bool ok = false;
    for (UINT32 i = 0; i < count && !ok; ++i) {
        ComPtr<IMFTransform> candidate;
        if (FAILED(activates[i]->ActivateObject(IID_PPV_ARGS(&candidate)))) {
            continue;
        }
        bool is_async = false;
        bool unlock_ok = true;
        ComPtr<IMFAttributes> attrs;
        if (SUCCEEDED(candidate->GetAttributes(&attrs))) {
            UINT32 async_flag = 0;
            if (SUCCEEDED(attrs->GetUINT32(MF_TRANSFORM_ASYNC, &async_flag)) && async_flag != 0) {
                if (FAILED(attrs->SetUINT32(MF_TRANSFORM_ASYNC_UNLOCK, TRUE))) {
                    unlock_ok = false;
                } else {
                    is_async = true;
                }
            }
            attrs->SetUINT32(CODECAPI_AVLowLatencyMode, TRUE);
        }
        if (!unlock_ok) {
            shutdown_mft_instance(candidate.Get(), activates[i]);
            continue;
        }

        ComPtr<IMFMediaEventGenerator> event_gen;
        ComPtr<IMFShutdown> shutdown_iface;
        if (is_async) {
            if (FAILED(candidate.As(&event_gen))) {
                shutdown_mft_instance(candidate.Get(), activates[i]);
                continue;
            }
            candidate.As(&shutdown_iface);
        }

        bool hw_enabled = false;
        if (!software_only && dxgi_manager_) {
            if (SUCCEEDED(candidate->ProcessMessage(
                    MFT_MESSAGE_SET_D3D_MANAGER,
                    reinterpret_cast<ULONG_PTR>(dxgi_manager_.Get())))) {
                hw_enabled = true;
            }
        }

        DWORD in_count = 0, out_count = 0;
        if (FAILED(candidate->GetStreamCount(&in_count, &out_count)) || in_count == 0 || out_count == 0) {
            shutdown_mft_instance(candidate.Get(), activates[i]);
            continue;
        }
        DWORD in_id = 0, out_id = 0;
        if (FAILED(candidate->GetStreamIDs(1, &in_id, 1, &out_id))) {
            in_id = 0;
            out_id = 0;
        }

        decoder_ = candidate;
        input_stream_id_ = in_id;
        output_stream_id_ = out_id;
        hw_decoder_ = hw_enabled;

        if (configure_decoder_types(hw_enabled)) {
            decoder_event_gen_ = event_gen;
            decoder_shutdown_ = shutdown_iface;
            is_async_.store(is_async, std::memory_order_release);
            decoder_->ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            decoder_->ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
            if (is_async) {
                async_event_thread_ =
                    std::thread(&D3D11VideoRenderer::async_event_loop, this, decoder_event_gen_);
            }
            ok = true;
        } else {
            decoder_.Reset();
            decoder_event_gen_.Reset();
            decoder_shutdown_.Reset();
            is_async_.store(false, std::memory_order_release);
            shutdown_mft_instance(candidate.Get(), activates[i]);
        }
    }

    for (UINT32 i = 0; i < count; ++i) {
        activates[i]->Release();
    }
    CoTaskMemFree(activates);
    return ok;
}

bool D3D11VideoRenderer::configure_decoder_types(bool hw_enabled) {
    (void)hw_enabled;
    ComPtr<IMFMediaType> input_type;
    if (FAILED(MFCreateMediaType(&input_type))) {
        return false;
    }
    input_type->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video);
    input_type->SetGUID(MF_MT_SUBTYPE, codec_subtype(video_format_));
    MFSetAttributeSize(input_type.Get(), MF_MT_FRAME_SIZE, stream_width_, stream_height_);
    MFSetAttributeRatio(input_type.Get(), MF_MT_FRAME_RATE, stream_fps_, 1);
    input_type->SetUINT32(MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive);
    if (FAILED(decoder_->SetInputType(input_stream_id_, input_type.Get(), 0))) {
        return false;
    }
    return configure_output_type();
}

bool D3D11VideoRenderer::configure_output_type() {
    for (DWORD i = 0;; ++i) {
        ComPtr<IMFMediaType> out_type;
        HRESULT hr = decoder_->GetOutputAvailableType(output_stream_id_, i, &out_type);
        if (hr == MF_E_NO_MORE_TYPES || FAILED(hr)) {
            return false;
        }
        GUID subtype{};
        if (FAILED(out_type->GetGUID(MF_MT_SUBTYPE, &subtype))) {
            continue;
        }
        if (subtype != MFVideoFormat_NV12) {
            continue;
        }
        if (SUCCEEDED(decoder_->SetOutputType(output_stream_id_, out_type.Get(), 0))) {
            UINT32 w = 0, h = 0;
            if (SUCCEEDED(MFGetAttributeSize(out_type.Get(), MF_MT_FRAME_SIZE, &w, &h)) && w > 0 && h > 0) {
                decoded_width_ = static_cast<int>(w);
                decoded_height_ = static_cast<int>(h);
            }
            UINT32 stride = 0;
            if (SUCCEEDED(out_type->GetUINT32(MF_MT_DEFAULT_STRIDE, &stride)) && stride > 0) {
                decoded_stride_ = static_cast<int>(stride);
            } else {
                decoded_stride_ = decoded_width_;
            }
            if (SUCCEEDED(decoder_->GetOutputStreamInfo(output_stream_id_, &output_info_))) {
                decoder_provides_samples_ =
                    (output_info_.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES |
                                             MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES)) != 0;
            }
            return true;
        }
    }
}

int D3D11VideoRenderer::input_failed() {
    if (++consecutive_input_failures_ < 3) return DR_NEED_IDR;
    consecutive_input_failures_ = 0;
    return recover_decoder() ? DR_NEED_IDR : DR_OK;
}

int D3D11VideoRenderer::submit_frame(const uint8_t* data, size_t size, int64_t pts_hns, bool is_idr) {
    if (!data || size == 0 || shutting_down_.load(std::memory_order_acquire) ||
        fatal_error_.load(std::memory_order_acquire)) {
        return DR_OK;
    }
    {
        std::lock_guard<std::mutex> s_lock(stats_mutex_);
        stats_bytes_in_window_ += static_cast<uint64_t>(size);
    }

    ComPtr<IMFMediaBuffer> buffer;
    if (FAILED(MFCreateMemoryBuffer(static_cast<DWORD>(size), &buffer))) {
        return DR_OK;
    }
    BYTE* dst = nullptr;
    if (FAILED(buffer->Lock(&dst, nullptr, nullptr))) {
        return DR_OK;
    }
    std::memcpy(dst, data, size);
    buffer->Unlock();
    buffer->SetCurrentLength(static_cast<DWORD>(size));

    ComPtr<IMFSample> sample;
    if (FAILED(MFCreateSample(&sample))) {
        return DR_OK;
    }
    sample->AddBuffer(buffer.Get());
    sample->SetSampleTime(pts_hns);
    if (is_idr) {
        sample->SetUINT32(MFSampleExtension_CleanPoint, TRUE);
    }

    if (is_async_.load(std::memory_order_acquire)) {
        bool needs_recovery = false;
        bool can_submit = false;
        {
            std::unique_lock<std::mutex> a_lock(async_mutex_);
            const bool ready = async_cv_.wait_for(
                a_lock, std::chrono::milliseconds(250), [&] {
                    return need_input_count_ > 0 ||
                           async_stopping_.load(std::memory_order_acquire) ||
                           async_error_;
                });
            if (shutting_down_.load(std::memory_order_acquire) ||
                async_stopping_.load(std::memory_order_acquire)) {
                return DR_OK;
            }
            if (async_error_) {
                needs_recovery = true;
            } else if (ready && need_input_count_ > 0) {
                --need_input_count_;
                can_submit = true;
            }
        }
        if (needs_recovery) {
            return recover_decoder() ? DR_NEED_IDR : DR_OK;
        }

        if (!can_submit) return input_failed();

        HRESULT hr;
        {
            std::lock_guard<std::mutex> lock(mutex_);
            if (!decoder_ || async_stopping_.load(std::memory_order_acquire)) return DR_OK;
            hr = decoder_->ProcessInput(input_stream_id_, sample.Get(), 0);
        }
        if (FAILED(hr)) return input_failed();
        consecutive_input_failures_ = 0;
        return DR_OK;
    }

    bool sync_output_failed = false;
    bool sync_input_failed = false;
    {
        std::lock_guard<std::mutex> lock(mutex_);
        if (!decoder_) {
            return DR_OK;
        }

        HRESULT hr = decoder_->ProcessInput(input_stream_id_, sample.Get(), 0);
        if (hr == MF_E_NOTACCEPTING) {
            if (!drain_and_render()) {
                sync_output_failed = true;
            } else {
                hr = decoder_->ProcessInput(input_stream_id_, sample.Get(), 0);
            }
        }
        if (!sync_output_failed) {
            if (FAILED(hr)) {
                sync_input_failed = true;
            } else if (!drain_and_render()) {
                sync_output_failed = true;
            }
        }
    }
    if (sync_input_failed) return input_failed();
    consecutive_input_failures_ = 0;
    if (sync_output_failed) {
        return recover_decoder() ? DR_NEED_IDR : DR_OK;
    }
    return DR_OK;
}

void D3D11VideoRenderer::async_event_loop(ComPtr<IMFMediaEventGenerator> event_gen) {
    const HRESULT co_hr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    while (!async_stopping_.load(std::memory_order_acquire)) {
        ComPtr<IMFMediaEvent> event;
        const HRESULT hr = event_gen->GetEvent(0, &event);
        if (FAILED(hr) || !event) {
            if (!async_stopping_.load(std::memory_order_acquire)) {
                {
                    std::lock_guard<std::mutex> a_lock(async_mutex_);
                    async_error_ = true;
                }
                async_cv_.notify_all();
            }
            break;
        }
        MediaEventType type = MEUnknown;
        if (FAILED(event->GetType(&type))) {
            continue;
        }
        switch (type) {
            case METransformNeedInput: {
                {
                    std::lock_guard<std::mutex> a_lock(async_mutex_);
                    ++need_input_count_;
                }
                async_cv_.notify_one();
                break;
            }
            case METransformHaveOutput: {
                OutputResult out_res = OutputResult::GotFrame;
                {
                    std::lock_guard<std::mutex> lock(mutex_);
                    if (!async_stopping_.load(std::memory_order_acquire) && decoder_) {
                        out_res = process_one_output_locked();
                    }
                }
                if (out_res == OutputResult::Error &&
                    !async_stopping_.load(std::memory_order_acquire)) {
                    {
                        std::lock_guard<std::mutex> a_lock(async_mutex_);
                        async_error_ = true;
                    }
                    async_cv_.notify_all();
                    if (SUCCEEDED(co_hr)) {
                        CoUninitialize();
                    }
                    return;
                }
                break;
            }
            case MEError: {
                {
                    std::lock_guard<std::mutex> a_lock(async_mutex_);
                    async_error_ = true;
                }
                async_cv_.notify_all();
                if (SUCCEEDED(co_hr)) {
                    CoUninitialize();
                }
                return;
            }
            case METransformDrainComplete:
                if (async_stopping_.load(std::memory_order_acquire)) {
                    if (SUCCEEDED(co_hr)) {
                        CoUninitialize();
                    }
                    return;
                }
                break;
            default:
                break;
        }
    }
    if (SUCCEEDED(co_hr)) {
        CoUninitialize();
    }
}

D3D11VideoRenderer::OutputResult D3D11VideoRenderer::process_one_output_locked() {
    MFT_OUTPUT_DATA_BUFFER out{};
    out.dwStreamID = output_stream_id_;
    ComPtr<IMFSample> alloc_sample;
    if (!decoder_provides_samples_) {
        if (FAILED(MFCreateSample(&alloc_sample))) {
            return OutputResult::Error;
        }
        DWORD buf_size = std::max<DWORD>(
            output_info_.cbSize,
            static_cast<DWORD>(decoded_stride_ * decoded_height_ * 3 / 2));
        ComPtr<IMFMediaBuffer> buf;
        if (FAILED(MFCreateMemoryBuffer(buf_size, &buf))) {
            return OutputResult::Error;
        }
        alloc_sample->AddBuffer(buf.Get());
        out.pSample = alloc_sample.Get();
    }

    DWORD status = 0;
    HRESULT hr = decoder_->ProcessOutput(0, 1, &out, &status);
    if (out.pEvents) {
        out.pEvents->Release();
        out.pEvents = nullptr;
    }
    if (hr == MF_E_TRANSFORM_NEED_MORE_INPUT) {
        return OutputResult::NeedMoreInput;
    }
    if (hr == MF_E_TRANSFORM_STREAM_CHANGE) {
        return configure_output_type() ? OutputResult::StreamChange : OutputResult::Error;
    }
    if (FAILED(hr)) {
        if (decoder_provides_samples_ && out.pSample) {
            out.pSample->Release();
        }
        return OutputResult::Error;
    }

    ComPtr<IMFSample> produced;
    if (decoder_provides_samples_) {
        produced.Attach(out.pSample);
    } else {
        produced = alloc_sample;
    }
    if (!produced) {
        return OutputResult::Error;
    }

    ComPtr<IMFMediaBuffer> media_buf;
    if (FAILED(produced->GetBufferByIndex(0, &media_buf))) {
        return OutputResult::Error;
    }
    bool rendered = false;
    ComPtr<IMFDXGIBuffer> dxgi_buf;
    if (SUCCEEDED(media_buf.As(&dxgi_buf))) {
        ComPtr<ID3D11Texture2D> tex;
        UINT subresource = 0;
        if (SUCCEEDED(dxgi_buf->GetResource(IID_PPV_ARGS(&tex))) &&
            SUCCEEDED(dxgi_buf->GetSubresourceIndex(&subresource))) {
            D3D11_TEXTURE2D_DESC td{};
            tex->GetDesc(&td);
            rendered = render_texture(tex.Get(), subresource,
                           std::min<int>(stream_width_, static_cast<int>(td.Width)),
                           std::min<int>(stream_height_, static_cast<int>(td.Height)));
        }
    } else {
        BYTE* ptr = nullptr;
        DWORD len = 0;
        if (SUCCEEDED(media_buf->Lock(&ptr, nullptr, &len))) {
            rendered = upload_nv12_and_render(ptr, len, decoded_width_, decoded_height_, decoded_stride_);
            media_buf->Unlock();
        }
    }
    return rendered ? OutputResult::GotFrame : OutputResult::Error;
}

bool D3D11VideoRenderer::drain_and_render() {
    for (int iter = 0; iter < 8; ++iter) {
        const OutputResult res = process_one_output_locked();
        if (res == OutputResult::NeedMoreInput) {
            return true;
        }
        if (res == OutputResult::Error) {
            return false;
        }
    }
    return true;
}

bool D3D11VideoRenderer::upload_nv12_and_render(const uint8_t* src, DWORD len,
                                                int src_width, int src_height, int stride) {
    if (!device_ || !context_ || !src || src_width <= 0 || src_height <= 0 || stride < src_width) {
        return false;
    }
    const size_t min_bytes = static_cast<size_t>(stride) * static_cast<size_t>(src_height) * 3 / 2;
    if (len < min_bytes) {
        return false;
    }
    if (!staging_nv12_ || staging_width_ != src_width || staging_height_ != src_height) {
        staging_nv12_.Reset();
        D3D11_TEXTURE2D_DESC desc{};
        desc.Width = static_cast<UINT>(src_width);
        desc.Height = static_cast<UINT>(src_height);
        desc.MipLevels = 1;
        desc.ArraySize = 1;
        desc.Format = DXGI_FORMAT_NV12;
        desc.SampleDesc.Count = 1;
        desc.Usage = D3D11_USAGE_DYNAMIC;
        desc.BindFlags = D3D11_BIND_DECODER;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_WRITE;
        if (FAILED(device_->CreateTexture2D(&desc, nullptr, &staging_nv12_))) {
            desc.BindFlags = D3D11_BIND_SHADER_RESOURCE;
            if (FAILED(device_->CreateTexture2D(&desc, nullptr, &staging_nv12_))) {
                return false;
            }
        }
        staging_width_ = src_width;
        staging_height_ = src_height;
    }

    D3D11_MAPPED_SUBRESOURCE mapped{};
    if (FAILED(context_->Map(staging_nv12_.Get(), 0, D3D11_MAP_WRITE_DISCARD, 0, &mapped))) {
        return false;
    }
    const int uv_rows = src_height / 2;
    for (int y = 0; y < src_height; ++y) {
        std::memcpy(static_cast<uint8_t*>(mapped.pData) + y * mapped.RowPitch,
                    src + y * stride, static_cast<size_t>(src_width));
    }
    const uint8_t* src_uv = src + static_cast<size_t>(stride) * static_cast<size_t>(src_height);
    uint8_t* dst_uv = static_cast<uint8_t*>(mapped.pData) +
                      static_cast<size_t>(mapped.RowPitch) * static_cast<size_t>(src_height);
    for (int y = 0; y < uv_rows; ++y) {
        std::memcpy(dst_uv + y * mapped.RowPitch,
                    src_uv + y * stride, static_cast<size_t>(src_width));
    }
    context_->Unmap(staging_nv12_.Get(), 0);
    return render_texture(staging_nv12_.Get(), 0,
                          std::min(stream_width_, src_width),
                          std::min(stream_height_, src_height));
}

bool D3D11VideoRenderer::render_texture(ID3D11Texture2D* tex, UINT subresource_index,
                                        int src_width, int src_height) {
    if (!tex || !apply_pending_resize() || !create_video_processor(src_width, src_height, client_width_, client_height_)) {
        return false;
    }
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC in_desc{};
    in_desc.ViewDimension = D3D11_VPIV_DIMENSION_TEXTURE2D;
    in_desc.Texture2D.ArraySlice = subresource_index;
    in_desc.Texture2D.MipSlice = 0;
    ComPtr<ID3D11VideoProcessorInputView> in_view;
    if (FAILED(video_device_->CreateVideoProcessorInputView(tex, vp_enum_.Get(), &in_desc, &in_view))) {
        return false;
    }

    const VideoRect dst = compute_video_rect(
        client_width_, client_height_, stream_width_, stream_height_, scale_mode());
    RECT src_rect{0, 0, src_width, src_height};
    RECT dst_rect{dst.left, dst.top, dst.left + dst.width, dst.top + dst.height};
    D3D11_VIDEO_COLOR bg{};
    bg.RGBA = {0.04f, 0.04f, 0.06f, 1.0f};
    video_context_->VideoProcessorSetOutputBackgroundColor(vp_.Get(), FALSE, &bg);
    video_context_->VideoProcessorSetStreamSourceRect(vp_.Get(), 0, TRUE, &src_rect);
    video_context_->VideoProcessorSetStreamDestRect(vp_.Get(), 0, TRUE, &dst_rect);

    D3D11_VIDEO_PROCESSOR_STREAM stream{};
    stream.Enable = TRUE;
    stream.pInputSurface = in_view.Get();
    if (FAILED(video_context_->VideoProcessorBlt(vp_.Get(), vp_output_view_.Get(), 0, 1, &stream))) {
        return false;
    }
    // Snapshot clean video frame before drawing D2D UI so hover/menu redraws stay crisp on static desktops.
    ComPtr<ID3D11Texture2D> backbuffer;
    if (SUCCEEDED(swapchain_->GetBuffer(0, IID_PPV_ARGS(&backbuffer)))) {
        if (!last_frame_copy_) {
            D3D11_TEXTURE2D_DESC bb_desc{};
            backbuffer->GetDesc(&bb_desc);
            bb_desc.BindFlags = 0;
            bb_desc.MiscFlags = 0;
            bb_desc.Usage = D3D11_USAGE_DEFAULT;
            bb_desc.CPUAccessFlags = 0;
            device_->CreateTexture2D(&bb_desc, nullptr, &last_frame_copy_);
        }
        if (last_frame_copy_) {
            context_->CopyResource(last_frame_copy_.Get(), backbuffer.Get());
            has_last_frame_ = true;
        }
    }
    draw_overlay_locked();

    const HRESULT present = swapchain_->Present(0, 0);
    if (FAILED(present)) return false;
    if (present == DXGI_STATUS_OCCLUDED) return true;
    recovery_attempts_.store(0, std::memory_order_release);
    record_rendered_frame_locked();

    if (!first_frame_emitted_.exchange(true, std::memory_order_acq_rel) && on_first_frame_) {
        on_first_frame_();
    }
    return true;
}
