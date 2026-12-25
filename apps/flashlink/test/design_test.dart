import 'package:flashlink/connection.dart';
import 'package:flashlink/design.dart';
import 'package:flashlink/main.dart';
import 'package:flashlink/player.dart';
import 'package:flashlink/session.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

class _Player implements Player {
  @override
  Future<List<PairedDeviceCover>> loadPairedCovers() async => [];
  @override
  Future<PairedDeviceCover?> refreshDeviceCover(NearbyDevice device) async =>
      null;

  @override
  Future<List<NearbyDevice>> discover({String? address}) async => const [
        NearbyDevice(id: 'a', name: '书房电脑', host: '192.168.1.67:47989')
      ];
  @override
  Future<void> openSettings() async {}
  @override
  Future<void> openWanSettings(String deviceId) async {}
  @override
  Future<void> launch(String host, String name, String deviceId,
          int attemptId, VoidCallback onOpened) =>
      Future.value();
  @override
  Future<void> launchPairCode(
          String pairCode, int attemptId, VoidCallback onOpened) =>
      Future.value();
}

class _Core implements SessionCore {
  @override
  SessionPhase phase = SessionPhase.idle;
  @override
  int begin(String host) => -1;
  @override
  String target(int attemptId) => '';
  @override
  bool event(int attemptId, PlayerEvent event) => false;
}

void main() {
  test('themes carry the pink-blue palette and bundled IBM Plex fonts', () {
    final light = FlTheme.light();
    final dark = FlTheme.dark();
    expect(light.extension<FlPalette>(), same(FlPalette.light));
    expect(dark.extension<FlPalette>(), same(FlPalette.dark));
    expect(light.colorScheme.primary, FlPalette.light.blue);
    expect(light.colorScheme.secondary, FlPalette.light.pink);
    expect(light.textTheme.bodyMedium?.fontFamily, 'IBMPlexSansSC');
    expect(light.textTheme.bodyMedium?.fontFamilyFallback,
        contains('packages/flashlink/IBMPlexSansSC'));
    expect(FlTheme.monoFontFamily, 'IBMPlexMono');
    expect(FlTheme.monoFontFamilyFallback,
        contains('packages/flashlink/IBMPlexSansSC'));
    final mid = FlPalette.light.lerp(FlPalette.dark, .5);
    expect(mid.cover, hasLength(FlPalette.light.cover.length));
  });

  test('layout breakpoints', () {
    expect(FlLayout.forWidth(360), FlLayout.compact);
    expect(FlLayout.forWidth(799), FlLayout.compact);
    expect(FlLayout.forWidth(800), FlLayout.medium);
    expect(FlLayout.forWidth(1100), FlLayout.expanded);
    expect(FlLayout.compact.twoPane, isFalse);
    expect(FlLayout.medium.twoPane, isTrue);
  });

  test('action labels have at least 4.5:1 contrast across all themes', () {
    double contrast(Color a, Color b) {
      final luminances = [a.computeLuminance(), b.computeLuminance()]..sort();
      return (luminances.last + .05) / (luminances.first + .05);
    }

    for (final accent in FlAccent.values) {
      for (final brightness in Brightness.values) {
        final p = FlPalette.forAccent(accent, brightness);
        for (final (label, background) in [
          (p.buttonFg, p.buttonBg),
          (p.onBlue, p.blue),
          (p.onPink, p.pink),
          (p.actionText, p.paper),
          (p.actionText, p.surface),
        ]) {
          expect(contrast(label, background), greaterThanOrEqualTo(4.5),
              reason: '${accent.label} / ${brightness.name}');
        }
      }
    }
  });

  testWidgets('entrance is instant when animations are disabled',
      (tester) async {
    await tester.pumpWidget(const MediaQuery(
        data: MediaQueryData(disableAnimations: true),
        child: Directionality(
            textDirection: TextDirection.ltr,
            child: FlEntrance(index: 3, child: Text('ready')))));
    final fade = tester.widget<FadeTransition>(find.byType(FadeTransition));
    expect(fade.opacity.value, 1);
  });

  testWidgets('entrance settles with motion enabled', (tester) async {
    await tester.pumpWidget(const Directionality(
        textDirection: TextDirection.ltr,
        child: FlEntrance(index: 9, child: Text('ready'))));
    await tester.pumpAndSettle();
    expect(
        tester.widget<FadeTransition>(find.byType(FadeTransition)).opacity.value,
        1);
  });

  testWidgets('status pill labels', (tester) async {
    await tester.pumpWidget(MaterialApp(
        theme: FlTheme.light(),
        home: const Row(children: [
          FlStatusPill(FlStatus.online),
          FlStatusPill(FlStatus.uncertain),
          FlStatusPill(FlStatus.offline),
        ])));
    expect(find.text('在线'), findsOneWidget);
    expect(find.text('待确认'), findsOneWidget);
    expect(find.text('未发现'), findsOneWidget);
  });

  testWidgets('dark mode renders the client', (tester) async {
    tester.platformDispatcher.platformBrightnessTestValue = Brightness.dark;
    addTearDown(tester.platformDispatcher.clearPlatformBrightnessTestValue);
    final controller = ConnectionController(_Core.new, _Player());
    addTearDown(controller.dispose);
    await tester.pumpWidget(FlashLinkApp(controller: controller));
    await tester.pumpAndSettle();
    expect(Theme.of(tester.element(find.text('可控设备'))).brightness,
        Brightness.dark);
    expect(find.text('书房电脑'), findsWidgets);
    expect(tester.takeException(), isNull);
    await tester.pumpWidget(const SizedBox());
  });

  test('all five accents provide distinct light and dark palettes', () {
    expect(FlAccent.values, hasLength(5));
    for (final accent in FlAccent.values) {
      expect(FlAccent.fromKey(accent.storageKey), accent);
      final light = FlTheme.light(accent: accent).extension<FlPalette>()!;
      final dark = FlTheme.dark(accent: accent).extension<FlPalette>()!;
      expect(light.accent, accent);
      expect(dark.accent, accent);
      expect(light.cover, hasLength(3));
      expect(dark.cover, hasLength(3));
      expect(light.brandGradient, hasLength(2));
      expect(dark.brandGradient, hasLength(2));
    }
    expect(FlAccent.fromKey('black'), FlAccent.mono);
    expect(FlAccent.fromKey('white'), FlAccent.mono);
    expect(FlAccent.fromKey('unknown'), FlAccent.pink);
  });

  testWidgets('client settings switches theme accent live', (tester) async {
    final controller = ConnectionController(_Core.new, _Player());
    final accent = FlAccentController();
    addTearDown(controller.dispose);
    addTearDown(accent.dispose);

    await tester.pumpWidget(
      FlashLinkApp(controller: controller, accent: accent),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.text('设置'));
    await tester.pumpAndSettle();
    expect(find.text('主题色'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey<String>('accent-green')));
    await tester.pumpAndSettle();
    expect(accent.value, FlAccent.green);
    final palette = FlPalette.of(tester.element(find.text('主题色')));
    expect(palette.accent, FlAccent.green);

    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('settings opens the filing on tap and handles a missing browser',
      (tester) async {
    const channel = MethodChannel('dev.flashlink/player');
    const number = '赣ICP备2026034769号-1A';
    final messenger = tester.binding.defaultBinaryMessenger;
    var opens = 0;
    messenger.setMockMethodCallHandler(channel, (call) async {
      switch (call.method) {
        case 'icpFilingNumber':
          return number;
        case 'openIcpFiling':
          expect(call.arguments, isNull);
          opens++;
          if (opens > 1) {
            throw PlatformException(
              code: 'browser_unavailable',
              message: '无法打开浏览器，请访问 beian.miit.gov.cn 查询备案。',
            );
          }
      }
      return null;
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    final controller = ConnectionController(_Core.new, _Player());
    addTearDown(controller.dispose);
    await tester.binding.setSurfaceSize(const Size(360, 720));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await tester.pumpWidget(FlashLinkApp(controller: controller));
    await tester.pumpAndSettle();
    final link = find.text(number);
    expect(link, findsNothing);
    await tester.tap(find.text('设置'));
    await tester.pumpAndSettle();
    expect(tester.getTopLeft(link).dy,
        greaterThan(tester.getBottomLeft(find.text('检查更新')).dy));
    expect(opens, 0);
    await tester.tap(link);
    await tester.pumpAndSettle();
    expect(opens, 1);
    expect(find.byType(SnackBar), findsNothing);
    await tester.tap(link);
    await tester.pumpAndSettle();
    expect(find.textContaining('beian.miit.gov.cn'), findsOneWidget);
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('brand mark renders custom vector emblem instead of bolt icon',
      (tester) async {
    await tester.pumpWidget(
      MaterialApp(
        theme: FlTheme.light(),
        home: const Scaffold(body: Center(child: FlBrandMark(size: 40))),
      ),
    );
    expect(find.byType(FlBrandMark), findsOneWidget);
    expect(
      find.descendant(
        of: find.byType(FlBrandMark),
        matching: find.byType(CustomPaint),
      ),
      findsOneWidget,
    );
    expect(find.byIcon(Icons.bolt_rounded), findsNothing);
  });
}
