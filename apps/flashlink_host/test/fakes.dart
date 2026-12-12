import 'dart:async';

import 'package:flashlink_host/bridge.dart';
import 'package:flashlink_host/protocol.dart';
import 'package:flashlink_host/window_channel.dart';

/// In-memory bridge that records outgoing commands and accepts fake frames.
class FakeHostBridge implements HostBridgeClient {
  final StreamController<ServerMessage> _messages =
      StreamController<ServerMessage>.broadcast();
  final StreamController<Object> _errors = StreamController<Object>.broadcast();

  /// Every command the controller sent, in order.
  final List<HostCommand> commands = <HostCommand>[];

  int connects = 0;

  @override
  Stream<ServerMessage> get messages => _messages.stream;

  @override
  Stream<Object> get errors => _errors.stream;

  @override
  Future<void> connect() async {
    connects++;
  }

  @override
  Future<void> send(HostCommand command) async {
    commands.add(command);
  }

  @override
  Future<void> close() async {
    await _messages.close();
    await _errors.close();
  }

  void emit(ServerMessage message) => _messages.add(message);

  void fail(Object error) => _errors.add(error);
}

/// In-memory window channel that records native window calls.
class FakeWindowChannel implements WindowChannel {
  final StreamController<bool> _visibility =
      StreamController<bool>.broadcast();

  /// Window method names invoked by the Dart layer.
  final List<String> calls = <String>[];

  @override
  Stream<bool> get visibility => _visibility.stream;

  @override
  Future<void> show() async => calls.add('show');

  @override
  Future<void> hide() async => calls.add('hide');

  @override
  Future<void> quit() async => calls.add('quit');

  @override
  Future<void> close() async {
    await _visibility.close();
  }

  /// Simulates the native runner reporting a visibility change.
  void emit(bool visible) => _visibility.add(visible);
}

/// A realistic online snapshot used by tests.
Snapshot sampleSnapshot({
  String hostName = 'DESKTOP-TEST',
  String hostVersion = '0.4.0',
  EngineState engine = EngineState.online,
  String? address = '192.168.1.5',
  int? port = 47989,
  ConsentRequest? consent,
  SignalSettings? signaling,
  List<DeviceInfo>? devices,
  UpdateInfo update =
      const UpdateInfo(state: UpdateState.idle, text: '尚未检查更新。'),
  PrivacyInfo privacy = const PrivacyInfo(
    control: PrivacyControl.enable,
    active: false,
    message: '防窥模式默认关闭。',
  ),
  GamepadInfo gamepad = const GamepadInfo(
    control: GamepadControl.ready,
    message: '手柄转发已就绪。',
  ),
  bool firewallAvailable = true,
  bool firewallBusy = false,
  bool reportBusy = false,
  bool hostEnabled = true,
  WanPairInfo? wanPair,
  ClientSnapshot? client,
}) =>
    Snapshot(
      hostName: hostName,
      hostVersion: hostVersion,
      engine: EngineInfo(
        state: engine,
        title: '已就绪，等待设备连接',
        details: '首次连接时，请核对两端的确认码。',
      ),
      privacy: privacy,
      update: update,
      gamepad: gamepad,
      hostEnabled: hostEnabled,
      wanPair: wanPair,
      client: client,
      address: address,
      port: port,
      consent: consent,
      signaling: signaling,
      devices: devices,
      firewallAvailable: firewallAvailable,
      firewallBusy: firewallBusy,
      reportBusy: reportBusy,
    );

/// Welcome frame carrying [snapshot].
WelcomeMessage welcome(Snapshot snapshot) =>
    WelcomeMessage(protocol: hostProtocolVersion, snapshot: snapshot);
