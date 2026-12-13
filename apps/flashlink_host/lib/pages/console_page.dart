import 'dart:async';

import 'package:flashlink/design.dart';
import 'package:flutter/material.dart';

import '../controller.dart';
import '../protocol.dart';
import '../widgets/common.dart';

/// The main dashboard: engine control, LAN address and privacy screen.
class ConsolePage extends StatelessWidget {
  const ConsolePage({
    super.key,
    required this.controller,
    required this.layout,
  });

  final HostUiController controller;
  final FlLayout layout;

  static const double _maxWidth = 1180;

  @override
  Widget build(BuildContext context) {
    final snapshot = controller.snapshot;
    final pad = layout.pagePadding;
    return SingleChildScrollView(
      padding: EdgeInsets.fromLTRB(pad.left, 4, pad.right, pad.bottom),
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: _maxWidth),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              if (snapshot == null)
                FlEntrance(index: 0, child: _ConnectionCard(controller: controller))
              else
                _Dashboard(
                  controller: controller,
                  snapshot: snapshot,
                  layout: layout,
                ),
            ],
          ),
        ),
      ),
    );
  }
}

class _Dashboard extends StatelessWidget {
  const _Dashboard({
    required this.controller,
    required this.snapshot,
    required this.layout,
  });

  final HostUiController controller;
  final Snapshot snapshot;
  final FlLayout layout;

  @override
  Widget build(BuildContext context) {
    final engine = FlEntrance(
      index: 0,
      child: _EngineCard(controller: controller, snapshot: snapshot),
    );
    final wanPair = FlEntrance(
      index: 1,
      child: _WanPairCard(controller: controller, snapshot: snapshot),
    );
    final privacy = FlEntrance(
      index: 2,
      child: _PrivacyCard(controller: controller, snapshot: snapshot),
    );
    final address = FlEntrance(
      index: 3,
      child: _AddressCard(snapshot: snapshot),
    );

    if (layout == FlLayout.compact) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          engine,
          const SizedBox(height: FlSpace.lg),
          wanPair,
          const SizedBox(height: FlSpace.lg),
          privacy,
          const SizedBox(height: FlSpace.lg),
          address,
        ],
      );
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        engine,
        const SizedBox(height: FlSpace.lg),
        wanPair,
        const SizedBox(height: FlSpace.lg),
        IntrinsicHeight(
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Expanded(child: privacy),
              const SizedBox(width: FlSpace.lg),
              Expanded(child: address),
            ],
          ),
        ),
      ],
    );
  }
}

class _ConnectionCard extends StatelessWidget {
  const _ConnectionCard({required this.controller});

  final HostUiController controller;

  @override
  Widget build(BuildContext context) {
    final connecting = controller.link == HostLinkState.connecting;
    final canRetry = controller.link == HostLinkState.offline &&
        controller.canConnect;
    return FlEmptyState(
      icon: connecting ? Icons.radar_rounded : Icons.link_off_rounded,
      title: connecting ? '正在连接本机服务' : '未连接到本机服务',
      message: controller.linkError ??
          (connecting ? '正在获取本机状态，请稍候。' : '请重新连接。如仍无法连接，请重启 FlashLink。'),
      busy: connecting,
      action: canRetry
          ? FilledButton.icon(
              onPressed: () => unawaited(controller.start()),
              icon: const Icon(Icons.refresh_rounded, size: 18),
              label: const Text('重新连接'),
            )
          : null,
    );
  }
}

class _EngineLamp extends StatelessWidget {
  const _EngineLamp({
    required this.state,
    required this.color,
    required this.reduced,
  });

  final EngineState state;
  final Color color;
  final bool reduced;

  @override
  Widget build(BuildContext context) {
    if (state == EngineState.starting && !reduced) {
      return Semantics(
        label: '引擎状态：正在启动',
        child: SizedBox(
          width: 46,
          height: 46,
          child: Padding(
            padding: const EdgeInsets.all(7),
            child: CircularProgressIndicator(strokeWidth: 3, color: color),
          ),
        ),
      );
    }
    return Semantics(
      label: '引擎状态：${engineLabel(state)}',
      child: AnimatedContainer(
        duration: FlMotion.of(context, FlMotion.medium),
        width: 46,
        height: 46,
        decoration: BoxDecoration(
          shape: BoxShape.circle,
          color: color.withValues(alpha: .12),
          border: Border.all(color: color.withValues(alpha: .3)),
        ),
        child: Icon(engineIcon(state), color: color, size: 24),
      ),
    );
  }
}

class _EngineCard extends StatelessWidget {
  const _EngineCard({required this.controller, required this.snapshot});

  final HostUiController controller;
  final Snapshot snapshot;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    final state = snapshot.engine.state;
    final color = engineColor(state, palette);
    final starting = state == EngineState.starting;
    final halted = state == EngineState.stopped || state == EngineState.failed;
    return FlCard(
      padding: const EdgeInsets.all(22),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              _EngineLamp(
                state: state,
                color: color,
                reduced: FlMotion.reduced(context),
              ),
              const SizedBox(width: 14),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      snapshot.engine.title.isEmpty
                          ? engineLabel(state)
                          : snapshot.engine.title,
                      style: Theme.of(context).textTheme.titleLarge,
                    ),
                    const SizedBox(height: 5),
                    Text(
                      snapshot.engine.details,
                      style: TextStyle(color: palette.muted, height: 1.5),
                    ),
                  ],
                ),
              ),
              const SizedBox(width: 12),
              HostEnginePill(state: state),
            ],
          ),
          const SizedBox(height: 16),
          Container(
            padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
            decoration: BoxDecoration(
              color: palette.paper,
              borderRadius: BorderRadius.circular(12),
              border: Border.all(color: palette.outline),
            ),
            child: Row(
              children: [
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        '允许其他设备连接本机',
                        style: Theme.of(context).textTheme.titleSmall,
                      ),
                      const SizedBox(height: 2),
                      Text(
                        snapshot.hostEnabled
                            ? '已开启被控服务，允许其他设备连接并串流本机'
                            : '已关闭，本机仅作为控制端连接其他电脑',
                        style: TextStyle(fontSize: 12.5, color: palette.muted),
                      ),
                    ],
                  ),
                ),
                Switch(
                  value: snapshot.hostEnabled,
                  onChanged: starting
                      ? null
                      : (value) => unawaited(controller.setHostEnabled(value)),
                ),
              ],
            ),
          ),
          if (controller.lan?.warning case final warning?
              when snapshot.hostEnabled && state == EngineState.online) ...[
            const SizedBox(height: 10),
            Row(children: [
              Icon(Icons.warning_amber_rounded, size: 20, color: palette.danger),
              const SizedBox(width: 8),
              Expanded(
                child: Text(warning, style: TextStyle(color: palette.danger)),
              ),
            ]),
          ],
          const SizedBox(height: 16),
          Wrap(
            spacing: 10,
            runSpacing: 10,
            children: [
              Tooltip(
                message: starting
                    ? '引擎正在启动，请稍候'
                    : halted
                        ? '启动串流引擎'
                        : '重新启动串流引擎',
                child: FilledButton.icon(
                  onPressed: starting || !snapshot.hostEnabled
                      ? null
                      : () => unawaited(controller.restartEngine()),
                  icon: Icon(
                    halted
                        ? Icons.play_arrow_rounded
                        : Icons.restart_alt_rounded,
                    size: 19,
                  ),
                  label: Text(halted ? '启动引擎' : '重新启动'),
                ),
              ),
              Tooltip(
                message: '停止串流引擎并断开已连接的设备',
                child: OutlinedButton.icon(
                  onPressed: state == EngineState.stopped || starting
                      ? null
                      : () => unawaited(controller.stopEngine()),
                  icon: const Icon(Icons.stop_rounded, size: 18),
                  label: const Text('停止引擎'),
                ),
              ),
              Tooltip(
                message: '向主机请求最新状态',
                child: TextButton.icon(
                  onPressed: () => unawaited(controller.requestSnapshot()),
                  icon: const Icon(Icons.refresh_rounded, size: 18),
                  label: const Text('刷新状态'),
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }
}

class _AddressCard extends StatelessWidget {
  const _AddressCard({required this.snapshot});

  final Snapshot snapshot;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    final endpoint = snapshot.endpoint;
    return FlCard(
      padding: const EdgeInsets.all(20),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        mainAxisAlignment: MainAxisAlignment.spaceBetween,
        children: [
          Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  const FlIconBadge(Icons.lan_rounded, pink: true),
                  const SizedBox(width: 12),
                  Expanded(
                    child: Text(
                      '局域网地址',
                      style: Theme.of(context).textTheme.titleMedium,
                    ),
                  ),
                  if (endpoint != null)
                    HostCopyButton(
                      text: endpoint,
                      tooltip: '复制地址与端口',
                    ),
                ],
              ),
              const SizedBox(height: 16),
              if (endpoint == null)
                Text(
                  '主机上线后显示连接地址。',
                  style: TextStyle(color: palette.muted, height: 1.5),
                )
              else
                SelectableText(
                  endpoint,
                  style: TextStyle(
                    fontFamily: FlTheme.monoFontFamily,
                    fontFamilyFallback: FlTheme.monoFontFamilyFallback,
                    fontSize: 24,
                    fontWeight: FontWeight.w700,
                    letterSpacing: .4,
                    color: palette.ink,
                  ),
                ),
            ],
          ),
          Padding(
            padding: const EdgeInsets.only(top: 14),
            child: Text(
              '在同一局域网内，可在控制端选择这台电脑或输入上方地址。',
              style: TextStyle(
                fontSize: 12.5,
                color: palette.muted,
                height: 1.5,
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _PrivacyCard extends StatelessWidget {
  const _PrivacyCard({required this.controller, required this.snapshot});

  final HostUiController controller;
  final Snapshot snapshot;

  Future<void> _confirmRestore(BuildContext context) async {
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (dialogContext) => AlertDialog(
        title: const Text('恢复实体屏？'),
        content: const Text('继续后，旁人将能在这台电脑的实体屏上看到 Windows 桌面。'),
        actions: [
          TextButton(
            autofocus: true,
            onPressed: () => Navigator.pop(dialogContext, false),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(dialogContext, true),
            child: const Text('确认恢复'),
          ),
        ],
      ),
    );
    if (confirmed == true) await controller.restoreDisplay();
  }

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    final privacy = snapshot.privacy;
    final engineReady = snapshot.engine.state.isRunning;
    final needsSetup = privacy.control == PrivacyControl.install;
    final canToggle =
        engineReady && !privacy.busy && (privacy.active || privacy.canEnable);
    final statusSubtitle = privacy.active
        ? '已开启 · 桌面仅推送到远程设备'
        : !engineReady
            ? '未开启 · 引擎未运行'
            : privacy.busy
                ? '正在处理…'
                : needsSetup
                    ? '未开启 · 需要准备防窥组件'
                    : privacy.canEnable
                        ? '未开启 · 当前会话可开启'
                        : '未开启 · 暂不满足开启条件';
    final switchTooltip = canToggle
        ? '开启或关闭防窥虚拟屏'
        : (!engineReady || privacy.busy)
            ? '串流引擎就绪后才能切换防窥模式'
            : (privacy.condition ??
                (privacy.message.isNotEmpty
                    ? privacy.message
                    : '需要支持防窥心跳的已授权设备连接后才能开启'));
    final conditionText = !privacy.active ? privacy.condition : null;
    final showMessage = privacy.message.isNotEmpty &&
        privacy.message != conditionText;

    return FlCard(
      padding: const EdgeInsets.all(20),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        mainAxisAlignment: MainAxisAlignment.spaceBetween,
        children: [
          Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  FlIconBadge(
                    Icons.visibility_off_rounded,
                    pink: privacy.active,
                  ),
                  const SizedBox(width: 12),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          '防窥虚拟屏',
                          style: Theme.of(context).textTheme.titleMedium,
                        ),
                        const SizedBox(height: 3),
                        Text(
                          statusSubtitle,
                          style: TextStyle(fontSize: 12.5, color: palette.muted),
                        ),
                      ],
                    ),
                  ),
                  if (needsSetup)
                    TextButton(
                      onPressed: engineReady
                          ? () => unawaited(controller.togglePrivacy())
                          : null,
                      child: const Text('准备防窥组件'),
                    )
                  else
                    Tooltip(
                      message: switchTooltip,
                      child: Semantics(
                        label: '防窥虚拟屏开关',
                        child: Switch(
                          key: const ValueKey<String>('privacy-toggle'),
                          value: privacy.active,
                          onChanged: canToggle
                              ? (value) {
                                  if (value != privacy.active) {
                                    unawaited(controller.togglePrivacy());
                                  }
                                }
                              : null,
                        ),
                      ),
                    ),
                ],
              ),
              if (conditionText != null) ...[
                const SizedBox(height: 12),
                Container(
                  width: double.infinity,
                  padding:
                      const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
                  decoration: BoxDecoration(
                    color: privacy.canEnable
                        ? palette.online.withValues(alpha: .10)
                        : palette.paper,
                    borderRadius: BorderRadius.circular(10),
                    border: Border.all(
                      color: privacy.canEnable
                          ? palette.online.withValues(alpha: .35)
                          : palette.outline,
                    ),
                  ),
                  child: Row(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Icon(
                        privacy.canEnable
                            ? Icons.check_circle_outline_rounded
                            : Icons.info_outline_rounded,
                        size: 16,
                        color:
                            privacy.canEnable ? palette.online : palette.muted,
                      ),
                      const SizedBox(width: 8),
                      Expanded(
                        child: Text(
                          conditionText,
                          style: TextStyle(
                            fontSize: 12.5,
                            color: palette.ink,
                            height: 1.45,
                          ),
                        ),
                      ),
                    ],
                  ),
                ),
              ],
              if (showMessage || conditionText == null) ...[
                const SizedBox(height: 10),
                Text(
                  privacy.message.isEmpty
                      ? '开启后，桌面只显示在已连接的远程设备上。'
                      : privacy.message,
                  style: TextStyle(color: palette.muted, height: 1.5),
                ),
              ],
            ],
          ),
          Padding(
            padding: const EdgeInsets.only(top: 10),
            child: Align(
              alignment: Alignment.centerLeft,
              child: Tooltip(
                message: '先在主机上恢复物理显示；引擎在线时会被拒绝',
                child: TextButton.icon(
                  onPressed: snapshot.engine.state == EngineState.online
                      ? null
                      : () => _confirmRestore(context),
                  icon: const Icon(Icons.monitor_rounded, size: 18),
                  label: const Text('恢复实体屏'),
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _WanPairCard extends StatelessWidget {
  const _WanPairCard({required this.controller, required this.snapshot});

  final HostUiController controller;
  final Snapshot snapshot;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    final pair = snapshot.wanPair;
    final online = snapshot.engine.state == EngineState.online;

    return FlCard(
      padding: const EdgeInsets.all(20),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              FlIconBadge(Icons.public_rounded, pink: pair != null),
              const SizedBox(width: 12),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      '跨网配对码',
                      style: Theme.of(context).textTheme.titleMedium,
                    ),
                    const SizedBox(height: 3),
                    Text(
                      '在另一台 Windows 电脑的「远程桌面」输入配对码，再核对两端的确认码。配对码仅可使用一次，2 分钟有效。',
                      style: TextStyle(fontSize: 12.5, color: palette.muted),
                    ),
                  ],
                ),
              ),
              if (pair == null)
                FilledButton.tonalIcon(
                  onPressed: online
                      ? () => unawaited(controller.generateWanPairCode())
                      : null,
                  icon: const Icon(Icons.key_rounded, size: 18),
                  label: const Text('生成配对码'),
                )
              else
                OutlinedButton.icon(
                  onPressed: () => unawaited(controller.cancelWanPairCode()),
                  icon: const Icon(Icons.close_rounded, size: 18),
                  label: const Text('取消配对码'),
                ),
            ],
          ),
          if (pair != null && pair.code.isEmpty) ...[
            const SizedBox(height: 12),
            Text(pair.status, style: TextStyle(color: palette.muted)),
          ] else if (pair != null) ...[
            const SizedBox(height: 16),
            Container(
              padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
              decoration: BoxDecoration(
                color: palette.paper,
                borderRadius: BorderRadius.circular(12),
                border: Border.all(color: palette.pink.withValues(alpha: .35)),
              ),
              child: Row(
                children: [
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        SelectableText(
                          pair.code,
                          style: TextStyle(
                            fontFamily: FlTheme.monoFontFamily,
                            fontFamilyFallback: FlTheme.monoFontFamilyFallback,
                            fontSize: 26,
                            fontWeight: FontWeight.w700,
                            letterSpacing: 1.5,
                            color: palette.ink,
                          ),
                        ),
                        const SizedBox(height: 4),
                        Text(
                          '${pair.status}（剩余 ${pair.expiresInSecs} 秒）',
                          style: TextStyle(fontSize: 12.5, color: palette.muted),
                        ),
                      ],
                    ),
                  ),
                  HostCopyButton(
                    text: pair.code,
                    tooltip: '复制跨网配对码',
                  ),
                ],
              ),
            ),
          ],
        ],
      ),
    );
  }
}
