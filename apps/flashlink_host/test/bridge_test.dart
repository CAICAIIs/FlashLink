import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flashlink_host/bridge.dart';
import 'package:flashlink_host/protocol.dart';
import 'package:flutter_test/flutter_test.dart';

const String _token = '0123456789abcdef0123456789abcdef0123456789abcdef';

Map<String, Object?> _snapshotJson({String hostName = 'DESKTOP-IT'}) =>
    <String, Object?>{
      'host_name': hostName,
      'host_version': '0.4.0',
      'engine': <String, Object?>{
        'state': 'online',
        'title': '已就绪',
        'details': '等待连接',
      },
      'address': '192.168.1.5',
      'port': 47989,
      'consent': null,
      'privacy': <String, Object?>{
        'control': 'enable',
        'active': false,
        'message': '',
      },
      'devices': <Object?>[],
      'update': <String, Object?>{
        'state': 'idle',
        'text': '',
        'progress': null,
        'offer': null,
      },
      'firewall_available': true,
      'firewall_busy': false,
      'report_busy': false,
    };

Future<void> _waitFor(bool Function() condition, {String reason = 'frame'}) async {
  for (var attempt = 0; attempt < 400; attempt++) {
    if (condition()) return;
    await Future<void>.delayed(const Duration(milliseconds: 5));
  }
  fail('Timed out waiting for $reason');
}

class _Harness {
  _Harness(this.server, this.accepted, this.subscription);

  static Future<_Harness> start() async {
    final server = await ServerSocket.bind(InternetAddress.loopbackIPv4, 0);
    final accepted = Completer<Socket>();
    final subscription = server.listen((socket) {
      if (!accepted.isCompleted) accepted.complete(socket);
    });
    return _Harness(server, accepted, subscription);
  }

  final ServerSocket server;
  final Completer<Socket> accepted;
  final StreamSubscription<Socket> subscription;

  Future<Socket> takeConnection() =>
      accepted.future.timeout(const Duration(seconds: 2));

  Future<void> close() async {
    await subscription.cancel();
    await server.close();
    if (accepted.isCompleted) {
      final socket = await accepted.future;
      socket.destroy();
    }
  }
}

/// Buffers newline-delimited frames read from a socket.
class _LineChannel {
  _LineChannel(Socket socket) {
    _subscription = socket
        .cast<List<int>>()
        .transform(utf8.decoder)
        .transform(const LineSplitter())
        .listen(_onLine, onDone: _onDone);
  }

  final List<String> _pending = <String>[];
  Completer<String>? _waiting;
  late final StreamSubscription<String> _subscription;
  bool _closed = false;

  void _onLine(String line) {
    final waiting = _waiting;
    if (waiting != null && !waiting.isCompleted) {
      _waiting = null;
      waiting.complete(line);
    } else {
      _pending.add(line);
    }
  }

  void _onDone() {
    _closed = true;
    final waiting = _waiting;
    if (waiting != null && !waiting.isCompleted) {
      _waiting = null;
      waiting.completeError(StateError('socket closed'));
    }
  }

  Future<String> next() {
    if (_pending.isNotEmpty) {
      return Future<String>.value(_pending.removeAt(0));
    }
    if (_closed) {
      return Future<String>.error(StateError('socket closed'));
    }
    final completer = Completer<String>();
    _waiting = completer;
    return completer.future.timeout(const Duration(seconds: 2));
  }

  Future<void> cancel() => _subscription.cancel();
}

void main() {
  test('tcp bridge handshakes, decodes frames and sends commands', () async {
    final harness = await _Harness.start();
    final bridge = TcpHostBridge(
      port: harness.server.port,
      token: _token,
      timeout: const Duration(seconds: 2),
    );
    addTearDown(() async {
      await bridge.close();
      await harness.close();
    });

    final messages = <ServerMessage>[];
    final messageSub = bridge.messages.listen(messages.add);
    final errors = <Object>[];
    final errorSub = bridge.errors.listen(errors.add);
    addTearDown(messageSub.cancel);
    addTearDown(errorSub.cancel);

    await bridge.connect();
    final socket = await harness.takeConnection();
    final lines = _LineChannel(socket);
    addTearDown(lines.cancel);

    // The first frame must be `hello` with the shared token.
    final hello = jsonDecode(await lines.next()) as Map<String, dynamic>;
    expect(hello['type'], 'hello');
    expect(hello['token'], _token);
    expect(hello['protocol'], hostProtocolVersion);
    expect(hello.keys, hasLength(3));

    socket.add(utf8.encode(
        '${jsonEncode(<String, Object?>{'type': 'welcome', 'protocol': 1, 'snapshot': _snapshotJson()})}\n'));
    await socket.flush();
    await _waitFor(() => messages.isNotEmpty, reason: 'welcome frame');
    final welcome = messages.single as WelcomeMessage;
    expect(welcome.protocol, 1);
    expect(welcome.snapshot.hostName, 'DESKTOP-IT');
    expect(welcome.snapshot.endpoint, '192.168.1.5:47989');

    // Client commands use the same NDJSON framing.
    await bridge.send(HostCommand.requestSnapshot);
    final command = jsonDecode(await lines.next()) as Map<String, dynamic>;
    expect(command, <String, Object?>{'type': 'request_snapshot'});

    socket.add(utf8.encode(
      '${jsonEncode(<String, Object?>{
            'type': 'devices',
            'devices': <Object?>[
              <String, Object?>{'id': 'dev-1', 'name': 'Pixel', 'enabled': true},
            ],
          })}\n'
      '${jsonEncode(<String, Object?>{'type': 'navigate', 'page': 'update'})}\n'
      '{"type":"quit"}\n',
    ));
    await socket.flush();
    await _waitFor(() => messages.length >= 4, reason: 'server frames');

    expect(messages[1], isA<DevicesMessage>());
    expect((messages[1] as DevicesMessage).devices.single.name, 'Pixel');
    expect(messages[2], isA<NavigateMessage>());
    expect((messages[2] as NavigateMessage).page, HostPage.update);
    expect(messages[3], isA<QuitMessage>());
    expect(errors, isEmpty);
  });

  test('reassembles large notices and logs and emits only complete documents', () async {
    final harness = await _Harness.start();
    final bridge = TcpHostBridge(port: harness.server.port, token: _token);
    addTearDown(() async {
      await bridge.close();
      await harness.close();
    });
    final messages = <ServerMessage>[];
    final subscription = bridge.messages.listen(messages.add);
    addTearDown(subscription.cancel);
    await bridge.connect();
    final socket = await harness.takeConnection();
    final part = '许可😀\n' * 1000;
    for (final type in ['licenses', 'logs']) {
        final count = type == 'licenses' ? 240 : 20;
        for (var i = 0; i < count; ++i) {
        socket.add(utf8.encode('${jsonEncode({
            'type': type, 'text': part, 'first': i == 0, 'more': i + 1 < count,
          'truncated': type == 'logs',
        })}\n'));
      }
    }
    await socket.flush();
    await _waitFor(() => messages.length == 2);
      expect((messages.first as LicensesMessage).text, part * 240);
    final logs = messages.last as LogsMessage;
      expect(logs.text, part * 20);
    expect(logs.truncated, isTrue);
  });

  test('malformed frames are reported without ending the stream', () async {
    final harness = await _Harness.start();
    final bridge = TcpHostBridge(
      port: harness.server.port,
      token: _token,
      timeout: const Duration(seconds: 2),
    );
    addTearDown(() async {
      await bridge.close();
      await harness.close();
    });

    final messages = <ServerMessage>[];
    final errors = <Object>[];
    final messageSub = bridge.messages.listen(messages.add);
    final errorSub = bridge.errors.listen(errors.add);
    addTearDown(messageSub.cancel);
    addTearDown(errorSub.cancel);

    await bridge.connect();
    final socket = await harness.takeConnection();
    final lines = _LineChannel(socket);
    addTearDown(lines.cancel);
    await lines.next(); // hello

    socket.add(utf8.encode('not json\n{"type":"quit"}\n'));
    await socket.flush();
    await _waitFor(
      () => errors.isNotEmpty && messages.any((m) => m is QuitMessage),
      reason: 'decode error and quit frame',
    );

    final error = errors.single;
    expect(error, isA<HostProtocolException>());
    expect(messages.single, isA<QuitMessage>());
  });

  test('connect fails with HostBridgeException when nothing listens', () async {
    final server = await ServerSocket.bind(InternetAddress.loopbackIPv4, 0);
    final port = server.port;
    await server.close();
    final bridge = TcpHostBridge(
      port: port,
      token: _token,
      timeout: const Duration(milliseconds: 500),
    );
    addTearDown(bridge.close);
    await expectLater(
      bridge.connect(),
      throwsA(isA<HostBridgeException>()),
    );
  });

  test('send before connect fails with HostBridgeException', () async {
    final bridge = TcpHostBridge(port: 1, token: _token);
    addTearDown(bridge.close);
    await expectLater(
      bridge.send(HostCommand.requestSnapshot),
      throwsA(isA<HostBridgeException>()),
    );
  });

  test('fromEnvironment reads the host-supplied port and token', () {
    final bridge = TcpHostBridge.fromEnvironment(<String, String>{
      'FLASHLINK_UI_PORT': '4321',
      'FLASHLINK_UI_TOKEN': _token,
    });
    expect(bridge.host, '127.0.0.1');
    expect(bridge.port, 4321);
    expect(bridge.token, _token);

    expect(
      () => TcpHostBridge.fromEnvironment(const <String, String>{}),
      throwsA(isA<HostBridgeException>()),
    );
    expect(
      () => TcpHostBridge.fromEnvironment(<String, String>{
        'FLASHLINK_UI_PORT': '0',
        'FLASHLINK_UI_TOKEN': _token,
      }),
      throwsA(isA<HostBridgeException>()),
    );
    expect(
      () => TcpHostBridge.fromEnvironment(<String, String>{
        'FLASHLINK_UI_PORT': '4321',
      }),
      throwsA(isA<HostBridgeException>()),
    );
  });
}
