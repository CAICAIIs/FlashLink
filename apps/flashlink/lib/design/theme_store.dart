import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import 'tokens.dart';

/// Shared reactive controller for the user's selected theme accent.
class FlAccentController extends ValueNotifier<FlAccent> {
  FlAccentController([super.value = FlAccent.pink, this._persist = false]);

  static const _channel = MethodChannel('dev.flashlink/player');
  final bool _persist;

  /// App-wide shared accent controller used by default.
  static final FlAccentController shared =
      FlAccentController(FlAccent.pink, true);

  /// Selects a new accent and persists it on desktop/mobile when enabled.
  void select(FlAccent accent) {
    if (value == accent) return;
    value = accent;
    if (_persist) {
      unawaited(_saveQuietly(accent));
    }
  }

  /// Loads any previously saved accent from local config storage.
  Future<void> load() async {
    if (!_persist) return;
    try {
      if (!kIsWeb && defaultTargetPlatform == TargetPlatform.android) {
        value =
            FlAccent.fromKey(await _channel.invokeMethod<String>('getAccent'));
        return;
      }
      final file = _configFile();
      if (file == null || !file.existsSync()) return;
      value = FlAccent.fromKey(file.readAsStringSync());
    } catch (_) {
      // Ignore storage errors so UI startup never fails.
    }
  }

  Future<void> _saveQuietly(FlAccent accent) async {
    try {
      if (!kIsWeb && defaultTargetPlatform == TargetPlatform.android) {
        await _channel.invokeMethod<void>('setAccent', accent.storageKey);
        return;
      }
      final file = _configFile();
      if (file == null) return;
      file.parent.createSync(recursive: true);
      file.writeAsStringSync(accent.storageKey, flush: true);
    } catch (_) {
      // Best-effort persistence only.
    }
  }

  static File? _configFile() {
    if (kIsWeb) return null;
    final env = Platform.environment;
    final base = Platform.isWindows
        ? (env['LOCALAPPDATA'] ?? env['APPDATA'])
        : (env['XDG_CONFIG_HOME'] ?? env['HOME']);
    if (base == null || base.isEmpty) return null;
    final sep = Platform.pathSeparator;
    final dir = Platform.isWindows
        ? (env['FLASHLINK_DATA_ROOT'] ?? '$base${sep}FlashLink')
        : '$base$sep.config${sep}flashlink';
    return File('$dir${sep}theme_accent.txt');
  }
}

/// Convenience reference to the shared accent controller.
FlAccentController get flAccent => FlAccentController.shared;
