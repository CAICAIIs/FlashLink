/// Wire protocol v1 shared with the Rust host (`crates/host-windows/src/ui_bridge.rs`).
///
/// Every frame is a single JSON object terminated by `\n` (NDJSON). Objects
/// are tagged by a snake_case `type` field and are kept below 64 KiB.
library;

import 'dart:convert';

/// The protocol version this UI speaks.
const int hostProtocolVersion = 1;

/// The largest single NDJSON frame the host accepts or sends.
const int maxWireLineBytes = 64 * 1024;

String _string(Object? value) => value is String ? value : '';

bool _bool(Object? value) => value == true;

int? _intOrNull(Object? value) {
  if (value is int) return value;
  if (value is num) return value.toInt();
  if (value is String) return int.tryParse(value);
  return null;
}

Map<String, Object?>? _map(Object? value) {
  if (value is Map<String, Object?>) return value;
  if (value is Map) return value.cast<String, Object?>();
  return null;
}

List<DeviceInfo>? _deviceList(Object? value) {
  if (value is! List) return null;
  final devices = <DeviceInfo>[];
  for (final item in value) {
    final map = _map(item);
    if (map != null) devices.add(DeviceInfo.fromJson(map));
  }
  return devices;
}

/// Lifecycle of the local streaming engine.
enum EngineState {
  starting,
  online,
  paused,
  failed,
  stopped;

  static EngineState parse(Object? value) => switch (value) {
        'online' => online,
        'paused' => paused,
        'failed' => failed,
        'stopped' => stopped,
        _ => starting,
      };

  bool get isRunning => this == online || this == paused;
}

/// What the privacy control allows next.
enum PrivacyControl {
  enable,
  disable,
  busy;

  static PrivacyControl parse(Object? value) => switch (value) {
        'disable' => disable,
        'busy' => busy,
        _ => enable,
      };
}

/// State of the updater.
enum UpdateState {
  idle,
  checking,
  available,
  downloading,
  ready;

  static UpdateState parse(Object? value) => switch (value) {
        'checking' => checking,
        'available' => available,
        'downloading' => downloading,
        'ready' => ready,
        _ => idle,
      };
}

/// Views the host can ask the UI to reveal.
enum HostPage {
  console,
  devices,
  update,
  logs;

  static HostPage fromWire(Object? page) => switch (page) {
        'devices' => devices,
        'update' => update,
        'logs' => logs,
        _ => console,
      };
}

/// One paired device authorized to stream from this host.
class DeviceInfo {
  const DeviceInfo({
    required this.id,
    required this.name,
    required this.enabled,
  });

  factory DeviceInfo.fromJson(Map<String, Object?> json) => DeviceInfo(
        id: _string(json['id']),
        name: _string(json['name']),
        enabled: _bool(json['enabled']),
      );

  final String id;
  final String name;
  final bool enabled;

  @override
  bool operator ==(Object other) =>
      other is DeviceInfo &&
      other.id == id &&
      other.name == name &&
      other.enabled == enabled;

  @override
  int get hashCode => Object.hash(id, name, enabled);
}

/// A pending first-time pairing request.
class ConsentRequest {
  const ConsentRequest({
    required this.id,
    required this.name,
    required this.address,
    required this.code,
  });

  factory ConsentRequest.fromJson(Map<String, Object?> json) => ConsentRequest(
        id: _string(json['id']),
        name: _string(json['name']),
        address: _string(json['address']),
        code: _string(json['code']),
      );

  final String id;
  final String name;
  final String address;
  final String code;
}

/// Human-readable engine status supplied by the host.
class EngineInfo {
  const EngineInfo({
    required this.state,
    required this.title,
    required this.details,
  });

  factory EngineInfo.fromJson(Map<String, Object?>? json) {
    final data = json ?? const <String, Object?>{};
    return EngineInfo(
      state: EngineState.parse(data['state']),
      title: _string(data['title']),
      details: _string(data['details']),
    );
  }

  final EngineState state;
  final String title;
  final String details;
}

/// Privacy virtual-display status.
class PrivacyInfo {
  const PrivacyInfo({
    required this.control,
    required this.active,
    required this.message,
  });

  factory PrivacyInfo.fromJson(Map<String, Object?>? json) {
    final data = json ?? const <String, Object?>{};
    return PrivacyInfo(
      control: PrivacyControl.parse(data['control']),
      active: _bool(data['active']),
      message: _string(data['message']),
    );
  }

  final PrivacyControl control;
  final bool active;
  final String message;

  bool get busy => control == PrivacyControl.busy;
}

/// What the host allows next for the virtual gamepad driver.
enum GamepadControl {
  ready,
  install,
  busy;

  static GamepadControl parse(Object? value) => switch (value) {
        'ready' => ready,
        'install' => install,
        _ => busy,
      };
}

/// Virtual gamepad driver status.
class GamepadInfo {
  const GamepadInfo({required this.control, required this.message});

  factory GamepadInfo.fromJson(Map<String, Object?>? json) {
    final data = json ?? const <String, Object?>{};
    return GamepadInfo(
      control: GamepadControl.parse(data['control']),
      message: _string(data['message']),
    );
  }

  final GamepadControl control;
  final String message;

  /// The host is working on the driver and cannot take another request.
  bool get busy => control == GamepadControl.busy;

  /// Installing the driver is the next useful action.
  bool get canInstall => control == GamepadControl.install;
}

/// Download progress in bytes.
class UpdateProgress {
  const UpdateProgress({required this.done, required this.total});

  factory UpdateProgress.fromJson(Map<String, Object?> json) => UpdateProgress(
        done: _intOrNull(json['done']) ?? 0,
        total: _intOrNull(json['total']) ?? 0,
      );

  final int done;
  final int total;

  /// A 0..1 fraction, or null when the total size is unknown.
  double? get fraction {
    if (total <= 0) return null;
    return (done / total).clamp(0.0, 1.0);
  }
}

/// A concrete update the host is offering.
class OfferInfo {
  const OfferInfo({
    required this.from,
    required this.version,
    required this.notes,
  });

  factory OfferInfo.fromJson(Map<String, Object?> json) => OfferInfo(
        from: _string(json['from']),
        version: _string(json['version']),
        notes: _string(json['notes']),
      );

  final String from;
  final String version;
  final String notes;
}

/// Full updater status.
class UpdateInfo {
  const UpdateInfo({
    required this.state,
    required this.text,
    this.progress,
    this.offer,
  });

  factory UpdateInfo.fromJson(Map<String, Object?>? json) {
    final data = json ?? const <String, Object?>{};
    final progress = _map(data['progress']);
    final offer = _map(data['offer']);
    return UpdateInfo(
      state: UpdateState.parse(data['state']),
      text: _string(data['text']),
      progress: progress == null ? null : UpdateProgress.fromJson(progress),
      offer: offer == null ? null : OfferInfo.fromJson(offer),
    );
  }

  final UpdateState state;
  final String text;
  final UpdateProgress? progress;
  final OfferInfo? offer;
}

class WanInfo {
  WanInfo.fromJson(Map<String, Object?> data)
      : registration = _string(data['registration']),
        connected = _intOrNull(data['connected']) ?? 0,
        relayed = _intOrNull(data['relayed']) ?? 0,
        connecting = _intOrNull(data['connecting']) ?? 0,
        mapping = _string(data['mapping']);

  final String registration;
  final int connected;
  final int relayed;
  final int connecting;
  final String mapping;
}

class SignalSettings {
  SignalSettings.fromJson(Map<String, Object?> data)
      : source = _string(data['source']),
        url = _string(data['url']),
        profile = _string(data['profile']);

  final String source;
  final String url;
  final String profile;
}

/// The complete host state pushed by `welcome` and `snapshot` frames.
class Snapshot {
  const Snapshot({
    required this.hostName,
    required this.hostVersion,
    required this.engine,
    required this.privacy,
    required this.update,
    this.gamepad = const GamepadInfo(
      control: GamepadControl.busy,
      message: '',
    ),
    this.address,
    this.wan,
    this.signaling,
    this.port,
    this.consent,
    this.devices,
    this.firewallAvailable = false,
    this.firewallBusy = false,
    this.reportBusy = false,
  });

  factory Snapshot.fromJson(Map<String, Object?> json) => Snapshot(
        hostName: _string(json['host_name']),
        hostVersion: _string(json['host_version']),
        engine: EngineInfo.fromJson(_map(json['engine'])),
        privacy: PrivacyInfo.fromJson(_map(json['privacy'])),
        update: UpdateInfo.fromJson(_map(json['update'])),
        gamepad: GamepadInfo.fromJson(_map(json['gamepad'])),
        address: _string(json['address']).isEmpty ? null : _string(json['address']),
        wan: _map(json['wan']) == null ? null : WanInfo.fromJson(_map(json['wan'])!),
        signaling: _map(json['signaling']) == null
            ? null : SignalSettings.fromJson(_map(json['signaling'])!),
        port: _intOrNull(json['port']),
        consent: _map(json['consent']) == null
            ? null
            : ConsentRequest.fromJson(_map(json['consent'])!),
        devices: _deviceList(json['devices']),
        firewallAvailable: _bool(json['firewall_available']),
        firewallBusy: _bool(json['firewall_busy']),
        reportBusy: _bool(json['report_busy']),
      );

  /// A blank snapshot used before the first frame arrives.
  factory Snapshot.initial() => Snapshot.fromJson(const <String, Object?>{});

  final String hostName;
  final String hostVersion;
  final EngineInfo engine;
  final PrivacyInfo privacy;
  final UpdateInfo update;
  final GamepadInfo gamepad;
  final String? address;
  final WanInfo? wan;
  final SignalSettings? signaling;
  final int? port;
  final ConsentRequest? consent;
  final List<DeviceInfo>? devices;
  final bool firewallAvailable;
  final bool firewallBusy;
  final bool reportBusy;

  /// `address:port` when both are known.
  String? get endpoint {
    final host = address;
    if (host == null || host.isEmpty) return null;
    return port == null ? host : '$host:$port';
  }
}

/// Raised when a frame cannot be decoded.
class HostProtocolException implements Exception {
  const HostProtocolException(this.message);

  final String message;

  @override
  String toString() => message;
}

/// A frame sent by the host backend.
sealed class ServerMessage {
  const ServerMessage();

  /// Decodes one NDJSON line into a typed message.
  ///
  /// Throws [HostProtocolException] for malformed or unknown frames.
  static ServerMessage decode(String line) {
    return fromMap(decodeFrame(line));
  }

  static Map<String, Object?> decodeFrame(String line) {
    final Object? raw;
    try {
      raw = jsonDecode(line.trim());
    } on FormatException {
      throw const HostProtocolException('主机发送了无法解析的界面消息。');
    }
    final map = _map(raw);
    if (map == null) {
      throw const HostProtocolException('主机发送了无法解析的界面消息。');
    }
    return map;
  }

  static ServerMessage fromMap(Map<String, Object?> map) {
    final type = map['type'];
    switch (type) {
      case 'welcome':
        return WelcomeMessage(
          protocol: _intOrNull(map['protocol']) ?? 0,
          snapshot:
              Snapshot.fromJson(_map(map['snapshot']) ?? const {}),
        );
      case 'snapshot':
        return SnapshotMessage(
          snapshot:
              Snapshot.fromJson(_map(map['snapshot']) ?? const {}),
        );
      case 'devices':
        return DevicesMessage(devices: _deviceList(map['devices']) ?? const []);
      case 'logs':
        return LogsMessage(
          text: _string(map['text']),
          truncated: _bool(map['truncated']),
        );
      case 'licenses':
        return LicensesMessage(text: _string(map['text']));
      case 'report_result':
        return ReportResultMessage(
          ok: _bool(map['ok']),
          message: _string(map['message']),
        );
      case 'firewall_result':
        return FirewallResultMessage(message: _string(map['message']));
      case 'update_offer':
        return UpdateOfferMessage(
          from: _string(map['from']),
          version: _string(map['version']),
          notes: _string(map['notes']),
        );
      case 'update_notice':
        return UpdateNoticeMessage(message: _string(map['message']));
      case 'navigate':
        return NavigateMessage(page: HostPage.fromWire(map['page']));
      case 'error':
        return ErrorMessage(
          code: _string(map['code']),
          message: _string(map['message']),
        );
      case 'show_window':
        return const ShowWindowMessage();
      case 'hide_window':
        return const HideWindowMessage();
      case 'quit':
        return const QuitMessage();
      default:
        throw HostProtocolException('未知的界面消息类型：$type');
    }
  }
}

/// `welcome`: the first authenticated frame.
final class WelcomeMessage extends ServerMessage {
  const WelcomeMessage({required this.protocol, required this.snapshot});

  final int protocol;
  final Snapshot snapshot;
}

/// `snapshot`: the host state changed.
final class SnapshotMessage extends ServerMessage {
  const SnapshotMessage({required this.snapshot});

  final Snapshot snapshot;
}

/// `devices`: the authorized device list.
final class DevicesMessage extends ServerMessage {
  const DevicesMessage({required this.devices});

  final List<DeviceInfo> devices;
}

/// `logs`: the tail of the engine log.
final class LogsMessage extends ServerMessage {
  const LogsMessage({required this.text, required this.truncated});

  final String text;
  final bool truncated;
}

/// `licenses`: open-source notices.
final class LicensesMessage extends ServerMessage {
  const LicensesMessage({required this.text});

  final String text;
}

/// `report_result`: outcome of exporting a diagnostic report.
final class ReportResultMessage extends ServerMessage {
  const ReportResultMessage({required this.ok, required this.message});

  final bool ok;
  final String message;
}

/// `firewall_result`: outcome of configuring the firewall.
final class FirewallResultMessage extends ServerMessage {
  const FirewallResultMessage({required this.message});

  final String message;
}

/// `update_offer`: a concrete update the host wants to install.
final class UpdateOfferMessage extends ServerMessage {
  const UpdateOfferMessage({
    required this.from,
    required this.version,
    required this.notes,
  });

  final String from;
  final String version;
  final String notes;
}

/// `update_notice`: updater progress or a failure.
final class UpdateNoticeMessage extends ServerMessage {
  const UpdateNoticeMessage({required this.message});

  final String message;
}

/// `navigate`: reveal a specific view.
final class NavigateMessage extends ServerMessage {
  const NavigateMessage({required this.page});

  final HostPage page;
}

/// `error`: an operation failed.
final class ErrorMessage extends ServerMessage {
  const ErrorMessage({required this.code, required this.message});

  final String code;
  final String message;
}

/// `show_window`: restore the desktop window.
final class ShowWindowMessage extends ServerMessage {
  const ShowWindowMessage();
}

/// `hide_window`: hide the desktop window.
final class HideWindowMessage extends ServerMessage {
  const HideWindowMessage();
}

/// `quit`: close the desktop window and exit.
final class QuitMessage extends ServerMessage {
  const QuitMessage();
}

/// A command sent from the UI to the host backend.
class HostCommand {
  const HostCommand(this.type, [this.args = const <String, Object?>{}]);

  /// `hello`: mandatory first frame carrying the loopback token.
  factory HostCommand.hello(String token) => HostCommand(
        'hello',
        <String, Object?>{'token': token, 'protocol': hostProtocolVersion},
      );

  factory HostCommand.revokeDevice(String id) =>
      HostCommand('revoke_device', <String, Object?>{'id': id});

  factory HostCommand.respondConsent(String id, bool allow) => HostCommand(
        'respond_consent',
        <String, Object?>{'id': id, 'allow': allow},
      );

  factory HostCommand.respondUpdate(bool accept) =>
      HostCommand('respond_update', <String, Object?>{'accept': accept});

  factory HostCommand.windowVisibility(bool visible) => HostCommand(
        'window_visibility',
        <String, Object?>{'visible': visible},
      );

  factory HostCommand.maintenance({required bool uninstall}) =>
      HostCommand('maintenance', <String, Object?>{'uninstall': uninstall});

  static const HostCommand requestSnapshot = HostCommand('request_snapshot');
  static const HostCommand listDevices = HostCommand('list_devices');
  static const HostCommand togglePrivacy = HostCommand('toggle_privacy');
  static const HostCommand installGamepadDriver =
      HostCommand('install_gamepad_driver');
  static const HostCommand restoreDisplay = HostCommand('restore_display');
  static const HostCommand configureFirewall =
      HostCommand('configure_firewall');
  factory HostCommand.importSignaling(String profile, {required bool activate}) =>
      HostCommand('import_signaling', <String, Object?>{'profile': profile, 'activate': activate});
  static const HostCommand restoreSignaling = HostCommand('restore_signaling');
  static const HostCommand exportReport = HostCommand('export_report');
  static const HostCommand requestLogs = HostCommand('request_logs');
  static const HostCommand requestLicenses = HostCommand('request_licenses');
  static const HostCommand checkUpdate = HostCommand('check_update');
  static const HostCommand restartEngine = HostCommand('restart_engine');
  static const HostCommand stopEngine = HostCommand('stop_engine');
  static const HostCommand quitHost = HostCommand('quit_host');

  final String type;
  final Map<String, Object?> args;

  Map<String, Object?> toJson() => <String, Object?>{'type': type, ...args};

  /// Encodes this command as one newline-terminated NDJSON frame.
  String encode() => '${jsonEncode(toJson())}\n';
}
