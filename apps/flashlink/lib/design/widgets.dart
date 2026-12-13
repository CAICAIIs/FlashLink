import 'package:flutter/material.dart';

import 'motion.dart';
import 'tokens.dart';

/// Rounded surface with a hairline border; clips ink splashes.
class FlCard extends StatelessWidget {
  const FlCard({super.key, required this.child, this.color, this.padding});
  final Widget child;
  final Color? color;
  final EdgeInsetsGeometry? padding;

  @override
  Widget build(BuildContext context) {
    final p = FlPalette.of(context);
    return Material(
      color: color ?? p.surface,
      shape: RoundedRectangleBorder(
          borderRadius: FlRadius.card, side: BorderSide(color: p.outline)),
      clipBehavior: Clip.antiAlias,
      child: padding == null ? child : Padding(padding: padding!, child: child),
    );
  }
}

/// Page heading with a fixed pink-blue accent bar and gently animated title.
///
/// The gradient bar stays anchored at a consistent vertical alignment across
/// pages (even when some pages have trailing buttons and others do not) while
/// the title text and trailing controls glide in softly beside it.
class FlHeading extends StatelessWidget {
  const FlHeading(
    this.text, {
    super.key,
    this.trailing = const [],
    this.animate = true,
  });
  final String text;
  final List<Widget> trailing;
  final bool animate;

  @override
  Widget build(BuildContext context) {
    final p = FlPalette.of(context);
    final title = Semantics(
      header: true,
      child: Text(text, style: Theme.of(context).textTheme.headlineSmall),
    );
    return ConstrainedBox(
      constraints: const BoxConstraints(minHeight: 48),
      child: Row(children: [
        Container(
          width: 5,
          height: 24,
          margin: const EdgeInsets.only(right: 10),
          decoration: BoxDecoration(
              borderRadius: BorderRadius.circular(3),
              gradient: LinearGradient(
                  begin: Alignment.topCenter,
                  end: Alignment.bottomCenter,
                  colors: [p.pink.withValues(alpha: 0.45), p.pink])),
        ),
        Expanded(
          child: animate
              ? FlEntrance(bouncy: false, offset: 6, child: title)
              : title,
        ),
        if (trailing.isNotEmpty)
          animate
              ? FlEntrance(
                  bouncy: false,
                  offset: 6,
                  child: Row(mainAxisSize: MainAxisSize.min, children: trailing),
                )
              : Row(mainAxisSize: MainAxisSize.min, children: trailing),
      ]),
    );
  }
}

enum FlStatus { online, uncertain, offline }

/// Compact status pill for use on top of cover art.
class FlStatusPill extends StatelessWidget {
  const FlStatusPill(this.status, {super.key, this.label, this.icon});
  final FlStatus status;
  final String? label;
  final IconData? icon;

  @override
  Widget build(BuildContext context) {
    final p = FlPalette.of(context);
    final online = status == FlStatus.online;
    final dark = Theme.of(context).brightness == Brightness.dark;
    return DecoratedBox(
      decoration: BoxDecoration(
          color: p.surface.withValues(alpha: dark ? .86 : .92),
          borderRadius: BorderRadius.circular(FlRadius.pill),
          border: Border.all(color: p.outline)),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 2.5),
        child: Row(mainAxisSize: MainAxisSize.min, children: [
          if (icon != null)
            Icon(icon, size: 11, color: p.blue)
          else
            AnimatedContainer(
              duration: FlMotion.of(context, FlMotion.medium),
              width: 7,
              height: 7,
              decoration: BoxDecoration(
                  shape: BoxShape.circle,
                  color: online ? p.online : p.offline),
            ),
          const SizedBox(width: 4),
          Text(
              label ??
                  switch (status) {
                    FlStatus.online => '在线',
                    FlStatus.uncertain => '待确认',
                    FlStatus.offline => '未发现',
                  },
              style: TextStyle(
                  color: online || icon != null ? p.ink : p.muted,
                  fontSize: 11,
                  fontWeight: FontWeight.w500,
                  height: 1.2)),
        ]),
      ),
    );
  }
}

/// Small tinted chip, e.g. for filters or version labels.
class FlChip extends StatelessWidget {
  const FlChip({super.key, required this.label, this.icon, this.pink = false});
  final String label;
  final IconData? icon;
  final bool pink;

  @override
  Widget build(BuildContext context) {
    final p = FlPalette.of(context);
    return DecoratedBox(
      decoration: BoxDecoration(
          color: pink ? p.pinkSoft : p.blueSoft,
          borderRadius: BorderRadius.circular(FlRadius.pill)),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
        child: Row(mainAxisSize: MainAxisSize.min, children: [
          if (icon != null) ...[
            Icon(icon, size: 15, color: pink ? p.pink : p.blue),
            const SizedBox(width: 4),
          ],
          Text(label, style: TextStyle(fontSize: 13, color: p.ink)),
        ]),
      ),
    );
  }
}

/// Soft circular badge holding an icon.
class FlIconBadge extends StatelessWidget {
  const FlIconBadge(this.icon, {super.key, this.size = 40, this.pink = false});
  final IconData icon;
  final double size;
  final bool pink;

  @override
  Widget build(BuildContext context) {
    final p = FlPalette.of(context);
    return Container(
      width: size,
      height: size,
      decoration: BoxDecoration(
          shape: BoxShape.circle, color: pink ? p.pinkSoft : p.blueSoft),
      child: Icon(icon, size: size * .52, color: pink ? p.pink : p.blue),
    );
  }
}

/// Brand mark: the interlocking pink-and-blue FlashLink lightning emblem on a
/// soft blush-to-sky white tile.
class FlBrandMark extends StatelessWidget {
  const FlBrandMark({super.key, this.size = 36});
  final double size;

  static const _tileGradient = [Color(0xfffff9fc), Color(0xfff6faff)];
  static const _tileBorder = Color(0x248291be);

  @override
  Widget build(BuildContext context) {
    return ExcludeSemantics(
      child: Container(
        width: size,
        height: size,
        decoration: BoxDecoration(
          borderRadius: BorderRadius.circular(size * 246 / 1024),
          border: Border.all(
            color: _tileBorder,
            width: size <= 32 ? 1.0 : 0.8,
          ),
          gradient: const LinearGradient(
            begin: Alignment.topLeft,
            end: Alignment.bottomRight,
            colors: _tileGradient,
          ),
        ),
        child: CustomPaint(
          painter: _FlBrandMarkPainter(small: size <= 32),
        ),
      ),
    );
  }
}

class _FlBrandMarkPainter extends CustomPainter {
  const _FlBrandMarkPainter({required this.small});

  final bool small;

  static const _pinkColors = [Color(0xfffaacc9), Color(0xffe0669a)];
  static const _blueColors = [Color(0xff90c2f9), Color(0xff4a8be0)];

  @override
  void paint(Canvas canvas, Size size) {
    final s = size.shortestSide / 1024.0;
    final dx = (size.width - size.shortestSide) / 2.0;
    final dy = (size.height - size.shortestSide) / 2.0;
    canvas.save();
    canvas.translate(dx, dy);
    canvas.scale(s, s);

    final strokeWidth = small ? 106.0 : 92.0;

    final pinkPaint = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = strokeWidth
      ..strokeCap = StrokeCap.round
      ..strokeJoin = StrokeJoin.round
      ..shader = const LinearGradient(
        begin: Alignment.topLeft,
        end: Alignment.bottomRight,
        colors: _pinkColors,
      ).createShader(const Rect.fromLTRB(200, 140, 680, 640));

    final bluePaint = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = strokeWidth
      ..strokeCap = StrokeCap.round
      ..strokeJoin = StrokeJoin.round
      ..shader = const LinearGradient(
        begin: Alignment.topLeft,
        end: Alignment.bottomRight,
        colors: _blueColors,
      ).createShader(const Rect.fromLTRB(340, 380, 820, 880));

    final pinkPath = Path()
      ..moveTo(568, 166)
      ..lineTo(242, 594)
      ..lineTo(522, 594);

    final bluePath = Path()
      ..moveTo(502, 430)
      ..lineTo(782, 430)
      ..lineTo(456, 858);

    canvas.drawPath(pinkPath, pinkPaint);
    canvas.drawPath(bluePath, bluePaint);
    canvas.restore();
  }

  @override
  bool shouldRepaint(covariant _FlBrandMarkPainter oldDelegate) =>
      oldDelegate.small != small;
}

/// Interactive 5-option theme accent selector (粉/蓝/黄/绿/黑白) placed inside Settings.
class FlAccentPicker extends StatelessWidget {
  const FlAccentPicker({
    super.key,
    required this.selected,
    required this.onSelected,
  });

  final FlAccent selected;
  final ValueChanged<FlAccent> onSelected;

  @override
  Widget build(BuildContext context) {
    final p = FlPalette.of(context);
    return Wrap(
      spacing: 10,
      runSpacing: 10,
      children: [
        for (final accent in FlAccent.values)
          _AccentOption(
            accent: accent,
            selected: accent == selected,
            palette: p,
            onTap: () => onSelected(accent),
          ),
      ],
    );
  }
}

class _AccentOption extends StatelessWidget {
  const _AccentOption({
    required this.accent,
    required this.selected,
    required this.palette,
    required this.onTap,
  });

  final FlAccent accent;
  final bool selected;
  final FlPalette palette;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final isMono = accent == FlAccent.mono;
    final swatchBorder = isMono
        ? const Color(0xff8e929c)
        : accent.swatch.withValues(alpha: .28);
    return Semantics(
      button: true,
      selected: selected,
      label: '主题色：${accent.label}',
      child: FlPressable(
        child: Material(
          color: selected ? palette.pinkSoft : palette.paper,
          shape: RoundedRectangleBorder(
            borderRadius: BorderRadius.circular(FlRadius.pill),
            side: BorderSide(
              color: selected ? palette.pink : palette.outline,
              width: selected ? 1.5 : 1,
            ),
          ),
          clipBehavior: Clip.antiAlias,
          child: InkWell(
            key: ValueKey<String>('accent-${accent.storageKey}'),
            onTap: onTap,
            child: Padding(
              padding: const EdgeInsets.fromLTRB(7, 6, 13, 6),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  AnimatedContainer(
                    duration: FlMotion.of(context, FlMotion.quick),
                    width: 22,
                    height: 22,
                    decoration: BoxDecoration(
                      shape: BoxShape.circle,
                      color: isMono ? null : accent.swatch,
                      gradient: isMono
                          ? const LinearGradient(
                              begin: Alignment.topLeft,
                              end: Alignment.bottomRight,
                              stops: [0.5, 0.5],
                              colors: [Color(0xffffffff), Color(0xff222226)],
                            )
                          : null,
                      border: Border.all(color: swatchBorder, width: 1.2),
                    ),
                    child: selected
                        ? Icon(
                            Icons.check_rounded,
                            size: 14,
                            color: isMono ? const Color(0xff222226) : Colors.white,
                            shadows: isMono
                                ? const [
                                    Shadow(
                                      color: Colors.white,
                                      blurRadius: 3,
                                    ),
                                  ]
                                : null,
                          )
                        : null,
                  ),
                  const SizedBox(width: 7),
                  Text(
                    accent.label,
                    style: TextStyle(
                      fontSize: 13.5,
                      fontWeight: selected ? FontWeight.w700 : FontWeight.w500,
                      color: selected ? palette.ink : palette.muted,
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// Centered message for empty, loading or failed states.
class FlEmptyState extends StatelessWidget {
  const FlEmptyState(
      {super.key,
      required this.icon,
      required this.title,
      required this.message,
      this.busy = false,
      this.action});
  final IconData icon;
  final String title, message;
  final bool busy;
  final Widget? action;

  @override
  Widget build(BuildContext context) {
    final p = FlPalette.of(context);
    return FlCard(
      padding: const EdgeInsets.symmetric(horizontal: 22, vertical: 26),
      child: Column(children: [
        FlPageSwitcher(
          offset: 4,
          child: FlIconBadge(busy ? Icons.radar_rounded : icon,
              key: ValueKey(busy), size: 56, pink: busy),
        ),
        const SizedBox(height: 12),
        Text(title,
            textAlign: TextAlign.center,
            style: TextStyle(
                color: p.ink, fontSize: 18, fontWeight: FontWeight.w600)),
        const SizedBox(height: 6),
        Text(message,
            textAlign: TextAlign.center,
            style: TextStyle(color: p.muted, height: 1.5)),
        if (action != null) ...[const SizedBox(height: 6), action!],
      ]),
    );
  }
}
