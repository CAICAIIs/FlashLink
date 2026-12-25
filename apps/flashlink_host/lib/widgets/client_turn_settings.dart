import 'dart:async';

import 'package:flashlink/design.dart';
import 'package:flutter/material.dart';

import '../controller.dart';
import '../protocol.dart';
import '../stream_resolution.dart';
import 'common.dart';

Future<void> showPersonalTurnDialog(
  BuildContext context,
  HostUiController controller,
  ClientTurnInfo info,
) async {
  final result = await showDialog<({String address, String username, String? password, bool enabled, bool relayOnly})>(
    context: context,
    builder: (_) => _PersonalTurnDialog(info: info),
  );
  if (result != null) {
    await controller.clientSavePersonalTurn(
      address: result.address,
      username: result.username,
      password: result.password,
      enabled: result.enabled,
      relayOnly: result.relayOnly,
    );
  }
}

class _PersonalTurnDialog extends StatefulWidget {
  const _PersonalTurnDialog({required this.info});
  final ClientTurnInfo info;

  @override
  State<_PersonalTurnDialog> createState() => _PersonalTurnDialogState();
}

class _PersonalTurnDialogState extends State<_PersonalTurnDialog> {
  late final _addressController = TextEditingController(text: widget.info.address);
  late final _userController = TextEditingController(text: widget.info.username);
  final _passController = TextEditingController();
  late bool _enabled = widget.info.configured ? widget.info.enabled : true;
  late bool _relayOnly = widget.info.relayOnly;
  String? _error;

  @override
  void dispose() {
    _addressController.dispose();
    _userController.dispose();
    _passController.dispose();
    super.dispose();
  }

  void _submit() {
    final address = _addressController.text.trim();
    final user = _userController.text.trim();
    final pass = _passController.text;
    if (address.isEmpty || user.isEmpty) {
      setState(() => _error = '请填写 TURN 服务器地址与用户名。');
      return;
    }
    if (pass.isEmpty && (!widget.info.configured ||
        address.toLowerCase() != widget.info.address.toLowerCase() ||
        user != widget.info.username)) {
      setState(() => _error = '首次配置或更换服务器、用户名时，请输入 TURN 密码。');
      return;
    }
    Navigator.pop(context, (
      address: address,
      username: user,
      password: pass.isEmpty ? null : pass,
      enabled: _enabled,
      relayOnly: _relayOnly,
    ));
  }

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    return FlModalDialog(
      icon: Icons.swap_horiz_rounded,
      title: '个人中继',
      subtitle: '在本机配置一次，适用于本机连接的所有电脑',
      maxWidth: 460,
      actions: [
        OutlinedButton(
          onPressed: () => Navigator.pop(context),
          child: const Text('取消'),
        ),
        FilledButton.icon(
          onPressed: _submit,
          icon: const Icon(Icons.check_rounded, size: 18),
          label: const Text('保存配置'),
        ),
      ],
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            '无法直连时，可通过自己的 TURN 服务器转发串流。官方信令服务不转发串流数据。',
            style: TextStyle(
              fontSize: 13,
              color: palette.muted,
              height: 1.5,
            ),
          ),
          const SizedBox(height: 16),
          TextField(
            controller: _addressController,
            autofocus: !widget.info.configured,
            autocorrect: false,
            enableSuggestions: false,
            decoration: flInputDecoration(
              context,
              labelText: 'TURN/UDP 服务器地址',
              hintText: '例如 turn.example.org:3478',
              prefixIcon: const Icon(Icons.dns_outlined, size: 18),
            ),
          ),
          const SizedBox(height: 12),
          TextField(
            controller: _userController,
            autocorrect: false,
            enableSuggestions: false,
            decoration: flInputDecoration(
              context,
              labelText: '用户名',
              prefixIcon: const Icon(Icons.person_outline_rounded, size: 18),
            ),
          ),
          const SizedBox(height: 12),
          TextField(
            controller: _passController,
            obscureText: true,
            autocorrect: false,
            enableSuggestions: false,
            decoration: flInputDecoration(
              context,
              labelText: widget.info.configured ? '密码（地址和用户名不变时可留空）' : '密码',
              prefixIcon: const Icon(Icons.lock_outline_rounded, size: 18),
            ),
          ),
          const SizedBox(height: 14),
          Container(
            decoration: BoxDecoration(
              color: palette.paper,
              borderRadius: BorderRadius.circular(FlRadius.sm),
              border: Border.all(color: palette.outline),
            ),
            child: Column(
              children: [
                SwitchListTile(
                  title: const Text(
                    '启用个人中继',
                    style: TextStyle(fontSize: 14, fontWeight: FontWeight.w600),
                  ),
                  subtitle: Text(
                    _relayOnly ? '已设置为仅使用个人中继' : '优先直连，无法直连时自动尝试个人中继',
                    style: TextStyle(fontSize: 12, color: palette.muted),
                  ),
                  value: _enabled,
                  onChanged: (value) => setState(() {
                    _enabled = value;
                    if (!_enabled) _relayOnly = false;
                  }),
                ),
                Divider(height: 1, color: palette.outline),
                SwitchListTile(
                  title: const Text(
                    '始终使用此中继',
                    style: TextStyle(fontSize: 14, fontWeight: FontWeight.w600),
                  ),
                  subtitle: Text(
                    '使用跨网配对码或连接已配对的电脑时，仅通过中继连接。',
                    style: TextStyle(fontSize: 12, color: palette.muted),
                  ),
                  value: _relayOnly,
                  onChanged: _enabled
                      ? (value) => setState(() => _relayOnly = value)
                      : null,
                ),
              ],
            ),
          ),
          if (_error != null) ...[
            const SizedBox(height: 10),
            Text(
              _error!,
              style: TextStyle(
                color: palette.danger,
                fontSize: 12.5,
                fontWeight: FontWeight.w500,
              ),
            ),
          ],
        ],
      ),
    );
  }
}

class ClientTurnSettingsCard extends StatelessWidget {
  const ClientTurnSettingsCard({
    super.key,
    required this.info,
    required this.controller,
  });

  final ClientTurnInfo info;
  final HostUiController controller;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    final statusLabel = !info.configured
        ? '未配置'
        : !info.enabled
            ? '已停用'
            : info.relayOnly
                ? '始终使用中继'
                : '自动中继已开启';
    final subtitle = !info.configured
        ? '默认尝试直连。无法直连时，可通过自己的 TURN 服务器连接。'
        : '${info.address} · 账号 ${info.username}';

    return FlCard(
      padding: const EdgeInsets.all(22),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              FlIconBadge(
                Icons.swap_horiz_rounded,
                size: 44,
                pink: info.enabled,
              ),
              const SizedBox(width: 14),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      '个人中继',
                      style: Theme.of(context).textTheme.titleMedium,
                    ),
                    const SizedBox(height: 3),
                    Text(
                      subtitle,
                      style: TextStyle(
                        fontSize: 12.5,
                        color: palette.muted,
                        height: 1.4,
                      ),
                    ),
                  ],
                ),
              ),
              const SizedBox(width: 12),
              FlChip(
                label: statusLabel,
                icon: info.enabled
                    ? Icons.check_circle_outline_rounded
                    : Icons.public_rounded,
                pink: info.enabled,
              ),
            ],
          ),
          const SizedBox(height: 16),
          Wrap(
            spacing: 10,
            runSpacing: 10,
            children: [
              FilledButton.tonalIcon(
                onPressed: () =>
                    unawaited(showPersonalTurnDialog(context, controller, info)),
                icon: Icon(
                  info.configured ? Icons.tune_rounded : Icons.add_rounded,
                  size: 18,
                ),
                label: Text(info.configured ? '编辑中继配置' : '配置个人中继'),
              ),
              if (info.configured)
                OutlinedButton.icon(
                  onPressed: () => unawaited(
                    controller.clientSavePersonalTurn(
                      address: info.address,
                      username: info.username,
                      enabled: !info.enabled,
                      relayOnly: !info.enabled ? info.relayOnly : false,
                    ),
                  ),
                  icon: Icon(
                    info.enabled
                        ? Icons.pause_circle_outline_rounded
                        : Icons.play_circle_outline_rounded,
                    size: 18,
                  ),
                  label: Text(info.enabled ? '停用中继' : '启用中继'),
                ),
              if (info.configured)
                TextButton.icon(
                  onPressed: () =>
                      unawaited(controller.clientClearPersonalTurn()),
                  icon: Icon(
                    Icons.delete_outline_rounded,
                    size: 18,
                    color: palette.danger,
                  ),
                  label: Text(
                    '移除中继',
                    style: TextStyle(color: palette.danger),
                  ),
                ),
            ],
          ),
        ],
      ),
    );
  }
}

class ClientStreamSettingsCard extends StatefulWidget {
  const ClientStreamSettingsCard({
    super.key,
    required this.settings,
    required this.controller,
  });

  final ClientStreamSettings settings;
  final HostUiController controller;

  @override
  State<ClientStreamSettingsCard> createState() =>
      _ClientStreamSettingsCardState();
}

class _ClientStreamSettingsCardState extends State<ClientStreamSettingsCard>
    with WidgetsBindingObserver {
  ClientStreamSettings get settings => widget.settings;

  static const _presets = [
    ('流畅', 60, 10000),
    ('高清', 60, 20000),
    ('超清', 120, 40000),
  ];

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  @override
  void didChangeMetrics() {
    // A monitor change need not change the window's logical dimensions.
    setState(() {});
  }

  static const _fpsOptions = <int>[30, 60, 90, 120, 144];

  void _save(ClientStreamSettings next) {
    final sizes = StreamResolutions.forView(View.of(context));
    final (w, h) = sizes.resolve(next.resolutionMode, (next.width, next.height));
    unawaited(widget.controller.clientSaveStreamSettings(
      next.copyWith(width: w, height: h),
    ));
  }

  String _activePresetName() {
    for (final (name, fps, kbps) in _presets) {
      if (settings.fps == fps && settings.bitrateKbps == kbps) {
        return name;
      }
    }
    return '自定义';
  }

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    final directMbps = (settings.bitrateKbps / 1000).clamp(2.0, 80.0);
    final relayMbps = (settings.relayBitrateKbps / 1000).clamp(1.0, 30.0);
    final activePreset = _activePresetName();
    final sizes = StreamResolutions.forView(View.of(context));
    final mode = settings.resolutionMode;
    final saved = (settings.width, settings.height);
    final current = sizes.resolve(mode, saved);

    return FlCard(
      padding: const EdgeInsets.all(22),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              const FlIconBadge(Icons.desktop_windows_rounded, size: 44, pink: true),
              const SizedBox(width: 14),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      '画面清晰度与串流参数',
                      style: Theme.of(context).textTheme.titleMedium,
                    ),
                    const SizedBox(height: 3),
                    Text(
                      '${current.pixels} · ${settings.fps} FPS · 直连 ${directMbps.round()} Mbps / 中继 ${relayMbps.round()} Mbps',
                      style: TextStyle(fontSize: 12.5, color: palette.muted),
                    ),
                  ],
                ),
              ),
              FlChip(
                label: mode == StreamResolutionMode.auto ? '自动匹配' : activePreset,
                icon: Icons.auto_awesome_rounded,
                pink: true,
              ),
            ],
          ),
          const SizedBox(height: 18),
          _SectionLabel('快捷画质预设'),
          const SizedBox(height: 8),
          Wrap(
            spacing: 10,
            runSpacing: 10,
            children: [
              for (final (name, fps, kbps) in _presets)
                _PresetCard(
                  title: name,
                  subtitle: '$fps FPS · ${kbps ~/ 1000} Mbps',
                  selected: activePreset == name,
                  onTap: () => _save(
                    settings.copyWith(
                      fps: fps,
                      bitrateKbps: kbps,
                    ),
                  ),
                ),
            ],
          ),
          const SizedBox(height: 18),
          _SectionLabel('目标分辨率'),
          const SizedBox(height: 8),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              _PillOption(
                label: '自动 · ${sizes.automatic.pixels}',
                selected: mode == StreamResolutionMode.auto,
                onTap: () => _save(settings.copyWith(
                  resolutionMode: StreamResolutionMode.auto,
                )),
              ),
              for (final choice in StreamResolutions.presets)
                _PillOption(
                  label: choice.pixels,
                  selected: mode == StreamResolutionMode.fixed && saved == choice,
                  onTap: () => _save(settings.copyWith(
                    resolutionMode: StreamResolutionMode.fixed,
                    width: choice.$1,
                    height: choice.$2,
                  )),
                ),
            ],
          ),
          const SizedBox(height: 18),
          _SectionLabel('目标帧率'),
          const SizedBox(height: 8),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              for (final fps in _fpsOptions)
                _PillOption(
                  label: '$fps FPS',
                  selected: settings.fps == fps,
                  onTap: () => _save(settings.copyWith(fps: fps)),
                ),
            ],
          ),
          const SizedBox(height: 18),
          Container(
            padding: const EdgeInsets.fromLTRB(16, 12, 16, 10),
            decoration: BoxDecoration(
              color: palette.paper,
              borderRadius: BorderRadius.circular(FlRadius.sm),
              border: Border.all(color: palette.outline),
            ),
            child: Column(
              children: [
                _BitrateSliderRow(
                  label: '直连目标码率',
                  valueMbps: directMbps.round(),
                  minMbps: 4,
                  maxMbps: 50,
                  divisions: 23,
                  onChanged: (mbps) =>
                      _save(settings.copyWith(bitrateKbps: mbps * 1000)),
                ),
                Divider(height: 14, color: palette.outline),
                _BitrateSliderRow(
                  label: '中继码率上限',
                  valueMbps: relayMbps.round(),
                  minMbps: 2,
                  maxMbps: 20,
                  divisions: 18,
                  onChanged: (mbps) =>
                      _save(settings.copyWith(relayBitrateKbps: mbps * 1000)),
                ),
              ],
            ),
          ),
          const SizedBox(height: 18),
          _SectionLabel('默认画面适配'),
          const SizedBox(height: 8),
          SegmentedButton<String>(
            showSelectedIcon: false,
            segments: const [
              ButtonSegment<String>(
                value: 'fit',
                icon: Icon(Icons.fit_screen_rounded, size: 17),
                label: Text('等比自适应'),
              ),
              ButtonSegment<String>(
                value: 'fill',
                icon: Icon(Icons.aspect_ratio_rounded, size: 17),
                label: Text('铺满窗口'),
              ),
              ButtonSegment<String>(
                value: 'original',
                icon: Icon(Icons.crop_free_rounded, size: 17),
                label: Text('1:1 原尺寸'),
              ),
            ],
            selected: <String>{settings.scaleMode},
            onSelectionChanged: (selection) =>
                _save(settings.copyWith(scaleMode: selection.first)),
          ),
          const SizedBox(height: 18),
          _SectionLabel('窗口与操控偏好'),
          const SizedBox(height: 8),
          Container(
            decoration: BoxDecoration(
              color: palette.paper,
              borderRadius: BorderRadius.circular(FlRadius.sm),
              border: Border.all(color: palette.outline),
            ),
            child: Column(
              children: [
                SwitchListTile(
                  title: const Text(
                    '窗口聚焦时透传系统快捷键',
                    style: TextStyle(fontSize: 14, fontWeight: FontWeight.w600),
                  ),
                  subtitle: Text(
                    '点击串流画面即可用键盘打字。此开关只影响 Win、Alt+Tab 等系统快捷键。串流时按 Ctrl+Alt+Shift+K 切换。',
                    style: TextStyle(fontSize: 12, color: palette.muted),
                  ),
                  value: settings.captureSystemKeys,
                  onChanged: (value) =>
                      _save(settings.copyWith(captureSystemKeys: value)),
                ),
                Divider(height: 1, color: palette.outline),
                SwitchListTile(
                  title: const Text(
                    '连接后自动全屏',
                    style: TextStyle(fontSize: 14, fontWeight: FontWeight.w600),
                  ),
                  subtitle: Text(
                    '进入远程桌面时自动切换为无边框全屏，移至屏幕顶部边缘即可展开悬浮控制栏',
                    style: TextStyle(fontSize: 12, color: palette.muted),
                  ),
                  value: settings.startFullscreen,
                  onChanged: (value) =>
                      _save(settings.copyWith(startFullscreen: value)),
                ),
                Divider(height: 1, color: palette.outline),
                SwitchListTile(
                  title: const Text(
                    '默认显示角落性能监控',
                    style: TextStyle(fontSize: 14, fontWeight: FontWeight.w600),
                  ),
                  subtitle: Text(
                    '常驻显示实时延迟（ms）、渲染帧率（FPS）与当前连接路线',
                    style: TextStyle(fontSize: 12, color: palette.muted),
                  ),
                  value: settings.showStatsHud,
                  onChanged: (value) =>
                      _save(settings.copyWith(showStatsHud: value)),
                ),
              ],
            ),
          ),
          const SizedBox(height: 18),
          _SectionLabel('跨网传输'),
          const SizedBox(height: 8),
          SegmentedButton<bool>(
            showSelectedIcon: false,
            segments: const [
              ButtonSegment(value: false, label: Text('自动（推荐）')),
              ButtonSegment(value: true, label: Text('兼容模式')),
            ],
            selected: {settings.compatibilityMode},
            onSelectionChanged: (selection) =>
                _save(settings.copyWith(compatibilityMode: selection.first)),
          ),
          const SizedBox(height: 8),
          Text(
            settings.compatibilityMode
                ? '已配对电脑跨网连接时使用旧版通道。个人中继设置仍然生效。'
                : '已配对电脑跨网连接时优先使用 QUIC，旧版设备自动使用兼容通道。遇到网络兼容问题时可切换模式后重连。',
            style: TextStyle(fontSize: 12, color: palette.muted),
          ),
        ],
      ),
    );
  }
}

class _SectionLabel extends StatelessWidget {
  const _SectionLabel(this.text);
  final String text;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    return Text(
      text,
      style: TextStyle(
        fontSize: 12.5,
        fontWeight: FontWeight.w600,
        color: palette.muted,
      ),
    );
  }
}

class _PresetCard extends StatelessWidget {
  const _PresetCard({
    required this.title,
    required this.subtitle,
    required this.selected,
    required this.onTap,
  });

  final String title;
  final String subtitle;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    return FlPressable(
      child: Material(
        color: selected ? palette.pinkSoft : palette.paper,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(FlRadius.sm),
          side: BorderSide(
            color: selected ? palette.pink : palette.outline,
            width: selected ? 1.5 : 1,
          ),
        ),
        clipBehavior: Clip.antiAlias,
        child: InkWell(
          onTap: onTap,
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: [
                Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Text(
                      title,
                      style: TextStyle(
                        fontSize: 14,
                        fontWeight: FontWeight.w700,
                        color: selected ? palette.ink : palette.ink,
                      ),
                    ),
                    if (selected) ...[
                      const SizedBox(width: 6),
                      Icon(Icons.check_circle_rounded,
                          size: 15, color: palette.pink),
                    ],
                  ],
                ),
                const SizedBox(height: 2),
                Text(
                  subtitle,
                  style: TextStyle(fontSize: 11.5, color: palette.muted),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _PillOption extends StatelessWidget {
  const _PillOption({
    required this.label,
    required this.selected,
    required this.onTap,
  });

  final String label;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    return FlPressable(
      child: Material(
        color: selected ? palette.pinkSoft : palette.paper,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(FlRadius.pill),
          side: BorderSide(
            color: selected ? palette.pink : palette.outline,
            width: selected ? 1.4 : 1,
          ),
        ),
        clipBehavior: Clip.antiAlias,
        child: InkWell(
          onTap: onTap,
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 13, vertical: 7),
            child: Text(
              label,
              style: TextStyle(
                fontSize: 13,
                fontWeight: selected ? FontWeight.w700 : FontWeight.w500,
                color: selected ? palette.ink : palette.muted,
              ),
            ),
          ),
        ),
      ),
    );
  }
}

class _BitrateSliderRow extends StatelessWidget {
  const _BitrateSliderRow({
    required this.label,
    required this.valueMbps,
    required this.minMbps,
    required this.maxMbps,
    required this.divisions,
    required this.onChanged,
  });

  final String label;
  final int valueMbps;
  final int minMbps;
  final int maxMbps;
  final int divisions;
  final ValueChanged<int> onChanged;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    final clamped = valueMbps.clamp(minMbps, maxMbps).toDouble();
    return Row(
      children: [
        SizedBox(
          width: 110,
          child: Text(
            label,
            style: TextStyle(
              fontSize: 13.5,
              fontWeight: FontWeight.w600,
              color: palette.ink,
            ),
          ),
        ),
        Expanded(
          child: Slider(
            value: clamped,
            min: minMbps.toDouble(),
            max: maxMbps.toDouble(),
            divisions: divisions,
            activeColor: palette.pink,
            onChanged: (v) => onChanged(v.round()),
          ),
        ),
        SizedBox(
          width: 68,
          child: Text(
            '$valueMbps Mbps',
            textAlign: TextAlign.right,
            style: TextStyle(
              fontFamily: FlTheme.monoFontFamily,
              fontFamilyFallback: FlTheme.monoFontFamilyFallback,
              fontSize: 13,
              fontWeight: FontWeight.w700,
              color: palette.ink,
            ),
          ),
        ),
      ],
    );
  }
}
