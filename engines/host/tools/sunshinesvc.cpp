/**
 * @file tools/sunshinesvc.cpp
 * @brief Handles launching Sunshine.exe into user sessions as SYSTEM
 */
#define WIN32_LEAN_AND_MEAN
#include <charconv>
#include <cstdio>
#include <atomic>
#include <string>
#include <string_view>
#include <Windows.h>
#include <WtsApi32.h>
#include <sddl.h>

// PROC_THREAD_ATTRIBUTE_JOB_LIST is currently missing from MinGW headers
#ifndef PROC_THREAD_ATTRIBUTE_JOB_LIST
  #define PROC_THREAD_ATTRIBUTE_JOB_LIST ProcThreadAttributeValue(13, FALSE, TRUE, FALSE)
#endif

SERVICE_STATUS_HANDLE service_status_handle;
SERVICE_STATUS service_status;
HANDLE stop_event;
std::atomic<DWORD> owner_session {0xFFFFFFFF};
std::wstring engine_path;

constexpr auto SERVICE_NAME = "FlashLinkStream";

DWORD WINAPI HandlerEx(DWORD dwControl, DWORD dwEventType, LPVOID lpEventData, LPVOID lpContext) {
  switch (dwControl) {
    case SERVICE_CONTROL_INTERROGATE:
      return NO_ERROR;

    case SERVICE_CONTROL_SESSIONCHANGE:
      // End this host lease on the first loss of its interactive session, even if
      // Windows unlocks the same session before the service worker wakes up.
      if (lpEventData && static_cast<WTSSESSION_NOTIFICATION *>(lpEventData)->dwSessionId == owner_session &&
          (dwEventType == WTS_SESSION_LOCK || dwEventType == WTS_SESSION_LOGOFF ||
           dwEventType == WTS_CONSOLE_DISCONNECT || dwEventType == WTS_REMOTE_DISCONNECT)) {
        SetEvent(stop_event);
      }
      return NO_ERROR;

    case SERVICE_CONTROL_PRESHUTDOWN:
      // The system is shutting down
    case SERVICE_CONTROL_STOP:
      // Let SCM know we're stopping in up to 30 seconds
      service_status.dwCurrentState = SERVICE_STOP_PENDING;
      service_status.dwControlsAccepted = 0;
      service_status.dwWaitHint = 30 * 1000;
      SetServiceStatus(service_status_handle, &service_status);

      // Trigger ServiceMain() to start cleanup
      SetEvent(stop_event);
      return NO_ERROR;

    default:
      return ERROR_CALL_NOT_IMPLEMENTED;
  }
}

HANDLE CreateJobObjectForChildProcess() {
  HANDLE job_handle = CreateJobObjectW(nullptr, nullptr);
  if (!job_handle) {
    return nullptr;
  }

  JOBOBJECT_EXTENDED_LIMIT_INFORMATION job_limit_info = {};

  // Kill Sunshine.exe when the final job object handle is closed (which will happen if we terminate unexpectedly).
  // This ensures we don't leave an orphaned Sunshine.exe running with an inherited handle to our log file.
  job_limit_info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

  if (!SetInformationJobObject(job_handle, JobObjectExtendedLimitInformation, &job_limit_info, sizeof(job_limit_info))) {
    CloseHandle(job_handle);
    return nullptr;
  }

  return job_handle;
}

LPPROC_THREAD_ATTRIBUTE_LIST AllocateProcThreadAttributeList(DWORD attribute_count) {
  SIZE_T size;
  InitializeProcThreadAttributeList(nullptr, attribute_count, 0, &size);

  auto list = (LPPROC_THREAD_ATTRIBUTE_LIST) HeapAlloc(GetProcessHeap(), 0, size);
  if (list == nullptr) {
    return nullptr;
  }

  if (!InitializeProcThreadAttributeList(list, attribute_count, 0, &size)) {
    HeapFree(GetProcessHeap(), 0, list);
    return nullptr;
  }

  return list;
}

HANDLE DuplicateTokenForSession(DWORD console_session_id) {
  HANDLE current_token;
  if (!OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE, &current_token)) {
    return nullptr;
  }

  // Duplicate our own LocalSystem token
  HANDLE new_token;
  if (!DuplicateTokenEx(current_token, TOKEN_ALL_ACCESS, nullptr, SecurityImpersonation, TokenPrimary, &new_token)) {
    CloseHandle(current_token);
    return nullptr;
  }

  CloseHandle(current_token);

  // Change the duplicated token to the console session ID
  if (!SetTokenInformation(new_token, TokenSessionId, &console_session_id, sizeof(console_session_id))) {
    CloseHandle(new_token);
    return nullptr;
  }

  return new_token;
}

// StartService takes the host PID, a validated base port and a gamepad flag.
// Engine and profile paths always come from the protected installation.
bool IsUnlockedOwnerSession(DWORD session) {
  if (session == 0 || session != WTSGetActiveConsoleSessionId()) {
    return false;
  }
  wchar_t *raw {};
  DWORD size {};
  if (!WTSQuerySessionInformationW(nullptr, session, WTSSessionInfoEx, &raw, &size)) {
    return false;
  }
  const auto *info = reinterpret_cast<const WTSINFOEXW *>(raw);
  const bool unlocked = size >= sizeof(*info) && info->Level == 1 &&
                        info->Data.WTSInfoExLevel1.SessionState == WTSActive &&
                        info->Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_UNLOCK;
  WTSFreeMemory(raw);
  return unlocked;
}

bool IsEnrolledOwner(HANDLE token, const wchar_t *sid_text) {
  PSID owner {};
  if (!ConvertStringSidToSidW(sid_text, &owner)) {
    return false;
  }
  alignas(TOKEN_USER) BYTE buffer[sizeof(TOKEN_USER) + SECURITY_MAX_SID_SIZE] {};
  DWORD size {};
  const bool matches = GetTokenInformation(token, TokenUser, buffer, sizeof(buffer), &size) &&
                       EqualSid(owner, reinterpret_cast<TOKEN_USER *>(buffer)->User.Sid);
  LocalFree(owner);
  return matches;
}

bool HostOwnsSession(HANDLE host, DWORD session, const wchar_t *sid) {
  HANDLE process_token {}, console_user {};
  if (!OpenProcessToken(host, TOKEN_QUERY, &process_token)) {
    return false;
  }
  const bool matches = IsEnrolledOwner(process_token, sid) && WTSQueryUserToken(session, &console_user) &&
                       IsEnrolledOwner(console_user, sid);
  if (console_user) {
    CloseHandle(console_user);
  }
  CloseHandle(process_token);
  return matches;
}

/**
 * @brief Require the installer configuration and the enrolled identity before starting a stream.
 * The service working directory is the protected installation directory. Missing
 * files must not cause Sunshine to generate a new identity or use its defaults.
 */
bool HasEnrolledProfile() {
  auto attributes = GetFileAttributesW(L"flashlink-config");
  if (attributes == INVALID_FILE_ATTRIBUTES || !(attributes & FILE_ATTRIBUTE_DIRECTORY) ||
      (attributes & FILE_ATTRIBUTE_REPARSE_POINT)) {
    return false;
  }
  for (const auto *name : {L"machine-stream.conf", L"flashlink-config\\host.key", L"flashlink-config\\host.pem",
                           L"flashlink-config\\state.json", L"flashlink-config\\auth.json"}) {
    WIN32_FILE_ATTRIBUTE_DATA file {};
    if (!GetFileAttributesExW(name, GetFileExInfoStandard, &file) ||
        (file.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)) ||
        (!file.nFileSizeHigh && !file.nFileSizeLow)) {
      return false;
    }
  }
  return true;
}

VOID WINAPI ServiceMain(DWORD dwArgc, LPTSTR *lpszArgv) {
  service_status_handle = RegisterServiceCtrlHandlerEx(SERVICE_NAME, HandlerEx, nullptr);
  if (service_status_handle == nullptr) {
    // Nothing we can really do here but terminate ourselves
    ExitProcess(GetLastError());
    return;
  }

  // Tell SCM we're starting
  service_status.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
  service_status.dwServiceSpecificExitCode = 0;
  service_status.dwWin32ExitCode = NO_ERROR;
  service_status.dwWaitHint = 0;
  service_status.dwControlsAccepted = 0;
  service_status.dwCheckPoint = 0;
  service_status.dwCurrentState = SERVICE_START_PENDING;
  SetServiceStatus(service_status_handle, &service_status);

  // Create a manual-reset stop event
  stop_event = CreateEventA(nullptr, TRUE, FALSE, nullptr);
  if (stop_event == nullptr) {
    // Tell SCM we failed to start
    service_status.dwWin32ExitCode = GetLastError();
    service_status.dwCurrentState = SERVICE_STOPPED;
    SetServiceStatus(service_status_handle, &service_status);
    return;
  }

  DWORD host_pid {};
  DWORD port {};
  DWORD gamepad {};
  const auto number = [](const char *value, DWORD &output) {
    const std::string_view arg {value};
    const auto [end, error] = std::from_chars(arg.data(), arg.data() + arg.size(), output);
    return error == std::errc {} && end == arg.data() + arg.size();
  };
  DWORD session {};
  wchar_t sid[256] {};
  DWORD sid_size = sizeof(sid);
  HANDLE host {};
  if (dwArgc == 4 && number(lpszArgv[1], host_pid) && host_pid && number(lpszArgv[2], port) &&
      port >= 1032 && port <= 65514 && number(lpszArgv[3], gamepad) && gamepad <= 1) {
    host = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, FALSE, host_pid);
  }
  if (!host || !ProcessIdToSessionId(host_pid, &session) || !IsUnlockedOwnerSession(session) ||
      RegGetValueW(HKEY_LOCAL_MACHINE, L"SOFTWARE\\FlashLink\\Stream", L"OwnerSid",
                   RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY, nullptr, sid, &sid_size) != ERROR_SUCCESS ||
      !HostOwnsSession(host, session, sid) || !HasEnrolledProfile()) {
    if (host) {
      CloseHandle(host);
    }
    service_status.dwWin32ExitCode = ERROR_ACCESS_DENIED;
    service_status.dwCurrentState = SERVICE_STOPPED;
    SetServiceStatus(service_status_handle, &service_status);
    return;
  }
  owner_session = session;

  // Tell SCM we're running (and stoppable now)
  service_status.dwControlsAccepted = SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_PRESHUTDOWN | SERVICE_ACCEPT_SESSIONCHANGE;
  service_status.dwCurrentState = SERVICE_RUNNING;
  SetServiceStatus(service_status_handle, &service_status);

  // The engine and its fixed configuration live in the protected MSI directory.
  // Attach the job at process creation so a crashing service cannot orphan it.
  // DXGI can reacquire the secure desktop after a desktop switch. WGC cannot.
  auto command_line = L"\"" + engine_path + L"\" machine-stream.conf port=" + std::to_wstring(port);
  command_line += gamepad ? L" controller=enabled" : L" controller=disabled";
  const auto process_dacl = std::wstring {L"D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x101001;;;"} + sid + L")";
  PSECURITY_DESCRIPTOR descriptor {};
  SECURITY_ATTRIBUTES access {sizeof(SECURITY_ATTRIBUTES), nullptr, FALSE};
  HANDLE job = CreateJobObjectForChildProcess();
  HANDLE token = DuplicateTokenForSession(owner_session);
  STARTUPINFOEXW startup {};
  startup.StartupInfo.cb = sizeof(startup);
  startup.StartupInfo.lpDesktop = const_cast<LPWSTR>(L"winsta0\\default");
  startup.lpAttributeList = AllocateProcThreadAttributeList(1);
  PROCESS_INFORMATION process {};
  HANDLE lease[] = {stop_event, host};
  if (job && token && startup.lpAttributeList &&
      ConvertStringSecurityDescriptorToSecurityDescriptorW(process_dacl.c_str(), SDDL_REVISION_1, &descriptor, nullptr) &&
      (access.lpSecurityDescriptor = descriptor) &&
      UpdateProcThreadAttribute(startup.lpAttributeList, 0, PROC_THREAD_ATTRIBUTE_JOB_LIST, &job, sizeof(job), nullptr, nullptr) &&
      WaitForMultipleObjects(2, lease, FALSE, 0) == WAIT_TIMEOUT && IsUnlockedOwnerSession(owner_session) &&
      CreateProcessAsUserW(token, engine_path.c_str(), command_line.data(), &access, nullptr, FALSE,
                           CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
                           nullptr, nullptr, &startup.StartupInfo, &process)) {
    HANDLE active[] = {stop_event, host, process.hProcess};
    while (WaitForMultipleObjects(3, active, FALSE, 500) == WAIT_TIMEOUT && IsUnlockedOwnerSession(owner_session)) {
    }
    CloseHandle(job);
    job = nullptr;
    WaitForSingleObject(process.hProcess, INFINITE);
    CloseHandle(process.hThread);
    CloseHandle(process.hProcess);
  } else {
    service_status.dwWin32ExitCode = ERROR_SERVICE_NOT_ACTIVE;
  }
  if (job) {
    CloseHandle(job);
  }
  LocalFree(descriptor);
  if (token) {
    CloseHandle(token);
  }
  CloseHandle(host);
  if (startup.lpAttributeList) {
    DeleteProcThreadAttributeList(startup.lpAttributeList);
    HeapFree(GetProcessHeap(), 0, startup.lpAttributeList);
  }

  // Let SCM know we've stopped
  service_status.dwCurrentState = SERVICE_STOPPED;
  SetServiceStatus(service_status_handle, &service_status);
}

int main(int argc, char **argv) {
  if (argc == 2 && std::string_view {argv[1]} == "--version") {
    std::puts("FlashLink Stream Service FlashLink-Build-ID=" FLASHLINK_BUILD_ID);
    return 0;
  }
  static const SERVICE_TABLE_ENTRY service_table[] = {
    {(LPSTR) SERVICE_NAME, ServiceMain},
    {nullptr, nullptr}
  };

  // By default, services have their current directory set to %SYSTEMROOT%\System32.
  // We want to use the directory where Sunshine.exe is located instead of system32.
  // This requires stripping off 2 path components: the file name and the last folder
  WCHAR module_path[MAX_PATH];
  auto length = GetModuleFileNameW(nullptr, module_path, _countof(module_path));
  if (!length || length >= _countof(module_path)) {
    return ERROR_BAD_PATHNAME;
  }
  for (auto i = 0; i < 2; i++) {
    auto last_sep = wcsrchr(module_path, '\\');
    if (!last_sep) {
      return ERROR_BAD_PATHNAME;
    }
    *last_sep = 0;
  }
  engine_path = std::wstring {module_path} + L"\\sunshine.exe";
  if (!SetCurrentDirectoryW(module_path)) {
    return GetLastError();
  }

  // Trigger our ServiceMain()
  return StartServiceCtrlDispatcher(service_table);
}
