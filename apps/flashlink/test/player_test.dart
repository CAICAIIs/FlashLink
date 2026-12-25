import 'dart:async';

import 'package:flashlink/player.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  const channel = MethodChannel('dev.flashlink/player');
  final messenger =
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;

  test('reads paired devices and requests covers by pinned ID and endpoint',
      () async {
    const row = {
      'id': 'abc',
      'name': 'PC',
      'host': '192.168.1.2:47989',
      'posterPath': '/private/poster.jpg',
      'motionPath': '/private/preview.gif'
    };
    messenger.setMockMethodCallHandler(channel, (call) async {
      if (call.method == 'loadPairedCovers') return [row];
      expect(call.method, 'refreshDeviceCover');
      expect(call.arguments,
          {'id': row['id'], 'host': row['host'], 'name': row['name']});
      return null;
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    final player = AndroidPlayer(channel);
    final paired = (await player.loadPairedCovers()).single;
    expect(paired.posterPath, row['posterPath']);
    expect(paired.motionPath, row['motionPath']);
    expect(await player.refreshDeviceCover(paired.device), isNull);
  });

  test('sends a manual address only for directed discovery', () async {
    messenger.setMockMethodCallHandler(channel, (call) async {
      expect(call.method, 'discover');
      expect(call.arguments, {'address': '192.168.1.7'});
      return [];
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    expect(await AndroidPlayer(channel).discover(address: '192.168.1.7'), isEmpty);
  });

  test('decodes discovered device identities and opens native settings',
      () async {
    final calls = <String>[];
    messenger.setMockMethodCallHandler(channel, (call) async {
      calls.add(call.method);
      expect(call.arguments, isNull);
      return call.method == 'discover'
          ? [
              {
                'id':
                    'c89278878938771fba8e6c3e6475a79500099056e995880455fcce81f3585767',
                'name': 'Game PC',
                'host': '192.168.0.8:47989'
              }
            ]
          : null;
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    final player = AndroidPlayer(channel);
    final devices = await player.discover();
    expect(devices.single.name, 'Game PC');
    expect(devices.single.host, '192.168.0.8:47989');
    await player.openSettings();
    expect(calls, ['discover', 'settings']);
  });

  test(
      'opens once for the current native attempt and waits for activity result',
      () async {
    final exit = Completer<void>();
    final received = Completer<MethodCall>();
    messenger.setMockMethodCallHandler(channel, (call) async {
      received.complete(call);
      await exit.future;
      return null;
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    var opened = 0;
    var returned = false;
    final player = AndroidPlayer(channel);
    final launch = player
        .launch(
            'game-pc', 'Game PC', 'certificate-fingerprint', 8, () => opened++)
        .then((_) => returned = true);
    final call = await received.future;
    expect(call.method, 'launch');
    expect(call.arguments, {
      'host': 'game-pc',
      'name': 'Game PC',
      'id': 'certificate-fingerprint',
      'attemptId': 8
    });
    Future<void> notify(int id) async {
      final response = Completer<void>();
      await messenger.handlePlatformMessage(
        channel.name,
        channel.codec.encodeMethodCall(MethodCall('opened', {'attemptId': id})),
        (_) => response.complete(),
      );
      await response.future;
    }

    await notify(7);
    expect(opened, 0);
    await notify(8);
    expect(opened, 1);
    expect(returned, isFalse);
    exit.complete();
    await launch;
    expect(returned, isTrue);
  });

  test('forwards one-time WAN pair code launch and tracks opened callback',
      () async {
    final exit = Completer<void>();
    final received = Completer<MethodCall>();
    messenger.setMockMethodCallHandler(channel, (call) async {
      received.complete(call);
      await exit.future;
      return null;
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    var opened = 0;
    final player = AndroidPlayer(channel);
    final run = player.launchPairCode('ABCD2345', 9, () => opened++);
    final call = await received.future;
    expect(call.method, 'launchPairCode');
    expect(call.arguments, {'pairCode': 'ABCD2345', 'attemptId': 9});
    final ack = Completer<void>();
    await messenger.handlePlatformMessage(
      channel.name,
      channel.codec.encodeMethodCall(const MethodCall('opened', {'attemptId': 9})),
      (_) => ack.complete(),
    );
    await ack.future;
    expect(opened, 1);
    exit.complete();
    await run;
  });
}
