import 'dart:convert';

import 'package:flashlink/design.dart';
import 'package:flutter/material.dart';

import '../controller.dart';
import '../protocol.dart';
import 'common.dart';

class SignalingSettingsCard extends StatelessWidget {
  const SignalingSettingsCard(
      {super.key, required this.info, required this.controller});
  final SignalSettings info;
  final HostUiController controller;

  Future<void> _import(BuildContext context) async {
    var input = '';
    String? error;
    String? address;
    String? inspect(String text) {
      if (text.isEmpty || utf8.encode(text).length > 16384) return null;
      try {
        final object = jsonDecode(text);
        if (object is Map<String, dynamic> && object['url'] is String) {
          final uri = Uri.tryParse(object['url'] as String);
          if (uri != null &&
              uri.scheme == 'https' &&
              uri.host.isNotEmpty &&
              uri.userInfo.isEmpty) {
            return uri.toString();
          }
        }
      } on FormatException {
        return null;
      }
      return null;
    }

    final activate = await showDialog<bool>(
      context: context,
      builder: (dialog) => StatefulBuilder(
        builder: (_, update) => AlertDialog(
          title: const Text('导入自建信令配置'),
          content: SingleChildScrollView(
            child: Column(mainAxisSize: MainAxisSize.min, children: [
              const Text(
                  '请在两端导入自建服务器生成的同一份 client.json。切换服务器会断开当前跨网连接。'),
              const SizedBox(height: 12),
              TextField(
                autofocus: true,
                minLines: 3,
                maxLines: 6,
                autocorrect: false,
                enableSuggestions: false,
                decoration:
                    InputDecoration(labelText: '粘贴信令配置 JSON', errorText: error),
                onChanged: (value) => update(() {
                  input = value.trim();
                  address = inspect(input);
                  error = null;
                }),
              ),
              if (address != null) Text('信令地址 · ${address!}'),
            ]),
          ),
          actions: [
            TextButton(
                onPressed: () => Navigator.pop(dialog),
                child: const Text('取消')),
            for (final use in [if (info.source != 'personal') false, true])
              TextButton(
                  onPressed: () {
                    if (address == null) {
                      update(() => error = '请粘贴含 HTTPS 地址的完整 JSON（最多 16 KiB）');
                      return;
                    }
                    Navigator.pop(dialog, use);
                  },
                  child: Text(use ? '保存并切换' : '仅保存')),
          ],
        ),
      ),
    );
    if (activate != null) {
      await controller
          .send(HostCommand.importSignaling(input, activate: activate));
    }
  }

  Future<void> _switch(BuildContext context, {required bool personal}) async {
    final target = personal
        ? (jsonDecode(info.profile) as Map<String, dynamic>)['url']
        : null;
    final accepted = await showDialog<bool>(
      context: context,
      builder: (dialog) => AlertDialog(
        title: Text(personal ? '使用已保存的自建信令？' : '恢复官方信令服务器？'),
        content: Text(
            '${personal ? '电脑将向 $target 登记。' : '电脑将重新向官方服务登记。'}当前跨网连接会断开。请在另一台设备上选择相同的信令服务器。'),
        actions: [
          TextButton(
              onPressed: () => Navigator.pop(dialog), child: const Text('取消')),
          FilledButton(
              onPressed: () => Navigator.pop(dialog, true),
              child: const Text('切换')),
        ],
      ),
    );
    if (accepted == true) {
      await controller.send(personal
          ? HostCommand.importSignaling(info.profile, activate: true)
          : HostCommand.restoreSignaling);
    }
  }

  @override
  Widget build(BuildContext context) {
    final label = switch (info.source) {
      'personal' => info.url.isEmpty ? '自建信令 · 配置无法读取' : '自建信令 · ${info.url}',
      'environment' => '环境变量指定',
      _ => '官方信令',
    };
    return FlCard(
      padding: EdgeInsets.zero,
      child: ExpansionTile(
        key: const PageStorageKey<String>('signal-settings'),
        leading: const FlIconBadge(Icons.dns_outlined),
        title: const Text('信令服务器'),
        subtitle: Text(label),
        expandedAlignment: Alignment.centerLeft,
        expandedCrossAxisAlignment: CrossAxisAlignment.start,
        childrenPadding: const EdgeInsets.fromLTRB(72, 0, 20, 12),
        children: [
          if (info.source == 'environment')
            const Text('当前由 FLASHLINK_WAN_CONFIG 指定，修改后请重启主机。')
          else
            const Text('跨网配对和连接时，控制端与被控端需要使用同一台信令服务器。'),
          Wrap(
              crossAxisAlignment: WrapCrossAlignment.center,
              spacing: 8,
              children: [
                if (info.source != 'environment')
                  TextButton(
                      onPressed: () => _import(context),
                      child: const Text('导入自建配置')),
                if (info.source == 'personal' && info.profile.isNotEmpty)
                  HostCopyButton(text: info.profile, tooltip: '复制信令配置'),
                if (info.source == 'personal')
                  TextButton(
                      onPressed: () => _switch(context, personal: false),
                      child: const Text('恢复官方')),
                if (info.source == 'default' && info.profile.isNotEmpty)
                  TextButton(
                      onPressed: () => _switch(context, personal: true),
                      child: const Text('使用已保存的自建配置')),
              ]),
        ],
      ),
    );
  }
}
