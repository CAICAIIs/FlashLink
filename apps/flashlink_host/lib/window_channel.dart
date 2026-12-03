import 'dart:async';

import 'package:flutter/services.dart';

/// Controls the native window that hosts the Flutter UI.
///
/// The Windows runner implements this over the `flashlink/window` channel and
/// reports user-initiated visibility changes (closing the window hides it to
/// the host tray) on [visibility].
abstract class WindowChannel {
  /// Emits `true` when the window became visible and `false` when it was hidden.
  Stream<bool> get visibility;

  /// Restores and focuses the window.
  Future<void> show();

  /// Hides the window without exiting.
  Future<void> hide();

  /// Closes the window and exits the process.
  Future<void> quit();

  /// Releases the channel.
  Future<void> close();
}

/// The real Windows runner channel.
class MethodChannelWindow implements WindowChannel {
  MethodChannelWindow([MethodChannel? channel])
      : _channel = channel ?? const MethodChannel('flashlink/window') {
    _channel.setMethodCallHandler(_handleCall);
  }

  final MethodChannel _channel;
  final StreamController<bool> _visibility =
      StreamController<bool>.broadcast();

  @override
  Stream<bool> get visibility => _visibility.stream;

  Future<Object?> _handleCall(MethodCall call) async {
    final arguments = call.arguments;
    if (call.method == 'visibilityChanged' && arguments is bool) {
      _visibility.add(arguments);
    }
    return null;
  }

  Future<void> _invoke(String method) async {
    try {
      await _channel.invokeMethod<void>(method);
    } on MissingPluginException {
      // Widget tests and non-Windows hosts have no native window channel.
    }
  }

  @override
  Future<void> show() => _invoke('show');

  @override
  Future<void> hide() => _invoke('hide');

  @override
  Future<void> quit() => _invoke('quit');

  @override
  Future<void> close() async {
    _channel.setMethodCallHandler(null);
    await _visibility.close();
  }
}

/// A window channel that does nothing, for previews and tests.
class NoopWindowChannel implements WindowChannel {
  const NoopWindowChannel();

  @override
  Stream<bool> get visibility => const Stream<bool>.empty();

  @override
  Future<void> show() async {}

  @override
  Future<void> hide() async {}

  @override
  Future<void> quit() async {}

  @override
  Future<void> close() async {}
}
