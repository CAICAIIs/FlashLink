import 'dart:ui' as ui;

import 'package:flashlink_host/stream_resolution.dart';
import 'package:flutter_test/flutter_test.dart';

class _DetachedView extends Fake implements ui.FlutterView {
  _DetachedView(this.platformDispatcher, this.error);

  @override
  final ui.PlatformDispatcher platformDispatcher;
  final Error error;

  @override
  ui.Display get display => throw error;
}

void main() {
  testWidgets('uses a remaining display while the old monitor ID is stale',
      (tester) async {
    tester.view.display.size = const ui.Size(2560, 1600);
    addTearDown(tester.view.display.resetSize);
    for (final error in [AssertionError(), TypeError()]) {
      final view = _DetachedView(tester.view.platformDispatcher, error);
      final targets = StreamResolutions.forView(view).toJson();
      expect(targets, {'auto': [2560, 1600]});
    }
  });

  test('Auto follows aspect, stays even, and never upscales', () {
    for (final (w, h, expected) in [
      (3840, 2560, (3240, 2160)),
      (5120, 1440, (3840, 1080)),
      (1920, 1080, (1920, 1080)),
      (1080, 1920, (1080, 1920)),
      (1365, 767, (1364, 766)),
      (1280, 800, (1280, 800)),
    ]) {
      final sizes = StreamResolutions.forDisplay(w, h);
      expect(sizes.resolve(StreamResolutionMode.auto, (0, 0)), expected);
      for (final size in sizes.toJson().values) {
        expect(size.first, inInclusiveRange(640, w));
        expect(size.last, inInclusiveRange(480, h));
        expect(size.first.isEven && size.last.isEven, isTrue);
        expect(size.first / size.last, closeTo(w / h, 0.005));
      }
    }
  });

  test('fixed sizes stay available even if Auto matches or is smaller', () {
    expect(StreamResolutions.presets.map((size) => size.pixels),
        ['1280×720', '1920×1080', '2560×1440', '3840×2160']);
    for (final (w, h) in [(1280, 720), (2560, 1600), (3840, 2160)]) {
      final display = StreamResolutions.forDisplay(w, h);
      for (final size in [...StreamResolutions.presets, (2240, 1400)]) {
        expect(display.resolve(StreamResolutionMode.fixed, size), size);
        expect(display.resolve(StreamResolutionMode.auto, size), (w, h));
      }
    }
    expect(StreamResolutions.forDisplay(0, 0).automatic, (1920, 1080));
  });
}
