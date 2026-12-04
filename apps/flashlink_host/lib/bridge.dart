import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'protocol.dart';

/// A duplex connection to the host's loopback UI bridge.
///
/// Implementations send [HostCommand] frames and publish decoded
/// [ServerMessage] frames. [connect] must complete the `hello` handshake.
abstract class HostBridgeClient {
  /// Frames received from the host.
  Stream<ServerMessage> get messages;

  /// Transport or protocol failures that did not end the stream.
  Stream<Object> get errors;

  /// Opens the connection and sends `hello` as the first frame.
  Future<void> connect();

  /// Sends one command.
  Future<void> send(HostCommand command);

  /// Closes the connection and its streams.
  Future<void> close();
}

/// A bridge failure with a message suitable for the UI.
class HostBridgeException implements Exception {
  const HostBridgeException(this.message, {this.fatal = false});

  final String message;

  /// Whether the failure ended the connection instead of skipping one frame.
  final bool fatal;

  @override
  String toString() => message;
}

/// TCP NDJSON bridge: connects to `host:port` and authenticates with `hello`.
class TcpHostBridge implements HostBridgeClient {
  TcpHostBridge({
    this.host = '127.0.0.1',
    required this.port,
    required this.token,
    this.timeout = const Duration(seconds: 10),
  });

  /// Reads `FLASHLINK_UI_PORT` and `FLASHLINK_UI_TOKEN` from [environment].
  factory TcpHostBridge.fromEnvironment(
    Map<String, String> environment, {
    String host = '127.0.0.1',
    Duration timeout = const Duration(seconds: 10),
  }) {
    final port = int.tryParse(environment['FLASHLINK_UI_PORT'] ?? '');
    final token = environment['FLASHLINK_UI_TOKEN'] ?? '';
    if (port == null || port <= 0) {
      throw const HostBridgeException(
          '未检测到 FLASHLINK_UI_PORT，无法连接主机界面端口。');
    }
    if (token.isEmpty) {
      throw const HostBridgeException(
          '未检测到 FLASHLINK_UI_TOKEN，无法向主机认证。');
    }
    return TcpHostBridge(
        host: host, port: port, token: token, timeout: timeout);
  }

  final String host;
  final int port;
  final String token;
  final Duration timeout;

  final StreamController<ServerMessage> _messages =
      StreamController<ServerMessage>.broadcast();
  final StreamController<Object> _errors = StreamController<Object>.broadcast();

  Socket? _socket;
  StreamSubscription<String>? _lines;
  bool _closed = false;
  StringBuffer? _document;
  String? _documentType;

  @override
  Stream<ServerMessage> get messages => _messages.stream;

  @override
  Stream<Object> get errors => _errors.stream;

  @override
  Future<void> connect() async {
    if (_socket != null) return;
    if (_closed) {
      throw const HostBridgeException('界面连接已关闭。');
    }
    final Socket socket;
    try {
      socket = await Socket.connect(host, port, timeout: timeout);
    } catch (error) {
      throw HostBridgeException('无法连接主机界面端口 $port：$error');
    }
    _socket = socket;
    socket.setOption(SocketOption.tcpNoDelay, true);
    _lines = socket
        .cast<List<int>>()
        .transform(utf8.decoder)
        .transform(const LineSplitter())
        .listen(
          _receive,
          onError: _receiveError,
          onDone: _receiveDone,
        );
    try {
      // The host rejects anything before `hello`.
      await send(HostCommand.hello(token));
    } catch (_) {
      await close();
      rethrow;
    }
  }

  @override
  Future<void> send(HostCommand command) async {
    final socket = _socket;
    if (socket == null) {
      throw const HostBridgeException('界面尚未连接到主机。');
    }
    try {
      socket.add(utf8.encode(command.encode()));
      await socket.flush();
    } catch (error) {
      throw HostBridgeException('无法向主机发送指令：$error', fatal: true);
    }
  }

  @override
  Future<void> close() async {
    if (_closed) return;
    _closed = true;
    final lines = _lines;
    _lines = null;
    if (lines != null) await lines.cancel();
    final socket = _socket;
    _socket = null;
    if (socket != null) {
      try {
        await socket.close();
      } catch (_) {
        // The peer may already be gone; nothing left to clean up.
      }
    }
    await _messages.close();
    await _errors.close();
  }

  void _receive(String line) {
    if (line.trim().isEmpty) return;
    if (line.length > maxWireLineBytes || utf8.encode(line).length > maxWireLineBytes) {
      _document = null;
      _errors.add(const HostBridgeException(
          '主机发送的界面消息超过 64 KiB，已忽略。'));
      return;
    }
    try {
      final frame = ServerMessage.decodeFrame(line);
      final type = frame['type'];
      if ((type == 'logs' || type == 'licenses') && frame.containsKey('first')) {
        if (frame['first'] == true) {
          _document = StringBuffer();
          _documentType = type as String;
        }
        final buffer = _document;
        final part = frame['text'];
        // The packager accepts up to 16 MiB of notices. The log tail is 256 KiB.
        final maxChars = type == 'licenses' ? 16 * 1024 * 1024 : 256 * 1024;
        if (buffer == null || type != _documentType || part is! String ||
            frame['first'] is! bool || frame['more'] is! bool ||
            buffer.length + part.length > maxChars) {
          _document = null;
          throw const HostProtocolException('主机发送的文档不完整。');
        }
        buffer.write(part);
        if (frame['more'] == true) return;
        frame['text'] = buffer.toString();
        _document = null;
      }
      _messages.add(ServerMessage.fromMap(frame));
    } on HostProtocolException catch (error) {
      _errors.add(error);
    } on FormatException catch (error) {
      _errors.add(HostBridgeException('主机发送的界面消息格式错误：${error.message}'));
    }
  }

  void _receiveError(Object error, StackTrace stackTrace) {
    _errors.add(HostBridgeException('界面连接出错：$error', fatal: true));
  }

  void _receiveDone() {
    _socket = null;
    if (!_closed) {
      _errors
          .add(const HostBridgeException('与主机的界面连接已断开。', fatal: true));
    }
  }
}
