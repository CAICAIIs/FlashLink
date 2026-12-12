import 'package:flashlink/design.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../controller.dart';
import '../protocol.dart';

/// Chinese label for an engine state.
String engineLabel(EngineState state) => switch (state) {
      EngineState.starting => '正在启动',
      EngineState.online => '已就绪',
      EngineState.paused => '已暂停',
      EngineState.failed => '未就绪',
      EngineState.stopped => '已停止',
    };

/// Icon for an engine state.
IconData engineIcon(EngineState state) => switch (state) {
      EngineState.starting => Icons.hourglass_top_rounded,
      EngineState.online => Icons.bolt_rounded,
      EngineState.paused => Icons.pause_rounded,
      EngineState.failed => Icons.error_outline_rounded,
      EngineState.stopped => Icons.power_settings_new_rounded,
    };

/// Accent color for an engine state: soft sakura pink for active states,
/// neutral greys for idle, and muted crimson strictly for failures.
Color engineColor(EngineState state, FlPalette palette) => switch (state) {
      EngineState.starting => palette.pink.withValues(alpha: .78),
      EngineState.online => palette.pink,
      EngineState.paused => palette.muted,
      EngineState.failed => palette.danger,
      EngineState.stopped => palette.offline,
    };

/// Compact pill describing the loopback link state.
class HostLinkChip extends StatelessWidget {
  const HostLinkChip({super.key, required this.state});

  final HostLinkState state;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    final (label, color) = switch (state) {
      HostLinkState.online => ('已连接', palette.online),
      HostLinkState.connecting => ('正在连接', palette.pink),
      HostLinkState.offline => ('未连接', palette.offline),
    };
    return Semantics(
      label: '主机连接状态：$label',
      child: DecoratedBox(
        decoration: BoxDecoration(
          color: palette.surface,
          borderRadius: BorderRadius.circular(FlRadius.pill),
          border: Border.all(color: palette.outline),
        ),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 11, vertical: 6),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              AnimatedContainer(
                duration: FlMotion.of(context, FlMotion.medium),
                width: 8,
                height: 8,
                decoration: BoxDecoration(
                  shape: BoxShape.circle,
                  color: color,
                ),
              ),
              const SizedBox(width: 6),
              Text(
                label,
                style: TextStyle(
                  fontSize: 12.5,
                  fontWeight: FontWeight.w600,
                  color: palette.ink,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// Colored pill for the engine state.
class HostEnginePill extends StatelessWidget {
  const HostEnginePill({super.key, required this.state});

  final EngineState state;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    final color = engineColor(state, palette);
    return Semantics(
      label: '引擎状态：${engineLabel(state)}',
      child: DecoratedBox(
        decoration: BoxDecoration(
          color: color.withValues(alpha: .12),
          borderRadius: BorderRadius.circular(FlRadius.pill),
          border: Border.all(color: color.withValues(alpha: .28)),
        ),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              Icon(engineIcon(state), size: 14, color: color),
              const SizedBox(width: 5),
              Text(
                engineLabel(state),
                style: TextStyle(
                  fontSize: 12.5,
                  fontWeight: FontWeight.w600,
                  color: color,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// Read-only pill for a paired device's enabled flag.
class HostEnabledPill extends StatelessWidget {
  const HostEnabledPill({super.key, required this.enabled});

  final bool enabled;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    final color = enabled ? palette.pink : palette.offline;
    return Semantics(
      label: enabled ? '设备已启用' : '设备已暂停',
      child: DecoratedBox(
        decoration: BoxDecoration(
          color: color.withValues(alpha: .12),
          borderRadius: BorderRadius.circular(FlRadius.pill),
        ),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 4),
          child: Text(
            enabled ? '已启用' : '已暂停',
            style: TextStyle(
              fontSize: 12,
              fontWeight: FontWeight.w600,
              color: color,
            ),
          ),
        ),
      ),
    );
  }
}

/// Clickable quick-tool card with an icon, title and description.
class HostToolTile extends StatelessWidget {
  const HostToolTile({
    super.key,
    required this.icon,
    required this.title,
    required this.subtitle,
    this.onTap,
    this.busy = false,
    this.pink = false,
  });

  final IconData icon;
  final String title;
  final String subtitle;
  final VoidCallback? onTap;
  final bool busy;
  final bool pink;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    final enabled = onTap != null && !busy;
    return Tooltip(
      message: title,
      child: FlPressable(
        enabled: enabled,
        child: FlCard(
          child: InkWell(
          onTap: enabled ? onTap : null,
          child: Semantics(
            button: true,
            enabled: enabled,
            label: '$title，$subtitle',
            child: Padding(
              padding: const EdgeInsets.all(13),
              child: Row(
                children: [
                  FlIconBadge(icon, size: 38, pink: pink),
                  const SizedBox(width: 11),
                  Expanded(
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          title,
                          style: TextStyle(
                            fontSize: 14.5,
                            fontWeight: FontWeight.w600,
                            color: enabled ? palette.ink : palette.muted,
                          ),
                        ),
                        const SizedBox(height: 3),
                        Text(
                          busy ? '正在处理…' : subtitle,
                          maxLines: 2,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            fontSize: 12.5,
                            color: palette.muted,
                            height: 1.35,
                          ),
                        ),
                      ],
                    ),
                  ),
                  const SizedBox(width: 8),
                  if (busy)
                    SizedBox(
                      width: 16,
                      height: 16,
                      child: CircularProgressIndicator(
                        strokeWidth: 2,
                        color: palette.pink,
                      ),
                    )
                  else
                    Icon(Icons.chevron_right_rounded, color: palette.offline),
                ],
              ),
            ),
          ),
        ),
      ),
      ),
    );
  }
}

/// Copies [text] to the clipboard and confirms with a snackbar.
class HostCopyButton extends StatelessWidget {
  const HostCopyButton({
    super.key,
    required this.text,
    this.tooltip = '复制到剪贴板',
    this.icon = Icons.copy_rounded,
  });

  final String text;
  final String tooltip;
  final IconData icon;

  Future<void> _copy(BuildContext context) async {
    await Clipboard.setData(ClipboardData(text: text));
    if (!context.mounted) return;
    ScaffoldMessenger.of(context)
      ..hideCurrentSnackBar()
      ..showSnackBar(const SnackBar(content: Text('已复制到剪贴板')));
  }

  @override
  Widget build(BuildContext context) => Tooltip(
        message: tooltip,
        child: IconButton(
          onPressed: () => _copy(context),
          icon: Icon(icon),
        ),
      );
}

/// Shared FlashLink modal container with the signature brand-gradient header.
class FlModalDialog extends StatelessWidget {
  const FlModalDialog({
    super.key,
    required this.icon,
    required this.title,
    required this.subtitle,
    required this.child,
    this.actions = const <Widget>[],
    this.maxWidth = 460,
  });

  final IconData icon;
  final String title;
  final String subtitle;
  final Widget child;
  final List<Widget> actions;
  final double maxWidth;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    final fg = palette.buttonFg;
    return Dialog(
      backgroundColor: Colors.transparent,
      insetPadding: const EdgeInsets.all(24),
      child: ConstrainedBox(
        constraints: BoxConstraints(maxWidth: maxWidth),
        child: Material(
          color: palette.surface,
          elevation: 18,
          shadowColor: Colors.black.withValues(alpha: .28),
          shape: RoundedRectangleBorder(
            borderRadius: BorderRadius.circular(FlRadius.lg),
            side: BorderSide(color: palette.outline),
          ),
          clipBehavior: Clip.antiAlias,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Container(
                padding: const EdgeInsets.fromLTRB(22, 18, 16, 18),
                decoration: BoxDecoration(
                  gradient: LinearGradient(
                    begin: Alignment.topLeft,
                    end: Alignment.bottomRight,
                    colors: palette.brandGradient,
                  ),
                ),
                child: Row(
                  children: [
                    Container(
                      width: 40,
                      height: 40,
                      decoration: BoxDecoration(
                        color: fg.withValues(alpha: .16),
                        borderRadius: BorderRadius.circular(12),
                      ),
                      child: Icon(icon, color: fg, size: 22),
                    ),
                    const SizedBox(width: 13),
                    Expanded(
                      child: Column(
                        mainAxisSize: MainAxisSize.min,
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text(
                            title,
                            style: TextStyle(
                              color: fg,
                              fontSize: 18,
                              fontWeight: FontWeight.w700,
                            ),
                          ),
                          const SizedBox(height: 2),
                          Text(
                            subtitle,
                            style: TextStyle(
                              color: fg.withValues(alpha: .84),
                              fontSize: 12.5,
                            ),
                          ),
                        ],
                      ),
                    ),
                    IconButton(
                      onPressed: () => Navigator.of(context).pop(),
                      tooltip: '关闭',
                      icon: Icon(Icons.close_rounded, color: fg),
                    ),
                  ],
                ),
              ),
              Flexible(
                child: SingleChildScrollView(
                  padding: const EdgeInsets.fromLTRB(22, 18, 22, 16),
                  child: child,
                ),
              ),
              if (actions.isNotEmpty)
                Padding(
                  padding: const EdgeInsets.fromLTRB(22, 4, 22, 20),
                  child: Row(
                    mainAxisAlignment: MainAxisAlignment.end,
                    children: [
                      for (var i = 0; i < actions.length; i++) ...[
                        if (i > 0) const SizedBox(width: 10),
                        actions[i],
                      ],
                    ],
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }
}

/// Consistent rounded filled input decoration matching FlashLink's soft aesthetic.
InputDecoration flInputDecoration(
  BuildContext context, {
  required String labelText,
  String? hintText,
  Widget? prefixIcon,
}) {
  final palette = FlPalette.of(context);
  return InputDecoration(
    labelText: labelText,
    hintText: hintText,
    prefixIcon: prefixIcon,
    filled: true,
    fillColor: palette.paper,
    isDense: true,
    contentPadding: const EdgeInsets.symmetric(horizontal: 14, vertical: 13),
    border: OutlineInputBorder(
      borderRadius: BorderRadius.circular(FlRadius.sm),
      borderSide: BorderSide(color: palette.outline),
    ),
    enabledBorder: OutlineInputBorder(
      borderRadius: BorderRadius.circular(FlRadius.sm),
      borderSide: BorderSide(color: palette.outline),
    ),
    focusedBorder: OutlineInputBorder(
      borderRadius: BorderRadius.circular(FlRadius.sm),
      borderSide: BorderSide(color: palette.pink, width: 1.5),
    ),
  );
}
