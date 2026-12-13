import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flashlink/design.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'protocol.dart';
import 'widgets/lan_card.dart';

const _window = MethodChannel('flashlink/window');
typedef Frame = Map<String, dynamic>;

/// Dedicated installer connection. It never opens the host console, a discovery
/// socket or a pairing session. Only the host decides which operations may run.
class SetupApp extends StatefulWidget {
  const SetupApp({super.key});

  @override
  State<SetupApp> createState() => _SetupAppState();
}

class _SetupAppState extends State<SetupApp> {
  Socket? _socket;
  final _events = StreamController<Frame>();

  @override
  void initState() {
    super.initState();
    unawaited(_connect());
  }

  Future<void> _connect() async {
    try {
      final env = Platform.environment;
      final socket = await Socket.connect(
          InternetAddress.loopbackIPv4, int.parse(env['FLASHLINK_UI_PORT']!));
      _socket = socket;
      socket.add(
          utf8.encode(HostCommand.hello(env['FLASHLINK_UI_TOKEN']!).encode()));
      await for (final line in socket
          .cast<List<int>>()
          .transform(utf8.decoder)
          .transform(const LineSplitter())) {
        final event = jsonDecode(line) as Frame;
        if (event['type'] == 'quit') break;
        if (event['type'] == 'invalid' || event['type'] == 'complete') {
          await _window.invokeMethod<void>('setupBusy', false);
        }
        _events.add(event);
      }
    } finally {
      await _window.invokeMethod<void>('quit');
    }
  }

  Future<void> _send(Frame command) async {
    if (command['type'] == 'close') {
      await _window.invokeMethod<void>('quit');
      return;
    }
    // Network checks are independent of the installer transaction. They
    // receive lan_status, never the complete frame that clears setupBusy.
    if (command['type'] != 'lan_check' &&
        command['type'] != 'lan_make_private') {
      await _window.invokeMethod<void>('setupBusy', true);
    }
    _socket!.add(utf8.encode('${jsonEncode(command)}\n'));
    await _socket!.flush();
  }

  @override
  void dispose() {
    _socket?.destroy();
    _events.close();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => MaterialApp(
        debugShowCheckedModeBanner: false,
        theme: FlTheme.light(),
        darkTheme: FlTheme.dark(),
        home: SetupPage(events: _events.stream, send: _send),
      );
}

const _steps = {
  'app': ('主程序与串流引擎', '主程序尚未就绪，请检查目录权限及可用空间。'),
  'vdd': ('防窥虚拟屏 · MttVDD', '暂时无法开启防窥模式。'),
  'stream': ('系统串流服务', '暂不支持远程操作 UAC 和锁屏界面。'),
  'vigem': ('虚拟手柄 · ViGEmBus', '暂不支持手柄转发，普通键鼠串流不受影响。'),
  'firewall': ('Windows 防火墙规则', '局域网发现或连接可能受阻。'),
  'stop': ('恢复实体屏并退出主机', ''),
  'cleanup': ('清理程序、缓存与快捷方式', ''),
};

class SetupPage extends StatefulWidget {
  const SetupPage({super.key, required this.events, required this.send});
  final Stream<Frame> events;
  final Future<void> Function(Frame) send;

  @override
  State<SetupPage> createState() => _SetupPageState();
}

class _SetupPageState extends State<SetupPage> {
  final _path = TextEditingController();
  late final StreamSubscription<Frame> _sub;
  final _options = <String, bool>{
    'purge': false,
    'purge_client': false,
    'remove_vigem': false,
  };
  final _results = <String, Frame>{};
  Frame? _config;
  Frame? _summary;
  LanStatus? _lan;
  bool _skippedLan = false;
  bool _changingLan = false;
  String? _error;
  String? _current;
  bool _started = false;
  bool get _remove => _config?['uninstall'] == true;
  bool get _upgrade => _config?['upgrade'] == true;
  bool get _reinstall =>
      _config?['retained'] == true && _path.text == _config?['root'];
  bool get _busy => _started && _summary == null;
  bool get _failed =>
      _error != null || _results.values.any((r) => r['ok'] == false);
  String get _verb => _remove ? '卸载' : '安装';
  List<String> get _ids => _remove
      ? [
          'stop',
          'stream',
          'vdd',
          'firewall',
          if (_options['remove_vigem']!) 'vigem',
          'cleanup'
        ]
      : ['app', 'vdd', 'stream', 'vigem', 'firewall'];

  @override
  void initState() {
    super.initState();
    _sub = widget.events.listen((event) => setState(() {
          switch (event['type']) {
            case 'configuration':
              _config = event;
              _path.text = event['root'] as String;
              _options.addAll((event['choices'] as Map).cast<String, bool>());
            case 'invalid':
              _error = event['message'] as String;
              _started = false;
            case 'working':
              final id = event['id'] as String;
              if (_results[id]?['ok'] != true) {
                _current = id;
                _results.remove(id);
              }
            case 'result':
              _results[event['id'] as String] = event;
              _current = null;
            case 'complete':
              _error = event['error'] as String?;
              if (_current != null && _error != null) {
                _results[_current!] = {'ok': false, 'message': _error};
                _error = null;
              }
              _current = null;
              _summary = event;
            case 'lan_status':
              if (!_remove && _summary?['installed'] == true) {
                _lan = LanStatus.fromJson(event['status']);
                if (!_lan!.busy) _changingLan = false;
              }
          }
        }));
  }

  @override
  void dispose() {
    _sub.cancel();
    _path.dispose();
    super.dispose();
  }

  Future<void> _browse() async {
    final path = await _window.invokeMethod<String>('chooseDirectory');
    if (path == null || !mounted) return;
    // A selected parent (such as Program Files) must never itself be managed.
    final folder =
        path.endsWith('\\') ? path.substring(0, path.length - 1) : path;
    _path.text = folder.toLowerCase().endsWith('\\flashlink')
        ? path
        : '$folder\\FlashLink';
    setState(() {});
  }

  void _run() {
    final retry = _started;
    setState(() {
      _started = true;
      _summary = null;
      _lan = null;
      _skippedLan = false;
      _error = null;
    });
    unawaited(widget.send(retry
        ? {'type': 'retry'}
        : {'type': 'start', 'root': _path.text.trim(), 'choices': _options}));
  }

  String get _title {
    if (!_started) {
      if (_remove) return '卸载 FlashLink';
      if (_reinstall) return '重新安装 FlashLink';
      return _upgrade ? '更新或修复 FlashLink' : '安装 FlashLink';
    }
    if (_busy) return '正在$_verb FlashLink';
    if (_failed) {
      return _summary?['installed'] == true ? '主程序已安装，部分组件未就绪' : '$_verb未完成';
    }
    return '$_verb完成';
  }

  String get _intro {
    if (!_started) {
      if (_remove) return '请先保存远程工作。授权后将断开串流、恢复实体屏，并移除程序、专用驱动、服务和防火墙规则。';
      if (_upgrade) return '已找到现有安装。将先关闭主机并在原目录更新，保留已配对设备与配置。';
      if (_reinstall) return '发现上次保留的 FlashLink 数据。安装到此目录可继续使用这些数据，也可以选择其他目录。';
      return '选择安装位置。程序、配对记录、配置和日志将保存在同一目录下。';
    }
    if (_busy) {
      return _current == null && _results.isEmpty
          ? '请使用当前 Windows 账户确认管理员授权。'
          : '更改驱动时屏幕可能短暂闪烁，请等待操作完成。';
    }
    if (_failed) {
      if (_remove) return '为方便重试，尚未清理的文件将保留。';
      if (_summary?['installed'] != true) return '请检查下方的失败原因，处理后重试。';
      return '可以重试失败项，或稍后在设置中修复安装。';
    }
    if (_remove) {
      final host =
          _options['purge']! ? '已删除被控端身份、设备授权、配置和日志。' : '已保留被控端身份、设备授权、配置和日志。';
      final client = _options['purge_client']!
          ? '已删除控制端身份、配对电脑、中继和串流设置。'
          : '已保留控制端身份、配对电脑、中继和串流设置。';
      return '$host\n$client';
    }
    if (_upgrade || _reinstall) return '已保留此目录中原有的 FlashLink 数据。';
    return '要让其他设备连接，请确认「本机被控」已开启。仅作控制端可跳过网络设置。';
  }

  @override
  Widget build(BuildContext context) {
    if (_config == null) {
      return const Scaffold(body: Center(child: CircularProgressIndicator()));
    }
    final p = FlPalette.of(context);
    final text = Theme.of(context).textTheme;
    final compact = !_skippedLan && _lan?.warning != null;
    return Scaffold(
        body: Center(
            child: ConstrainedBox(
      constraints: const BoxConstraints(maxWidth: 780),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Expanded(
            child: SingleChildScrollView(
          padding: EdgeInsets.fromLTRB(32, 26, 32, compact ? 6 : 18),
          child:
              Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Row(children: [
              const FlBrandMark(size: 38),
              const SizedBox(width: 12),
              Text('FlashLink', style: text.titleLarge),
              const Spacer(),
              Text('Windows   /   v${_config!['version']}',
                  style: text.labelMedium?.copyWith(color: p.muted)),
            ]),
            SizedBox(height: compact ? 10 : 22),
            Semantics(
                liveRegion: true,
                child: Text(_title,
                    style: text.headlineSmall
                        ?.copyWith(fontWeight: FontWeight.w700))),
            const SizedBox(height: 6),
            Text(_intro, style: TextStyle(color: p.muted, height: 1.55)),
            SizedBox(height: compact ? 10 : 18),
            if (_error != null) _note(Icons.error_outline, _error!, p.danger),
            if (!_started)
              _form(p)
            else ...[
              if (_summary?['reboot'] == true)
                _note(
                    Icons.restart_alt_rounded, '请重启电脑，让驱动更改生效。', p.actionText),
              if (_summary?['hint'] case final String hint when hint.isNotEmpty)
                _note(Icons.info_outline, hint, p.muted),
              if (_lan case final status? when !_skippedLan) ...[
                LanCard(
                  status: status,
                  changing: _changingLan,
                  onCheck: () => widget.send({'type': 'lan_check'}),
                  onMakePrivate: (token) {
                    setState(() => _changingLan = true);
                    return widget
                        .send({'type': 'lan_make_private', 'token': token});
                  },
                  onSkip: () => setState(() => _skippedLan = true),
                ),
                const SizedBox(height: 12),
              ],
              FlCard(
                  padding:
                      const EdgeInsets.symmetric(horizontal: 18, vertical: 6),
                  child: Column(children: [
                    for (final id in _ids) ...[
                      if (id != _ids.first)
                        Divider(height: 1, color: p.outline),
                      _row(id, p),
                    ],
                  ])),
            ]
          ]),
        )),
        Divider(height: 1, color: p.outline),
        Padding(
            padding: const EdgeInsets.symmetric(horizontal: 28, vertical: 16),
            child: Wrap(
                alignment: WrapAlignment.end,
                spacing: 10,
                runSpacing: 8,
                children: [
                  if (_busy) ...[
                    const SizedBox.square(
                        dimension: 20,
                        child: CircularProgressIndicator(strokeWidth: 2)),
                    Text('已处理 ${_results.length} / ${_ids.length} 项'),
                  ] else ...[
                    TextButton(
                        onPressed: () => widget.send({'type': 'close'}),
                        child: Text(!_started
                            ? '取消'
                            : _remove && !_failed
                                ? '完成'
                                : '关闭')),
                    if (_started && _failed)
                      OutlinedButton.icon(
                          onPressed: _changingLan ? null : _run,
                          icon: const Icon(Icons.refresh_rounded),
                          label: const Text('重试失败项')),
                    if (!_started)
                      FilledButton.icon(
                          onPressed: _run,
                          style: _remove
                              ? FilledButton.styleFrom(
                                  backgroundColor: p.danger,
                                  foregroundColor: Colors.white)
                              : null,
                          icon: const Icon(Icons.shield_outlined, size: 18),
                          label: Text(_remove
                              ? '确认卸载'
                              : _upgrade
                                  ? '更新或修复'
                                  : '开始安装')),
                    if (_summary?['installed'] == true)
                      FilledButton(
                          onPressed: _changingLan
                              ? null
                              : () => widget.send({'type': 'launch'}),
                          child: const Text('打开 FlashLink')),
                  ]
                ]))
      ]),
    )));
  }

  Widget _form(FlPalette p) =>
      Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        FlCard(
            padding: const EdgeInsets.fromLTRB(20, 16, 20, 10),
            child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Text('安装目录', style: Theme.of(context).textTheme.titleMedium),
                  const SizedBox(height: 8),
                  Row(children: [
                    Expanded(
                        child: TextField(
                            controller: _path,
                            onChanged: (_) => setState(() {}),
                            readOnly: _upgrade || _remove,
                            textAlignVertical: TextAlignVertical.center,
                            decoration: InputDecoration(
                                prefixIcon: const Icon(Icons.folder_outlined),
                                enabledBorder: OutlineInputBorder(
                                    borderRadius:
                                        BorderRadius.circular(FlRadius.sm),
                                    borderSide: BorderSide(color: p.outline)),
                                focusedBorder: OutlineInputBorder(
                                    borderRadius:
                                        BorderRadius.circular(FlRadius.sm),
                                    borderSide:
                                        BorderSide(color: p.actionText)),
                                contentPadding:
                                    const EdgeInsets.symmetric(horizontal: 12),
                                isDense: true),
                            style: const TextStyle(fontSize: 14))),
                    if (!_upgrade && !_remove) ...[
                      const SizedBox(width: 12),
                      OutlinedButton(
                          onPressed: _browse, child: const Text('浏览…')),
                    ],
                  ]),
                  const SizedBox(height: 10),
                  if (_remove) ...[
                    _check('purge', '删除被控端身份、设备授权、配置和日志',
                        '其他设备再次连接本机时需要重新配对。主题色也将重置。'),
                    _check('purge_client', '删除控制端身份、配对电脑、中继和串流设置',
                        '同时删除本机保存的个人中继密码。再次连接其他电脑时需要重新配对。'),
                    if (_config!['vigem'] == true)
                      _check('remove_vigem', '同时卸载 ViGEmBus 虚拟手柄驱动',
                          '若 DS4Windows、Sunshine 等软件也在使用，建议保留。'),
                  ] else ...[
                    _check('desktop', '创建桌面快捷方式'),
                    _check('menu', '创建开始菜单快捷方式'),
                    _check('tray', '随 Windows 开机自动启动（最小化到系统托盘）'),
                  ],
                ])),
        const SizedBox(height: 14),
        _note(
            Icons.info_outline,
            _remove
                ? '默认保留两端数据，重装到原目录可继续使用。勾选删除后无法恢复。'
                : '需要管理员授权以安装防窥虚拟屏、系统串流服务和虚拟手柄，并配置专用网络防火墙。手柄驱动可能需要联网下载。',
            p.muted),
      ]);

  Widget _check(String key, String label, [String? detail]) => CheckboxListTile(
      value: _options[key] ?? false,
      controlAffinity: ListTileControlAffinity.leading,
      contentPadding: EdgeInsets.zero,
      dense: true,
      visualDensity: VisualDensity.compact,
      title: Text(label, style: const TextStyle(fontSize: 14)),
      subtitle: detail == null ? null : Text(detail),
      onChanged: (v) => setState(() => _options[key] = v ?? false));

  Widget _note(IconData icon, String message, Color color) => Padding(
      padding: const EdgeInsets.only(bottom: 10),
      child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
        Icon(icon, size: 18, color: color),
        const SizedBox(width: 8),
        Expanded(
            child: Text(message,
                style: TextStyle(color: color, fontSize: 13, height: 1.5))),
      ]));

  Widget _row(String id, FlPalette p) {
    final (name, impact) = _steps[id]!;
    final event = _results[id];
    final active = _current == id;
    final ok = event?['ok'] == true;
    final failed = event?['ok'] == false;
    final color = failed
        ? p.danger
        : ok
            ? p.online
            : active
                ? p.actionText
                : p.muted;
    final detail = event?['message'] as String? ?? '';
    final status = id == 'stop' && active
        ? '处理中'
        : active
            ? '$_verb中'
            : failed
                ? '$_verb失败'
                : ok
                    ? '已$_verb'
                    : _busy
                        ? '等待中'
                        : '未执行';
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
          padding: EdgeInsets.symmetric(
              vertical: _lan != null && !_skippedLan ? 6 : 13),
          child: Row(children: [
            if (active)
              const SizedBox.square(
                  dimension: 19,
                  child: CircularProgressIndicator(strokeWidth: 2))
            else
              Icon(
                  ok
                      ? Icons.check_circle_rounded
                      : failed
                          ? Icons.error_outline
                          : Icons.circle_outlined,
                  size: 20,
                  color: color),
            const SizedBox(width: 12),
            Expanded(
                child: Text(name,
                    style: const TextStyle(fontWeight: FontWeight.w600))),
            Text(
                (id == 'stop' ||
                            id == 'cleanup' ||
                            _remove && detail.isNotEmpty) &&
                        ok
                    ? '已完成'
                    : status,
                style: TextStyle(color: ok ? p.ink : color, fontSize: 13)),
          ])),
      if (detail.isNotEmpty)
        Padding(
            padding: const EdgeInsets.only(left: 32, bottom: 12),
            child: SelectableText(
                [detail, if (failed && !_remove) impact].join('\n'),
                style: TextStyle(
                    color: failed ? p.danger : p.muted,
                    fontSize: 13,
                    height: 1.5))),
    ]);
  }
}
