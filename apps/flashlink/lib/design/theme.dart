import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';

import 'motion.dart';
import 'tokens.dart';

abstract final class FlTheme {
  static ThemeData light({FlAccent accent = FlAccent.pink}) =>
      _build(FlPalette.forAccent(accent, Brightness.light), Brightness.light);
  static ThemeData dark({FlAccent accent = FlAccent.pink}) =>
      _build(FlPalette.forAccent(accent, Brightness.dark), Brightness.dark);

  /// Primary UI font family bundled under SIL OFL 1.1 (`IBM Plex Sans SC`).
  static const String fontFamily = 'IBMPlexSansSC';

  /// Includes the `packages/flashlink/` qualified name so dependent apps
  /// (such as `apps/flashlink_host`) resolve the exact bundled weights without
  /// duplicating font assets, followed by crisp CJK system fallbacks for rare
  /// glyphs.
  static const List<String> fontFamilyFallback = <String>[
    'packages/flashlink/IBMPlexSansSC',
    'Microsoft YaHei UI',
    'Noto Sans CJK SC',
    'PingFang SC',
    'sans-serif',
  ];

  /// Monospace font family bundled under SIL OFL 1.1 (`IBM Plex Mono`).
  static const String monoFontFamily = 'IBMPlexMono';

  /// Monospace fallback chain so embedded Chinese text uses IBM Plex Sans SC
  /// instead of falling back to blurry system serif fonts.
  static const List<String> monoFontFamilyFallback = <String>[
    'packages/flashlink/IBMPlexMono',
    'IBMPlexSansSC',
    'packages/flashlink/IBMPlexSansSC',
    'Consolas',
    'Microsoft YaHei UI',
    'Noto Sans CJK SC',
    'monospace',
  ];

  static ThemeData _build(FlPalette p, Brightness brightness) {
    final platform = defaultTargetPlatform;
    const family = fontFamily;
    const fallback = fontFamilyFallback;
    final scheme = ColorScheme.fromSeed(
            seedColor: p.blue, brightness: brightness)
        .copyWith(
      primary: p.blue,
      onPrimary: p.onBlue,
      primaryContainer: p.blueSoft,
      secondary: p.pink,
      onSecondary: p.onPink,
      secondaryContainer: p.pinkSoft,
      surface: p.surface,
      onSurface: p.ink,
      onSurfaceVariant: p.muted,
      outline: p.outline,
      outlineVariant: p.outline,
      error: p.danger,
    );
    final baseTypography = Typography.material2021(platform: platform);
    final text = (brightness == Brightness.light
            ? baseTypography.black
            : baseTypography.white)
        .apply(
      fontFamily: family,
      fontFamilyFallback: fallback,
      bodyColor: p.ink,
      displayColor: p.ink,
    );
    final shape = RoundedRectangleBorder(borderRadius: FlRadius.card);
    const pageTransitions = PageTransitionsTheme(builders: {
      TargetPlatform.android: FlPageTransitions(),
      TargetPlatform.windows: FlPageTransitions(),
      TargetPlatform.linux: FlPageTransitions(),
      TargetPlatform.macOS: FlPageTransitions(),
      TargetPlatform.iOS: FlPageTransitions(),
    });
    return ThemeData(
      useMaterial3: true,
      brightness: brightness,
      fontFamily: family,
      fontFamilyFallback: fallback,
      colorScheme: scheme,
      scaffoldBackgroundColor: p.paper,
      canvasColor: p.paper,
      splashFactory: InkRipple.splashFactory,
      textTheme: text.copyWith(
        headlineSmall: text.headlineSmall
            ?.copyWith(fontSize: 25, fontWeight: FontWeight.w700),
        titleLarge: text.titleLarge
            ?.copyWith(fontSize: 21, fontWeight: FontWeight.w700),
        titleMedium: text.titleMedium
            ?.copyWith(fontSize: 17, fontWeight: FontWeight.w600),
      ),
      extensions: [p],
      pageTransitionsTheme: pageTransitions,
      visualDensity: VisualDensity.standard,
      appBarTheme: AppBarTheme(
        backgroundColor: p.paper,
        foregroundColor: p.ink,
        surfaceTintColor: Colors.transparent,
        elevation: 0,
        scrolledUnderElevation: 0,
      ),
      cardTheme: CardThemeData(
          color: p.surface,
          elevation: 0,
          margin: EdgeInsets.zero,
          shape: shape.copyWith(side: BorderSide(color: p.outline))),
      listTileTheme: ListTileThemeData(
          iconColor: p.blue,
          textColor: p.ink,
          subtitleTextStyle: TextStyle(
              fontFamily: family,
              fontFamilyFallback: fallback,
              color: p.muted,
              height: 1.45),
          shape: shape),
      dividerTheme: DividerThemeData(color: p.outline, space: 1),
      navigationBarTheme: NavigationBarThemeData(
        backgroundColor: p.surface,
        indicatorColor: p.pinkSoft,
        surfaceTintColor: Colors.transparent,
        elevation: 0,
        height: 68,
        labelTextStyle: WidgetStateProperty.resolveWith((states) => TextStyle(
            fontFamily: family,
            fontFamilyFallback: fallback,
            fontSize: 12,
            fontWeight: states.contains(WidgetState.selected)
                ? FontWeight.w700
                : FontWeight.w500,
            color: states.contains(WidgetState.selected) ? p.ink : p.muted)),
        iconTheme: WidgetStateProperty.resolveWith((states) => IconThemeData(
            color: states.contains(WidgetState.selected) ? p.pink : p.muted)),
      ),
      navigationRailTheme: NavigationRailThemeData(
        backgroundColor: p.surface,
        indicatorColor: p.pinkSoft,
        selectedIconTheme: IconThemeData(color: p.pink),
        unselectedIconTheme: IconThemeData(color: p.muted),
        selectedLabelTextStyle: TextStyle(
            fontFamily: family,
            fontFamilyFallback: fallback,
            color: p.ink,
            fontWeight: FontWeight.w700),
        unselectedLabelTextStyle: TextStyle(
            fontFamily: family,
            fontFamilyFallback: fallback,
            color: p.muted),
      ),
      filledButtonTheme: FilledButtonThemeData(
          style: FilledButton.styleFrom(
              minimumSize: const Size(64, 44),
              backgroundColor: p.buttonBg,
              foregroundColor: p.buttonFg,
              side: p.buttonBordered
                  ? BorderSide(color: p.outline)
                  : BorderSide.none,
              shape: RoundedRectangleBorder(
                  borderRadius: BorderRadius.circular(FlRadius.sm)))),
      outlinedButtonTheme: OutlinedButtonThemeData(
          style: OutlinedButton.styleFrom(
              minimumSize: const Size(64, 44),
              foregroundColor: p.actionText,
              side: BorderSide(color: p.outline),
              shape: RoundedRectangleBorder(
                  borderRadius: BorderRadius.circular(FlRadius.sm)))),
      textButtonTheme: TextButtonThemeData(
          style: TextButton.styleFrom(
              foregroundColor: p.actionText, minimumSize: const Size(48, 44))),
      segmentedButtonTheme: SegmentedButtonThemeData(
          style: ButtonStyle(
              backgroundColor: WidgetStateProperty.resolveWith((s) =>
                  s.contains(WidgetState.selected) ? p.pinkSoft : p.surface),
              foregroundColor: WidgetStateProperty.resolveWith((s) =>
                  s.contains(WidgetState.selected) ? p.ink : p.muted),
              side: WidgetStatePropertyAll(BorderSide(color: p.outline)),
              textStyle: WidgetStatePropertyAll(TextStyle(
                  fontFamily: family,
                  fontFamilyFallback: fallback,
                  fontSize: 13.5,
                  fontWeight: FontWeight.w600)))),
      snackBarTheme: SnackBarThemeData(
          behavior: SnackBarBehavior.floating,
          backgroundColor: p.ink,
          contentTextStyle: TextStyle(
              fontFamily: family,
              fontFamilyFallback: fallback,
              color: p.paper),
          shape: RoundedRectangleBorder(
              borderRadius: BorderRadius.circular(FlRadius.sm))),
      dialogTheme: DialogThemeData(
          backgroundColor: p.surface,
          surfaceTintColor: Colors.transparent,
          shape: RoundedRectangleBorder(
              borderRadius: BorderRadius.circular(FlRadius.lg))),
      popupMenuTheme: PopupMenuThemeData(
          color: p.surface,
          surfaceTintColor: Colors.transparent,
          shape: RoundedRectangleBorder(
              borderRadius: BorderRadius.circular(FlRadius.sm))),
      switchTheme: SwitchThemeData(
          thumbColor: WidgetStateProperty.resolveWith((s) =>
              s.contains(WidgetState.selected) ? p.onPink : null),
          trackColor: WidgetStateProperty.resolveWith((s) =>
              s.contains(WidgetState.selected) ? p.pink : null)),
      focusColor: p.blue.withValues(alpha: .14),
      tooltipTheme: TooltipThemeData(
          waitDuration: const Duration(milliseconds: 500),
          decoration: BoxDecoration(
              color: p.ink, borderRadius: BorderRadius.circular(6)),
          textStyle: TextStyle(
              fontFamily: family,
              fontFamilyFallback: fallback,
              color: p.paper,
              fontSize: 12)),
    );
  }
}
