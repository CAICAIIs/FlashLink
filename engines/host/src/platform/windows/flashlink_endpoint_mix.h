// Included by Windows audio.cpp inside platf::audio. Older Windows versions
// expose one loopback client per render endpoint. Align their packets using the
// shared QPC clock so an idle or slower device cannot hold up another output.
class endpoint_mix_t final: public mic_t {
  struct input_t {
    std::wstring id;
    audio_client_t client;
    audio_capture_t capture;
    loopback_packet_clock_t clock {SAMPLE_RATE};
    std::uint32_t native_rate = 0;
    std::optional<UINT64> next_position;
    bool present = true;

    HRESULT drain(loopback_timeline_t &timeline, std::int64_t cursor, std::int64_t now) {
      for (;;) {
        BYTE *data = nullptr;
        UINT32 frames = 0;
        DWORD flags = 0;
        UINT64 position = 0, qpc = 0;
        auto hr = capture->GetBuffer(&data, &frames, &flags, &position, &qpc);
        if (hr == AUDCLNT_S_BUFFER_EMPTY || FAILED(hr)) {
          return hr;
        }
        // GetBuffer reports the first frame using the same 100 ns QPC units
        // on every endpoint. Device positions instead have separate origins.
        auto start = static_cast<std::int64_t>(std::llround(static_cast<double>(qpc) * SAMPLE_RATE / 10000000.0));
        // Position is in native device frames, while GetBuffer returns frames
        // at the negotiated 48 kHz. Allow for rounding during resampling.
        bool contiguous = next_position && position + 2 >= *next_position && position <= *next_position + 2;
        if (native_rate) {
          next_position = position + (static_cast<UINT64>(native_rate) * frames + SAMPLE_RATE / 2) / SAMPLE_RATE;
        }
        auto span = clock.place(start, frames, cursor, now, !(flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR),
                                flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, contiguous);
        timeline.add(span.mix_from, span.start, frames,
                     flags & AUDCLNT_BUFFERFLAGS_SILENT ? nullptr : reinterpret_cast<const float *>(data), span.duration);
        hr = capture->ReleaseBuffer(frames);
        if (FAILED(hr)) {
          return hr;
        }
      }
    }
  };
  device_enum_t devices;
  std::vector<std::unique_ptr<input_t>> inputs;
  handle_t route;
  const format_t &format;
  loopback_timeline_t timeline;
  const std::int64_t frame_size;
  const bool continuous;
  LARGE_INTEGER frequency {};
  std::int64_t cursor = 0;
  std::int64_t latency_frames = SAMPLE_RATE / 25;
  std::chrono::steady_clock::time_point refresh_at {};

  std::int64_t now_frame() const {
    LARGE_INTEGER counter;
    QueryPerformanceCounter(&counter);
    return static_cast<std::int64_t>(static_cast<double>(counter.QuadPart) * SAMPLE_RATE / frequency.QuadPart);
  }

  HRESULT refresh() {
    collection_t active;
    auto hr = devices->EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE, &active);
    UINT count = 0;
    if (FAILED(hr) || FAILED(hr = active->GetCount(&count))) {
      return hr;
    }
    for (auto &input : inputs) {
      input->present = false;
    }
    for (UINT index = 0; index < count; ++index) {
      device_t device;
      wstring_t id;
      if (FAILED(active->Item(index, &device)) || FAILED(device->GetId(&id))) {
        continue;  // Hot-unplugged between enumeration and lookup.
      }
      auto existing = std::find_if(inputs.begin(), inputs.end(), [&](const auto &input) { return input->id == id.get(); });
      if (existing != inputs.end()) {
        (*existing)->present = true;
        continue;
      }

      auto input = std::make_unique<input_t>();
      input->id = id.get();
      input->client = make_audio_client(device, format, false);
      if (!input->client) {
        continue;
      }
      wave_format_t native_format;
      if (SUCCEEDED(input->client->GetMixFormat(&native_format))) {
        input->native_rate = native_format->nSamplesPerSec;
      }
      hr = input->client->GetService(IID_IAudioCaptureClient, reinterpret_cast<void **>(&input->capture));
      if (SUCCEEDED(hr)) {
        hr = input->client->Start();
      }
      if (FAILED(hr)) {
        BOOST_LOG(warning) << "Couldn't start loopback on " << utf_utils::to_utf8(input->id) << ": 0x" << util::hex(hr).to_string_view();
        continue;
      }
      UINT32 buffer_frames = 0;
      if (SUCCEEDED(input->client->GetBufferSize(&buffer_frames))) {
        latency_frames = std::max(latency_frames, buffer_frames + frame_size);
      }
      inputs.push_back(std::move(input));
    }
    std::erase_if(inputs, [](const auto &input) { return !input->present; });
    timeline.reserve(latency_frames + frame_size + SAMPLE_RATE / 10);
    return S_OK;
  }

public:
  endpoint_mix_t(handle_t route, const format_t &format, std::uint32_t frame_size, bool continuous):
      route(std::move(route)), format(format), timeline(format.channel_count), frame_size(frame_size), continuous(continuous) {}

  bool init() {
    if (!QueryPerformanceFrequency(&frequency) ||
        FAILED(CoCreateInstance(CLSID_MMDeviceEnumerator, nullptr, CLSCTX_ALL, IID_IMMDeviceEnumerator,
                                reinterpret_cast<void **>(&devices))) || FAILED(refresh())) {
      return false;
    }
    refresh_at = std::chrono::steady_clock::now() + 500ms;
    cursor = now_frame() - latency_frames;
    return true;
  }

  capture_e sample(std::vector<float> &out) override {
    if (WaitForSingleObject(route.get(), 0) != WAIT_OBJECT_0) {
      return capture_e::reinit;
    }
    if (std::chrono::steady_clock::now() >= refresh_at) {
      if (FAILED(refresh())) {
        return capture_e::reinit;
      }
      refresh_at = std::chrono::steady_clock::now() + 500ms;
    }
    auto now = now_frame();
    // Drop stale audio after suspend or a long scheduling pause.
    if (now - latency_frames - cursor > SAMPLE_RATE / 10) {
      cursor = now - latency_frames;
    }
    auto limit = cursor + frame_size;
    auto wait = limit + latency_frames - now;
    if (wait > 0) {
      std::this_thread::sleep_for(std::chrono::duration<double>(static_cast<double>(wait) / SAMPLE_RATE));
    }
    now = now_frame();
    std::erase_if(inputs, [&](const auto &input) {
      auto hr = input->drain(timeline, cursor, now);
      if (FAILED(hr)) {
        BOOST_LOG(warning) << "Loopback interrupted on " << utf_utils::to_utf8(input->id) << ": 0x" << util::hex(hr).to_string_view();
      }
      return FAILED(hr);
    });
    bool received = timeline.read(cursor, out);
    cursor = limit;
    if (WaitForSingleObject(route.get(), 0) != WAIT_OBJECT_0) {
      return capture_e::reinit;
    }
    return received || continuous ? capture_e::ok : capture_e::timeout;
  }
};

std::unique_ptr<mic_t> make_endpoint_mix(std::uint32_t sample_rate, std::uint32_t frame_size,
                                         int channels, bool continuous_audio, handle_t route) {
  auto format = std::find_if(formats.begin(), formats.end(), [&](const auto &f) { return f.channel_count == channels; });
  if (sample_rate != SAMPLE_RATE || format == formats.end() || frame_size == 0) {
    return nullptr;
  }
  auto mix = std::make_unique<endpoint_mix_t>(std::move(route), *format, frame_size, continuous_audio);
  return mix->init() ? std::move(mix) : nullptr;
}
