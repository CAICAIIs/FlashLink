import 'package:flutter/material.dart';

/// User-selectable theme accents shared across the Android client and Windows host.
enum FlAccent {
  pink('pink', '粉色', Color(0xffe885ad)),
  blue('blue', '蓝色', Color(0xff6fa6e8)),
  yellow('yellow', '黄色', Color(0xffe0ae52)),
  green('green', '绿色', Color(0xff66bc95)),
  mono('mono', '黑白', Color(0xff222226));

  const FlAccent(this.storageKey, this.label, this.swatch);

  final String storageKey;
  final String label;
  final Color swatch;

  static FlAccent fromKey(String? key) {
    final trimmed = key?.trim();
    if (trimmed == 'black' || trimmed == 'white') return FlAccent.mono;
    for (final value in values) {
      if (value.storageKey == trimmed) return value;
    }
    return FlAccent.pink;
  }
}

/// Palette shared by the Android client and the Windows host.
/// Neutral near-white / clean dark canvases keep the UI crisp while letting the
/// selected theme accent stand out cleanly.
@immutable
class FlPalette extends ThemeExtension<FlPalette> {
  const FlPalette({
    this.accent = FlAccent.pink,
    required this.ink,
    required this.muted,
    required this.paper,
    required this.surface,
    required this.outline,
    required this.blue,
    required this.onBlue,
    required this.blueSoft,
    required this.pink,
    required this.onPink,
    required this.pinkSoft,
    required this.buttonBg,
    required this.buttonFg,
    this.buttonBordered = false,
    required this.brandGradient,
    required this.online,
    required this.offline,
    required this.danger,
    required this.cover,
  });

  final FlAccent accent;
  final Color ink, muted, paper, surface, outline;
  final Color blue, onBlue, blueSoft, pink, onPink, pinkSoft;
  final Color buttonBg, buttonFg;
  final bool buttonBordered;

  /// Accent lettering on the neutral card or page background.
  Color get actionText => Color.lerp(blue, ink, .5)!;

  /// Two-stop gradient used by the brand mark and modal banners.
  final List<Color> brandGradient;

  final Color online, offline, danger;

  /// Top-left to bottom-right gradient used by banners and device covers.
  final List<Color> cover;

  static const light = _pinkLight;
  static const dark = _pinkDark;

  static FlPalette forAccent(FlAccent accent, Brightness brightness) {
    final isDark = brightness == Brightness.dark;
    return switch (accent) {
      FlAccent.pink => isDark ? _pinkDark : _pinkLight,
      FlAccent.blue => isDark ? _blueDark : _blueLight,
      FlAccent.yellow => isDark ? _yellowDark : _yellowLight,
      FlAccent.green => isDark ? _greenDark : _greenLight,
      FlAccent.mono => isDark ? _monoDark : _monoLight,
    };
  }

  static const _lightInk = Color(0xff232429);
  static const _lightMuted = Color(0xff72757f);
  static const _lightPaper = Color(0xfffafafb);
  static const _lightSurface = Color(0xffffffff);
  static const _lightOutline = Color(0x141f2329);
  static const _lightOnline = Color(0xff72c6a1);
  static const _lightOffline = Color(0xffbec2ca);
  static const _lightDanger = Color(0xffd95b73);

  static const _darkInk = Color(0xfff4f5f8);
  static const _darkMuted = Color(0xffa0a3ad);
  static const _darkPaper = Color(0xff121215);
  static const _darkSurface = Color(0xff1b1b1f);
  static const _darkOutline = Color(0x1ff2f3f7);
  static const _darkOnline = Color(0xff82d3b0);
  static const _darkOffline = Color(0xff6f737d);
  static const _darkDanger = Color(0xfff28a9d);

  static const _pinkLight = FlPalette(
    accent: FlAccent.pink,
    ink: _lightInk,
    muted: _lightMuted,
    paper: _lightPaper,
    surface: _lightSurface,
    outline: _lightOutline,
    blue: Color(0xffe47ea8),
    onBlue: _lightInk,
    blueSoft: Color(0xfffef3f7),
    pink: Color(0xffe885ad),
    onPink: _lightInk,
    pinkSoft: Color(0xfffef2f7),
    buttonBg: Color(0xffe885ad),
    buttonFg: _lightInk,
    brandGradient: [Color(0xfff9bdd6), Color(0xffe885ad)],
    online: _lightOnline,
    offline: _lightOffline,
    danger: _lightDanger,
    cover: [Color(0xfffff8fb), Color(0xfffeeaf2), Color(0xfff8d1e2)],
  );

  static const _pinkDark = FlPalette(
    accent: FlAccent.pink,
    ink: _darkInk,
    muted: _darkMuted,
    paper: _darkPaper,
    surface: _darkSurface,
    outline: _darkOutline,
    blue: Color(0xffee99bc),
    onBlue: Color(0xff421629),
    blueSoft: Color(0xff2d2028),
    pink: Color(0xfff2a2c3),
    onPink: Color(0xff421629),
    pinkSoft: Color(0xff33222b),
    buttonBg: Color(0xfff2a2c3),
    buttonFg: Color(0xff421629),
    brandGradient: [Color(0xfff7bdd5), Color(0xffe885ad)],
    online: _darkOnline,
    offline: _darkOffline,
    danger: _darkDanger,
    cover: [Color(0xff35222d), Color(0xff4c2d3f), Color(0xff683c55)],
  );

  static const _blueLight = FlPalette(
    accent: FlAccent.blue,
    ink: _lightInk,
    muted: _lightMuted,
    paper: _lightPaper,
    surface: _lightSurface,
    outline: _lightOutline,
    blue: Color(0xff679fe3),
    onBlue: _lightInk,
    blueSoft: Color(0xfff2f7fe),
    pink: Color(0xff6fa6e8),
    onPink: _lightInk,
    pinkSoft: Color(0xfff1f6fe),
    buttonBg: Color(0xff6fa6e8),
    buttonFg: _lightInk,
    brandGradient: [Color(0xffb5d4f8), Color(0xff6fa6e8)],
    online: _lightOnline,
    offline: _lightOffline,
    danger: _lightDanger,
    cover: [Color(0xfff7fbff), Color(0xffe7f2fd), Color(0xffcde2f8)],
  );

  static const _blueDark = FlPalette(
    accent: FlAccent.blue,
    ink: _darkInk,
    muted: _darkMuted,
    paper: _darkPaper,
    surface: _darkSurface,
    outline: _darkOutline,
    blue: Color(0xff85b6ee),
    onBlue: Color(0xff12263e),
    blueSoft: Color(0xff1d2734),
    pink: Color(0xff8cbdf2),
    onPink: Color(0xff12263e),
    pinkSoft: Color(0xff202c3b),
    buttonBg: Color(0xff8cbdf2),
    buttonFg: Color(0xff12263e),
    brandGradient: [Color(0xffaed1f7), Color(0xff6fa6e8)],
    online: _darkOnline,
    offline: _darkOffline,
    danger: _darkDanger,
    cover: [Color(0xff1e2c3d), Color(0xff2a3f59), Color(0xff385375)],
  );

  static const _yellowLight = FlPalette(
    accent: FlAccent.yellow,
    ink: _lightInk,
    muted: _lightMuted,
    paper: _lightPaper,
    surface: _lightSurface,
    outline: _lightOutline,
    blue: Color(0xffd4a042),
    onBlue: _lightInk,
    blueSoft: Color(0xfffef8ea),
    pink: Color(0xffd9a648),
    onPink: _lightInk,
    pinkSoft: Color(0xfffef7e8),
    buttonBg: Color(0xffe0ae52),
    buttonFg: _lightInk,
    brandGradient: [Color(0xfff5d993), Color(0xffdba646)],
    online: _lightOnline,
    offline: _lightOffline,
    danger: _lightDanger,
    cover: [Color(0xfffffef8), Color(0xfffef5dc), Color(0xfff8e6bc)],
  );

  static const _yellowDark = FlPalette(
    accent: FlAccent.yellow,
    ink: _darkInk,
    muted: _darkMuted,
    paper: _darkPaper,
    surface: _darkSurface,
    outline: _darkOutline,
    blue: Color(0xffe3ba64),
    onBlue: Color(0xff38290c),
    blueSoft: Color(0xff2c2618),
    pink: Color(0xffe8c16e),
    onPink: Color(0xff38290c),
    pinkSoft: Color(0xff312a1a),
    buttonBg: Color(0xffe8c16e),
    buttonFg: Color(0xff38290c),
    brandGradient: [Color(0xfff3d58e), Color(0xffdba646)],
    online: _darkOnline,
    offline: _darkOffline,
    danger: _darkDanger,
    cover: [Color(0xff362d1c), Color(0xff4b3e26), Color(0xff635232)],
  );

  static const _greenLight = FlPalette(
    accent: FlAccent.green,
    ink: _lightInk,
    muted: _lightMuted,
    paper: _lightPaper,
    surface: _lightSurface,
    outline: _lightOutline,
    blue: Color(0xff5fb68f),
    onBlue: _lightInk,
    blueSoft: Color(0xfff0faf5),
    pink: Color(0xff66bc95),
    onPink: _lightInk,
    pinkSoft: Color(0xffeff9f4),
    buttonBg: Color(0xff66bc95),
    buttonFg: _lightInk,
    brandGradient: [Color(0xffaee4ca), Color(0xff66bc95)],
    online: Color(0xff66bc95),
    offline: _lightOffline,
    danger: _lightDanger,
    cover: [Color(0xfff6fcf9), Color(0xffe4f6ee), Color(0xffc9e9db)],
  );

  static const _greenDark = FlPalette(
    accent: FlAccent.green,
    ink: _darkInk,
    muted: _darkMuted,
    paper: _darkPaper,
    surface: _darkSurface,
    outline: _darkOutline,
    blue: Color(0xff7cc9a3),
    onBlue: Color(0xff102b1f),
    blueSoft: Color(0xff1a2b23),
    pink: Color(0xff83cfa9),
    onPink: Color(0xff102b1f),
    pinkSoft: Color(0xff1d3027),
    buttonBg: Color(0xff83cfa9),
    buttonFg: Color(0xff102b1f),
    brandGradient: [Color(0xffa6dfc3), Color(0xff66bc95)],
    online: Color(0xff83cfa9),
    offline: _darkOffline,
    danger: _darkDanger,
    cover: [Color(0xff1c3027), Color(0xff274337), Color(0xff345a49)],
  );

  static const _monoLight = FlPalette(
    accent: FlAccent.mono,
    ink: _lightInk,
    muted: _lightMuted,
    paper: _lightPaper,
    surface: _lightSurface,
    outline: _lightOutline,
    blue: Color(0xff222226),
    onBlue: Color(0xffffffff),
    blueSoft: Color(0xfff2f3f5),
    pink: Color(0xff222226),
    onPink: Color(0xffffffff),
    pinkSoft: Color(0xfff1f2f4),
    buttonBg: Color(0xff222226),
    buttonFg: Color(0xffffffff),
    brandGradient: [Color(0xff46464e), Color(0xff1f1f24)],
    online: _lightOnline,
    offline: _lightOffline,
    danger: _lightDanger,
    cover: [Color(0xfff7f8fa), Color(0xffeaecf0), Color(0xffd8dbe2)],
  );

  static const _monoDark = FlPalette(
    accent: FlAccent.mono,
    ink: _darkInk,
    muted: _darkMuted,
    paper: _darkPaper,
    surface: _darkSurface,
    outline: _darkOutline,
    blue: Color(0xffeaedf3),
    onBlue: Color(0xff16161b),
    blueSoft: Color(0xff25262d),
    pink: Color(0xfff2f3f7),
    onPink: Color(0xff16161b),
    pinkSoft: Color(0xff292a32),
    buttonBg: Color(0xfff4f5f8),
    buttonFg: Color(0xff16161b),
    brandGradient: [Color(0xffffffff), Color(0xffd8dce6)],
    online: _darkOnline,
    offline: _darkOffline,
    danger: _darkDanger,
    cover: [Color(0xff22232a), Color(0xff2f313b), Color(0xff3e414e)],
  );

  static FlPalette of(BuildContext context) =>
      Theme.of(context).extension<FlPalette>() ?? light;

  @override
  FlPalette copyWith() => this;

  @override
  FlPalette lerp(FlPalette? other, double t) {
    if (other == null) return this;
    Color c(Color a, Color b) => Color.lerp(a, b, t)!;
    return FlPalette(
      accent: t < 0.5 ? accent : other.accent,
      ink: c(ink, other.ink),
      muted: c(muted, other.muted),
      paper: c(paper, other.paper),
      surface: c(surface, other.surface),
      outline: c(outline, other.outline),
      blue: c(blue, other.blue),
      onBlue: c(onBlue, other.onBlue),
      blueSoft: c(blueSoft, other.blueSoft),
      pink: c(pink, other.pink),
      onPink: c(onPink, other.onPink),
      pinkSoft: c(pinkSoft, other.pinkSoft),
      buttonBg: c(buttonBg, other.buttonBg),
      buttonFg: c(buttonFg, other.buttonFg),
      buttonBordered: t < 0.5 ? buttonBordered : other.buttonBordered,
      brandGradient: [
        for (var i = 0; i < brandGradient.length; i++)
          c(brandGradient[i], other.brandGradient[i]),
      ],
      online: c(online, other.online),
      offline: c(offline, other.offline),
      danger: c(danger, other.danger),
      cover: [
        for (var i = 0; i < cover.length; i++) c(cover[i], other.cover[i])
      ],
    );
  }
}

abstract final class FlSpace {
  static const xs = 4.0, sm = 8.0, md = 12.0, lg = 16.0, xl = 24.0, xxl = 32.0;
}

abstract final class FlRadius {
  static const sm = 10.0, md = 16.0, lg = 22.0, pill = 999.0;
  static final card = BorderRadius.circular(md);
}

/// Width classes: phone single column, tablet two panes, desktop window.
enum FlLayout {
  compact,
  medium,
  expanded;

  static FlLayout forWidth(double width) => width >= 1100
      ? expanded
      : width >= 800
          ? medium
          : compact;

  bool get twoPane => this != compact;

  EdgeInsets get pagePadding => switch (this) {
        compact => const EdgeInsets.fromLTRB(16, 18, 16, 24),
        medium => const EdgeInsets.fromLTRB(32, 28, 32, 24),
        expanded => const EdgeInsets.fromLTRB(40, 32, 40, 28),
      };
}
