import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'connection.dart';
import 'design.dart';
import 'device_cover.dart';
import 'player.dart';
import 'session.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  await flAccent.load();
  runApp(const FlashLinkApp());
}

class FlashLinkApp extends StatelessWidget {
  const FlashLinkApp({super.key, this.controller, this.accent});
  final ConnectionController? controller;
  final FlAccentController? accent;

  @override
  Widget build(BuildContext context) {
    final accentController = accent ?? flAccent;
    return ValueListenableBuilder<FlAccent>(
      valueListenable: accentController,
      builder: (context, selected, _) => MaterialApp(
        title: 'FlashLink',
        debugShowCheckedModeBanner: false,
        theme: FlTheme.light(accent: selected),
        darkTheme: FlTheme.dark(accent: selected),
        home: _Home(controller: controller, accent: accentController),
      ),
    );
  }
}

enum _Tab { devices, help, settings }

enum _Filter { all, online }

const _destinations = [
  (Icons.devices_outlined, Icons.devices_rounded, '我的设备'),
  (Icons.help_outline_rounded, Icons.help_rounded, '连接帮助'),
  (Icons.tune_outlined, Icons.tune_rounded, '设置'),
];

class _Home extends StatefulWidget {
  const _Home({this.controller, this.accent});
  final ConnectionController? controller;
  final FlAccentController? accent;
  @override
  State<_Home> createState() => _HomeState();
}

class _HomeState extends State<_Home> with WidgetsBindingObserver {
  late final controller = widget.controller ??
      ConnectionController(NativeSessionCore.new, AndroidPlayer());
  Timer? _poll;
  var _tab = _Tab.devices;
  var _filter = _Filter.all;
  bool _showOnline = true, _showMissing = true;
  String? _selected;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _updateDiscovery();
  }

  void _updateDiscovery() {
    _poll?.cancel();
    final state = WidgetsBinding.instance.lifecycleState;
    final active = _tab == _Tab.devices &&
        (state == null || state == AppLifecycleState.resumed);
    controller.setDevicesPageActive(active);
    if (!active) return;
    unawaited(controller.discover());
    _poll = Timer.periodic(
        const Duration(seconds: 10), (_) => controller.discover());
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) =>
      _updateDiscovery();

  void _selectTab(_Tab tab) {
    if (tab == _tab) return;
    setState(() => _tab = tab);
    _updateDiscovery();
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _poll?.cancel();
    if (widget.controller == null) controller.dispose();
    super.dispose();
  }

  Future<void> _showResult(Future<String?> result) async {
    final message = await result;
    if (message == null || !mounted) return;
    ScaffoldMessenger.of(context)
      ..hideCurrentSnackBar()
      ..showSnackBar(SnackBar(content: Text(message)));
  }

  void _openDetail(NearbyDevice device, bool wide) {
    setState(() => _selected = device.id);
    if (wide) return;
    Navigator.of(context).push(MaterialPageRoute<void>(
        builder: (context) => Scaffold(
              appBar: AppBar(title: const Text('设备详情')),
              body: SafeArea(
                  child: ListenableBuilder(
                      listenable: controller,
                      builder: (context, _) => ListView(
                          padding: const EdgeInsets.all(16),
                          children: [_detail(device)]))),
            )));
  }

  Future<void> _connectByAddress() async {
    var address = '';
    final result = await showDialog<String>(
      context: context,
      builder: (context) => AlertDialog(
        title: const Text('输入电脑 IP'),
        content: TextField(
          autofocus: true,
          keyboardType: const TextInputType.numberWithOptions(decimal: true),
          decoration: const InputDecoration(labelText: '电脑的局域网 IPv4 地址'),
          onChanged: (value) => address = value.trim(),
          onSubmitted: (value) => Navigator.pop(context, value.trim()),
        ),
        actions: [
          TextButton(onPressed: () => Navigator.pop(context), child: const Text('取消')),
          TextButton(onPressed: () => Navigator.pop(context, address), child: const Text('连接')),
        ],
      ),
    );
    if (result != null && mounted) await _showResult(controller.connectAddress(result));
  }

  Widget _detail(NearbyDevice device) {
    final p = FlPalette.of(context);
    final online =
        controller.nearby.where((d) => d.id == device.id).firstOrNull;
    final saved = controller.coverFor(device.id);
    final available = online != null || saved != null;
    final opening = controller.activeDevice == device.id;
    final busy = controller.phase != SessionPhase.idle || controller.locating;
    final status = online != null
        ? FlStatus.online
        : saved != null || controller.discoveryError != null
            ? FlStatus.uncertain
            : FlStatus.offline;
    return FlEntrance(
      key: ValueKey(device.id),
      child:
          Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Row(children: [
          FlStatusPill(status),
          const SizedBox(width: 8),
          Expanded(
              child: Text(online?.name ?? device.name,
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                  style: Theme.of(context).textTheme.titleLarge)),
        ]),
        const SizedBox(height: 16),
        FlCard(
            child: Column(children: [
          AspectRatio(
              aspectRatio: 16 / 9,
              child: Stack(fit: StackFit.expand, children: [
                DeviceCover(
                    available: online != null,
                    cover: controller.coverFor(device.id),
                    playMotion: controller.canPlayCover),
                DecoratedBox(
                    decoration: BoxDecoration(
                        gradient: LinearGradient(
                            begin: Alignment.center,
                            end: Alignment.bottomCenter,
                            colors: [
                      Colors.transparent,
                      p.ink.withValues(alpha: .14),
                    ]))),
                Material(
                    type: MaterialType.transparency,
                    child: InkWell(
                        onTap: busy || !available
                            ? null
                            : () => _showResult(controller.connect(device)),
                        child: Align(
                            alignment: const Alignment(0, .8),
                            child: FlPageSwitcher(
                              offset: 4,
                              child: _ConnectLabel(
                                  key: ValueKey((opening, online != null, saved != null)),
                                  opening: opening,
                                  online: online != null,
                                  saved: saved != null),
                            )))),
              ])),
          Row(children: [
            Expanded(
                child: TextButton.icon(
                    onPressed: busy
                        ? null
                        : () => _showResult(controller.openSettings()),
                    icon: const Icon(Icons.tune_rounded),
                    label: const Text('播放设置'))),
            SizedBox(
                height: 18,
                child: VerticalDivider(width: 1, color: p.outline)),
            Expanded(
                child: TextButton.icon(
                    onPressed: controller.scanning ? null : controller.discover,
                    icon: const Icon(Icons.refresh_rounded),
                    label: const Text('刷新状态'))),
          ]),
        ])),
        if (saved != null)
          Align(
            alignment: Alignment.centerLeft,
            child: TextButton.icon(
              onPressed: busy ? null : () => _showResult(controller.openWanSettings(device.id)),
              icon: const Icon(Icons.settings_ethernet_rounded),
              label: const Text('高级连接设置'),
            ),
          ),
        const SizedBox(height: 12),
        FlCard(
          color: p.blueSoft,
          padding: const EdgeInsets.all(14),
          child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Icon(Icons.lock_outline_rounded, size: 18, color: p.blue),
            const SizedBox(width: 10),
            Expanded(
                child: Text('首次连接时，请在电脑上核对确认码并允许。电脑屏幕默认显示桌面。需要隐藏时，请在连接后开启防窥模式。',
                    style: TextStyle(color: p.ink, height: 1.45))),
          ]),
        ),
      ]),
    );
  }

  @override
  Widget build(BuildContext context) {
    final p = FlPalette.of(context);
    final dark = Theme.of(context).brightness == Brightness.dark;
    final rail = MediaQuery.sizeOf(context).width >= 800;
    final iconBrightness = dark ? Brightness.light : Brightness.dark;
    final body = SafeArea(
        left: !rail,
        child: Align(
            alignment: Alignment.topCenter,
            child: ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 1140),
                child: ListenableBuilder(
                    listenable: controller,
                    builder: (context, _) => LayoutBuilder(builder: _page)))));
    return AnnotatedRegion<SystemUiOverlayStyle>(
      value: SystemUiOverlayStyle(
          statusBarColor: Colors.transparent,
          statusBarIconBrightness: iconBrightness,
          statusBarBrightness: dark ? Brightness.dark : Brightness.light,
          systemNavigationBarColor: p.surface,
          systemNavigationBarIconBrightness: iconBrightness),
      child: Scaffold(
        bottomNavigationBar: rail
            ? null
            : DecoratedBox(
                decoration: BoxDecoration(
                    border: Border(top: BorderSide(color: p.outline))),
                child: NavigationBar(
                  selectedIndex: _tab.index,
                  onDestinationSelected: (i) => _selectTab(_Tab.values[i]),
                  animationDuration: FlMotion.of(context, FlMotion.medium),
                  destinations: [
                    for (final (icon, active, label) in _destinations)
                      NavigationDestination(
                          icon: Icon(icon),
                          selectedIcon: Icon(active),
                          label: label),
                  ],
                )),
        body: rail
            ? Row(children: [
                SafeArea(
                    right: false,
                    child: DecoratedBox(
                      decoration: BoxDecoration(
                          border:
                              Border(right: BorderSide(color: p.outline))),
                      child: NavigationRail(
                        selectedIndex: _tab.index,
                        onDestinationSelected: (i) =>
                            _selectTab(_Tab.values[i]),
                        labelType: NavigationRailLabelType.all,
                        leading: const Padding(
                            padding: EdgeInsets.only(top: 8, bottom: 16),
                            child: FlBrandMark()),
                        destinations: [
                          for (final (icon, active, label) in _destinations)
                            NavigationRailDestination(
                                icon: Icon(icon),
                                selectedIcon: Icon(active),
                                label: Text(label)),
                        ],
                      ),
                    )),
                Expanded(child: body),
              ])
            : body,
      ),
    );
  }

  Widget _page(BuildContext context, BoxConstraints box) {
    final layout = FlLayout.forWidth(box.maxWidth);
    final wide = layout.twoPane;
    final padding = layout.pagePadding;
    final p = FlPalette.of(context);
    final Widget page;
    if (_tab == _Tab.help) {
      page = ListView(
          key: const ValueKey(_Tab.help),
          padding: padding,
          children: const [_Help()]);
    } else if (_tab == _Tab.settings) {
      final accentController = widget.accent ?? flAccent;
      page = ListView(
          key: const ValueKey(_Tab.settings),
          padding: padding,
          children: [
            const FlHeading('设置'),
            const SizedBox(height: 18),
            FlEntrance(
              child: FlCard(
                  child: ListTile(
                      leading: const FlIconBadge(Icons.tune_rounded),
                      title: const Text('播放设置'),
                      subtitle: const Text('分辨率、帧率、码率与性能统计'),
                      trailing: const Icon(Icons.chevron_right),
                      onTap: controller.phase == SessionPhase.idle
                          ? () => _showResult(controller.openSettings())
                          : null)),
            ),
            const SizedBox(height: 12),
            FlEntrance(
              index: 1,
              child: FlCard(
                padding: const EdgeInsets.all(16),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Row(children: [
                      const FlIconBadge(Icons.palette_outlined, pink: true),
                      const SizedBox(width: 12),
                      Text('主题色',
                          style: Theme.of(context).textTheme.titleMedium),
                    ]),
                    const SizedBox(height: 14),
                    ValueListenableBuilder<FlAccent>(
                      valueListenable: accentController,
                      builder: (context, selected, _) => FlAccentPicker(
                        selected: selected,
                        onSelected: accentController.select,
                      ),
                    ),
                  ],
                ),
              ),
            ),
            const SizedBox(height: 12),
            FlEntrance(
                index: 2,
                child: _UpdateEntry(
                    enabled: controller.phase == SessionPhase.idle)),
          ]);
    } else {
      page = _devices(p, wide, padding);
    }
    return FlPageSwitcher(child: page);
  }

  Widget _devices(FlPalette p, bool wide, EdgeInsets padding) {
    final nearby = controller.nearby;
    final missing = controller.unavailable;
    final filtered = [...nearby, if (_filter == _Filter.all) ...missing];
    final selected = filtered.where((d) => d.id == _selected).firstOrNull ??
        filtered.firstOrNull;
    var index = 0;
    final list =
        Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      FlHeading('可控设备', trailing: [
        IconButton(
            onPressed: controller.phase == SessionPhase.idle && !controller.locating
                ? _connectByAddress
                : null,
            tooltip: '输入电脑 IP',
            icon: controller.locating
                ? const SizedBox.square(dimension: 20, child: CircularProgressIndicator(strokeWidth: 2))
                : const Icon(Icons.add_rounded)),
        PopupMenuButton<_Filter>(
            tooltip: '筛选设备',
            initialValue: _filter,
            onSelected: (v) => setState(() => _filter = v),
            itemBuilder: (_) => const [
                  PopupMenuItem(value: _Filter.all, child: Text('全部设备')),
                  PopupMenuItem(value: _Filter.online, child: Text('仅在线设备'))
                ],
            child: Padding(
                padding: const EdgeInsets.symmetric(vertical: 7),
                child: FlChip(
                    icon: Icons.filter_list_rounded,
                    label: _filter == _Filter.all ? '全部设备' : '仅在线设备'))),
        IconButton(
            tooltip: '刷新设备',
            icon: const Icon(Icons.refresh_rounded, size: 21),
            color: p.blue,
            onPressed: controller.scanning ? null : controller.discover),
      ]),
      const SizedBox(height: 4),
      _Group(
          label: '在线设备',
          count: nearby.length,
          expanded: _showOnline,
          onTap: () => setState(() => _showOnline = !_showOnline)),
      if (_showOnline) ...[
        if (nearby.isEmpty &&
            (_filter == _Filter.online || missing.every((d) => controller.coverFor(d.id) == null)))
          _Empty(
              scanning: !controller.scanned || controller.scanning,
              failure: controller.discoveryError,
              onHelp: () => _selectTab(_Tab.help)),
        for (final device in nearby)
          FlEntrance(
            key: ValueKey('online-${device.id}'),
            index: index++,
            child: _DeviceRow(
                device: device,
                online: true,
                cover: controller.coverFor(device.id),
                playMotion:
                    controller.canPlayCover && !wide && filtered.length == 1,
                selected: wide && selected?.id == device.id,
                opening: controller.activeDevice == device.id,
                onConnect: controller.phase == SessionPhase.idle
                    ? () => _showResult(controller.connect(device))
                    : null,
                onDetails: () => _openDetail(device, wide)),
          ),
      ],
      if (_filter == _Filter.all && missing.isNotEmpty) ...[
        const SizedBox(height: 12),
        _Group(
            label: '此前发现',
            count: missing.length,
            expanded: _showMissing,
            onTap: () => setState(() => _showMissing = !_showMissing)),
        if (_showMissing)
          for (final device in missing)
            FlEntrance(
              key: ValueKey('missing-${device.id}'),
              index: index++,
              child: _DeviceRow(
                  device: device,
                  online: false,
                  cover: controller.coverFor(device.id),
                  selected: wide && selected?.id == device.id,
                  opening: controller.activeDevice == device.id,
                  onConnect: controller.coverFor(device.id) != null &&
                          controller.phase == SessionPhase.idle
                      ? () => _showResult(controller.connect(device))
                      : null,
                  uncertain: controller.discoveryError != null,
                  onDetails: () => _openDetail(device, wide)),
            ),
      ],
    ]);
    return RefreshIndicator(
        key: const ValueKey(_Tab.devices),
        color: p.pink,
        onRefresh: controller.discover,
        child: ListView(
            physics: const AlwaysScrollableScrollPhysics(),
            padding: padding,
            children: [
              if (wide && selected != null)
                Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  Expanded(flex: 5, child: list),
                  const SizedBox(width: 40),
                  Expanded(flex: 6, child: _detail(selected))
                ])
              else
                list,
            ]));
  }
}

class _ConnectLabel extends StatelessWidget {
  const _ConnectLabel({super.key, required this.opening, required this.online, required this.saved});
  final bool opening, online, saved;

  @override
  Widget build(BuildContext context) {
    final p = FlPalette.of(context);
    final dark = Theme.of(context).brightness == Brightness.dark;
    final enabled = online || saved;
    final fg = enabled ? (dark ? p.onPink : p.actionText) : p.muted;
    return DecoratedBox(
      decoration: BoxDecoration(
          color: enabled
              ? (dark ? p.pink : p.surface.withValues(alpha: .95))
              : p.surface.withValues(alpha: dark ? .72 : .85),
          borderRadius: BorderRadius.circular(FlRadius.pill),
          border: Border.all(color: p.outline),
          boxShadow: enabled
              ? [
                  BoxShadow(
                    color: p.pink.withValues(alpha: dark ? .2 : .18),
                    blurRadius: 14,
                    offset: const Offset(0, 4),
                  )
                ]
              : null),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(18, 8, 12, 8),
        child: Row(mainAxisSize: MainAxisSize.min, children: [
          Text(
              opening
                  ? '正在连接…'
                  : online
                      ? '进入桌面'
                      : saved ? '连接已配对电脑' : '设备不可用',
              style: TextStyle(
                  color: fg,
                  fontSize: 16,
                  fontWeight: FontWeight.w600)),
          if (enabled)
            Icon(Icons.chevron_right, color: fg)
          else
            const SizedBox(width: 6),
        ]),
      ),
    );
  }
}

class _UpdateEntry extends StatefulWidget {
  const _UpdateEntry({required this.enabled});
  final bool enabled;

  @override
  State<_UpdateEntry> createState() => _UpdateEntryState();
}

class _UpdateEntryState extends State<_UpdateEntry> {
  static const _channel = MethodChannel('dev.flashlink/player');
  late final _version = _channel.invokeMethod<String>('appVersion');

  @override
  Widget build(BuildContext context) => FlCard(
        child: ListTile(
          leading: const FlBrandMark(size: 38),
          title: const Text('检查更新'),
          subtitle: FutureBuilder<String?>(
              future: _version,
              builder: (context, value) => Text(value.hasData
                  ? 'FlashLink ${value.data}'
                  : 'FlashLink')),
          trailing: const Icon(Icons.chevron_right),
          onTap: widget.enabled
              ? () async {
                  try {
                    await _channel.invokeMethod<void>('checkUpdates');
                  } on PlatformException {
                    if (context.mounted) {
                      ScaffoldMessenger.of(context).showSnackBar(
                          const SnackBar(content: Text('无法检查更新，请稍后重试。')));
                    }
                  }
                }
              : null,
        ),
      );
}

class _Group extends StatelessWidget {
  const _Group(
      {required this.label,
      required this.count,
      required this.expanded,
      required this.onTap});
  final String label;
  final int count;
  final bool expanded;
  final VoidCallback onTap;
  @override
  Widget build(BuildContext context) {
    final p = FlPalette.of(context);
    return Align(
        alignment: Alignment.centerLeft,
        child: TextButton(
            onPressed: onTap,
            style: TextButton.styleFrom(
                foregroundColor: p.muted,
                padding: const EdgeInsets.symmetric(horizontal: 4)),
            child: Row(mainAxisSize: MainAxisSize.min, children: [
              Text('$label $count'),
              const SizedBox(width: 3),
              AnimatedRotation(
                  turns: expanded ? .5 : 0,
                  duration: FlMotion.of(context, FlMotion.medium),
                  child: const Icon(Icons.keyboard_arrow_down, size: 17)),
            ])));
  }
}

class _DeviceRow extends StatelessWidget {
  const _DeviceRow(
      {required this.device,
      required this.online,
      required this.onDetails,
      this.cover,
      this.playMotion = false,
      this.selected = false,
      this.opening = false,
      this.uncertain = false,
      this.onConnect});
  final NearbyDevice device;
  final PairedDeviceCover? cover;
  final bool playMotion;
  final bool online, opening, uncertain, selected;
  final VoidCallback? onConnect;
  final VoidCallback onDetails;
  @override
  Widget build(BuildContext context) {
    final p = FlPalette.of(context);
    final status = online
        ? FlStatus.online
        : cover != null || uncertain
            ? FlStatus.uncertain
            : FlStatus.offline;
    return Padding(
        padding: const EdgeInsets.only(bottom: 10),
        child: FlPressable(
          enabled: online || cover != null ? onConnect != null : true,
          child: AnimatedContainer(
            duration: FlMotion.of(context, FlMotion.medium),
            decoration: BoxDecoration(
                borderRadius: FlRadius.card,
                border: Border.all(
                    width: 1.5,
                    color: selected
                        ? p.pink.withValues(alpha: .65)
                        : Colors.transparent)),
            child: FlCard(
                child: Row(children: [
              Expanded(
                  child: Semantics(
                      button: true,
                      label:
                          online || cover != null ? '连接 ${device.name}' : '查看 ${device.name}',
                      child: InkWell(
                          onTap: online || cover != null ? onConnect : onDetails,
                          child: Row(children: [
                            SizedBox(
                                width: MediaQuery.sizeOf(context).width < 350
                                    ? 86
                                    : 116,
                                height: 76,
                                child: Stack(fit: StackFit.expand, children: [
                                  DeviceCover(
                                      available: online,
                                      cover: cover,
                                      playMotion: playMotion),
                                  Positioned(
                                      left: 5,
                                      top: 5,
                                      child: FlStatusPill(status))
                                ])),
                            const SizedBox(width: 14),
                            Expanded(
                                child: Column(
                                    crossAxisAlignment:
                                        CrossAxisAlignment.start,
                                    children: [
                                  Text(device.name,
                                      maxLines: 1,
                                      overflow: TextOverflow.ellipsis,
                                      style: TextStyle(
                                          fontSize: 17,
                                          fontWeight: FontWeight.w600,
                                          color: online ? p.ink : p.muted)),
                                  const SizedBox(height: 5),
                                  Row(children: [
                                    Icon(Icons.desktop_windows_outlined,
                                        size: 15,
                                        color: opening ? p.pink : p.blue),
                                    const SizedBox(width: 4),
                                    Expanded(
                                        child: Text(
                                            opening ? '正在连接…' : 'Windows',
                                            maxLines: 1,
                                            overflow: TextOverflow.ellipsis,
                                            style: TextStyle(
                                                fontSize: 12,
                                                color: p.muted)))
                                  ])
                                ])),
                          ])))),
              IconButton(
                  onPressed: onDetails,
                  tooltip: '查看${device.name}详情',
                  icon: Icon(Icons.chevron_right_rounded, color: p.muted)),
            ])),
          ),
        ));
  }
}

class _Empty extends StatelessWidget {
  const _Empty(
      {required this.scanning, required this.failure, required this.onHelp});
  final bool scanning;
  final String? failure;
  final VoidCallback onHelp;
  @override
  Widget build(BuildContext context) => FlEmptyState(
      icon: failure != null && !scanning
          ? Icons.wifi_off_rounded
          : Icons.devices_rounded,
      busy: scanning,
      title: scanning
          ? '正在查找电脑…'
          : failure != null
              ? '无法查找电脑'
              : '暂未发现电脑',
      message: failure ?? '在电脑上打开 FlashLink，并让两端连接同一局域网。',
      action: TextButton(onPressed: onHelp, child: const Text('首次连接')));
}

class _Help extends StatelessWidget {
  const _Help();
  static const _steps = [
    (
      Icons.desktop_windows_rounded,
      '首次连接',
      '在已解锁的 Windows 电脑上打开 FlashLink，等待主机显示已就绪。'
    ),
    (
      Icons.wifi_rounded,
      '在局域网中发现电脑',
      '手机和平板连接同一网络，电脑也可以使用网线。在“我的设备”下拉刷新，然后点设备名称。'
    ),
    (
      Icons.verified_user_outlined,
      '核对配对码',
      '首次连接时核对两端的完整确认码，在电脑上点“允许连接”。换网后仍可点已配对的电脑。默认由官方信令帮助两端找到对方，也可在手机和电脑上选择同一台自建信令服务器。若无法直连，可在设备的高级连接设置中配置自己的 TURN 中继并启用。'
    ),
  ];

  @override
  Widget build(BuildContext context) =>
      Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        const FlHeading('连接帮助'),
        const SizedBox(height: 18),
        for (final (i, (icon, title, body)) in _steps.indexed) ...[
          FlEntrance(
              index: i,
              child: FlCard(
                  child: ListTile(
                      contentPadding:
                          const EdgeInsets.symmetric(horizontal: 16, vertical: 6),
                      leading: FlIconBadge(icon, pink: i.isOdd),
                      title: Text(title),
                      subtitle: Text(body)))),
          const SizedBox(height: 10),
        ],
      ]);
}
