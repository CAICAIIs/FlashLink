import 'dart:async';

import 'package:flashlink/design.dart';
import 'package:flutter/material.dart';

import '../controller.dart';
import '../protocol.dart';
import '../widgets/common.dart';

/// Lists paired devices and lets the user revoke a grant.
class DevicesPage extends StatelessWidget {
  const DevicesPage({
    super.key,
    required this.controller,
    required this.layout,
  });

  final HostUiController controller;
  final FlLayout layout;

  static const double _maxWidth = 1180;

  Future<void> _revoke(BuildContext context, DeviceInfo device) async {
    final palette = FlPalette.of(context);
    final name = device.name.isEmpty ? '该设备' : device.name;
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (dialogContext) => AlertDialog(
        icon: Icon(Icons.link_off_rounded, color: palette.danger),
        title: const Text('撤销设备授权？'),
        content: Text('$name 将被立即断开，下次连接需要重新配对并确认配对码。\n\n设备 ID：${device.id}'),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(dialogContext).pop(false),
            child: const Text('取消'),
          ),
          FilledButton(
            key: const ValueKey<String>('revoke-confirm'),
            style: FilledButton.styleFrom(
              backgroundColor: palette.danger,
              foregroundColor: palette.surface,
            ),
            onPressed: () => Navigator.of(dialogContext).pop(true),
            child: const Text('撤销授权'),
          ),
        ],
      ),
    );
    if (confirmed == true) {
      unawaited(controller.revokeDevice(device.id));
    }
  }

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    final devices = controller.devices;
    final pad = layout.pagePadding;
    return SingleChildScrollView(
      padding: EdgeInsets.fromLTRB(pad.left, 4, pad.right, pad.bottom),
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: _maxWidth),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              if (!controller.devicesLoaded && !controller.canListDevices)
                const FlEmptyState(
                  icon: Icons.devices_other_rounded,
                  title: '等待主机就绪',
                  message: '主机就绪并处理完当前连接请求后，将自动读取已授权设备。',
                )
              else if (!controller.devicesLoaded && devices.isEmpty)
                const FlEntrance(
                  index: 0,
                  child: FlEmptyState(
                    icon: Icons.devices_other_rounded,
                    title: '正在读取已授权设备…',
                    message: '正在从主机获取配对列表。',
                    busy: true,
                  ),
                )
              else if (devices.isEmpty)
                FlEntrance(
                  index: 0,
                  child: FlEmptyState(
                    icon: Icons.phonelink_lock_rounded,
                    title: '暂无已授权设备',
                    message: '在手机或平板上连接这台电脑并完成首次配对后，设备会显示在这里。',
                    action: FilledButton.icon(
                      onPressed: () => unawaited(controller.listDevices()),
                      icon: const Icon(Icons.refresh_rounded, size: 18),
                      label: const Text('刷新列表'),
                    ),
                  ),
                )
              else
                for (var index = 0; index < devices.length; index++)
                  Padding(
                    padding: const EdgeInsets.only(bottom: 12),
                    child: FlEntrance(
                      index: index,
                      child: _DeviceRow(
                        device: devices[index],
                        onRevoke: () => _revoke(context, devices[index]),
                      ),
                    ),
                  ),
              if (devices.isNotEmpty) ...[
                const SizedBox(height: 4),
                Row(
                  children: [
                    Icon(Icons.info_outline_rounded,
                        size: 16, color: palette.muted),
                    const SizedBox(width: 7),
                    Expanded(
                      child: Text(
                        '撤销后设备需要重新配对。设备上的“暂停”开关由手机端控制。',
                        style: TextStyle(
                          fontSize: 12.5,
                          color: palette.muted,
                          height: 1.5,
                        ),
                      ),
                    ),
                  ],
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

class _DeviceRow extends StatelessWidget {
  const _DeviceRow({required this.device, required this.onRevoke});

  final DeviceInfo device;
  final VoidCallback onRevoke;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    final name = device.name.isEmpty ? '未命名设备' : device.name;
    return FlCard(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Row(
          children: [
            const FlIconBadge(Icons.smartphone_rounded),
            const SizedBox(width: 14),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: [
                  Text(name,
                      style: Theme.of(context).textTheme.titleMedium),
                  const SizedBox(height: 3),
                  Text(
                    '设备 ID：${device.id}',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontFamily: FlTheme.monoFontFamily,
                      fontFamilyFallback: FlTheme.monoFontFamilyFallback,
                      fontSize: 11.5,
                      color: palette.muted,
                    ),
                  ),
                ],
              ),
            ),
            const SizedBox(width: 12),
            HostEnabledPill(enabled: device.enabled),
            const SizedBox(width: 12),
            Tooltip(
              message: '撤销对 $name 的授权',
              child: OutlinedButton.icon(
                key: ValueKey<String>('revoke-${device.id}'),
                onPressed: onRevoke,
                icon: const Icon(Icons.link_off_rounded, size: 17),
                label: const Text('撤销授权'),
              ),
            ),
          ],
        ),
      ),
    );
  }
}
