import 'dart:async';

import 'package:flashlink/design.dart';
import 'package:flashlink_host/setup.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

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
    await tester.pumpAndSettle();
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
    expect(sent.single['choices'], containsPair('remove_vigem', false));
    expect(find.text('虚拟手柄 · ViGEmBus'), findsNothing);
    events.add(
        {'type': 'result', 'id': 'stop', 'ok': false, 'message': '恢复显示失败'});
    events.add({'type': 'complete', 'installed': false});
    await tester.pumpAndSettle();
    expect(find.text('卸载未完成'), findsOneWidget);
    expect(find.text('打开 FlashLink'), findsNothing);
    expect(find.text('重试失败项'), findsOneWidget);
  });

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
    expect(find.textContaining('沿用配置和已配对设备'), findsOneWidget);
    expect(tester.widget<TextField>(find.byType(TextField)).readOnly, isFalse);
    await tester.enterText(find.byType(TextField), r'D:\其他目录');
    await tester.pump();
    expect(find.text('安装 FlashLink'), findsOneWidget);
    expect(find.textContaining('沿用配置和已配对设备'), findsNothing);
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
