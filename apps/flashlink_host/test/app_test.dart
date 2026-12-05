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
    final (_, bridge) = await _pumpConnected(tester, withSignal('default', 'https://official.example'));
    await tester.tap(find.byKey(const ValueKey<String>('nav-settings')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('信令服务器'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('导入自建配置'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), profile);
    await tester.tap(find.text('仅保存'));
    await tester.pumpAndSettle();
    expect(bridge.commands.last.toJson(), HostCommand.importSignaling(profile, activate: false).toJson());
    bridge.emit(SnapshotMessage(snapshot: withSignal('default', 'https://official.example', profile)));
    await tester.pumpAndSettle();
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
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('console shows host, endpoint and privacy card without quick tools',
      (tester) async {
    final (_, bridge) = await _pumpConnected(tester, sampleSnapshot());

    expect(find.text('主机控制台'), findsWidgets);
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
    expect(find.text('导出测试报告'), findsOneWidget);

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

    final heading = find.text('主机控制台').first;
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

    expect(find.text('未连接到主机'), findsOneWidget);
    expect(find.text('未检测到主机桥接环境变量。'), findsOneWidget);
    expect(find.text('重新连接'), findsNothing);

    await tester.pumpWidget(const SizedBox());
  });
}
