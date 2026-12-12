import 'dart:async';
import 'dart:io';

import 'package:flashlink/design.dart';
import 'package:flutter/material.dart';

import '../controller.dart';
import '../protocol.dart';
import '../widgets/client_turn_settings.dart';
import '../widgets/common.dart';
import '../widgets/signaling_settings.dart';

/// Sub-sections inside the unified host Settings page.
enum HostSettingsTab { general, remote, logs, licenses }

/// Unified settings page: software updates, host utilities, runtime logs and
/// open-source licenses.
class SettingsPage extends StatefulWidget {
  const SettingsPage({
    super.key,
    required this.controller,
    required this.layout,
    required this.accent,
    required this.tab,
    required this.onTabChanged,
  });

  final HostUiController controller;
  final FlLayout layout;
  final FlAccentController accent;
  final HostSettingsTab tab;
  final ValueChanged<HostSettingsTab> onTabChanged;

  @override
  State<SettingsPage> createState() => _SettingsPageState();
}

class _SettingsPageState extends State<SettingsPage> {
  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) => _ensureLoaded());
  }

  @override
  void didUpdateWidget(covariant SettingsPage oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.controller != widget.controller ||
        oldWidget.tab != widget.tab) {
      _ensureLoaded();
    }
  }

  void _ensureLoaded() {
    if (!mounted) return;
    final controller = widget.controller;
    if (controller.link != HostLinkState.online) return;
    if (widget.tab == HostSettingsTab.logs && controller.logs == null) {
      unawaited(controller.requestLogs());
    }
    if (widget.tab == HostSettingsTab.licenses && controller.licenses == null) {
      unawaited(controller.requestLicenses());
    }
  }

  void _refreshActiveDocument() {
    final controller = widget.controller;
    if (widget.tab == HostSettingsTab.logs) {
      unawaited(controller.requestLogs());
    } else if (widget.tab == HostSettingsTab.licenses) {
      unawaited(controller.requestLicenses());
    }
  }

  @override
  Widget build(BuildContext context) {
    final controller = widget.controller;
    final pad = widget.layout.pagePadding;
    final showingLogs = widget.tab == HostSettingsTab.logs;
    final showingLicenses = widget.tab == HostSettingsTab.licenses;
    final docText = showingLogs ? controller.logs : controller.licenses;

    return Padding(
      padding: EdgeInsets.fromLTRB(pad.left, 4, pad.right, pad.bottom),
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 1180),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Row(
                children: [
                  SegmentedButton<HostSettingsTab>(
                    showSelectedIcon: false,
                    segments: const [
                      ButtonSegment<HostSettingsTab>(
                        value: HostSettingsTab.general,
                        icon: Icon(Icons.tune_rounded, size: 17),
                        label: Text('常规设置'),
                      ),
                      ButtonSegment<HostSettingsTab>(
                        value: HostSettingsTab.remote,
                        icon: Icon(Icons.desktop_windows_rounded, size: 17),
                        label: Text('远控设置'),
                      ),
                      ButtonSegment<HostSettingsTab>(
                        value: HostSettingsTab.logs,
                        icon: Icon(Icons.article_outlined, size: 17),
                        label: Text('运行日志'),
                      ),
                      ButtonSegment<HostSettingsTab>(
                        value: HostSettingsTab.licenses,
                        icon: Icon(Icons.gavel_rounded, size: 17),
                        label: Text('开源许可'),
                      ),
                    ],
                    selected: <HostSettingsTab>{widget.tab},
                    onSelectionChanged: (selection) =>
                        widget.onTabChanged(selection.first),
                  ),
                  const Spacer(),
                  if (showingLogs && controller.logsTruncated) ...[
                    const FlChip(
                      label: '仅显示最近 256 KiB',
                      icon: Icons.content_cut_rounded,
                      pink: true,
                    ),
                    const SizedBox(width: 8),
                  ],
                  if (showingLogs || showingLicenses) ...[
                    Tooltip(
                      message: showingLogs ? '刷新运行日志' : '刷新开源许可',
                      child: IconButton(
                        key: const ValueKey<String>('refresh-logs'),
                        onPressed: _refreshActiveDocument,
                        icon: const Icon(Icons.refresh_rounded),
                      ),
                    ),
                    if (docText != null)
                      HostCopyButton(
                        text: docText,
                        tooltip: showingLogs ? '复制全部日志' : '复制开源许可',
                      ),
                  ],
                ],
              ),
              const SizedBox(height: 16),
              Expanded(
                child: FlPageSwitcher(
                  child: KeyedSubtree(
                    key: ValueKey<HostSettingsTab>(widget.tab),
                    child: switch (widget.tab) {
                      HostSettingsTab.general => _GeneralSettingsTab(
                          controller: controller,
                          layout: widget.layout,
                          accent: widget.accent,
                        ),
                      HostSettingsTab.remote => _RemoteSettingsTab(
                          controller: controller,
                        ),
                      HostSettingsTab.logs => _DocumentTab(
                          text: controller.logs,
                          icon: Icons.article_outlined,
                          loadingTitle: '正在读取运行日志…',
                          emptyMessage: '暂无日志内容。',
                        ),
                      HostSettingsTab.licenses => _DocumentTab(
                          text: controller.licenses,
                          icon: Icons.gavel_rounded,
                          loadingTitle: '正在读取开源许可…',
                          emptyMessage: '暂无开源许可信息。',
                        ),
                    },
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _GeneralSettingsTab extends StatelessWidget {
  const _GeneralSettingsTab({
    required this.controller,
    required this.layout,
    required this.accent,
  });

  final HostUiController controller;
  final FlLayout layout;
  final FlAccentController accent;

  @override
  Widget build(BuildContext context) {
    final snapshot = controller.snapshot;
    final offer = controller.visibleOffer;
    return SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          FlEntrance(
            index: 0,
            child: _ThemeAccentCard(accent: accent),
          ),
          const SizedBox(height: FlSpace.lg),
          if (snapshot == null)
            const FlEntrance(
              index: 1,
              child: FlEmptyState(
                icon: Icons.cloud_download_rounded,
                title: '尚未获取主机信息',
                message: '连接主机后即可检查更新与使用维护工具。',
              ),
            )
          else ...[
            if (snapshot.signaling case final signaling?) ...[
              SignalingSettingsCard(info: signaling, controller: controller),
              const SizedBox(height: FlSpace.lg),
            ],
            if (snapshot.wan case final wan?) ...[
              _WanSettingsCard(info: wan, port: snapshot.port),
              const SizedBox(height: FlSpace.lg),
            ],
            FlEntrance(
              index: 1,
              child: _UpdateStatusCard(
                controller: controller,
                update: snapshot.update,
              ),
            ),
            if (offer != null) ...[
              const SizedBox(height: FlSpace.lg),
              FlEntrance(
                index: 2,
                child: _OfferCard(
                  controller: controller,
                  offer: offer,
                ),
              ),
            ],
            const SizedBox(height: FlSpace.lg),
            FlEntrance(
              index: offer != null ? 3 : 2,
              child: _MaintenanceCard(
                controller: controller,
                snapshot: snapshot,
              ),
            ),
            const SizedBox(height: FlSpace.lg),
            FlEntrance(
              index: offer != null ? 4 : 3,
              child: _GamepadCard(
                controller: controller,
                gamepad: snapshot.gamepad,
              ),
            ),
            if (Platform.isWindows && Platform.environment.containsKey('FLASHLINK_DATA_ROOT'))
              _InstallationCard(controller: controller),
          ],
        ],
      ),
    );
  }
}

class _RemoteSettingsTab extends StatelessWidget {
  const _RemoteSettingsTab({required this.controller});

  final HostUiController controller;

  @override
  Widget build(BuildContext context) {
    final client = controller.snapshot?.client;
    if (client == null) {
      return const FlEntrance(
        index: 0,
        child: FlEmptyState(
          icon: Icons.desktop_windows_rounded,
          title: '正在准备远控配置',
          message: '本机服务就绪后，可在此设置画质、操控方式和个人中继。',
        ),
      );
    }
    return SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          FlEntrance(
            index: 0,
            child: ClientStreamSettingsCard(
              settings: client.streamSettings,
              controller: controller,
            ),
          ),
          const SizedBox(height: FlSpace.lg),
          FlEntrance(
            index: 1,
            child: ClientTurnSettingsCard(
              info: client.turn,
              controller: controller,
            ),
          ),
        ],
      ),
    );
  }
}

class _InstallationCard extends StatelessWidget {
  const _InstallationCard({required this.controller});
  final HostUiController controller;

  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.only(top: FlSpace.lg),
        child: FlCard(
          padding: const EdgeInsets.all(22),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text('安装与维护', style: Theme.of(context).textTheme.titleLarge),
              const SizedBox(height: 6),
              const Text('可补装驱动和系统服务、修复防火墙规则或更改开机自启。确认操作后会断开当前串流。'),
              const SizedBox(height: 14),
              Wrap(spacing: 12, runSpacing: 8, children: [
                OutlinedButton.icon(
                  onPressed: () => controller.send(
                      HostCommand.maintenance(uninstall: false)),
                  icon: const Icon(Icons.build_outlined, size: 18),
                  label: const Text('修复或更改安装'),
                ),
                TextButton(
                  onPressed: () => controller.send(
                      HostCommand.maintenance(uninstall: true)),
                  child: const Text('卸载 FlashLink'),
                ),
              ]),
            ],
          ),
        ),
      );
}

/// Virtual gamepad driver status and the one action the host can take about it.
class _GamepadCard extends StatelessWidget {
  const _GamepadCard({required this.controller, required this.gamepad});

  final HostUiController controller;
  final GamepadInfo gamepad;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    final (label, icon) = switch (gamepad.control) {
      GamepadControl.ready => ('手柄转发已就绪', Icons.sports_esports_rounded),
      GamepadControl.install => ('未安装虚拟手柄驱动', Icons.sports_esports_outlined),
      GamepadControl.busy => ('正在处理虚拟手柄驱动', Icons.sports_esports_outlined),
    };
    return FlCard(
      padding: const EdgeInsets.all(22),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            crossAxisAlignment: CrossAxisAlignment.center,
            children: [
              FlIconBadge(icon, size: 46),
              const SizedBox(width: 14),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      label,
                      style: Theme.of(context).textTheme.titleLarge,
                    ),
                    const SizedBox(height: 4),
                    Text(
                      gamepad.message.isEmpty
                          ? '正在检查虚拟手柄驱动…'
                          : gamepad.message,
                      style: TextStyle(color: palette.muted, height: 1.45),
                    ),
                  ],
                ),
              ),
              const SizedBox(width: 12),
              Tooltip(
                message: gamepad.canInstall ? '下载官方驱动并安装' : '当前无需安装',
                child: OutlinedButton.icon(
                  key: const ValueKey<String>('install-gamepad-driver'),
                  onPressed: gamepad.canInstall
                      ? () => unawaited(controller.installGamepadDriver())
                      : null,
                  icon: const Icon(Icons.download_rounded, size: 18),
                  label: const Text('安装手柄驱动'),
                ),
              ),
            ],
          ),
          const SizedBox(height: 14),
          Row(
            children: [
              Icon(Icons.info_outline_rounded, size: 15, color: palette.muted),
              const SizedBox(width: 6),
              Expanded(
                child: Text(
                  '手柄以 Xbox 360 / DualShock 4 模拟接入 Windows。驱动来自官方 ViGEmBus 1.22.0，'
                  '主机下载后先校验 SHA-256 再安装，安装时需要管理员授权。',
                  style: TextStyle(
                    fontSize: 12.5,
                    color: palette.muted,
                    height: 1.45,
                  ),
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }
}

class _WanSettingsCard extends StatelessWidget {
  const _WanSettingsCard({required this.info, required this.port});
  final WanInfo info;
  final int? port;

  @override
  Widget build(BuildContext context) {
    final registration = switch (info.registration) {
      'needs_pairing' => '尚未配对设备。可在「本机被控」生成跨网配对码，也可在局域网内配对。',
      'registering' => '正在向信令服务器登记…',
      'registered' => '已登记。已配对的设备可以尝试跨网连接本机。',
      'coordinator_unavailable' => '暂时无法联系信令服务器，正在重试。仍可尝试局域网连接。',
      'pairing_data_unavailable' => '暂时无法读取授权设备，正在重试。',
      'component_unavailable' => '无法启动跨网组件。请检查运行日志，或重新安装完整的 Windows 版本。',
      _ => '正在获取登记状态…',
    };
    final direct = info.connected - info.relayed;
    final summary = info.connected > 0
        ? [
            if (direct > 0) '直连 $direct 个会话',
            if (info.relayed > 0) '个人中继 ${info.relayed} 个会话',
          ].join(' · ')
        : info.connecting > 0 ? '正在建立跨网连接…' : registration;
    final mapping = switch (info.mapping) {
      'mapped' => '路由器已建立临时 UDP 映射',
      'unneeded' => '主机已有公网 IPv4 地址，无需映射',
      'checking' => '正在向路由器请求临时 UDP 映射…',
      'unavailable' => '路由器未提供可用的自动映射',
      _ => '发起跨网连接时检测',
    };
    return FlCard(
      padding: EdgeInsets.zero,
      child: ExpansionTile(
        key: const PageStorageKey<String>('wan-settings'),
        leading: const FlIconBadge(Icons.public_outlined),
        title: const Text('跨网连接'),
        subtitle: Text(summary),
        childrenPadding: const EdgeInsets.fromLTRB(20, 0, 20, 16),
        expandedCrossAxisAlignment: CrossAxisAlignment.start,
        children: [
          if (summary != registration) Text(registration),
          Text('路由器自动映射 · $mapping'),
          if (port != null) Text('本机串流基准端口 · $port'),
        ],
      ),
    );
  }
}

class _ThemeAccentCard extends StatelessWidget {
  const _ThemeAccentCard({required this.accent});

  final FlAccentController accent;

  @override
  Widget build(BuildContext context) {
    return FlCard(
      padding: const EdgeInsets.all(20),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              const FlIconBadge(Icons.palette_outlined, pink: true),
              const SizedBox(width: 12),
              Text(
                '主题色',
                style: Theme.of(context).textTheme.titleMedium,
              ),
            ],
          ),
          const SizedBox(height: 14),
          ValueListenableBuilder<FlAccent>(
            valueListenable: accent,
            builder: (context, selected, _) => FlAccentPicker(
              selected: selected,
              onSelected: accent.select,
            ),
          ),
        ],
      ),
    );
  }
}

class _UpdateStatusCard extends StatelessWidget {
  const _UpdateStatusCard({required this.controller, required this.update});

  final HostUiController controller;
  final UpdateInfo update;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    final (label, icon, color) = switch (update.state) {
      UpdateState.idle => ('软件更新', Icons.verified_rounded, palette.pink),
      UpdateState.checking => ('正在检查更新', Icons.radar_rounded, palette.pink),
      UpdateState.available =>
        ('发现新版本', Icons.new_releases_rounded, palette.pink),
      UpdateState.downloading =>
        ('正在下载更新', Icons.downloading_rounded, palette.pink),
      UpdateState.ready =>
        ('更新已就绪', Icons.rocket_launch_rounded, palette.pink),
    };
    final progress = update.progress;
    final busy = update.state == UpdateState.checking ||
        update.state == UpdateState.downloading;

    return FlCard(
      padding: const EdgeInsets.all(22),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            crossAxisAlignment: CrossAxisAlignment.center,
            children: [
              FlIconBadge(icon, size: 46, pink: true),
              const SizedBox(width: 14),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      label,
                      style: Theme.of(context).textTheme.titleLarge,
                    ),
                    const SizedBox(height: 4),
                    Text(
                      update.text.isEmpty ? '尚未检查更新。' : update.text,
                      style: TextStyle(color: palette.muted, height: 1.45),
                    ),
                  ],
                ),
              ),
              const SizedBox(width: 12),
              Tooltip(
                message: busy ? '更新器正在工作' : '立即检查新版本',
                child: OutlinedButton.icon(
                  key: const ValueKey<String>('check-update'),
                  onPressed: busy
                      ? null
                      : () => unawaited(controller.checkUpdate()),
                  icon: const Icon(Icons.refresh_rounded, size: 18),
                  label: const Text('检查更新'),
                ),
              ),
            ],
          ),
          if (progress != null || update.state == UpdateState.downloading) ...[
            const SizedBox(height: 18),
            ClipRRect(
              borderRadius: BorderRadius.circular(FlRadius.pill),
              child: LinearProgressIndicator(
                value: progress?.fraction,
                minHeight: 8,
                color: color,
                backgroundColor: color.withValues(alpha: .15),
              ),
            ),
            const SizedBox(height: 8),
            Row(
              children: [
                Expanded(
                  child: Text(
                    progress == null
                        ? '正在下载更新…'
                        : '${_formatBytes(progress.done)} / ${_formatBytes(progress.total)}',
                    style: TextStyle(fontSize: 12.5, color: palette.muted),
                  ),
                ),
                if (progress?.fraction != null)
                  Text(
                    '${(progress!.fraction! * 100).round()}%',
                    style: TextStyle(
                      fontSize: 12.5,
                      fontWeight: FontWeight.w600,
                      color: color,
                    ),
                  ),
              ],
            ),
          ],
          const SizedBox(height: 14),
          Row(
            children: [
              Icon(
                Icons.verified_user_outlined,
                size: 15,
                color: palette.muted,
              ),
              const SizedBox(width: 6),
              Expanded(
                child: Text(
                  '更新包由主机下载并校验，安装重启期间已连接的设备会短暂断开并自动恢复。',
                  style: TextStyle(
                    fontSize: 12.5,
                    color: palette.muted,
                    height: 1.45,
                  ),
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }
}

class _OfferCard extends StatelessWidget {
  const _OfferCard({required this.controller, required this.offer});

  final HostUiController controller;
  final OfferInfo offer;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    return FlCard(
      padding: const EdgeInsets.all(22),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              const FlIconBadge(Icons.new_releases_rounded, pink: true),
              const SizedBox(width: 12),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      '可用版本 ${offer.version}',
                      style: Theme.of(context).textTheme.titleMedium,
                    ),
                    const SizedBox(height: 3),
                    Text(
                      offer.from.isEmpty ? '来自官方更新通道' : '来自 ${offer.from}',
                      style: TextStyle(fontSize: 12.5, color: palette.muted),
                    ),
                  ],
                ),
              ),
            ],
          ),
          const SizedBox(height: 14),
          Container(
            width: double.infinity,
            padding: const EdgeInsets.all(14),
            decoration: BoxDecoration(
              color: palette.paper,
              borderRadius: BorderRadius.circular(FlRadius.sm),
              border: Border.all(color: palette.outline),
            ),
            child: SelectableText(
              offer.notes.isEmpty ? '本次更新没有提供额外的说明。' : offer.notes,
              style: TextStyle(
                fontSize: 13,
                height: 1.6,
                color: palette.ink,
              ),
            ),
          ),
          const SizedBox(height: 16),
          Row(
            children: [
              Expanded(
                child: FilledButton.icon(
                  key: const ValueKey<String>('update-accept'),
                  onPressed: () => unawaited(controller.respondUpdate(true)),
                  icon: const Icon(Icons.download_rounded, size: 19),
                  label: const Text('立即更新'),
                ),
              ),
              const SizedBox(width: 12),
              Expanded(
                child: OutlinedButton.icon(
                  key: const ValueKey<String>('update-later'),
                  onPressed: () => unawaited(controller.respondUpdate(false)),
                  icon: const Icon(Icons.schedule_rounded, size: 18),
                  label: const Text('稍后提醒'),
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }
}

class _MaintenanceCard extends StatelessWidget {
  const _MaintenanceCard({required this.controller, required this.snapshot});

  final HostUiController controller;
  final Snapshot snapshot;

  @override
  Widget build(BuildContext context) {
    return FlCard(
      padding: const EdgeInsets.all(20),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Padding(
            padding: const EdgeInsets.only(left: 2, bottom: 12),
            child: Text(
              '网络与诊断',
              style: Theme.of(context).textTheme.titleMedium,
            ),
          ),
          LayoutBuilder(
            builder: (context, constraints) {
              const gap = 12.0;
              final columns = constraints.maxWidth >= 520 ? 2 : 1;
              final width = columns == 2
                  ? (constraints.maxWidth - gap) / 2
                  : constraints.maxWidth;
              return Wrap(
                spacing: gap,
                runSpacing: gap,
                children: [
                  SizedBox(
                    width: width,
                    child: HostToolTile(
                      icon: Icons.shield_outlined,
                      title: '防火墙规则',
                      subtitle: snapshot.firewallAvailable
                          ? '放行专用网络与串流端口'
                          : '主机就绪后可配置',
                      busy: snapshot.firewallBusy,
                      pink: true,
                      onTap: snapshot.firewallAvailable && !snapshot.firewallBusy
                          ? () => unawaited(controller.configureFirewall())
                          : null,
                    ),
                  ),
                  SizedBox(
                    width: width,
                    child: HostToolTile(
                      icon: Icons.description_outlined,
                      title: '导出诊断报告',
                      subtitle:
                          snapshot.reportBusy ? '正在收集信息' : '收集日志与系统信息',
                      busy: snapshot.reportBusy,
                      pink: true,
                      onTap: snapshot.reportBusy
                          ? null
                          : () => unawaited(controller.exportReport()),
                    ),
                  ),
                ],
              );
            },
          ),
        ],
      ),
    );
  }
}

class _DocumentTab extends StatelessWidget {
  const _DocumentTab({
    required this.text,
    required this.icon,
    required this.loadingTitle,
    required this.emptyMessage,
  });

  final String? text;
  final IconData icon;
  final String loadingTitle;
  final String emptyMessage;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    return FlEntrance(
      index: 0,
      child: text == null
          ? FlEmptyState(
              icon: icon,
              title: loadingTitle,
              message: '内容由主机从安装目录读取。',
              busy: true,
            )
          : _TextPanel(
              text: text!,
              emptyMessage: emptyMessage,
              color: palette.ink,
            ),
    );
  }
}

class _TextPanel extends StatelessWidget {
  const _TextPanel({
    required this.text,
    required this.emptyMessage,
    required this.color,
  });

  final String text;
  final String emptyMessage;
  final Color color;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    return FlCard(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: text.isEmpty
            ? Center(
                child: Text(
                  emptyMessage,
                  textAlign: TextAlign.center,
                  style: TextStyle(color: palette.muted),
                ),
              )
            : Scrollbar(
                child: SingleChildScrollView(
                  primary: false,
                  child: SelectableText(
                    text,
                    style: TextStyle(
                      fontFamily: FlTheme.monoFontFamily,
                      fontFamilyFallback: FlTheme.monoFontFamilyFallback,
                      fontSize: 12,
                      height: 1.55,
                      color: color,
                    ),
                  ),
                ),
              ),
      ),
    );
  }
}

String _formatBytes(int bytes) {
  if (bytes <= 0) return '0 B';
  const units = <String>['B', 'KiB', 'MiB', 'GiB'];
  var value = bytes.toDouble();
  var unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit++;
  }
  if (unit == 0) return '${value.round()} ${units[unit]}';
  return '${value.toStringAsFixed(1)} ${units[unit]}';
}
