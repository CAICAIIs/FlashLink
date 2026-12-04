#define NOMINMAX
#include <windows.h>
#include <shobjidl.h>
#include <tlhelp32.h>
#include <mfapi.h>
#include <mfidl.h>
#include <mfreadwrite.h>
#include <wrl/client.h>
#include <algorithm>
#include <cwchar>
#include <vector>

using Microsoft::WRL::ComPtr;

struct Apartment {
    HRESULT status = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    ~Apartment() { if (SUCCEEDED(status)) CoUninitialize(); }
};

// Return the primary monitor's image (1) or its COLORREF (2). A failed lookup
// is distinct from a successfully queried monitor with a solid background.
extern "C" int fl_primary_wallpaper(wchar_t* path, DWORD capacity, DWORD* color) {
    Apartment apartment;
    ComPtr<IDesktopWallpaper> desktop;
    if (FAILED(apartment.status) || FAILED(CoCreateInstance(CLSID_DesktopWallpaper, nullptr,
            CLSCTX_ALL, IID_PPV_ARGS(&desktop)))) return 0;
    UINT count = 0;
    if (FAILED(desktop->GetMonitorDevicePathCount(&count))) return 0;
    for (UINT i = 0; i < count; ++i) {
        PWSTR id = nullptr;
        if (FAILED(desktop->GetMonitorDevicePathAt(i, &id))) continue;
        RECT bounds{};
        // The primary monitor starts at the desktop origin regardless of DPI
        // virtualization. Reject empty rectangles for detached monitors.
        bool primary = desktop->GetMonitorRECT(id, &bounds) == S_OK &&
            bounds.left == 0 && bounds.top == 0 && bounds.right > 0 && bounds.bottom > 0;
        PWSTR image = nullptr;
        HRESULT result = primary ? desktop->GetWallpaper(id, &image) : E_FAIL;
        CoTaskMemFree(id);
        if (result != S_OK) { CoTaskMemFree(image); continue; }
        int kind = 0;
        if (!image || !*image) {
            if (SUCCEEDED(desktop->GetBackgroundColor(color))) kind = 2;
        } else if (wcslen(image) < capacity) {
            wcscpy_s(path, capacity, image);
            kind = 1;
        }
        CoTaskMemFree(image);
        return kind;
    }
    return 0;
}

// Use an already running provider in this login session. Never launch a
// user-writable helper from an elevated host or for a different desktop user.
static std::vector<BYTE> token_user(HANDLE token) {
    DWORD length = 0;
    GetTokenInformation(token, TokenUser, nullptr, 0, &length);
    std::vector<BYTE> data(length);
    if (!length || !GetTokenInformation(token, TokenUser, data.data(), length, &length)) data.clear();
    return data;
}

extern "C" int fl_wallpaper_provider(wchar_t* path, DWORD capacity) {
    // TokenIsElevated is also true for an unfiltered administrator token.
    HANDLE token = nullptr;
    TOKEN_ELEVATION elevation{};
    DWORD size = 0;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token)) return 0;
    BOOL ok = GetTokenInformation(token, TokenElevation, &elevation, sizeof(elevation), &size);
    auto current_user = token_user(token);
    CloseHandle(token);
    if (!ok || elevation.TokenIsElevated || current_user.empty()) return 0;

    DWORD session = 0;
    if (!ProcessIdToSessionId(GetCurrentProcessId(), &session)) return 0;
    HANDLE snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if (snapshot == INVALID_HANDLE_VALUE) return 0;
    PROCESSENTRY32W entry{};
    entry.dwSize = sizeof(entry);
    int kind = 0;
    for (BOOL more = Process32FirstW(snapshot, &entry); more; more = Process32NextW(snapshot, &entry)) {
        bool we = !_wcsicmp(entry.szExeFile, L"wallpaper64.exe") || !_wcsicmp(entry.szExeFile, L"wallpaper32.exe");
        bool lively = !_wcsicmp(entry.szExeFile, L"Lively.exe");
        if (!we && !lively) continue;
        DWORD pid_session = 0;
        if (!ProcessIdToSessionId(entry.th32ProcessID, &pid_session) || pid_session != session) continue;
        HANDLE process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, entry.th32ProcessID);
        if (!process) continue;
        DWORD len = capacity;
        ok = FALSE;
        if (OpenProcessToken(process, TOKEN_QUERY, &token)) {
            auto owner = token_user(token);
            CloseHandle(token);
            if (!owner.empty() && EqualSid(reinterpret_cast<TOKEN_USER*>(owner.data())->User.Sid,
                                          reinterpret_cast<TOKEN_USER*>(current_user.data())->User.Sid))
                ok = QueryFullProcessImageNameW(process, 0, path, &len);
        }
        CloseHandle(process);
        if (ok) { kind = we ? 1 : 2; break; }
    }
    CloseHandle(snapshot);
    return kind;
}

using Frame = void (*)(void*, const BYTE*, UINT32, UINT32);

// System32 dynamic loading keeps the host usable on Windows N without the
// optional Media Feature Pack. Only video previews need Media Foundation.
struct Library {
    HMODULE handle;
    explicit Library(const wchar_t* name) : handle(LoadLibraryExW(name, nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32)) {}
    ~Library() { if (handle) FreeLibrary(handle); }
    template<typename T> T proc(const char* name) {
        return handle ? reinterpret_cast<T>(GetProcAddress(handle, name)) : nullptr;
    }
};

static void sample_video(const wchar_t* path, Frame frame, void* context, Library& platform, Library& reader_lib) {
    auto create_attributes = platform.proc<decltype(&MFCreateAttributes)>("MFCreateAttributes");
    auto create_type = platform.proc<decltype(&MFCreateMediaType)>("MFCreateMediaType");
    auto create_file = platform.proc<decltype(&MFCreateFile)>("MFCreateFile");
    auto open = reader_lib.proc<decltype(&MFCreateSourceReaderFromByteStream)>("MFCreateSourceReaderFromByteStream");
    if (!create_attributes || !create_type || !create_file || !open) return;
    ComPtr<IMFAttributes> attrs;
    ComPtr<IMFSourceReader> reader;
    if (FAILED(create_attributes(&attrs, 2))) return;
    attrs->SetUINT32(MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, TRUE);
    attrs->SetUINT32(MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, TRUE);
    // The project adapter canonicalizes paths (including the Win32 extended-
    // length prefix). Open a local file, since the URL parser treats '?' specially.
    ComPtr<IMFByteStream> file;
    if (FAILED(create_file(MF_ACCESSMODE_READ, MF_OPENMODE_FAIL_IF_NOT_EXIST, MF_FILEFLAGS_NONE, path, &file)) ||
        FAILED(open(file.Get(), attrs.Get(), &reader))) return;
    const DWORD video = MF_SOURCE_READER_FIRST_VIDEO_STREAM;
    if (FAILED(reader->SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS, FALSE)) ||
        FAILED(reader->SetStreamSelection(video, TRUE))) return;
    ComPtr<IMFMediaType> native;
    UINT32 width = 0, height = 0;
    if (FAILED(reader->GetNativeMediaType(video, 0, &native)) ||
        FAILED(MFGetAttributeSize(native.Get(), MF_MT_FRAME_SIZE, &width, &height)) ||
        !width || !height || width > 8192 || height > 8192) return;
    UINT32 edge = std::max(width, height);
    if (edge > 256) {
        width = std::max(2U, (width * 256 / edge) & ~1U);
        height = std::max(2U, (height * 256 / edge) & ~1U);
    }
    ComPtr<IMFMediaType> type;
    if (FAILED(create_type(&type))) return;
    type->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video);
    type->SetGUID(MF_MT_SUBTYPE, MFVideoFormat_RGB32);
    MFSetAttributeSize(type.Get(), MF_MT_FRAME_SIZE, width, height);
    if (FAILED(reader->SetCurrentMediaType(video, nullptr, type.Get()))) return;
    ComPtr<IMFMediaType> negotiated;
    UINT32 actual_w = 0, actual_h = 0;
    GUID subtype{};
    if (FAILED(reader->GetCurrentMediaType(video, &negotiated)) ||
        FAILED(negotiated->GetGUID(MF_MT_SUBTYPE, &subtype)) || subtype != MFVideoFormat_RGB32 ||
        FAILED(MFGetAttributeSize(negotiated.Get(), MF_MT_FRAME_SIZE, &actual_w, &actual_h)) ||
        actual_w != width || actual_h != height) return;
    constexpr LONGLONG interval = 1250000; // 8 fps in 100 ns units
    LONGLONG next = -1;
    int emitted = 0;
    ULONGLONG deadline = GetTickCount64() + 5000;
    std::vector<BYTE> rgb(width * height * 3);
    for (int reads = 0; reads < 360 && emitted < 20 && GetTickCount64() < deadline; ++reads) {
        DWORD flags = 0;
        LONGLONG time = 0;
        ComPtr<IMFSample> sample;
        if (FAILED(reader->ReadSample(video, 0, nullptr, &flags, &time, &sample)) ||
            (flags & (MF_SOURCE_READERF_ERROR | MF_SOURCE_READERF_ENDOFSTREAM |
                      MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED))) break;
        if (!sample || (emitted && time < next)) continue;
        ComPtr<IMFMediaBuffer> buffer;
        ComPtr<IMF2DBuffer> surface;
        if (FAILED(sample->GetBufferByIndex(0, &buffer)) || FAILED(buffer.As(&surface))) break;
        BYTE* row = nullptr;
        LONG pitch = 0;
        if (FAILED(surface->Lock2D(&row, &pitch))) break;
        if (std::abs(pitch) < static_cast<LONG>(4 * width)) { surface->Unlock2D(); break; }
        for (UINT32 y = 0; y < height; ++y) {
            for (UINT32 x = 0; x < width; ++x) {
                auto* dst = &rgb[(y * width + x) * 3];
                dst[0] = row[4*x+2]; dst[1] = row[4*x+1]; dst[2] = row[4*x];
            }
            row += pitch;
        }
        surface->Unlock2D();
        frame(context, rgb.data(), width, height);
        ++emitted;
        next = time + interval;
    }
}

extern "C" void fl_wallpaper_video(const wchar_t* path, Frame frame, void* context) {
    Apartment apartment;
    if (FAILED(apartment.status)) return;
    Library platform(L"mfplat.dll"), reader(L"mfreadwrite.dll");
    auto start = platform.proc<decltype(&MFStartup)>("MFStartup");
    auto stop = platform.proc<decltype(&MFShutdown)>("MFShutdown");
    if (!start || !stop || FAILED(start(MF_VERSION, MFSTARTUP_LITE))) return;
    sample_video(path, frame, context, platform, reader);
    stop();
}
