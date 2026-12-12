#include <flutter/dart_project.h>
#include <flutter/flutter_view_controller.h>
#include <windows.h>

#include <utility>
#include <vector>

#include "flutter_window.h"
#include "utils.h"

int APIENTRY wWinMain(_In_ HINSTANCE instance, _In_opt_ HINSTANCE prev,
                      _In_ wchar_t *command_line, _In_ int show_command) {
  // Attach to console when present (e.g. 'flutter run') or create a
  // new console when running with a debugger.
  if (!::AttachConsole(ATTACH_PARENT_PROCESS) && ::IsDebuggerPresent()) {
    CreateAndAttachConsole();
  }

  // Initialize COM, so that it is available for use in the library and/or
  // plugins.
  ::CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);

  flutter::DartProject project(L"data");

  std::vector<std::string> command_line_arguments =
      GetCommandLineArguments();

  project.set_dart_entrypoint_arguments(std::move(command_line_arguments));

  FlutterWindow window(project);
  Win32Window::Point origin(10, 10);
  const bool setup = GetEnvironmentVariableW(L"FLASHLINK_SETUP", nullptr, 0) != 0;
  Win32Window::Size size(setup ? 720 : 1180, setup ? 650 : 820);
  if (!window.Create(setup ? L"FlashLink \u5b89\u88c5\u4e0e\u7ef4\u62a4" : L"FlashLink Host", origin, size)) {
    return EXIT_FAILURE;
  }
  window.SetQuitOnClose(true);
  if (setup) {
    RECT area{}, bounds{};
    if (SystemParametersInfoW(SPI_GETWORKAREA, 0, &area, 0) &&
        GetWindowRect(window.GetHandle(), &bounds)) {
      const int w = (std::min)(bounds.right - bounds.left, area.right - area.left);
      const int h = (std::min)(bounds.bottom - bounds.top, area.bottom - area.top);
      SetWindowPos(window.GetHandle(), nullptr, (area.left + area.right - w) / 2,
                   (area.top + area.bottom - h) / 2, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
  }

  ::MSG msg;
  while (::GetMessage(&msg, nullptr, 0, 0)) {
    ::TranslateMessage(&msg);
    ::DispatchMessage(&msg);
  }

  ::CoUninitialize();
  return EXIT_SUCCESS;
}
