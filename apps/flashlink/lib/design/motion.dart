import 'package:flutter/material.dart';

/// Short, springy motion. Every animation collapses to zero duration when the
/// platform asks for reduced motion (Android "Remove animations", Windows
/// "Animation effects" off).
abstract final class FlMotion {
  static const quick = Duration(milliseconds: 160);
  static const medium = Duration(milliseconds: 280);
  static const slow = Duration(milliseconds: 340);

  /// Smooth fast-out deceleration with a relaxed, natural landing.
  static const Curve standard = Cubic(0.22, 0.9, 0.3, 1.0);

  /// Supple Q-bounce spring curve: lively lift with a soft, cushioned settle.
  static const Curve emphasized = Cubic(0.18, 1.18, 0.32, 1.0);
  static const Curve spring = emphasized;

  static bool reduced(BuildContext context) =>
      MediaQuery.maybeDisableAnimationsOf(context) ?? false;

  static Duration of(BuildContext context, Duration duration) =>
      reduced(context) ? Duration.zero : duration;
}

/// Fades and lifts its child once when it first appears.
///
/// Cards use [bouncy] = true for a staggered Q-bounce spring entrance; page
/// headers pass [bouncy] = false for a calm, non-scaling settle so the title
/// never feels glued to the cards below it.
class FlEntrance extends StatefulWidget {
  const FlEntrance({
    super.key,
    required this.child,
    this.index = 0,
    this.offset = 16,
    this.bouncy = true,
  });
  final Widget child;

  /// Staggers siblings into a gentle, breathable wave.
  final int index;
  final double offset;

  /// Whether to use elastic Q-bounce scale + spring overshoot.
  final bool bouncy;

  @override
  State<FlEntrance> createState() => _FlEntranceState();
}

class _FlEntranceState extends State<FlEntrance>
    with SingleTickerProviderStateMixin {
  late final _controller = AnimationController(vsync: this);
  late final _motion =
      CurvedAnimation(parent: _controller, curve: FlMotion.spring);
  late final _fade =
      CurvedAnimation(parent: _controller, curve: Curves.easeOutCubic);
  var _started = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_started) return;
    _started = true;
    if (FlMotion.reduced(context)) {
      _controller.value = 1;
      return;
    }
    final delayMs = widget.bouncy ? 42 * widget.index.clamp(0, 4) : 0;
    final baseMs =
        widget.bouncy ? FlMotion.slow.inMilliseconds : 220;
    final totalMs = baseMs + delayMs;
    _controller.duration = Duration(milliseconds: totalMs);
    final start = delayMs / totalMs;
    final fadeEnd = (start + (1 - start) * 0.62).clamp(start, 1.0);
    _motion.curve = Interval(
      start,
      1,
      curve: widget.bouncy ? FlMotion.spring : FlMotion.standard,
    );
    _fade.curve = Interval(start, fadeEnd, curve: Curves.easeOutCubic);
    _controller.forward();
  }

  @override
  void dispose() {
    _motion.dispose();
    _fade.dispose();
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => RepaintBoundary(
        child: FadeTransition(
          opacity: _fade,
          child: AnimatedBuilder(
            animation: _motion,
            child: widget.child,
            builder: (context, child) {
              final t = _motion.value;
              final dy = widget.offset * (1 - t);
              if (!widget.bouncy) {
                return Transform.translate(
                  offset: Offset(0, dy),
                  child: child,
                );
              }
              final scale = 0.968 + 0.032 * t;
              return Transform.translate(
                offset: Offset(0, dy),
                child: Transform.scale(scale: scale, child: child),
              );
            },
          ),
        ),
      );
}

/// Zero-ghosting switcher for tabs and pages.
///
/// When [offset] is 0 (full page switches), the outer frame swaps cleanly
/// without fading anchored chrome (such as the fixed pink-blue heading bar),
/// letting inner title text and cards play their own layered entrances.
/// When [offset] > 0 (compact inline labels/icons), the incoming child springs
/// in with zero outgoing afterimage.
class FlPageSwitcher extends StatelessWidget {
  const FlPageSwitcher({
    super.key,
    required this.child,
    this.offset = 0,
  });

  final Widget child;
  final double offset;

  @override
  Widget build(BuildContext context) {
    final reduced = FlMotion.reduced(context);
    if (reduced || offset == 0) {
      return child;
    }
    return AnimatedSwitcher(
      duration: FlMotion.medium,
      reverseDuration: Duration.zero,
      layoutBuilder: (currentChild, previousChildren) =>
          currentChild ?? const SizedBox.shrink(),
      transitionBuilder: (child, animation) {
        if (animation.status == AnimationStatus.reverse) {
          return child;
        }
        final spring =
            CurvedAnimation(parent: animation, curve: FlMotion.spring);
        final fade = CurvedAnimation(
          parent: animation,
          curve: const Interval(0, 0.58, curve: Curves.easeOutCubic),
        );
        return RepaintBoundary(
          child: FadeTransition(
            opacity: fade,
            child: AnimatedBuilder(
              animation: spring,
              child: child,
              builder: (context, inner) => Transform.translate(
                offset: Offset(0, offset * (1 - spring.value)),
                child: inner,
              ),
            ),
          ),
        );
      },
      child: child,
    );
  }
}

/// Tactile press-and-bounce feedback for cards, tiles, and navigation items.
class FlPressable extends StatefulWidget {
  const FlPressable({super.key, required this.child, this.enabled = true});
  final Widget child;
  final bool enabled;

  @override
  State<FlPressable> createState() => _FlPressableState();
}

class _FlPressableState extends State<FlPressable> {
  var _down = false;

  void _set(bool down) {
    if (_down != down && mounted) setState(() => _down = down);
  }

  @override
  Widget build(BuildContext context) => Listener(
        onPointerDown: widget.enabled ? (_) => _set(true) : null,
        onPointerUp: (_) => _set(false),
        onPointerCancel: (_) => _set(false),
        child: AnimatedScale(
          scale: _down ? .96 : 1,
          duration: FlMotion.of(
            context,
            _down ? const Duration(milliseconds: 110) : FlMotion.slow,
          ),
          curve: _down ? Curves.easeOutCubic : FlMotion.spring,
          child: widget.child,
        ),
      );
}

/// Crisp, ghost-free page transition that respects reduced motion.
class FlPageTransitions extends PageTransitionsBuilder {
  const FlPageTransitions();

  @override
  Widget buildTransitions<T>(
      PageRoute<T> route,
      BuildContext context,
      Animation<double> animation,
      Animation<double> secondaryAnimation,
      Widget child) {
    if (FlMotion.reduced(context)) return child;
    final spring = CurvedAnimation(parent: animation, curve: FlMotion.spring);
    final fade = CurvedAnimation(
      parent: animation,
      curve: const Interval(0, 0.5, curve: Curves.easeOut),
    );
    return FadeTransition(
      opacity: fade,
      child: SlideTransition(
        position: Tween<Offset>(
          begin: const Offset(0, 0.03),
          end: Offset.zero,
        ).animate(spring),
        child: child,
      ),
    );
  }
}
