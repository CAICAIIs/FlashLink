import 'dart:async';

import 'package:flashlink/design.dart';
import 'package:flashlink_host/setup.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

import 'fakes.dart';

void main() {
  late StreamController<Frame> events;
  late List<Frame> sent;

  Future<void> open(WidgetTester tester,
      {bool remove = false,
      bool upgrade = false,
      bool retained = false}) async {
    events = StreamController<Frame>();
    sent = [];
    addTearDown(events.close);
    await tester.binding.setSurfaceSize(const Size(704, 608));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await tester.pumpWidget(MaterialApp(
        theme: FlTheme.light(),
        home: SetupPage(
            events: events.stream,
            send: (event) async {
              sent.add(event);
            })));
    events.add({
      'type': 'configuration',
      'version': '1.2.0',
      'root': r'D:\主机 目录 🚀\FlashLink',
      'upgrade': upgrade || remove,
      'retained': retained,
      'uninstall': remove,
      'vigem': true,
      'choices': {'desktop': !upgrade, 'menu': true, 'tray': upgrade},
    });
    await tester.pumpAndSettle();
  }

  Future<void> finishInstall(WidgetTester tester) async {
    await open(tester);
    await tester.tap(find.text('开始安装'));
    events.add({'type': 'complete', 'installed': true});
    events.add(lanFrame());
    await tester.pumpAndSettle();
  }

  testWidgets('public Wi-Fi can be skipped and checks never block launch',
      (tester) async {
    await finishInstall(tester);
    expect(sent.single['type'], 'start');
    expect(find.textContaining('检测到公用网络'), findsOneWidget);
    expect(find.text('Office  ·  专用网络'), findsOneWidget);
    expect(find.text('Home 5G  ·  公用网络'), findsOneWidget);
    expect(find.textContaining('设备发现 UDP'), findsNothing);
    expect(find.text('设为专用网络'), findsOneWidget);
    await tester.tap(find.text('重新检测'));
    expect(sent.last, {'type': 'lan_check'});
    events.add(lanFrame(busy: true));
    await tester.pumpAndSettle();
    await tester.tap(find.text('设为专用网络'));
    await tester.pumpAndSettle();
    expect(find.text('确认更改'), findsNothing);
    await tester.tap(find.text('暂时跳过'));
    events.add(lanFrame());
    await tester.pumpAndSettle();
    expect(find.text('局域网连接检测'), findsNothing);
    await tester.tap(find.text('打开 FlashLink'));
    expect(sent.map((e) => e['type']), ['start', 'lan_check', 'launch']);
  });

  testWidgets('changing only the confirmed network waits for a UAC result',
      (tester) async {
    await finishInstall(tester);
    await tester.tap(find.text('设为专用网络'));
    await tester.pumpAndSettle();
    expect(
        find.textContaining('Home 5G\nWLAN  ·  192.168.2.10'), findsOneWidget);
    expect(find.textContaining('其他应用'), findsOneWidget);
    expect(find.textContaining('UAC'), findsOneWidget);
    await tester.tap(find.text('取消'));
    await tester.pumpAndSettle();
    expect(sent, hasLength(1));
    await tester.tap(find.text('设为专用网络'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('确认更改'));
    events.add(lanFrame(busy: true));
    await tester.pumpAndSettle();
    expect(sent.last, {'type': 'lan_make_private', 'token': 'wifi-token'});
    await tester.tap(find.text('打开 FlashLink'));
    expect(sent, hasLength(2));
    events.add(lanFrame(error: '用户取消管理员授权'));
    await tester.pumpAndSettle();
    expect(find.text('用户取消管理员授权'), findsOneWidget);
    expect(find.text('安装完成'), findsOneWidget);
    await tester.tap(find.text('打开 FlashLink'));
    expect(sent.last, {'type': 'launch'});
  });

  testWidgets('setup refuses stale, managed and unknown network targets',
      (tester) async {
    await finishInstall(tester);
    await tester.tap(find.text('设为专用网络'));
    await tester.pumpAndSettle();
    events.add(lanFrame(token: 'new-wifi'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('确认更改'));
    await tester.pumpAndSettle();
    expect(sent.single['type'], 'start');
    for (final category in ['domain', 'unknown', 'private']) {
      events.add(lanFrame(category: category, firewall: 'unknown'));
      await tester.pumpAndSettle();
      expect(find.text('设为专用网络'), findsNothing);
      expect(find.textContaining('未能确认规则状态'), findsOneWidget);
      expect(find.textContaining('阻止规则'), findsNothing);
    }
  });

  testWidgets('initial check and healthy profiles preserve the compact summary',
      (tester) async {
    await open(tester);
    await tester.tap(find.text('开始安装'));
    events.add({'type': 'complete', 'installed': true});
    events.add({
      'type': 'lan_status',
      'status': {'busy': true}
    });
    await tester.pumpAndSettle();
    expect(find.text('正在检测局域网连接…'), findsOneWidget);
    events.add(lanFrame());
    await tester.pumpAndSettle();
    await tester.tap(find.text('设为专用网络'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('确认更改'));
    events.add(lanFrame(category: 'private', message: '已将所选网络设为专用。'));
    await tester.pumpAndSettle();
    expect(find.text('已将所选网络设为专用。'), findsOneWidget);
    expect(find.text('局域网连接检测'), findsNothing);
    await tester.tap(find.text('查看详情'));
    await tester.pumpAndSettle();
    expect(find.text('Home 5G  ·  专用网络'), findsOneWidget);
    expect(find.text('设为专用网络'), findsNothing);
    await tester.tap(find.text('收起'));
    await tester.pumpAndSettle();
    expect(find.text('查看详情'), findsOneWidget);
  });

  testWidgets('one path and shortcut defaults, retry only failed items',
      (tester) async {
    await open(tester);
    expect(
        tester.widgetList<Checkbox>(find.byType(Checkbox)).map((c) => c.value),
        [true, true, false]);
    await tester.tap(find.text('开始安装'));
    await tester.pump();
    expect(sent.single['root'], r'D:\主机 目录 🚀\FlashLink');
    expect(find.text('等待中'), findsNWidgets(5));
    events.add({'type': 'working', 'id': 'app'});
    await tester.pump();
    await tester.pump();
    expect(find.text('安装中'), findsOneWidget);
    for (final id in ['app', 'vdd', 'stream', 'vigem', 'firewall']) {
      events.add({
        'type': 'result',
        'id': id,
        'ok': id != 'vigem',
        'message': id == 'vigem' ? '下载超时' : ''
      });
    }
    events.add({'type': 'complete', 'reboot': true, 'installed': true});
    events.add(lanFrame(firewall: 'missing'));
    await tester.pumpAndSettle();
    expect(find.text('配置防火墙'), findsNothing);
    expect(find.textContaining('下载超时', findRichText: true), findsWidgets);
    expect(find.textContaining('普通键鼠串流不受影响', findRichText: true), findsWidgets);
    expect(find.textContaining('重启电脑'), findsOneWidget);
    expect(find.text('打开 FlashLink'), findsOneWidget);
    await tester.tap(find.text('重试失败项'));
    expect(sent.last, {'type': 'retry'});
    events.add({'type': 'result', 'id': 'vigem', 'ok': true, 'message': ''});
    events.add({'type': 'complete', 'reboot': true, 'installed': true});
    await tester.pumpAndSettle();
    expect(find.text('安装完成'), findsOneWidget);
    expect(find.text('已安装'), findsNWidgets(5));
    expect(find.text('重试失败项'), findsNothing);
  });

  testWidgets('uninstall retains user data and shared driver by default',
      (tester) async {
    await open(tester, remove: true);
    expect(find.textContaining('DS4Windows'), findsOneWidget);
    await tester.tap(find.text('确认卸载'));
    await tester.pump();
    expect(sent.single['choices'], containsPair('purge', false));
    expect(sent.single['choices'], containsPair('purge_client', false));
    expect(sent.single['choices'], containsPair('remove_vigem', false));
    expect(find.text('虚拟手柄 · ViGEmBus'), findsNothing);
    events.add(
        {'type': 'result', 'id': 'stop', 'ok': false, 'message': '恢复显示失败'});
    events.add({'type': 'complete', 'installed': false});
    events.add(lanFrame());
    await tester.pumpAndSettle();
    expect(find.text('局域网连接检测'), findsNothing);
    expect(find.text('卸载未完成'), findsOneWidget);
    expect(find.textContaining('已保留控制端'), findsNothing);
    expect(find.text('打开 FlashLink'), findsNothing);
    expect(find.text('重试失败项'), findsOneWidget);
  });

  for (final host in [false, true]) {
    for (final client in [false, true]) {
      testWidgets('uninstall reports both choices (host $host, client $client)',
          (tester) async {
        await open(tester, remove: true);
        expect(find.textContaining('个人中继密码'), findsOneWidget);
        expect(find.textContaining('默认保留两端数据'), findsOneWidget);
        if (host) await tester.tap(find.textContaining('删除被控端身份'));
        if (client) await tester.tap(find.textContaining('删除控制端身份'));
        await tester.tap(find.text('确认卸载'));
        await tester.pump();
        expect(sent.single['choices'], containsPair('purge', host));
        expect(sent.single['choices'], containsPair('purge_client', client));
        expect(sent.single['choices'], containsPair('remove_vigem', false));
        events.add(
            {'type': 'result', 'id': 'cleanup', 'ok': true, 'message': ''});
        events.add({'type': 'complete', 'installed': false});
        await tester.pumpAndSettle();
        expect(find.text('卸载完成'), findsOneWidget);
        expect(find.textContaining(host ? '已删除被控端' : '已保留被控端'), findsOneWidget);
        expect(
            find.textContaining(client ? '已删除控制端' : '已保留控制端'), findsOneWidget);
      });
    }
  }

  testWidgets('upgrade locks the original directory and restores preferences',
      (tester) async {
    await open(tester, upgrade: true);
    expect(tester.widget<TextField>(find.byType(TextField)).readOnly, isTrue);
    expect(
        tester.widgetList<Checkbox>(find.byType(Checkbox)).map((c) => c.value),
        [false, true, true]);
    expect(find.text('浏览…'), findsNothing);
  });

  testWidgets('retained pairing suggests reinstall without locking the path',
      (tester) async {
    await open(tester, retained: true);
    expect(find.text('重新安装 FlashLink'), findsOneWidget);
    expect(find.textContaining('可继续使用这些数据'), findsOneWidget);
    expect(tester.widget<TextField>(find.byType(TextField)).readOnly, isFalse);
    await tester.enterText(find.byType(TextField), r'D:\其他目录');
    await tester.pump();
    expect(find.text('安装 FlashLink'), findsOneWidget);
    expect(find.textContaining('可继续使用这些数据'), findsNothing);
  });

  testWidgets('bad install path remains editable and cannot launch',
      (tester) async {
    await open(tester);
    await tester.tap(find.text('开始安装'));
    events.add({'type': 'invalid', 'message': '请选择空文件夹'});
    await tester.pumpAndSettle();
    expect(find.text('请选择空文件夹'), findsOneWidget);
    expect(tester.widget<TextField>(find.byType(TextField)).readOnly, isFalse);
    expect(find.text('打开 FlashLink'), findsNothing);
  });

  testWidgets('declining elevation returns to the original choices',
      (tester) async {
    await open(tester);
    await tester.tap(find.text('创建桌面快捷方式'));
    await tester.tap(find.text('开始安装'));
    await tester.pump();
    expect(find.textContaining('确认管理员授权'), findsOneWidget);
    events.add({'type': 'invalid', 'message': '已取消管理员授权，未进行更改。'});
    await tester.pumpAndSettle();
    expect(find.text('开始安装'), findsOneWidget);
    expect(find.textContaining('已取消管理员授权'), findsOneWidget);
    expect(tester.widget<Checkbox>(find.byType(Checkbox).first).value, isFalse);
  });
}
