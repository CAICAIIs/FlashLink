import 'dart:io';
import 'dart:math' as math;

import 'package:flutter/material.dart';

import 'design/tokens.dart';
import 'design/motion.dart';
import 'player.dart';

class DeviceCover extends StatelessWidget {
  const DeviceCover(
      {super.key, this.available = true, this.cover, this.playMotion = false});
  final bool available;
  final PairedDeviceCover? cover;
  final bool playMotion;

  Widget _file(String path, Widget fallback) => Image.file(
        File(path),
        key: ValueKey(path),
        fit: BoxFit.cover,
        frameBuilder: (context, child, frame, synchronous) =>
            frame == null ? fallback : child,
        errorBuilder: (context, error, stack) => fallback,
      );

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    Widget art = CustomPaint(painter: _Landscape(palette), size: Size.infinite);
    if (cover?.posterPath case final String path) art = _file(path, art);
    if (available &&
        playMotion &&
        !FlMotion.reduced(context) &&
        TickerMode.of(context) &&
        (ModalRoute.isCurrentOf(context) ?? true)) {
      if (cover?.motionPath case final String path) art = _file(path, art);
    }
    return ExcludeSemantics(
        child: SizedBox.expand(
            child: available
                ? art
                : Stack(fit: StackFit.expand, children: [
                    art,
                    ColoredBox(color: palette.paper.withValues(alpha: .62))
                  ])));
  }
}

class _Landscape extends CustomPainter {
  const _Landscape(this.palette);
  final FlPalette palette;

  @override
  void paint(Canvas canvas, Size size) {
    if (size.isEmpty) return;
    final rect = Offset.zero & size;
    final sky = Paint()
      ..shader = LinearGradient(
        begin: Alignment.topLeft,
        end: Alignment.bottomRight,
        colors: palette.cover,
      ).createShader(rect);
    canvas.drawRect(rect, sky);
    canvas.save();
    canvas.clipRect(rect);
    // Use a single landscape composition at both thumbnail and banner sizes.
    final scale = math.max(size.width / 400, size.height / 218);
    canvas.translate(
        (size.width - 400 * scale) / 2, (size.height - 218 * scale) / 2);
    canvas.scale(scale);

    final c0 = palette.cover[0];
    final c1 = palette.cover[1];
    final c2 = palette.cover[2];
    final dark = palette.paper.computeLuminance() < 0.2;
    final isMonochrome = palette.accent == FlAccent.mono;
    final tint = isMonochrome
        ? (dark ? const Color(0xff5a5e6c) : const Color(0xffaeb3bf))
        : palette.pink;
    Color mix(Color base, double amount) => Color.lerp(base, tint, amount)!;

    final layers = dark
        ? [
            (
              Path()
                ..moveTo(-28, 144)
                ..cubicTo(53, 130, 127, 33, 171, 42)
                ..cubicTo(224, 52, 239, 148, 322, 144)
                ..lineTo(416, 168),
              [mix(c0, .10), mix(c1, .14), mix(c2, .16)]
            ),
            (
              Path()
                ..moveTo(-24, 158)
                ..cubicTo(65, 129, 144, 114, 221, 67)
                ..cubicTo(282, 29, 297, 25, 323, 42)
                ..cubicTo(361, 64, 380, 104, 420, 94),
              [mix(c0, .18), mix(c1, .22), mix(c2, .25)]
            ),
            (
              Path()
                ..moveTo(-24, 164)
                ..cubicTo(93, 134, 131, 62, 185, 60)
                ..cubicTo(230, 60, 258, 125, 320, 137)
                ..cubicTo(351, 144, 399, 127, 420, 106),
              [mix(c1, .22), mix(c2, .28), mix(c2, .36)]
            ),
            (
              Path()
                ..moveTo(-24, 189)
                ..cubicTo(83, 221, 151, 136, 206, 115)
                ..cubicTo(263, 94, 283, 118, 340, 104)
                ..cubicTo(382, 93, 404, 69, 420, 67),
              [mix(c0, .06), mix(c1, .10), mix(c2, .14)]
            ),
            (
              Path()
                ..moveTo(-24, 157)
                ..cubicTo(66, 142, 99, 187, 186, 183)
                ..cubicTo(269, 179, 303, 138, 363, 133)
                ..cubicTo(390, 130, 402, 135, 420, 128),
              [
                Color.lerp(palette.paper, c0, .75)!,
                Color.lerp(palette.paper, c1, .82)!,
                Color.lerp(palette.paper, c2, .85)!,
              ]
            ),
          ]
        : [
            (
              Path()
                ..moveTo(-28, 144)
                ..cubicTo(53, 130, 127, 33, 171, 42)
                ..cubicTo(224, 52, 239, 148, 322, 144)
                ..lineTo(416, 168),
              [mix(c0, .06), mix(c1, .10), mix(c2, .14)]
            ),
            (
              Path()
                ..moveTo(-24, 158)
                ..cubicTo(65, 129, 144, 114, 221, 67)
                ..cubicTo(282, 29, 297, 25, 323, 42)
                ..cubicTo(361, 64, 380, 104, 420, 94),
              [mix(c0, .03), mix(c1, .12), mix(c2, .20)]
            ),
            (
              Path()
                ..moveTo(-24, 164)
                ..cubicTo(93, 134, 131, 62, 185, 60)
                ..cubicTo(230, 60, 258, 125, 320, 137)
                ..cubicTo(351, 144, 399, 127, 420, 106),
              [mix(c1, .16), mix(c2, .28), mix(c2, .42)]
            ),
            (
              Path()
                ..moveTo(-24, 189)
                ..cubicTo(83, 221, 151, 136, 206, 115)
                ..cubicTo(263, 94, 283, 118, 340, 104)
                ..cubicTo(382, 93, 404, 69, 420, 67),
              [mix(c1, .12), mix(c2, .32), mix(c2, .48)]
            ),
            (
              Path()
                ..moveTo(-24, 157)
                ..cubicTo(66, 142, 99, 187, 186, 183)
                ..cubicTo(269, 179, 303, 138, 363, 133)
                ..cubicTo(390, 130, 402, 135, 420, 128),
              [mix(c2, .22), mix(c2, .42), mix(c2, .56)]
            ),
          ];
    for (final (path, colors) in layers) {
      path.lineTo(425, 240);
      path.lineTo(-30, 240);
      path.close();
      canvas.drawPath(
          path,
          Paint()
            ..shader = LinearGradient(
                    begin: Alignment.topLeft,
                    end: Alignment.bottomRight,
                    colors: colors)
                .createShader(path.getBounds()));
    }
    canvas.restore();
  }

  @override
  bool shouldRepaint(_Landscape oldDelegate) => palette != oldDelegate.palette;
}
