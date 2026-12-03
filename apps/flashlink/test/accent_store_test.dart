import 'package:flashlink/design.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('Android saves the native accent and restores it on next launch',
      () async {
    const channel = MethodChannel('dev.flashlink/player');
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    debugDefaultTargetPlatformOverride = TargetPlatform.android;
    String? saved;
    messenger.setMockMethodCallHandler(channel, (call) async {
      switch (call.method) {
        case 'getAccent':
          return saved;
        case 'setAccent':
          saved = call.arguments as String;
          return null;
        default:
          throw MissingPluginException();
      }
    });
    addTearDown(() {
      messenger.setMockMethodCallHandler(channel, null);
      debugDefaultTargetPlatformOverride = null;
    });

    final first = FlAccentController(FlAccent.pink, true);
    final reopened = FlAccentController(FlAccent.pink, true);
    addTearDown(first.dispose);
    addTearDown(reopened.dispose);
    await first.load();
    expect(first.value, FlAccent.pink);
    first.select(FlAccent.green);
    await reopened.load();
    expect(saved, 'green');
    expect(reopened.value, FlAccent.green);
  });
}
