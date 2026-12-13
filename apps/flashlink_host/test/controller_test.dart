import 'package:flashlink_host/bridge.dart';
import 'package:flashlink_host/controller.dart';
import 'package:flashlink_host/protocol.dart';
import 'package:flashlink_host/stream_resolution.dart';
import 'package:flutter_test/flutter_test.dart';

import 'fakes.dart';

void main() {
  test('every connection path includes only the latest Auto size',
      () async {
    final bridge = FakeHostBridge();
    final controller = HostUiController(bridge: bridge);
    addTearDown(controller.dispose);
    await controller.start();
    bridge.commands.clear();
    final display = StreamResolutions.forDisplay(2560, 1600);
    const host = DiscoveredHostInfo(
      id: 'desktop',
      name: 'Desktop',
      address: '192.168.1.8',
      port: 47989,
      paired: false,
    );
    await controller.clientConnectLan(host, display);
    await controller.clientConnectManual(host.address, display);
    await controller.clientConnectPaired(host.id, display);
    await controller.clientPairWanCode('AB34-CD56', display);
    await controller.clientRetrySession(StreamResolutions.forDisplay(1920, 1080));
    expect(bridge.commands.map((c) => c.type), [
      'client_connect_lan',
      'client_connect_manual',
      'client_connect_paired',
      'client_pair_wan_code',
      'client_retry_session',
    ]);
    for (final command in bridge.commands.take(4)) {
      expect(command.args['stream_sizes'], {
        'auto': [2560, 1600],
      });
    }
    expect(bridge.commands.last.args['stream_sizes'],
        StreamResolutions.forDisplay(1920, 1080).toJson());
  });

  test('start connects and applies the welcome snapshot', () async {
    final bridge = FakeHostBridge();
    final controller = HostUiController(bridge: bridge);
    addTearDown(controller.dispose);

    await controller.start();
    expect(controller.link, HostLinkState.online);
    expect(bridge.connects, 1);
    expect(
      bridge.commands.map((command) => command.type),
      contains('request_snapshot'),
    );

    bridge.emit(welcome(sampleSnapshot(
      consent: const ConsentRequest(
        id: 'pair-1',
        name: 'Pixel 9',
        address: '192.168.1.9',
        code: '482913',
      ),
    )));
    await pumpEventQueue();

    expect(controller.snapshot?.hostName, 'DESKTOP-TEST');
    expect(controller.snapshot?.engine.state, EngineState.online);
    expect(controller.consent?.name, 'Pixel 9');
    expect(controller.consent?.code, '482913');
  });

  test('the gamepad driver install request reaches the host', () async {
    final bridge = FakeHostBridge();
    final controller = HostUiController(bridge: bridge);
    addTearDown(controller.dispose);

    await controller.start();
    bridge.emit(welcome(sampleSnapshot()));
    await pumpEventQueue();
    bridge.commands.clear();

    await controller.installGamepadDriver();
    expect(bridge.commands.single.type, 'install_gamepad_driver');
    expect(controller.snapshot?.gamepad.control, GamepadControl.ready);
  });

  test('consent answers are sent once and reset when the host dismisses',
      () async {
    final bridge = FakeHostBridge();
    final controller = HostUiController(bridge: bridge);
    addTearDown(controller.dispose);

    await controller.start();
    bridge.emit(welcome(sampleSnapshot(
      consent: const ConsentRequest(
        id: 'pair-1',
        name: 'Pixel',
        address: '192.168.1.9',
        code: '111111',
      ),
    )));
    await pumpEventQueue();
    bridge.commands.clear();

    await controller.respondConsent('pair-1', true);
    expect(controller.consentAnswering, isTrue);
    expect(bridge.commands.single.toJson(), <String, Object?>{
      'type': 'respond_consent',
      'id': 'pair-1',
      'allow': true,
    });

    // A snapshot still carrying the same request keeps the buttons disabled.
    bridge.emit(SnapshotMessage(
      snapshot: sampleSnapshot(
        consent: const ConsentRequest(
          id: 'pair-1',
          name: 'Pixel',
          address: '192.168.1.9',
          code: '111111',
        ),
      ),
    ));
    await pumpEventQueue();
    expect(controller.consentAnswering, isTrue);

    bridge.emit(SnapshotMessage(snapshot: sampleSnapshot()));
    await pumpEventQueue();
    expect(controller.consent, isNull);
    expect(controller.consentAnswering, isFalse);
  });

  test('stale consent errors re-enable the consent buttons', () async {
    final bridge = FakeHostBridge();
    final controller = HostUiController(bridge: bridge);
    addTearDown(controller.dispose);
    await controller.start();
    bridge.emit(welcome(sampleSnapshot()));
    await pumpEventQueue();

    await controller.respondConsent('pair-9', false);
    expect(controller.consentAnswering, isTrue);
    bridge.emit(const ErrorMessage(
      code: 'stale_consent',
      message: '连接请求已结束。',
    ));
    await pumpEventQueue();
    expect(controller.consentAnswering, isFalse);
    expect(controller.notice?.message, '连接请求已结束。');
    expect(controller.notice?.isError, isTrue);
  });

  test('window commands drive the native channel and visibility is reported',
      () async {
    final bridge = FakeHostBridge();
    final window = FakeWindowChannel();
    final controller = HostUiController(bridge: bridge, window: window);
    addTearDown(controller.dispose);

    await controller.start();
    bridge.emit(welcome(sampleSnapshot()));
    await pumpEventQueue();
    bridge.commands.clear();

    bridge.emit(const ShowWindowMessage());
    await pumpEventQueue();
    expect(window.calls, contains('show'));

    bridge.emit(const HideWindowMessage());
    await pumpEventQueue();
    expect(window.calls, contains('hide'));

    window.emit(false);
    await pumpEventQueue();
    expect(bridge.commands.single.toJson(), <String, Object?>{
      'type': 'window_visibility',
      'visible': false,
    });

    bridge.emit(const QuitMessage());
    await pumpEventQueue();
    expect(window.calls, contains('quit'));
  });

  test('navigate messages switch views', () async {
    final bridge = FakeHostBridge();
    final controller = HostUiController(bridge: bridge);
    addTearDown(controller.dispose);
    await controller.start();
    bridge.emit(welcome(sampleSnapshot()));
    await pumpEventQueue();

    expect(controller.page, HostPage.console);
    bridge.emit(const NavigateMessage(page: HostPage.devices));
    await pumpEventQueue();
    expect(controller.page, HostPage.devices);
    expect(bridge.commands.where((c) => c.type == 'list_devices'), hasLength(1));
    bridge.emit(const NavigateMessage(page: HostPage.update));
    await pumpEventQueue();
    expect(controller.page, HostPage.update);

    controller.selectPage(HostPage.logs);
    expect(controller.page, HostPage.logs);
    controller.selectPage(HostPage.devices);
    expect(bridge.commands.where((c) => c.type == 'list_devices'), hasLength(2));
  });

  test('devices, logs and licenses update the model', () async {
    final bridge = FakeHostBridge();
    final controller = HostUiController(bridge: bridge);
    addTearDown(controller.dispose);
    await controller.start();
    bridge.emit(welcome(sampleSnapshot()));
    await pumpEventQueue();

    expect(controller.devicesLoaded, isFalse);
    bridge.emit(const DevicesMessage(devices: [
      DeviceInfo(id: 'dev-1', name: 'Pixel 9', enabled: true),
    ]));
    await pumpEventQueue();
    expect(controller.devicesLoaded, isTrue);
    expect(controller.devices.single.name, 'Pixel 9');

    bridge.emit(const LogsMessage(text: 'sunshine ready', truncated: true));
    await pumpEventQueue();
    expect(controller.logs, 'sunshine ready');
    expect(controller.logsTruncated, isTrue);

    bridge.emit(const LicensesMessage(text: 'GPL-3.0-only'));
    await pumpEventQueue();
    expect(controller.licenses, 'GPL-3.0-only');
  });

  test('update offers are remembered and answered exactly once', () async {
    final bridge = FakeHostBridge();
    final controller = HostUiController(bridge: bridge);
    addTearDown(controller.dispose);
    await controller.start();
    bridge.emit(welcome(sampleSnapshot()));
    await pumpEventQueue();

    bridge.emit(const UpdateOfferMessage(
      from: '0.4.0',
      version: '0.5.0',
      notes: '修复若干问题',
    ));
    await pumpEventQueue();
    expect(controller.offer?.version, '0.5.0');
    expect(controller.visibleOffer?.version, '0.5.0');

    bridge.commands.clear();
    await controller.respondUpdate(true);
    expect(controller.offer, isNull);
    expect(bridge.commands.single.toJson(), <String, Object?>{
      'type': 'respond_update',
      'accept': true,
    });

    // A later snapshot still advertising the same offer must not re-open it.
    bridge.emit(SnapshotMessage(
      snapshot: sampleSnapshot(
        update: const UpdateInfo(
          state: UpdateState.available,
          text: '有新版本',
          offer: OfferInfo(from: '0.4.0', version: '0.5.0', notes: '修复若干问题'),
        ),
      ),
    ));
    await pumpEventQueue();
    expect(controller.offer, isNull);
    expect(controller.visibleOffer?.version, '0.5.0');
  });

  test('operations send the documented commands', () async {
    final bridge = FakeHostBridge();
    final controller = HostUiController(bridge: bridge);
    addTearDown(controller.dispose);
    await controller.start();
    bridge.emit(welcome(sampleSnapshot()));
    await pumpEventQueue();
    bridge.commands.clear();

    await controller.requestSnapshot();
    await controller.listDevices();
    await controller.revokeDevice('dev-1');
    await controller.togglePrivacy();
    await controller.restoreDisplay();
    await controller.configureFirewall();
    await controller.exportReport();
    await controller.requestLogs();
    await controller.requestLicenses();
    await controller.checkUpdate();
    await controller.restartEngine();
    await controller.stopEngine();
    await controller.quitHost();

    expect(
      bridge.commands.map((command) => command.type).toList(),
      <String>[
        'request_snapshot',
        'list_devices',
        'revoke_device',
        'toggle_privacy',
        'restore_display',
        'configure_firewall',
        'export_report',
        'request_logs',
        'request_licenses',
        'check_update',
        'restart_engine',
        'stop_engine',
        'quit_host',
      ],
    );
    expect(bridge.commands[2].toJson(), <String, Object?>{
      'type': 'revoke_device',
      'id': 'dev-1',
    });
  });

  test('protocol errors are non-fatal; transport errors disconnect', () async {
    final bridge = FakeHostBridge();
    final controller = HostUiController(bridge: bridge);
    addTearDown(controller.dispose);
    await controller.start();
    bridge.emit(welcome(sampleSnapshot()));
    await pumpEventQueue();

    bridge.fail(const HostProtocolException('无法解析的界面消息。'));
    await pumpEventQueue();
    expect(controller.link, HostLinkState.online);
    expect(controller.notice?.message, '无法解析的界面消息。');
    expect(controller.notice?.isError, isTrue);

    bridge.fail(const HostBridgeException('与主机的界面连接已断开。', fatal: true));
    await pumpEventQueue();
    expect(controller.link, HostLinkState.offline);
    expect(controller.linkError, '与主机的界面连接已断开。');
  });

  test('report and firewall results become notices', () async {
    final bridge = FakeHostBridge();
    final controller = HostUiController(bridge: bridge);
    addTearDown(controller.dispose);
    await controller.start();
    bridge.emit(welcome(sampleSnapshot()));
    await pumpEventQueue();

    bridge.emit(const FirewallResultMessage(message: '专用网络规则已更新。'));
    await pumpEventQueue();
    expect(controller.notice?.message, '专用网络规则已更新。');
    expect(controller.notice?.isError, isFalse);

    final before = controller.notice!.seq;
    bridge.emit(const ReportResultMessage(ok: false, message: '没有权限'));
    await pumpEventQueue();
    expect(controller.notice!.seq, greaterThan(before));
    expect(controller.notice?.isError, isTrue);
    expect(controller.notice?.message, contains('没有权限'));
  });

  test('preview mode renders a snapshot without a bridge', () {
    final controller = HostUiController.preview(snapshot: sampleSnapshot());
    addTearDown(controller.dispose);
    expect(controller.canConnect, isFalse);
    expect(controller.link, HostLinkState.online);
    expect(controller.snapshot?.hostName, 'DESKTOP-TEST');

    final offline = HostUiController.preview(message: '未检测到主机。');
    addTearDown(offline.dispose);
    expect(offline.link, HostLinkState.offline);
    expect(offline.linkError, '未检测到主机。');
  });
}
