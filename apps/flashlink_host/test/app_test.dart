import 'package:flashlink/design.dart';
import 'package:flashlink/device_cover.dart';
import 'package:flashlink_host/app.dart';
import 'package:flashlink_host/controller.dart';
import 'package:flashlink_host/protocol.dart';
import 'package:flashlink_host/stream_resolution.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

import 'fakes.dart';

/// Pumps the app at desktop size with a connected fake host.
Future<(HostUiController, FakeHostBridge)> _pumpConnected(
  WidgetTester tester,
  Snapshot snapshot, {
  FlAccentController? accent,
}) async {
  tester.view.physicalSize = const Size(1400, 900);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);

  final bridge = FakeHostBridge();
  final controller = HostUiController(bridge: bridge);
  addTearDown(controller.dispose);
  await controller.start();
  bridge.emit(welcome(snapshot));
  // pumpEventQueue uses a zero-delay timer, which fake async never fires
  // without a frame; flush the stream microtasks directly instead.
  await tester.idle();

  await tester.pumpWidget(
    FlashLinkHostApp(
      controller: controller,
      accent: accent ?? FlAccentController(),
    ),
  );
  await tester.pumpAndSettle();
  return (controller, bridge);
}

void main() {
  testWidgets('host only warns about LAN issues and uses the existing refresh',
      (tester) async {
    final (_, bridge) = await _pumpConnected(tester, sampleSnapshot());
    expect(find.textContaining('检测到公用网络'), findsNothing);
    bridge.emit(ServerMessage.fromMap(lanFrame()));
    await tester.pumpAndSettle();
    expect(find.textContaining('检测到公用网络'), findsOneWidget);
    expect(find.text('查看网络检测'), findsNothing);
    expect(find.text('设为专用网络'), findsNothing);
    await tester.tap(find.text('刷新状态'));
    expect(bridge.commands.last.type, 'request_snapshot');
    bridge.emit(ServerMessage.fromMap(lanFrame(category: 'private')));
    await tester.pumpAndSettle();
    expect(find.textContaining('检测到公用网络'), findsNothing);
    bridge.emit(ServerMessage.fromMap(
        lanFrame(category: 'private', running: true)));
    await tester.pumpAndSettle();
    expect(find.textContaining('部分端口未监听'), findsOneWidget);
    bridge.emit(ServerMessage.fromMap(lanFrame(firewall: 'missing')));
    await tester.tap(find.byKey(const ValueKey<String>('nav-settings')));
    await tester.pumpAndSettle();
    expect(find.text('局域网连接检测'), findsNothing);
    expect(find.text('设为专用网络'), findsNothing);
    expect(find.text('重新检测'), findsNothing);
    expect(find.text('防火墙规则'), findsOneWidget);
    expect(bridge.commands.where((c) => c.type.startsWith('lan_')), isEmpty);
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('LAN warning follows hosting and engine state', (tester) async {
    final (_, bridge) = await _pumpConnected(tester, sampleSnapshot());
    bridge.emit(ServerMessage.fromMap(lanFrame()));
    await tester.pumpAndSettle();
    expect(find.textContaining('检测到公用网络'), findsOneWidget);
    for (final snapshot in [
      sampleSnapshot(hostEnabled: false),
      sampleSnapshot(engine: EngineState.paused),
      sampleSnapshot(engine: EngineState.stopped),
      sampleSnapshot(engine: EngineState.failed),
    ]) {
      bridge.emit(SnapshotMessage(snapshot: snapshot));
      await tester.pumpAndSettle();
      expect(find.textContaining('检测到公用网络'), findsNothing);
      expect(find.text('允许其他设备连接本机'), findsOneWidget);
    }
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('save a personal signaling profile and switch servers from Settings', (tester) async {
    const profile = '{"url":"https://signal.example:8443"}';
    Snapshot withSignal(String source, String url, [String? saved]) =>
        sampleSnapshot(signaling: SignalSettings.fromJson({
          'source': source, 'url': url, 'profile': saved,
        }));
    // A legacy host may still include the built-in IP and port.
    const legacy = 'https://192.0.2.42:8443';
    final snapshot = withSignal('default', legacy);
    expect(snapshot.signaling!.url, isEmpty);
    final (_, bridge) = await _pumpConnected(tester, snapshot);
    await tester.tap(find.byKey(const ValueKey<String>('nav-settings')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('信令服务器'));
    await tester.pumpAndSettle();
    expect(find.text('官方信令'), findsOneWidget);
    expect(find.textContaining('192.0.2.42'), findsNothing);
    expect(find.textContaining('8443'), findsNothing);
    expect(find.byTooltip('复制信令配置'), findsNothing);
    await tester.tap(find.text('导入自建配置'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), profile);
    await tester.tap(find.text('仅保存'));
    await tester.pumpAndSettle();
    expect(bridge.commands.last.toJson(), HostCommand.importSignaling(profile, activate: false).toJson());
    bridge.emit(SnapshotMessage(snapshot: withSignal('default', legacy, profile)));
    await tester.pumpAndSettle();
    expect(find.byTooltip('复制信令配置'), findsNothing);
    await tester.tap(find.text('使用已保存的自建配置'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('切换'));
    await tester.pumpAndSettle();
    expect(bridge.commands.last.toJson(), HostCommand.importSignaling(profile, activate: true).toJson());
    bridge.emit(SnapshotMessage(snapshot: withSignal('personal', 'https://signal.example:8443', profile)));
    await tester.pumpAndSettle();
    expect(find.text('自建信令 · https://signal.example:8443'), findsOneWidget);
    expect(find.byTooltip('复制信令配置'), findsOneWidget);
    await tester.tap(find.text('恢复官方'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('切换'));
    await tester.pumpAndSettle();
    expect(bridge.commands.last.type, 'restore_signaling');
    bridge.emit(SnapshotMessage(snapshot: withSignal('default', '', profile)));
    await tester.pumpAndSettle();
    expect(find.text('官方信令'), findsOneWidget);
    expect(find.textContaining('配置无法读取'), findsNothing);
    expect(find.byTooltip('复制信令配置'), findsNothing);
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('console shows host, endpoint and privacy card without quick tools',
      (tester) async {
    final (_, bridge) = await _pumpConnected(tester, sampleSnapshot());

    expect(find.text('本机被控'), findsWidgets);
    expect(find.text('DESKTOP-TEST'), findsOneWidget);
    expect(find.text('192.168.1.5:47989'), findsOneWidget);
    expect(find.text('防窥虚拟屏'), findsOneWidget);
    expect(find.text('快捷工具'), findsNothing);
    expect(find.text('已授权设备'), findsOneWidget);
    expect(find.text('设置'), findsOneWidget);
    expect(find.text('已就绪'), findsWidgets);

    await tester.tap(find.byKey(const ValueKey<String>('nav-settings')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey<String>('check-update')));
    await tester.pump();
    expect(
      bridge.commands.where((command) => command.type == 'check_update'),
      hasLength(1),
    );
    expect(find.text('防火墙规则'), findsOneWidget);
    expect(find.text('导出诊断报告'), findsOneWidget);

    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('consent modal answers and closes when the host dismisses it',
      (tester) async {
    final (_, bridge) = await _pumpConnected(
      tester,
      sampleSnapshot(
        consent: const ConsentRequest(
          id: 'pair-1',
          name: 'Pixel 9',
          address: '192.168.1.9',
          code: '482913',
        ),
      ),
    );

    expect(find.text('首次连接请求'), findsOneWidget);
    expect(find.text('Pixel 9'), findsWidgets);
    expect(find.text('192.168.1.9'), findsOneWidget);
    expect(find.text('确认码'), findsOneWidget);
    expect(find.text('482913'), findsOneWidget);
    expect(find.text('允许连接'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey<String>('consent-allow')));
    await tester.pump();
    expect(find.text('正在处理…'), findsOneWidget);

    final answer = bridge.commands
        .lastWhere((command) => command.type == 'respond_consent');
    expect(answer.toJson(), <String, Object?>{
      'type': 'respond_consent',
      'id': 'pair-1',
      'allow': true,
    });

    bridge.emit(SnapshotMessage(snapshot: sampleSnapshot()));
    await tester.idle();
    await tester.pumpAndSettle();
    expect(find.text('首次连接请求'), findsNothing);

    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('pairing Enter follows focus and defaults to deny',
      (tester) async {
    final (_, bridge) = await _pumpConnected(tester, sampleSnapshot());
    for (final allow in [false, true]) {
      final id = 'pair-$allow';
      bridge.emit(SnapshotMessage(
        snapshot: sampleSnapshot(
          consent: ConsentRequest(
            id: id,
            address: '192.168.1.4',
            name: 'Pixel',
            code: '123456',
          ),
        ),
      ));
      await tester.pumpAndSettle();
      final deny = Focus.of(tester.element(find.text('拒绝')));
      expect(deny.hasPrimaryFocus, isTrue);
      if (allow) {
        Focus.of(tester.element(find.text('允许连接'))).requestFocus();
        await tester.pump();
      }
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(bridge.commands.last.toJson(),
          {'type': 'respond_consent', 'id': id, 'allow': allow});
    }
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('restoring the physical display requires confirmation',
      (tester) async {
    final (_, bridge) = await _pumpConnected(
      tester,
      sampleSnapshot(engine: EngineState.stopped),
    );
    for (final choice in ['取消', '确认恢复']) {
      final restore = find.text('恢复实体屏');
      await tester.ensureVisible(restore);
      await tester.tap(restore);
      await tester.pumpAndSettle();
      expect(bridge.commands.where((c) => c.type == 'restore_display'), isEmpty);
      await tester.tap(find.text(choice));
      await tester.pumpAndSettle();
    }
    expect(bridge.commands.where((c) => c.type == 'restore_display'), hasLength(1));
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('same-name devices stay distinct and only the chosen ID is revoked',
      (tester) async {
    final (_, bridge) = await _pumpConnected(
      tester,
      sampleSnapshot(engine: EngineState.stopped),
    );

    await tester.tap(find.byKey(const ValueKey<String>('nav-devices')));
    await tester.pumpAndSettle();
    expect(find.text('等待主机就绪'), findsOneWidget);
    expect(bridge.commands.where((c) => c.type == 'list_devices'), isEmpty);
    bridge.emit(SnapshotMessage(snapshot: sampleSnapshot()));
    await tester.pumpAndSettle();
    expect(bridge.commands.where((c) => c.type == 'list_devices'), hasLength(1));
    bridge.emit(const DevicesMessage(devices: [
      DeviceInfo(id: 'dev-1', name: 'Pixel 9', enabled: true),
      DeviceInfo(id: 'dev-2', name: 'Pixel 9', enabled: true),
    ]));
    await tester.pumpAndSettle();
    expect(find.text('Pixel 9'), findsNWidgets(2));
    expect(find.text('已启用'), findsNWidgets(2));
    expect(find.text('设备 ID：dev-1'), findsOneWidget);
    expect(find.text('设备 ID：dev-2'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey<String>('revoke-dev-2')));
    await tester.pumpAndSettle();
    expect(find.text('撤销设备授权？'), findsOneWidget);
    expect(
      find.descendant(
        of: find.byType(AlertDialog),
        matching: find.textContaining('设备 ID：dev-2'),
      ),
      findsOneWidget,
    );

    await tester.tap(find.byKey(const ValueKey<String>('revoke-confirm')));
    await tester.pumpAndSettle();
    final revoked = bridge.commands
        .where((command) => command.type == 'revoke_device');
    expect(revoked.single.toJson(), <String, Object?>{
      'type': 'revoke_device',
      'id': 'dev-2',
    });
    bridge.emit(const DevicesMessage(devices: [
      DeviceInfo(id: 'dev-1', name: 'Pixel 9', enabled: true),
    ]));
    await tester.pumpAndSettle();
    expect(find.text('设备 ID：dev-1'), findsOneWidget);
    expect(find.text('设备 ID：dev-2'), findsNothing);

    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('update offer modal answers and disappears', (tester) async {
    final (_, bridge) = await _pumpConnected(
      tester,
      sampleSnapshot(
        update: const UpdateInfo(
          state: UpdateState.available,
          text: '有新版本 0.5.0',
          offer: OfferInfo(
            from: '0.4.0',
            version: '0.5.0',
            notes: '修复若干问题',
          ),
        ),
      ),
    );

    expect(find.text('发现新版本 0.5.0'), findsOneWidget);
    expect(find.textContaining('修复若干问题'), findsWidgets);

    await tester.tap(find.byKey(const ValueKey<String>('offer-accept')));
    await tester.pumpAndSettle();
    expect(find.text('发现新版本 0.5.0'), findsNothing);

    final answer = bridge.commands
        .lastWhere((command) => command.type == 'respond_update');
    expect(answer.toJson(), <String, Object?>{
      'type': 'respond_update',
      'accept': true,
    });

    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('settings renders update download progress', (tester) async {
    await _pumpConnected(
      tester,
      sampleSnapshot(
        update: const UpdateInfo(
          state: UpdateState.downloading,
          text: '正在下载更新',
          progress: UpdateProgress(done: 50, total: 200),
        ),
      ),
    );

    await tester.tap(find.byKey(const ValueKey<String>('nav-settings')));
    await tester.pumpAndSettle();
    expect(find.text('25%'), findsOneWidget);
    expect(find.text('50 B / 200 B'), findsOneWidget);
    expect(find.byType(LinearProgressIndicator), findsOneWidget);

    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('logs and licenses render inside settings tabs', (tester) async {
    final (_, bridge) = await _pumpConnected(tester, sampleSnapshot());
    bridge.emit(
      const LogsMessage(text: 'sunshine ready\nlistening on 47989', truncated: true),
    );
    bridge.emit(const LicensesMessage(text: 'GPL-3.0-only\nMIT'));
    await tester.idle();

    bridge.emit(const NavigateMessage(page: HostPage.logs));
    await tester.idle();
    await tester.pumpAndSettle();
    expect(find.textContaining('sunshine ready'), findsOneWidget);
    expect(find.text('仅显示最近 256 KiB'), findsOneWidget);

    await tester.tap(find.text('开源许可'));
    await tester.pumpAndSettle();
    expect(find.textContaining('GPL-3.0-only'), findsOneWidget);

    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('reduced motion leaves entrances fully visible', (tester) async {
    tester.platformDispatcher.accessibilityFeaturesTestValue =
        const FakeAccessibilityFeatures(disableAnimations: true);
    addTearDown(
        tester.platformDispatcher.clearAccessibilityFeaturesTestValue);

    await _pumpConnected(tester, sampleSnapshot());

    final fades =
        tester.widgetList<FadeTransition>(find.byType(FadeTransition));
    expect(fades, isNotEmpty);
    for (final fade in fades) {
      expect(fade.opacity.value, 1);
    }
    expect(tester.takeException(), isNull);

    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('dark mode uses the shared palette', (tester) async {
    tester.platformDispatcher.platformBrightnessTestValue = Brightness.dark;
    addTearDown(
        tester.platformDispatcher.clearPlatformBrightnessTestValue);

    await _pumpConnected(tester, sampleSnapshot());

    final heading = find.text('本机被控').first;
    expect(Theme.of(tester.element(heading)).brightness, Brightness.dark);

    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('settings switches theme accent across all five themes',
      (tester) async {
    final accent = FlAccentController();
    addTearDown(accent.dispose);
    await _pumpConnected(tester, sampleSnapshot(), accent: accent);

    await tester.tap(find.byKey(const ValueKey<String>('nav-settings')));
    await tester.pumpAndSettle();
    expect(find.text('主题色'), findsOneWidget);

    for (final option in FlAccent.values) {
      await tester.tap(
        find.byKey(ValueKey<String>('accent-${option.storageKey}')),
      );
      await tester.pumpAndSettle();
      expect(accent.value, option);
      final palette = FlPalette.of(tester.element(find.text('主题色')));
      expect(palette.accent, option);
    }

    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('offline preview shows a friendly error', (tester) async {
    final controller =
        HostUiController.preview(message: '未检测到主机桥接环境变量。');
    addTearDown(controller.dispose);

    await tester.pumpWidget(FlashLinkHostApp(controller: controller));
    await tester.pumpAndSettle();

    expect(find.text('未连接到本机服务'), findsOneWidget);
    expect(find.text('未检测到主机桥接环境变量。'), findsOneWidget);
    expect(find.text('重新连接'), findsNothing);

    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('connect page supports WAN pairing code, paired list, and host toggle',
      (tester) async {
    final (_, bridge) = await _pumpConnected(
      tester,
      sampleSnapshot(
        hostEnabled: true,
        wanPair: const WanPairInfo(
          code: 'AB34-CD56',
          expiresInSecs: 110,
          status: '等待控制端输入配对码…',
        ),
        client: const ClientSnapshot(
          deviceName: 'FlashLink Windows LAPTOP',
          scanning: false,
          discovered: <DiscoveredHostInfo>[
            DiscoveredHostInfo(
              id: 'host-lan-1',
              name: 'Home-Desktop',
              address: '192.168.1.50',
              port: 47989,
              paired: false,
            ),
          ],
          paired: <PairedHostInfo>[
            PairedHostInfo(
              id: 'host-paired-1',
              name: 'Studio-PC',
              address: '192.168.1.60',
              port: 47989,
              lastRoute: '跨网 P2P 直连',
              onlineLan: false,
            ),
          ],
          session: ClientSessionInfo(
            phase: ClientSessionPhase.failed,
            hostId: 'host-paired-1',
            hostName: 'Studio-PC',
            route: '跨网 P2P 直连',
            stage: '连接未完成',
            failureCategory: FailureCategory.directConnectFailed,
            errorMessage: '当前网络环境无法建立直连。',
            diagnostic: 'stun_mapping_changed',
            canRetry: true,
          ),
        ),
      ),
    );

    // Console shows host toggle & active WAN pairing code (also echoed in sidebar mini card).
    expect(find.text('允许其他设备连接本机'), findsOneWidget);
    expect(find.text('AB34-CD56'), findsWidgets);

    // Navigate to "远程桌面".
    await tester.tap(find.byKey(const ValueKey<String>('nav-connect')));
    await tester.pumpAndSettle();

    expect(find.text('Studio-PC'), findsOneWidget);
    expect(find.text('Home-Desktop'), findsOneWidget);
    expect(find.text('进入桌面'), findsOneWidget);
    expect(find.text('无法建立直连'), findsOneWidget);
    expect(find.text('重试连接'), findsOneWidget);
    await tester.tap(find.text('重试连接'));
    await tester.pump();
    expect(
      bridge.commands.last.toJson(),
      HostCommand.clientRetrySession
          .forDisplay(StreamResolutions.forView(tester.view))
          .toJson(),
    );

    // Open the unified "连接新电脑" modal and submit a WAN pairing code.
    await tester.tap(find.byKey(const ValueKey<String>('connect-new-pc')));
    await tester.pumpAndSettle();
    await tester.enterText(
      find.byKey(const ValueKey<String>('wan-pair-code-input')),
      'XY78-ZW99',
    );
    await tester.tap(find.byKey(const ValueKey<String>('connect-new-submit')));
    await tester.pumpAndSettle();
    expect(
      bridge.commands.last.toJson(),
      HostCommand.clientPairWanCode('XY78-ZW99')
          .forDisplay(StreamResolutions.forView(tester.view))
          .toJson(),
    );

    // When streaming, clicking "回到串流窗口" sends client_focus_player.
    bridge.emit(
      SnapshotMessage(
        snapshot: sampleSnapshot(
          client: const ClientSnapshot(
            deviceName: 'FlashLink Windows LAPTOP',
            paired: <PairedHostInfo>[
              PairedHostInfo(
                id: 'host-paired-1',
                name: 'Studio-PC',
                address: '192.168.1.60',
                port: 47989,
                lastRoute: '局域网直连',
                onlineLan: true,
              ),
            ],
            session: ClientSessionInfo(
              phase: ClientSessionPhase.streaming,
              hostId: 'host-paired-1',
              hostName: 'Studio-PC',
              route: '局域网直连',
              stage: '正在串流（局域网直连）',
            ),
          ),
        ),
      ),
    );
    await tester.idle();
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey<String>('focus-player')));
    await tester.pump();
    expect(
      bridge.commands.last.toJson(),
      HostCommand.clientFocusPlayer.toJson(),
    );

    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('unregistered codes cannot be copied and remain cancellable',
      (tester) async {
    final (_, bridge) = await _pumpConnected(tester, sampleSnapshot(
      wanPair: const WanPairInfo(
        code: '', expiresInSecs: 0, status: '正在注册配对码…',
      ),
    ));
    expect(find.text('正在注册配对码…'), findsWidgets);
    expect(find.byTooltip('复制跨网配对码'), findsNothing);
    expect(find.textContaining('剩余 0 秒'), findsNothing);
    await tester.tap(find.text('取消配对'));
    await tester.pump();
    expect(bridge.commands.last.toJson(), HostCommand.cancelWanPairCode.toJson());
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('first connection validates the code and preserves it across TURN setup',
      (tester) async {
    final (_, bridge) = await _pumpConnected(
      tester, sampleSnapshot(client: const ClientSnapshot()),
    );
    tester.view.physicalSize = const Size(960, 640);
    await tester.tap(find.byKey(const ValueKey<String>('nav-connect')));
    await tester.pumpAndSettle();
    expect(find.text('扫描局域网'), findsOneWidget);
    await tester.tap(find.text('输入跨网配对码'));
    await tester.pumpAndSettle();
    final code = find.byKey(const ValueKey<String>('wan-pair-code-input'));
    final submit = find.byKey(const ValueKey<String>('connect-new-submit'));
    await tester.enterText(code, 'IO01-2345');
    await tester.tap(submit);
    await tester.pumpAndSettle();
    expect(find.textContaining('不含数字'), findsOneWidget);
    expect(bridge.commands.where((c) => c.type == 'client_pair_wan_code'), isEmpty);
    await tester.enterText(code, 'k7fm-2x9p');
    await tester.pumpAndSettle();
    expect(find.textContaining('无需连接同一网络'), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey<String>('pair-relay-settings')));
    await tester.pumpAndSettle();
    expect(find.text('启用个人中继'), findsOneWidget);
    expect(find.textContaining('无法直连时自动尝试个人中继'), findsOneWidget);
    await tester.tap(find.text('始终使用此中继'));
    await tester.pumpAndSettle();
    expect(find.text('已设置为仅使用个人中继'), findsOneWidget);
    await tester.tap(find.text('取消').last);
    await tester.pumpAndSettle();
    await tester.tap(submit);
    await tester.pumpAndSettle();
    expect(
      bridge.commands.last.toJson(),
      HostCommand.clientPairWanCode('K7FM-2X9P')
          .forDisplay(StreamResolutions.forView(tester.view))
          .toJson(),
    );
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('only connection path failures suggest relay settings',
      (tester) async {
    ClientSnapshot failed(String category) => ClientSnapshot.fromJson({
          'session': {
            'phase': 'failed',
            'failure_category': category,
            'can_retry': true,
          },
        });
    final (_, bridge) = await _pumpConnected(
      tester,
      sampleSnapshot(client: failed('direct_connect_failed')),
    );
    await tester.tap(find.byKey(const ValueKey<String>('nav-connect')));
    await tester.pumpAndSettle();
    expect(find.text('无法建立直连'), findsOneWidget);
    expect(find.text('配置个人中继'), findsOneWidget);

    for (final (category, title) in [
      ('connection_setup_failed', '连接准备失败'),
      ('auth_revoked', '设备身份验证失败'),
      ('signaling_unavailable', '信令请求失败'),
      ('host_offline', '无法联系被控电脑'),
      ('stream_connection_failed', '串流连接失败'),
    ]) {
      bridge.emit(SnapshotMessage(snapshot: sampleSnapshot(client: failed(category))));
      await tester.pumpAndSettle();
      expect(find.text(title), findsOneWidget);
      expect(find.text('配置个人中继'), findsNothing);
      expect(find.text('重试连接'), findsOneWidget);
    }
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('live QUIC diagnostics update and copy only the displayed metrics',
      (tester) async {
    Snapshot live(String? transport, String path, String metrics) =>
        sampleSnapshot(
          client: ClientSnapshot.fromJson({
            'session': {
              'phase': 'streaming',
              'actual_path': path,
              'transport': transport,
              'diagnostic': 'transport=quic-v2 path=ice_direct $metrics '
                  'turn=192.168.0.1 password=secret video_drop=3junk',
            },
          }),
        );

    final (_, bridge) = await _pumpConnected(
      tester,
      live('quic-v2', 'ice_direct', 'family=ipv4 rtt_us=12345 lost=2'),
    );
    await tester.tap(find.byKey(const ValueKey<String>('nav-connect')));
    await tester.pumpAndSettle();
    expect(find.byTooltip('复制诊断信息'), findsNothing);
    await tester.tap(find.text('连接诊断'));
    await tester.pumpAndSettle();
    expect(find.textContaining('QUIC v2 · ICE 直连 · IPv4'), findsOneWidget);
    expect(find.textContaining('12.3 ms'), findsOneWidget);
    expect(find.textContaining('secret'), findsNothing);

    bridge.emit(SnapshotMessage(
      snapshot: live('quic-v2', 'personal_turn',
          'family=ipv6 mtu=1280 rtt_us=45 lost=0 control_wait_us=1500 '
          'control_drop=0 audio_drop=2'),
    ));
    await tester.pumpAndSettle();
    const summary = 'QUIC v2 · 个人中继 · IPv6 · MTU 1280\n'
        '往返延迟（RTT）<0.1 ms · 累计丢包 0 个\n'
        '控制包最长排队 1.5 ms\n'
        '本地丢弃（包）控制 0 · 音频 2';
    expect(find.text(summary), findsOneWidget);
    expect(find.textContaining('12.3 ms'), findsNothing);
    String? copied;
    tester.binding.defaultBinaryMessenger
        .setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'Clipboard.setData') {
        copied = (call.arguments as Map)['text'] as String;
      }
      return null;
    });
    await tester.tap(find.byTooltip('复制诊断信息'));
    await tester.pump();
    expect(copied, summary);

    for (final transport in ['bridge-v1', null]) {
      bridge.emit(SnapshotMessage(
        snapshot: live(transport, 'ice_direct', 'rtt_us=5 lost=1'),
      ));
      await tester.pumpAndSettle();
      expect(find.text('连接诊断'), findsNothing);
    }
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('failed WAN pairing opens a fresh code entry and offers relay settings',
      (tester) async {
    final (_, bridge) = await _pumpConnected(tester, sampleSnapshot(
      client: ClientSnapshot.fromJson({
        'session': {
          'phase': 'failed',
          'failure_category': 'relay_failed',
          'needs_pair_code': true,
          'diagnostic': 'ice_failed',
        },
        'turn': {
          'configured': true,
          'enabled': true,
          'address': 'relay.example.org:3478',
          'username': 'alice',
        },
      }),
    ));
    await tester.tap(find.byKey(const ValueKey<String>('nav-connect')));
    await tester.pumpAndSettle();
    expect(find.text('个人中继连接失败'), findsOneWidget);
    expect(find.text('重试连接'), findsNothing);
    expect(find.text('ice_failed'), findsNothing);
    await tester.tap(find.text('连接诊断'));
    await tester.pumpAndSettle();
    expect(find.text('ice_failed'), findsOneWidget);
    await tester.tap(find.text('检查个人中继'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField).first, 'other.example.org:3478');
    await tester.tap(find.text('保存配置'));
    await tester.pumpAndSettle();
    expect(find.textContaining('更换服务器'), findsOneWidget);
    expect(bridge.commands.where((c) => c.type == 'client_save_personal_turn'), isEmpty);
    await tester.tap(find.text('取消'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('重新输入配对码'));
    await tester.pumpAndSettle();
    final code = find.byKey(const ValueKey<String>('wan-pair-code-input'));
    expect(tester.widget<TextField>(code).controller!.text, isEmpty);
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('only Auto follows the display and all fixed sizes remain visible',
      (tester) async {
    final (_, bridge) = await _pumpConnected(
      tester,
      sampleSnapshot(client: const ClientSnapshot()),
    );
    tester.view.devicePixelRatio = 1.5;
    tester.view.physicalSize = const Size(1800, 1200);
    tester.view.display.size = const Size(2560, 1600);
    addTearDown(tester.view.display.resetSize);
    await tester.tap(find.byKey(const ValueKey<String>('nav-settings')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('远控设置'));
    await tester.pumpAndSettle();

    expect(find.textContaining('2560×1600 · 60 FPS'), findsOneWidget);
    final row = tester.getCenter(find.text('自动 · 2560×1600')).dy;
    for (final (width, height) in [
      (1280, 720),
      (2560, 1440),
      (3840, 2160),
      (1920, 1080),
    ]) {
      final option = find.text('$width×$height');
      expect(option, findsOneWidget);
      expect(tester.getCenter(option).dy, closeTo(row, 1));
      await tester.tap(option);
      await tester.pumpAndSettle();
      final saved = bridge.commands.last;
      expect(saved.type, 'client_save_stream_settings');
      expect(saved.args['resolution_mode'], 'fixed');
      expect(saved.args['width'], width);
      expect(saved.args['height'], height);
    }
    expect(find.textContaining('分辨率调整在下次连接时生效'), findsNothing);
    expect(find.text('目标帧率'), findsOneWidget);
    expect(find.text('其他分辨率'), findsNothing);
    expect(find.text('自定义分辨率'), findsNothing);
    expect(find.text('16:10'), findsNothing);
    final saved = bridge.commands.last;
    bridge.emit(SnapshotMessage(
      snapshot: sampleSnapshot(
        client: ClientSnapshot(
          streamSettings: ClientStreamSettings.fromJson(saved.args),
        ),
      ),
    ));
    await tester.pumpAndSettle();

    final beforeMove = bridge.commands.length;
    tester.view.display.size = const Size(3840, 2160);
    await tester.pumpAndSettle();
    expect(find.text('3840×2160'), findsOneWidget);
    expect(find.text('自动 · 3840×2160'), findsOneWidget);
    expect(find.textContaining('1920×1080 · 60 FPS'), findsOneWidget);
    expect(bridge.commands, hasLength(beforeMove));
    await tester.tap(find.text('超清'));
    await tester.pumpAndSettle();
    expect(bridge.commands.last.args['resolution_mode'], 'fixed');
    expect(bridge.commands.last.args['width'], 1920);
    expect(bridge.commands.last.args['height'], 1080);
    expect(bridge.commands.last.args['fps'], 120);

    await tester.tap(find.text('自动 · 3840×2160'));
    await tester.pumpAndSettle();
    expect(bridge.commands.last.args['resolution_mode'], 'auto');
    expect(bridge.commands.last.args['width'], 3840);
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('legacy sizes stay selected until the user opts into Auto',
      (tester) async {
    final (_, bridge) = await _pumpConnected(
      tester,
      sampleSnapshot(
        client: ClientSnapshot(
          streamSettings: ClientStreamSettings.fromJson({
            'width': 2240,
            'height': 1400,
          }),
        ),
      ),
    );
    tester.view.display.size = const Size(1920, 1080);
    addTearDown(tester.view.display.resetSize);
    await tester.tap(find.byKey(const ValueKey<String>('nav-settings')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('远控设置'));
    await tester.pumpAndSettle();

    expect(find.textContaining('2240×1400 · 60 FPS'), findsOneWidget);
    for (final label in [
      '自动 · 1920×1080',
      '1280×720',
      '1920×1080',
      '2560×1440',
      '3840×2160',
    ]) {
      expect(find.text(label), findsOneWidget);
    }
    await tester.tap(find.text('高清'));
    await tester.pumpAndSettle();
    expect(bridge.commands.last.args['resolution_mode'], 'fixed');
    expect(bridge.commands.last.args['width'], 2240);
    await tester.tap(find.text('自动 · 1920×1080'));
    await tester.pumpAndSettle();
    expect(bridge.commands.last.args['resolution_mode'], 'auto');
    expect(bridge.commands.last.args['width'], 1920);
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('WAN compatibility mode is independent of the relay policy',
      (tester) async {
    const turn = ClientTurnInfo(configured: true, enabled: true, relayOnly: true);
    final (_, bridge) = await _pumpConnected(
      tester,
      sampleSnapshot(client: const ClientSnapshot(turn: turn)),
    );
    await tester.tap(find.byKey(const ValueKey<String>('nav-settings')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('远控设置'));
    await tester.pumpAndSettle();
    expect(find.textContaining('优先使用 QUIC'), findsOneWidget);
    await tester.ensureVisible(find.text('兼容模式'));
    await tester.tap(find.text('兼容模式'));
    await tester.pumpAndSettle();
    final saved = bridge.commands.last;
    expect(saved.type, 'client_save_stream_settings');
    expect(saved.args['compatibility_mode'], isTrue);
    bridge.emit(SnapshotMessage(
      snapshot: sampleSnapshot(
        client: ClientSnapshot(
          turn: turn,
          streamSettings: ClientStreamSettings.fromJson(saved.args),
        ),
      ),
    ));
    await tester.pumpAndSettle();
    expect(find.textContaining('使用旧版通道'), findsOneWidget);
    await tester.ensureVisible(find.text('自动（推荐）'));
    await tester.tap(find.text('自动（推荐）'));
    await tester.pumpAndSettle();
    expect(bridge.commands.last.args['compatibility_mode'], isFalse);
    expect(bridge.commands.where((c) => c.type.contains('personal_turn')), isEmpty);
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('settings remote tab renders quality presets and preferences',
      (tester) async {
    final (_, bridge) = await _pumpConnected(
      tester,
      sampleSnapshot(client: const ClientSnapshot()),
    );
    tester.view.display.size = const Size(2560, 1440);
    addTearDown(tester.view.display.resetSize);
    await tester.tap(find.byKey(const ValueKey<String>('nav-settings')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('远控设置'));
    await tester.pumpAndSettle();

    expect(find.text('画面清晰度与串流参数'), findsOneWidget);
    expect(find.text('个人中继'), findsOneWidget);

    await tester.tap(find.text('超清'));
    await tester.pump();
    final saved = bridge.commands
        .lastWhere((c) => c.type == 'client_save_stream_settings');
    expect(saved.args['width'], 2560);
    expect(saved.args['height'], 1440);
    expect(saved.args['resolution_mode'], 'auto');
    expect(saved.args['fps'], 120);
    expect(saved.args['bitrate_kbps'], 40000);

    await tester.pumpWidget(const SizedBox());
  });

  for (final (label, size, pairedCount, scale) in [
    ('desktop 1180x780 content area', const Size(1180, 780), 3, 1.0),
    ('narrow 640x610 single column', const Size(640, 610), 2, 1.0),
    ('narrow with 125% text', const Size(640, 610), 2, 1.25),
  ]) {
    testWidgets(
        'pairing code, target host, cancel and retry stay visible without scrolling ($label)',
        (tester) async {
      tester.platformDispatcher.textScaleFactorTestValue = scale;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      final paired = List<PairedHostInfo>.generate(
        pairedCount,
        (i) => PairedHostInfo(
          id: 'paired-$i',
          name: 'Workstation-$i',
          address: '192.168.1.${10 + i}',
          port: 47989,
          lastRoute: '局域网直连',
          onlineLan: i == 0,
        ),
      );
      const nearby = <DiscoveredHostInfo>[
        DiscoveredHostInfo(
          id: 'nearby-1',
          name: 'DESKTOP-1234567',
          address: '192.168.1.99',
          port: 47989,
          paired: false,
        ),
      ];
      ClientSnapshot makeClient({
        bool scanning = false,
        ClientSessionInfo session = const ClientSessionInfo(),
      }) =>
          ClientSnapshot(
            deviceName: 'FlashLink Windows LAPTOP-12345678',
            scanning: scanning,
            paired: paired,
            discovered: nearby,
            session: session,
          );

      final (_, bridge) = await _pumpConnected(
        tester,
        sampleSnapshot(client: makeClient()),
      );
      tester.view.physicalSize = size;
      tester.view.devicePixelRatio = 1;
      await tester.tap(find.byKey(const ValueKey<String>('nav-connect')));
      await tester.pumpAndSettle();

      // Single-column narrow windows should shrink duplicated default covers.
      if (size.width <= 640) {
        final firstCover =
            tester.getSize(find.byType(DeviceCover).first);
        expect(firstCover.height, lessThan(80));
      }

      final scrollFinder =
          find.byKey(const ValueKey<String>('connect-list-scroll'));
      final scrollView = tester.widget<SingleChildScrollView>(scrollFinder);
      final scrollCtrl = scrollView.controller!;

      // Scroll to the bottom to interact with the nearby LAN host.
      expect(scrollCtrl.position.maxScrollExtent, greaterThan(0));
      scrollCtrl.jumpTo(scrollCtrl.position.maxScrollExtent);
      await tester.pumpAndSettle();
      final offsetBeforePairing = scrollCtrl.offset;
      expect(offsetBeforePairing, greaterThan(0));

      // Normal status refreshes must not steal the user's scroll position.
      bridge.emit(
          SnapshotMessage(snapshot: sampleSnapshot(client: makeClient(scanning: true))));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 350));
      expect(scrollCtrl.offset, closeTo(offsetBeforePairing, 1.0));

      final pairBtn = find.text('配对并连接');
      await tester.ensureVisible(pairBtn);
      await tester.pump();
      final offsetAtClick = scrollCtrl.offset;
      await tester.tap(pairBtn);
      await tester.pump();
      expect(bridge.commands.last.type, 'client_connect_lan');

      // Enter pairing phase: target host, code, and cancel must all be visible in viewport.
      bridge.emit(SnapshotMessage(
        snapshot: sampleSnapshot(
          client: makeClient(
            session: const ClientSessionInfo(
              phase: ClientSessionPhase.pairing,
              hostId: 'nearby-1',
              hostName: 'DESKTOP-1234567',
              route: '局域网直连',
              stage: '本机名称为「FlashLink Windows LAPTOP-12345678」。'
                  '确认两端的确认码一致后，在被控电脑上选择「允许连接」。',
              pairingCode: 'ABCD 1234 789A 2345',
            ),
          ),
        ),
      ));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 350));

      final codeFinder = find.text('ABCD 1234 789A 2345');
      final targetFinder = find.text('目标 · DESKTOP-1234567');
      final cancelFinder = find.text('取消连接');
      expect(codeFinder, findsOneWidget);
      expect(targetFinder, findsOneWidget);
      expect(cancelFinder, findsOneWidget);

      final banner = tester.getRect(
          find.byKey(const ValueKey<String>('session-status-pinned')));
      for (final item in [targetFinder, codeFinder, cancelFinder]) {
        final rect = tester.getRect(item);
        expect(rect.top, greaterThanOrEqualTo(banner.top));
        expect(rect.bottom, lessThanOrEqualTo(banner.bottom));
      }
      expect(cancelFinder.hitTestable(), findsOneWidget);

      await tester.tap(cancelFinder);
      await tester.pump();
      expect(bridge.commands.last.type, 'client_cancel_session');

      // Failure state keeps retry button visible and tappable without scrolling.
      bridge.emit(SnapshotMessage(
        snapshot: sampleSnapshot(
          client: makeClient(
            session: const ClientSessionInfo(
              phase: ClientSessionPhase.failed,
              hostId: 'nearby-1',
              hostName: 'DESKTOP-1234567',
              stage: '配对未完成',
              failureCategory: FailureCategory.pairingFailed,
              errorMessage: '电脑未确认本次连接。',
              canRetry: true,
            ),
          ),
        ),
      ));
      await tester.pumpAndSettle();
      final retryFinder = find.text('重试连接');
      expect(retryFinder.hitTestable(), findsOneWidget);
      final retryRect = tester.getRect(retryFinder);
      expect(retryRect.top, greaterThanOrEqualTo(0));
      expect(retryRect.bottom, lessThanOrEqualTo(size.height));
      await tester.tap(retryFinder);
      await tester.pump();
      expect(bridge.commands.last.type, 'client_retry_session');

      // Returning to idle restores the user's previous scroll position.
      bridge.emit(SnapshotMessage(snapshot: sampleSnapshot(client: makeClient())));
      await tester.pumpAndSettle();
      expect(scrollCtrl.offset, closeTo(offsetAtClick, 1.0));
      expect(tester.takeException(), isNull);

      await tester.pumpWidget(const SizedBox());
    });
  }

  testWidgets(
      'privacy card displays live session support conditions across Windows-only, Android, and multi-device sessions',
      (tester) async {
    final (_, bridge) = await _pumpConnected(
      tester,
      sampleSnapshot(
        privacy: const PrivacyInfo(
          control: PrivacyControl.enable,
          active: false,
          canEnable: false,
          condition:
              '当前仅连接了不支持防窥心跳的设备（如 Windows 控制端），需至少一台已授权的 Android 版 FlashLink 同时观看后才能开启。',
          message: '当前远程会话不含支持防窥心跳的设备，暂无法开启防窥模式。',
        ),
      ),
    );

    final toggleFinder = find.byKey(const ValueKey<String>('privacy-toggle'));
    expect(find.text('未开启 · 暂不满足开启条件'), findsOneWidget);
    expect(find.textContaining('不支持防窥心跳的设备（如 Windows 控制端）'), findsOneWidget);
    expect(tester.widget<Switch>(toggleFinder).onChanged, isNull);

    // An Android device joins alongside Windows -> multi-device supported, switch enables.
    bridge.emit(SnapshotMessage(
      snapshot: sampleSnapshot(
        privacy: const PrivacyInfo(
          control: PrivacyControl.enable,
          active: false,
          canEnable: true,
          condition: '当前多设备观看中，已有支持防窥心跳的已授权设备在线，可开启防窥模式。',
          message: '防窥模式已就绪，当前多设备会话中已有支持防窥心跳的设备在线，可随时开启。',
        ),
      ),
    ));
    await tester.pumpAndSettle();
    expect(find.text('未开启 · 当前会话可开启'), findsOneWidget);
    expect(find.textContaining('当前多设备观看中'), findsOneWidget);
    expect(tester.widget<Switch>(toggleFinder).onChanged, isNotNull);

    // Clicking the switch now sends toggle_privacy.
    await tester.ensureVisible(toggleFinder);
    await tester.tap(toggleFinder);
    await tester.pump();
    expect(bridge.commands.last.type, 'toggle_privacy');

    // Android leaves while Windows stays connected -> switch disables again with updated reason.
    bridge.emit(SnapshotMessage(
      snapshot: sampleSnapshot(
        privacy: const PrivacyInfo(
          control: PrivacyControl.enable,
          active: false,
          canEnable: false,
          condition:
              '当前仅连接了不支持防窥心跳的设备（如 Windows 控制端），需至少一台已授权的 Android 版 FlashLink 同时观看后才能开启。',
          message: '当前远程会话不含支持防窥心跳的设备，暂无法开启防窥模式。',
        ),
      ),
    ));
    await tester.pumpAndSettle();
    expect(find.text('未开启 · 暂不满足开启条件'), findsOneWidget);
    expect(tester.widget<Switch>(toggleFinder).onChanged, isNull);

    await tester.pumpWidget(const SizedBox());
  });
}
