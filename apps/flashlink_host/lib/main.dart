import 'dart:io';

import 'package:flashlink/design.dart';
import 'package:flutter/material.dart';

import 'app.dart';
import 'bridge.dart';
import 'controller.dart';
import 'window_channel.dart';
import 'setup.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  if (Platform.isWindows && Platform.environment['FLASHLINK_SETUP'] == '1') {
    runApp(const SetupApp());
    return;
  }
  flAccent.load();
  final controller = _createController();
  runApp(
    FlashLinkHostApp(
      controller: controller,
      autoConnect: controller.canConnect,
    ),
  );
}

/// Builds the real bridge when the host supplied its loopback port and token,
/// and a friendly offline controller otherwise (useful for local UI previews).
HostUiController _createController() {
  final environment = Platform.environment;
  final port = int.tryParse(environment['FLASHLINK_UI_PORT'] ?? '');
  final token = environment['FLASHLINK_UI_TOKEN'] ?? '';
  if (port == null || port <= 0 || token.isEmpty) {
    return HostUiController.preview(
      message: '未检测到主机桥接环境变量。请通过 FlashLink 主机程序启动本界面，'
          '或设置 FLASHLINK_UI_PORT 与 FLASHLINK_UI_TOKEN 后重新运行。',
    );
  }
  return HostUiController(
    bridge: TcpHostBridge(port: port, token: token),
    window: MethodChannelWindow(),
  );
}
