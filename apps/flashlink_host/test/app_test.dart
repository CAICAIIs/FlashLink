import 'package:flashlink/design.dart';
import 'package:flashlink_host/app.dart';
import 'package:flashlink_host/controller.dart';
import 'package:flashlink_host/protocol.dart';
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
      HostCommand.clientRetrySession.toJson(),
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
      HostCommand.clientPairWanCode('XY78-ZW99').toJson(),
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
    expect(bridge.commands.last.toJson(), HostCommand.clientPairWanCode('K7FM-2X9P').toJson());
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

  testWidgets('remote resolution uses physical display pixels and preserves 16:10',
      (tester) async {
    final (_, bridge) = await _pumpConnected(
      tester,
      sampleSnapshot(
        client: const ClientSnapshot(
          streamSettings: ClientStreamSettings(width: 1920, height: 1200),
        ),
      ),
    );
    tester.view.display.size = const Size(2560, 1600);
    addTearDown(tester.view.display.resetSize);
    tester.view.devicePixelRatio = 1.5;
    tester.view.physicalSize = const Size(1800, 1200);
    await tester.tap(find.byKey(const ValueKey<String>('nav-settings')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('远控设置'));
    await tester.pumpAndSettle();

    void expectSize(int width, int height) {
      final command = bridge.commands.last;
      expect(command.type, 'client_save_stream_settings');
      expect(command.args['width'], width);
      expect(command.args['height'], height);
    }

    expect(find.textContaining('当前 1920×1200'), findsOneWidget);
    expect(find.text('1920×1200'), findsNothing);
    expect(find.text('1920×1280'), findsNothing);
    await tester.tap(find.text('跟随当前显示屏 · 2560×1600'));
    await tester.pumpAndSettle();
    expectSize(2560, 1600);
    await tester.tap(find.text('超清'));
    await tester.pumpAndSettle();
    expectSize(2560, 1600);
    expect(bridge.commands.last.args['fps'], 120);

    final beforeBrowsing = bridge.commands.length;
    await tester.tap(find.text('其他分辨率'));
    await tester.pumpAndSettle();
    expect(find.text('1920×1200'), findsOneWidget);
    await tester.tap(find.text('20:9'));
    await tester.pumpAndSettle();
    expect(find.text('2400×1080'), findsOneWidget);
    await tester.tap(find.text('3:2'));
    await tester.pumpAndSettle();
    expect(bridge.commands, hasLength(beforeBrowsing));
    expect(find.text('1920×1200'), findsNothing);
    expect(find.text('3000×2000'), findsOneWidget);
    await tester.tap(find.text('1920×1280'));
    await tester.pumpAndSettle();
    expectSize(1920, 1280);

    await tester.tap(find.text('自定义分辨率'));
    await tester.pumpAndSettle();
    final before = bridge.commands.length;
    await tester.enterText(find.byType(TextFormField).first, '2241');
    await tester.enterText(find.byType(TextFormField).last, '2560');
    await tester.tap(find.text('保存分辨率'));
    await tester.pumpAndSettle();
    expect(find.textContaining('的偶数'), findsNWidgets(2));
    expect(bridge.commands, hasLength(before));
    await tester.enterText(find.byType(TextFormField).first, '2240');
    await tester.enterText(find.byType(TextFormField).last, '1400');
    await tester.tap(find.text('保存分辨率'));
    await tester.pumpAndSettle();
    expectSize(2240, 1400);
    bridge.emit(SnapshotMessage(
      snapshot: sampleSnapshot(
        client: const ClientSnapshot(
          streamSettings: ClientStreamSettings(width: 2240, height: 1400),
        ),
      ),
    ));
    await tester.pumpAndSettle();
    expect(find.text('2240×1400'), findsOneWidget);
    expect(find.text('1920×1200'), findsOneWidget);
    expect(find.text('1920×1280'), findsNothing);
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('large controller display offers a labeled same-aspect size',
      (tester) async {
    final (_, bridge) = await _pumpConnected(
      tester,
      sampleSnapshot(client: const ClientSnapshot()),
    );
    addTearDown(tester.view.display.resetSize);
    await tester.tap(find.byKey(const ValueKey<String>('nav-settings')));
    await tester.pumpAndSettle();
    for (final (w, h, targetW, targetH) in [
      (3840, 2560, 3000, 2000),
      (5120, 1440, 3840, 1080),
    ]) {
      tester.view.display.size = Size(w.toDouble(), h.toDouble());
      await tester.tap(find.text('远控设置'));
      await tester.pumpAndSettle();
      expect(find.textContaining('当前 1920×1080'), findsOneWidget);
      expect(find.text('自定义分辨率'), findsNothing);
      expect(find.text('$targetW×$targetH'), findsNothing);
      await tester.tap(find.text('本机 $w×$h 超出范围，改用 $targetW×$targetH'));
      await tester.pumpAndSettle();
      final saved = bridge.commands.last;
      expect(saved.type, 'client_save_stream_settings');
      expect(saved.args['width'], targetW);
      expect(saved.args['height'], targetH);
      await tester.tap(find.text('常规设置'));
      await tester.pumpAndSettle();
    }
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('settings remote tab renders quality presets and preferences',
      (tester) async {
    final (_, bridge) = await _pumpConnected(
      tester,
      sampleSnapshot(client: const ClientSnapshot()),
    );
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
    expect(saved.args['fps'], 120);
    expect(saved.args['bitrate_kbps'], 40000);

    await tester.pumpWidget(const SizedBox());
  });
}
