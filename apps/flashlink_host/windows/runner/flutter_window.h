#ifndef RUNNER_FLUTTER_WINDOW_H_
#define RUNNER_FLUTTER_WINDOW_H_

#include <flutter/dart_project.h>
#include <flutter/encodable_value.h>
#include <flutter/flutter_view_controller.h>
#include <flutter/method_channel.h>

#include <memory>

#include "win32_window.h"

// Manages the Flutter engine and the desktop window hosting it.
class FlutterWindow : public Win32Window {
 public:
  explicit FlutterWindow(const flutter::DartProject& project);
  ~FlutterWindow() override;

 protected:
  // |Win32Window|.
  bool OnCreate() override;
  void OnDestroy() override;
  LRESULT MessageHandler(HWND window,
                         UINT const message,
                         WPARAM const wparam,
                         LPARAM const lparam) noexcept override;

 private:
  // Installs the flashlink/window method channel used by the Dart UI to show,
  // hide and quit the window.
  void RegisterWindowChannel();

  // Tells the Dart UI whether the window is currently visible.
  void NotifyVisibility(bool visible);

  flutter::DartProject project_;

  std::unique_ptr<flutter::FlutterViewController> flutter_controller_;

  std::unique_ptr<flutter::MethodChannel<flutter::EncodableValue>>
      window_channel_;

  // False while closing the window only hides it to the host tray.
  bool quitting_ = false;
  bool setup_busy_ = false;
};

#endif  // RUNNER_FLUTTER_WINDOW_H_
