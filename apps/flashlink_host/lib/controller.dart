import 'dart:async';

import 'package:flutter/foundation.dart';

import 'bridge.dart';
import 'protocol.dart';
import 'stream_resolution.dart';
import 'window_channel.dart';

/// Whether the UI currently has a working connection to the host backend.
enum HostLinkState { offline, connecting, online }

/// A transient message for the shell to surface in a snackbar.
class HostNotice {
  const HostNotice({
    required this.message,
    required this.isError,
    required this.seq,
  });

  final String message;
  final bool isError;
  final int seq;
}

/// Owns the whole UI state for the host control panel.
///
/// The controller is deliberately independent of widgets: construct it with a
/// real [TcpHostBridge] in production, a fake bridge in tests, or use
/// [HostUiController.preview] for a disconnected demo.
class HostUiController extends ChangeNotifier {
  HostUiController({HostBridgeClient? bridge, WindowChannel? window})
      : _bridge = bridge,
        _window = window ?? const NoopWindowChannel();

  /// A controller that never connects; pass [snapshot] to render a preview.
  HostUiController.preview({
    Snapshot? snapshot,
    String? message,
    WindowChannel? window,
  })  : _bridge = null,
        _window = window ?? const NoopWindowChannel() {
    _snapshot = snapshot;
    _devices = snapshot?.devices ?? const <DeviceInfo>[];
    _devicesLoaded = snapshot?.devices != null;
    _offer = snapshot?.update.offer;
    _link = snapshot == null ? HostLinkState.offline : HostLinkState.online;
    _linkError =
        message ?? (snapshot == null ? '未连接到 FlashLink 主机。' : null);
  }

  final HostBridgeClient? _bridge;
  final WindowChannel _window;

  StreamSubscription<ServerMessage>? _messageSub;
  StreamSubscription<Object>? _errorSub;
  StreamSubscription<bool>? _visibilitySub;

  HostLinkState _link = HostLinkState.offline;
  String? _linkError;
  Snapshot? _snapshot;
  LanStatus? _lan;
  List<DeviceInfo> _devices = const <DeviceInfo>[];
  bool _devicesLoaded = false;
  String? _logs;
  bool _logsTruncated = false;
  String? _licenses;
  HostPage _page = HostPage.console;
  OfferInfo? _offer;
  String? _decidedOfferVersion;
  bool _consentAnswering = false;
  String? _answeredConsentId;
  HostNotice? _notice;
  int _noticeSeq = 0;
  bool _started = false;
  bool _disposed = false;

  HostLinkState get link => _link;

  String? get linkError => _linkError;

  Snapshot? get snapshot => _snapshot;

  LanStatus? get lan => _lan;

  List<DeviceInfo> get devices => _devices;

  bool get devicesLoaded => _devicesLoaded;

  bool get canListDevices =>
      _snapshot?.engine.state == EngineState.online && consent == null;

  String? get logs => _logs;

  bool get logsTruncated => _logsTruncated;

  String? get licenses => _licenses;

  HostPage get page => _page;

  /// The update offer that should be shown as a modal, if any.
  OfferInfo? get offer => _offer;

  bool get consentAnswering => _consentAnswering;

  HostNotice? get notice => _notice;

  bool get canConnect => _bridge != null;

  ConsentRequest? get consent => _snapshot?.consent;

  /// The offer to display, falling back to the last snapshot's offer.
  OfferInfo? get visibleOffer => _offer ?? _snapshot?.update.offer;

  /// Connects to the host and starts consuming frames.
  ///
  /// Safe to call again after a failed or dropped connection.
  Future<void> start() async {
    final bridge = _bridge;
    if (bridge == null) return;
    if (_link == HostLinkState.connecting) return;
    if (_started && _link == HostLinkState.online) return;
    _started = true;
    _link = HostLinkState.connecting;
    _lan = null;
    _linkError = null;
    _notify();

    final messageSub = _messageSub;
    _messageSub = null;
    if (messageSub != null) await messageSub.cancel();
    final errorSub = _errorSub;
    _errorSub = null;
    if (errorSub != null) await errorSub.cancel();
    final visibilitySub = _visibilitySub;
    _visibilitySub = null;
    if (visibilitySub != null) await visibilitySub.cancel();
    _messageSub = bridge.messages.listen(_onMessage, onError: _onStreamError);
    _errorSub = bridge.errors.listen(_onStreamError);
    _visibilitySub = _window.visibility.listen(_onVisibility);

    try {
      await bridge.connect();
      if (_disposed) return;
      _link = HostLinkState.online;
      _notify();
      await send(HostCommand.requestSnapshot);
    } catch (error) {
      if (_disposed) return;
      _started = false;
      _link = HostLinkState.offline;
      _linkError = _messageOf(error);
      _announce(_linkError!, isError: true);
    }
  }

  /// Sends a command unless the bridge is disconnected.
  Future<void> send(HostCommand command) async {
    final bridge = _bridge;
    if (bridge == null || _link != HostLinkState.online) return;
    try {
      await bridge.send(command);
    } catch (error) {
      _announce(_messageOf(error), isError: true);
    }
  }

  Future<void> requestSnapshot() => send(HostCommand.requestSnapshot);

  Future<void> listDevices() => send(HostCommand.listDevices);

  Future<void> revokeDevice(String id) =>
      send(HostCommand.revokeDevice(id));

  Future<void> respondConsent(String id, bool allow) async {
    _consentAnswering = true;
    _answeredConsentId = id;
    _notify();
    await send(HostCommand.respondConsent(id, allow));
  }

  Future<void> togglePrivacy() => send(HostCommand.togglePrivacy);

  /// Asks the host to download, verify and install the virtual gamepad driver.
  Future<void> installGamepadDriver() =>
      send(HostCommand.installGamepadDriver);

  Future<void> restoreDisplay() => send(HostCommand.restoreDisplay);

  Future<void> configureFirewall() => send(HostCommand.configureFirewall);

  Future<void> exportReport() => send(HostCommand.exportReport);

  Future<void> requestLogs() => send(HostCommand.requestLogs);

  Future<void> requestLicenses() => send(HostCommand.requestLicenses);

  Future<void> checkUpdate() => send(HostCommand.checkUpdate);

  /// Answers the current update offer and dismisses its modal.
  Future<void> respondUpdate(bool accept) async {
    final version = _offer?.version ?? _snapshot?.update.offer?.version;
    _decidedOfferVersion = version;
    _offer = null;
    _notify();
    await send(HostCommand.respondUpdate(accept));
  }

  Future<void> restartEngine() => send(HostCommand.restartEngine);

  Future<void> stopEngine() => send(HostCommand.stopEngine);

  Future<void> setHostEnabled(bool enabled) =>
      send(HostCommand.setHostEnabled(enabled));

  Future<void> generateWanPairCode() => send(HostCommand.generateWanPairCode);

  Future<void> cancelWanPairCode() => send(HostCommand.cancelWanPairCode);

  Future<void> clientScanLan() => send(HostCommand.clientScanLan);

  Future<void> clientConnectLan(
    DiscoveredHostInfo host,
    StreamResolutions sizes,
  ) =>
      send(HostCommand.clientConnectLan(
        id: host.id,
        name: host.name,
        address: host.address,
        port: host.port,
      ).forDisplay(sizes));

  Future<void> clientConnectManual(
    String address,
    StreamResolutions sizes, {
    int? port,
  }) =>
      send(HostCommand.clientConnectManual(address, port).forDisplay(sizes));

  Future<void> clientConnectPaired(String id, StreamResolutions sizes) =>
      send(HostCommand.clientConnectPaired(id).forDisplay(sizes));

  Future<void> clientPairWanCode(String code, StreamResolutions sizes) =>
      send(HostCommand.clientPairWanCode(code).forDisplay(sizes));

  Future<void> clientRetrySession(StreamResolutions sizes) =>
      send(HostCommand.clientRetrySession.forDisplay(sizes));

  Future<void> clientCancelSession() => send(HostCommand.clientCancelSession);

  Future<void> clientRemovePaired(String id) =>
      send(HostCommand.clientRemovePaired(id));

  Future<void> clientRenamePaired(String id, String name) =>
      send(HostCommand.clientRenamePaired(id, name));

  Future<void> clientFocusPlayer() => send(HostCommand.clientFocusPlayer);

  Future<void> clientSetAppearance({
    required String accent,
    required bool dark,
  }) =>
      send(HostCommand.clientSetAppearance(accent: accent, dark: dark));

  Future<void> clientSavePersonalTurn({
    required String address,
    required String username,
    String? password,
    required bool enabled,
    required bool relayOnly,
  }) =>
      send(HostCommand.clientSavePersonalTurn(
        address: address,
        username: username,
        password: password,
        enabled: enabled,
        relayOnly: relayOnly,
      ));

  Future<void> clientClearPersonalTurn() =>
      send(HostCommand.clientClearPersonalTurn);

  Future<void> clientSaveStreamSettings(ClientStreamSettings settings) =>
      send(HostCommand.clientSaveStreamSettings(settings));

  Future<void> quitHost() => send(HostCommand.quitHost);

  void selectPage(HostPage page) {
    if (page == HostPage.devices && canListDevices) unawaited(listDevices());
    if (page == HostPage.connect) unawaited(clientScanLan());
    if (_page == page) return;
    _page = page;
    _notify();
  }

  /// Dismisses the host update modal without answering the offer.
  void dismissOffer() {
    if (_offer == null) return;
    _decidedOfferVersion = _offer?.version;
    _offer = null;
    _notify();
  }

  void _onMessage(ServerMessage message) {
    switch (message) {
      case final WelcomeMessage welcome:
        if (welcome.protocol != hostProtocolVersion) {
          _announce(
            '主机使用界面协议版本 ${welcome.protocol}，本界面支持版本 $hostProtocolVersion。',
            isError: true,
          );
        }
        _link = HostLinkState.online;
        _linkError = null;
        _applySnapshot(welcome.snapshot);
      case final SnapshotMessage update:
        _applySnapshot(update.snapshot);
      case final DevicesMessage devices:
        _devices = List<DeviceInfo>.unmodifiable(devices.devices);
        _devicesLoaded = true;
        _notify();
      case final LogsMessage logs:
        _logs = logs.text;
        _logsTruncated = logs.truncated;
        _notify();
      case final LicensesMessage licenses:
        _licenses = licenses.text;
        _notify();
      case final ReportResultMessage report:
        _announce(
          report.ok ? '诊断报告已导出：${report.message}' : '导出诊断报告失败：${report.message}',
          isError: !report.ok,
        );
      case final FirewallResultMessage firewall:
        _announce(firewall.message);
      case final LanStatus status:
        _lan = status;
        _notify();
      case final UpdateOfferMessage update:
        final offer = OfferInfo(
          from: update.from,
          version: update.version,
          notes: update.notes,
        );
        if (offer.version != _decidedOfferVersion) {
          _offer = offer;
          _notify();
        }
      case final UpdateNoticeMessage notice:
        _announce(notice.message);
      case final NavigateMessage navigation:
        selectPage(navigation.page);
      case final ErrorMessage error:
        if (error.code == 'stale_consent') {
          _consentAnswering = false;
        }
        _announce(error.message, isError: true);
      case ShowWindowMessage():
        unawaited(_window.show());
      case HideWindowMessage():
        unawaited(_window.hide());
      case QuitMessage():
        unawaited(_window.quit());
    }
  }

  void _applySnapshot(Snapshot snapshot) {
    final couldListDevices = canListDevices;
    _snapshot = snapshot;
    if (_page == HostPage.devices && canListDevices && !couldListDevices) {
      unawaited(listDevices());
    }
    final devices = snapshot.devices;
    if (devices != null) {
      _devices = List<DeviceInfo>.unmodifiable(devices);
      _devicesLoaded = true;
    }
    if (snapshot.consent?.id != _answeredConsentId) {
      _consentAnswering = false;
      _answeredConsentId = null;
    }
    final offer = snapshot.update.offer;
    if (offer != null && offer.version != _decidedOfferVersion) {
      _offer = offer;
    } else if (offer == null && snapshot.update.state != UpdateState.available) {
      _offer = null;
    }
    _notify();
  }

  void _onVisibility(bool visible) {
    if (_link != HostLinkState.online) return;
    unawaited(send(HostCommand.windowVisibility(visible)));
  }

  void _onStreamError(Object error) {
    // Only transport failures end the session; malformed frames are reported
    // and skipped.
    final fatal = error is HostBridgeException && error.fatal;
    if (!fatal) {
      _announce(_messageOf(error), isError: true);
      return;
    }
    _started = false;
    _link = HostLinkState.offline;
    _lan = null;
    _linkError = _messageOf(error);
    _announce(_linkError!, isError: true);
  }

  void _announce(String message, {bool isError = false}) {
    _notice = HostNotice(
      message: message,
      isError: isError,
      seq: ++_noticeSeq,
    );
    _notify();
  }

  void _notify() {
    if (!_disposed) notifyListeners();
  }

  String _messageOf(Object error) => switch (error) {
        HostBridgeException() => error.message,
        HostProtocolException() => error.message,
        _ => error.toString(),
      };

  @override
  void dispose() {
    _disposed = true;
    unawaited(_messageSub?.cancel());
    unawaited(_errorSub?.cancel());
    unawaited(_visibilitySub?.cancel());
    final bridge = _bridge;
    if (bridge != null) unawaited(bridge.close());
    unawaited(_window.close());
    super.dispose();
  }
}
