import 'dart:math' as math;
import 'dart:ui' show Display, FlutterView;

typedef StreamSize = (int, int);

extension StreamDimensions on StreamSize {
  String get pixels => '${this.$1}×${this.$2}';
}

enum StreamResolutionMode { auto, fixed }

/// Only Auto uses the controller's physical display. A fixed video size is
/// independent of window size, local DPI, monitor changes and desktop mode.
class StreamResolutions {
  StreamResolutions._(this.automatic);

  static const presets = <StreamSize>[
    (1280, 720),
    (1920, 1080),
    (2560, 1440),
    (3840, 2160),
  ];

  final StreamSize automatic;

  factory StreamResolutions.forView(FlutterView view) {
    final available = view.platformDispatcher.displays;
    if (available.isEmpty) {
      return StreamResolutions.forDisplay(1920, 1080);
    }
    // During hot-unplug the display list can update before the view's ID.
    // Flutter asserts in debug and null-checks that stale ID in release.
    Display current;
    try {
      current = view.display;
    } on AssertionError {
      current = available.first;
    } on TypeError {
      current = available.first;
    }
    final display = current.size;
    if (!display.isFinite) return StreamResolutions.forDisplay(1920, 1080);
    return StreamResolutions.forDisplay(
      display.width.round(),
      display.height.round(),
    );
  }

  factory StreamResolutions.forDisplay(int width, int height) {
    if (width <= 0 || height <= 0) {
      return StreamResolutions.forDisplay(1920, 1080);
    }
    final maxScale = math.min(1.0, math.min(3840 / width, 2160 / height));
    final minScale = math.max(640 / width, 480 / height);
    if (minScale > maxScale) {
      return StreamResolutions.forDisplay(1920, 1080);
    }
    int even(int side) =>
        math.min((side * maxScale / 2).round() * 2, side ~/ 2 * 2);
    return StreamResolutions._((even(width), even(height)));
  }

  StreamSize resolve(StreamResolutionMode mode, StreamSize saved) =>
      mode == StreamResolutionMode.auto ? automatic : saved;

  Map<String, List<int>> toJson() => {
        'auto': [automatic.$1, automatic.$2],
      };
}
