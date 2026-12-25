import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import 'player.dart';
import 'session.dart';

final class ConnectionController extends ChangeNotifier {
  ConnectionController(this._loadCore, this._player);

  final SessionCore Function() _loadCore;
  final Player _player;
  final _known = <String, NearbyDevice>{};
  final _paired = <String, PairedDeviceCover>{};
  Set<String> _visible = {};
  SessionCore? _core;
  Future<void>? _discovery;
  SessionPhase phase = SessionPhase.idle;
  String? activeDevice;
  String? discoveryError;
  bool get scanning => _discovery != null;
  bool scanned = false;
  bool _disposed = false;
  bool _loadingCovers = false;
  bool _devicesPageActive = true;
  bool _locating = false;
  bool get locating => _locating;

  bool get canPlayCover => _devicesPageActive && phase == SessionPhase.idle;
  PairedDeviceCover? coverFor(String id) => _paired[id];
  bool isPaired(String id) => _paired.containsKey(id);
  bool isOnlineOnLan(String id) => _visible.contains(id);

  List<NearbyDevice> get pairedDevices => [
        for (final entry in _paired.entries)
          if (_visible.contains(entry.key))
            _known[entry.key] ?? entry.value.device,
        for (final entry in _paired.entries)
          if (!_visible.contains(entry.key))
            _known[entry.key] ?? entry.value.device,
      ];

  List<NearbyDevice> get nearbyUnpaired => _known.values
      .where((d) => _visible.contains(d.id) && !_paired.containsKey(d.id))
      .toList();

  List<NearbyDevice> get previouslySeenUnpaired => _known.values
      .where((d) => !_visible.contains(d.id) && !_paired.containsKey(d.id))
      .toList();

  void setDevicesPageActive(bool active) {
    if (_devicesPageActive == active) return;
    _devicesPageActive = active;
    _refresh();
  }

  List<NearbyDevice> get nearby =>
      _known.values.where((d) => _visible.contains(d.id)).toList();
  List<NearbyDevice> get unavailable => [
        ..._known.values.where((d) => !_visible.contains(d.id)),
        for (final entry in _paired.entries)
          if (!_known.containsKey(entry.key)) entry.value.device
      ];

  Future<void> discover() {
    if (_disposed) return Future.value();
    final pending = _discovery;
    if (pending != null) return pending;
    final request = _discovery = _scan();
    unawaited(_syncCovers(request));
    _refresh();
    return request;
  }

  // Restore paired records immediately, even while discovery is still waiting
  // for a LAN response. A cover request never holds up the list or a launch.
  Future<void> _syncCovers(Future<void> discovery) async {
    if (_loadingCovers || !canPlayCover || _disposed) return;
    _loadingCovers = true;
    try {
      final records = await _player.loadPairedCovers();
      if (_disposed) return;
      _paired
        ..clear()
        ..addEntries(records.map((r) => MapEntry(r.device.id, r)));
      _refresh();
      await discovery;
      if (_disposed || !canPlayCover) return;
      await Future.wait(nearby
          .where((device) => _paired.containsKey(device.id))
          .map(_updateCover));
    } catch (_) {
      // Discovery and local display remain available with an older bridge.
    } finally {
      _loadingCovers = false;
    }
  }

  Future<void> _updateCover(NearbyDevice device) async {
    try {
      final result = await _player.refreshDeviceCover(device);
      if (_disposed) return;
      if (result == null) {
        _paired.remove(device.id);
      } else if (result.device.id == device.id) {
        _paired[device.id] = result;
      }
      _refresh();
    } catch (_) {
      // A transient error can occur after an online host leaves the LAN.
    }
  }

  Future<void> _scan() async {
    try {
      final devices = await Future.sync(_player.discover);
      if (_disposed) return;
      _visible = {for (final device in devices) device.id};
      for (final device in devices) {
        _known[device.id] = device;
      }
      discoveryError = null;
    } catch (_) {
      _visible = {};
      discoveryError = '设备发现暂时不可用，请检查 Wi-Fi 后重新查找。';
    } finally {
      _discovery = null;
      scanned = true;
      _refresh();
    }
  }

  Future<String?> openSettings() async {
    if (_disposed || phase != SessionPhase.idle) return null;
    try {
      await _player.openSettings();
    } catch (_) {
      return '播放设置未能打开，请重试。';
    }
    return null;
  }

  Future<String?> openWanSettings(String deviceId) async {
    if (_disposed || phase != SessionPhase.idle || !_paired.containsKey(deviceId)) return null;
    try {
      await _player.openWanSettings(deviceId);
      return null;
    } catch (_) {
      return '无法打开这台电脑的连接设置。';
    }
  }

  static const _pairCodeAlphabet = '23456789ABCDEFGHJKLMNPQRSTUVWXYZ';

  static String? normalizePairCode(String input) {
    final buffer = StringBuffer();
    for (final unit in input.toUpperCase().codeUnits) {
      final ch = String.fromCharCode(unit);
      if (ch == ' ' || ch == '-' || ch == '\t' || ch == '\r' || ch == '\n') {
        continue;
      }
      if (!_pairCodeAlphabet.contains(ch)) return null;
      buffer.write(ch);
    }
    final normalized = buffer.toString();
    return normalized.length == 8 ? normalized : null;
  }

  Future<String?> connectPairCode(String rawCode) async {
    if (_disposed || _locating || phase != SessionPhase.idle) return null;
    final code = normalizePairCode(rawCode);
    if (code == null) {
      return '配对码格式无效，请输入电脑端显示的 8 位配对码。';
    }
    final SessionCore core;
    final int attemptId;
    try {
      core = _core ??= _loadCore();
      // Reserve the single local player seat without placing the one-time code in the seat target.
      attemptId = core.begin('wan-pair.invalid');
    } catch (_) {
      return '连接组件不可用，请重新安装 FlashLink。';
    }
    if (attemptId <= 0) {
      return attemptId == -2 ? '已有连接正在进行，请先返回设备页。' : '暂时无法发起跨网配对，请稍后重试。';
    }
    activeDevice = null;
    phase = core.phase;
    _refresh();
    try {
      await _player.launchPairCode(code, attemptId, () {
        if (core.event(attemptId, PlayerEvent.opened)) {
          phase = core.phase;
          _refresh();
        }
      });
      core.event(attemptId, PlayerEvent.returned);
    } on PlatformException catch (error) {
      core.event(attemptId, PlayerEvent.launchFailed);
      return error.message?.trim().isNotEmpty == true
          ? error.message
          : '跨网配对未完成，请重试。';
    } catch (_) {
      core.event(attemptId, PlayerEvent.launchFailed);
      return '跨网配对未能开始，请重试。';
    } finally {
      phase = core.phase;
      activeDevice = null;
      _refresh();
      // Pairing may have committed a new host in the native activity that just returned.
      unawaited(_syncCovers(_discovery ?? Future<void>.value()));
    }
    return null;
  }

  Future<String?> connect(NearbyDevice device) async {
    if (_locating) return null;
    final target = _visible.contains(device.id)
        ? _known[device.id]
        : _paired[device.id]?.device;
    return target == null ? null : _launch(target);
  }

  Future<String?> connectAddress(String address) async {
    if (_disposed || _locating || phase != SessionPhase.idle) return null;
    _locating = true;
    _refresh();
    try {
      final matches = await _player.discover(address: address);
      if (_disposed || !_devicesPageActive) return null;
      if (matches.isEmpty) return '这台电脑没有应答，请检查 IP 并确认主机已就绪。';
      if (matches.length != 1) return '这个地址返回了多个设备，请确认电脑 IP 后重试。';
      return _launch(matches.single);
    } on PlatformException catch (e) {
      return e.message ?? '无法连接这台电脑，请检查局域网。';
    } on FormatException {
      return '电脑返回的设备信息无效，请检查 IP 后重试。';
    } finally {
      _locating = false;
      _refresh();
    }
  }

  Future<String?> _launch(NearbyDevice target) async {
    if (_disposed || phase != SessionPhase.idle) return null;
    final SessionCore core;
    final int attemptId;
    try {
      core = _core ??= _loadCore();
      attemptId = core.begin(target.host);
    } catch (_) {
      return '连接组件不可用，请重新安装 FlashLink。';
    }
    if (attemptId <= 0) {
      return attemptId == -2 ? '已有连接正在进行，请先返回设备页。' : '暂时无法连接这台电脑，请刷新设备列表。';
    }
    activeDevice = target.id;
    phase = core.phase;
    _refresh();
    try {
      await _player.launch(
          core.target(attemptId), target.name, target.id, attemptId, () {
        if (core.event(attemptId, PlayerEvent.opened)) {
          phase = core.phase;
          _refresh();
        }
      });
      core.event(attemptId, PlayerEvent.returned);
    } on PlatformException catch (error) {
      core.event(attemptId, PlayerEvent.launchFailed);
      return error.message?.trim().isNotEmpty == true
          ? error.message
          : '连接未完成，请重试。';
    } catch (_) {
      core.event(attemptId, PlayerEvent.launchFailed);
      return '连接未能开始，请重试。';
    } finally {
      phase = core.phase;
      activeDevice = null;
      _refresh();
      // Pairing may have been completed in the activity that just returned.
      unawaited(_syncCovers(_discovery ?? Future<void>.value()));
    }
    return null;
  }

  void _refresh() {
    if (!_disposed) notifyListeners();
  }

  @override
  void dispose() {
    _disposed = true;
    super.dispose();
  }
}
