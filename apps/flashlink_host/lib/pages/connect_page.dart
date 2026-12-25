import 'dart:async';
import 'dart:math' as math;

import 'package:flashlink/design.dart';
import 'package:flashlink/device_cover.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../controller.dart';
import '../protocol.dart';
import '../stream_resolution.dart';
import '../widgets/client_turn_settings.dart';
import '../widgets/common.dart';

enum _HostFilter { all, onlineLan }

enum _ConnectMethod { wanCode, manualIp }

/// Windows client view: device cover grid, quick-add modal, active session banner,
/// and deduplicated nearby LAN discovery.
class ConnectPage extends StatefulWidget {
  const ConnectPage({
    super.key,
    required this.controller,
    required this.layout,
  });

  final HostUiController controller;
  final FlLayout layout;

  @override
  State<ConnectPage> createState() => _ConnectPageState();
}

class _ConnectPageState extends State<ConnectPage> {
  static const double _maxWidth = 1180;
  final _scrollController = ScrollController();
  var _filter = _HostFilter.all;
  ClientSessionPhase _lastSessionPhase = ClientSessionPhase.idle;
  double? _savedScrollOffset;

  @override
  void dispose() {
    _scrollController.dispose();
    super.dispose();
  }

  void _syncSessionScroll(ClientSessionPhase phase) {
    final wasIdle = _lastSessionPhase == ClientSessionPhase.idle;
    final isIdle = phase == ClientSessionPhase.idle;
    if (wasIdle && !isIdle) {
      if (_scrollController.hasClients) {
        _savedScrollOffset = _scrollController.offset;
      }
    } else if (!wasIdle && isIdle) {
      final target = _savedScrollOffset;
      _savedScrollOffset = null;
      if (target != null) {
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (!mounted || !_scrollController.hasClients) return;
          final clamped =
              target.clamp(0.0, _scrollController.position.maxScrollExtent);
          if ((_scrollController.offset - clamped).abs() > 0.5) {
            _scrollController.jumpTo(clamped);
          }
        });
      }
    }
    _lastSessionPhase = phase;
  }

  Future<void> _showConnectNewDialog({
    _ConnectMethod initial = _ConnectMethod.wanCode,
  }) async {
    final result = await showDialog<(_ConnectMethod, String, int?)>(
      context: context,
      builder: (_) =>
          _ConnectNewDialog(initial: initial, controller: widget.controller),
    );
    if (!mounted || result == null) return;
    final sizes = StreamResolutions.forView(View.of(context));
    if (result.$1 == _ConnectMethod.wanCode) {
      unawaited(widget.controller.clientPairWanCode(result.$2, sizes));
    } else {
      unawaited(
        widget.controller.clientConnectManual(result.$2, sizes, port: result.$3),
      );
    }
  }

  Future<void> _showRenameDialog(PairedHostInfo host) async {
    final renamed = await showDialog<String>(
      context: context,
      builder: (_) => _RenameHostDialog(initialName: host.name),
    );
    if (renamed != null && renamed != host.name) {
      unawaited(widget.controller.clientRenamePaired(host.id, renamed));
    }
  }

  Future<void> _confirmRemove(PairedHostInfo host) async {
    final palette = FlPalette.of(context);
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (dialogContext) => AlertDialog(
        icon: Icon(Icons.delete_outline_rounded, color: palette.danger),
        title: const Text('移除已配对电脑？'),
        content: Text(
          '移除「${host.name}」后，下次连接时需要重新配对。',
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(dialogContext, false),
            child: const Text('取消'),
          ),
          FilledButton(
            style: FilledButton.styleFrom(
              backgroundColor: palette.danger,
              foregroundColor: palette.surface,
            ),
            onPressed: () => Navigator.pop(dialogContext, true),
            child: const Text('移除'),
          ),
        ],
      ),
    );
    if (confirmed == true) {
      unawaited(widget.controller.clientRemovePaired(host.id));
    }
  }

  @override
  Widget build(BuildContext context) {
    final snapshot = widget.controller.snapshot;
    final client = snapshot?.client;
    final pad = widget.layout.pagePadding;
    final phase = client?.session.phase ?? ClientSessionPhase.idle;
    _syncSessionScroll(phase);
    final hasSessionBanner = client != null && phase != ClientSessionPhase.idle;

    return LayoutBuilder(
      builder: (context, constraints) {
        // Pairing and recovery actions take priority over the device list.
        // Let the card use its natural height even with enlarged system text.
        final needsAction = phase == ClientSessionPhase.pairing ||
            phase == ClientSessionPhase.failed;
        final available = math.max(0.0, constraints.maxHeight - 4 - FlSpace.md);
        final maxBannerHeight = needsAction
            ? available
            : math.min(available, math.max(220.0, constraints.maxHeight * 0.58));

        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            if (hasSessionBanner)
              Padding(
                padding: EdgeInsets.fromLTRB(pad.left, 4, pad.right, FlSpace.md),
                child: Center(
                  child: ConstrainedBox(
                    constraints: BoxConstraints(
                      maxWidth: _maxWidth,
                      maxHeight: maxBannerHeight,
                    ),
                    child: SingleChildScrollView(
                      key: const ValueKey<String>('session-status-pinned'),
                      reverse: needsAction,
                      child: FlEntrance(
                        index: 0,
                        child: _SessionStatusCard(
                          controller: widget.controller,
                          session: client.session,
                          turn: client.turn,
                          onNewCode: () => unawaited(_showConnectNewDialog()),
                        ),
                      ),
                    ),
                  ),
                ),
              ),
            Expanded(
              child: SingleChildScrollView(
                key: const ValueKey<String>('connect-list-scroll'),
                controller: _scrollController,
                padding: EdgeInsets.fromLTRB(
                  pad.left,
                  hasSessionBanner ? 0 : 4,
                  pad.right,
                  pad.bottom,
                ),
                child: Center(
                  child: ConstrainedBox(
                    constraints: const BoxConstraints(maxWidth: _maxWidth),
                    child: client == null
                        ? const FlEmptyState(
                            icon: Icons.desktop_windows_rounded,
                            title: '正在准备远程桌面',
                            message: '正在读取本机信息和已配对的电脑。',
                            busy: true,
                          )
                        : _buildBody(context, client),
                  ),
                ),
              ),
            ),
          ],
        );
      },
    );
  }

  Widget _buildBody(BuildContext context, ClientSnapshot client) {
    final busy = client.session.phase == ClientSessionPhase.connecting ||
        client.session.phase == ClientSessionPhase.pairing ||
        client.session.phase == ClientSessionPhase.streaming;
    final pairedIds = client.paired.map((h) => h.id).toSet();
    final unpairedLan = client.discovered
        .where((h) => !h.paired && !pairedIds.contains(h.id))
        .toList(growable: false);
    final visiblePaired = _filter == _HostFilter.onlineLan
        ? client.paired.where((h) => h.onlineLan).toList(growable: false)
        : client.paired;
    final onlineLanCount = client.paired.where((h) => h.onlineLan).length;

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (client.paired.isNotEmpty) ...[
          FlEntrance(
            index: 1,
            child: _ActionToolbar(
              filter: _filter,
              totalCount: client.paired.length,
              onlineCount: onlineLanCount,
              turn: client.turn,
              busy: busy,
              onFilterChanged: (next) => setState(() => _filter = next),
              onOpenTurn: () => unawaited(
                showPersonalTurnDialog(context, widget.controller, client.turn),
              ),
              onConnectNew: () => unawaited(_showConnectNewDialog()),
            ),
          ),
          const SizedBox(height: FlSpace.lg),
          FlEntrance(
            index: 2,
            child: _PairedHostsSection(
              hosts: visiblePaired,
              filter: _filter,
              busy: busy,
              session: client.session,
              onConnect: (host) => unawaited(widget.controller.clientConnectPaired(
                host.id,
                StreamResolutions.forView(View.of(context)),
              )),
              onFocusActive: () =>
                  unawaited(widget.controller.clientFocusPlayer()),
              onRename: (host) => unawaited(_showRenameDialog(host)),
              onRemove: (host) => unawaited(_confirmRemove(host)),
              onResetFilter: () => setState(() => _filter = _HostFilter.all),
            ),
          ),
        ] else if (!busy && client.session.phase != ClientSessionPhase.failed)
          _FirstConnection(
            onConnect: () => unawaited(_showConnectNewDialog()),
            onOpenTurn: () => unawaited(showPersonalTurnDialog(
                context, widget.controller, client.turn)),
            turn: client.turn,
          ),
        const SizedBox(height: FlSpace.xl),
        FlEntrance(
          index: 3,
          child: _NearbyLanSection(
            hosts: unpairedLan,
            scanning: client.scanning,
            busy: busy,
            onConnectLan: (host) => unawaited(widget.controller.clientConnectLan(
              host,
              StreamResolutions.forView(View.of(context)),
            )),
            onScanLan: () => unawaited(widget.controller.clientScanLan()),
            onOpenManualIp: () => unawaited(
              _showConnectNewDialog(initial: _ConnectMethod.manualIp),
            ),
          ),
        ),
      ],
    );
  }
}

String _relayLabel(ClientTurnInfo turn) => !turn.enabled
    ? '个人中继'
    : turn.relayOnly
        ? '始终使用中继'
        : '自动中继已开启';

class _FirstConnection extends StatelessWidget {
  const _FirstConnection(
      {required this.onConnect, required this.onOpenTurn, required this.turn});

  final VoidCallback onConnect;
  final VoidCallback onOpenTurn;
  final ClientTurnInfo turn;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    return FlCard(
      child: LayoutBuilder(builder: (context, bounds) {
        final wide = bounds.maxWidth >= 680;
        return Stack(children: [
          if (wide)
            Positioned.fill(
              left: bounds.maxWidth * .48,
              child: Stack(fit: StackFit.expand, children: [
                const DeviceCover(),
                DecoratedBox(
                    decoration: BoxDecoration(
                        gradient: LinearGradient(
                  colors: [
                    palette.surface,
                    palette.surface.withValues(alpha: 0)
                  ],
                  stops: const [0, .58],
                ))),
              ]),
            ),
          Padding(
            padding: const EdgeInsets.all(28),
            child: ConstrainedBox(
              constraints: BoxConstraints(
                  maxWidth: wide ? bounds.maxWidth * .53 : double.infinity),
              child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    const FlIconBadge(Icons.devices_rounded, pink: true),
                    const SizedBox(height: 16),
                    Text('连接第一台电脑',
                        style: Theme.of(context).textTheme.titleLarge),
                    const SizedBox(height: 8),
                    Text('使用配对码即可跨网络连接另一台 Windows 电脑。\n在同一局域网内，也可以从下方列表选择电脑。',
                        style: TextStyle(color: palette.muted, height: 1.6)),
                    const SizedBox(height: 20),
                    Wrap(spacing: 10, runSpacing: 8, children: [
                      FilledButton.icon(
                        key: const ValueKey<String>('connect-new-pc'),
                        onPressed: onConnect,
                        icon: const Icon(Icons.key_rounded, size: 18),
                        label: const Text('输入跨网配对码'),
                      ),
                      OutlinedButton.icon(
                        onPressed: onOpenTurn,
                        icon: const Icon(Icons.swap_horiz_rounded, size: 18),
                        label: Text(_relayLabel(turn)),
                      ),
                    ]),
                  ]),
            ),
          ),
        ]);
      }),
    );
  }
}

class _ActionToolbar extends StatelessWidget {
  const _ActionToolbar({
    required this.filter,
    required this.totalCount,
    required this.onlineCount,
    required this.turn,
    required this.busy,
    required this.onFilterChanged,
    required this.onOpenTurn,
    required this.onConnectNew,
  });

  final _HostFilter filter;
  final int totalCount;
  final int onlineCount;
  final ClientTurnInfo turn;
  final bool busy;
  final ValueChanged<_HostFilter> onFilterChanged;
  final VoidCallback onOpenTurn;
  final VoidCallback onConnectNew;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    return Wrap(
      spacing: 10,
      runSpacing: 10,
      crossAxisAlignment: WrapCrossAlignment.center,
      alignment: WrapAlignment.spaceBetween,
      children: [
        SegmentedButton<_HostFilter>(
          showSelectedIcon: false,
          segments: [
            ButtonSegment<_HostFilter>(
              value: _HostFilter.all,
              label: Text('全部电脑 ($totalCount)'),
            ),
            ButtonSegment<_HostFilter>(
              value: _HostFilter.onlineLan,
              label: Text('局域网在线 ($onlineCount)'),
            ),
          ],
          selected: <_HostFilter>{filter},
          onSelectionChanged: (sel) => onFilterChanged(sel.first),
        ),
        Wrap(
          spacing: 8,
          runSpacing: 8,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            OutlinedButton.icon(
              onPressed: busy ? null : onOpenTurn,
              icon: Icon(
                Icons.swap_horiz_rounded,
                size: 18,
                color: turn.enabled ? palette.pink : null,
              ),
              label: Text(_relayLabel(turn)),
            ),
            FilledButton.icon(
              key: const ValueKey<String>('connect-new-pc'),
              onPressed: busy ? null : onConnectNew,
              icon: const Icon(Icons.add_rounded, size: 19),
              label: const Text('连接新电脑'),
            ),
          ],
        ),
      ],
    );
  }
}

class _PairedHostsSection extends StatelessWidget {
  const _PairedHostsSection({
    required this.hosts,
    required this.filter,
    required this.busy,
    required this.session,
    required this.onConnect,
    required this.onFocusActive,
    required this.onRename,
    required this.onRemove,
    required this.onResetFilter,
  });

  final List<PairedHostInfo> hosts;
  final _HostFilter filter;
  final bool busy;
  final ClientSessionInfo session;
  final ValueChanged<PairedHostInfo> onConnect;
  final VoidCallback onFocusActive;
  final ValueChanged<PairedHostInfo> onRename;
  final ValueChanged<PairedHostInfo> onRemove;
  final VoidCallback onResetFilter;

  @override
  Widget build(BuildContext context) {
    if (hosts.isEmpty && filter == _HostFilter.onlineLan) {
      return FlEmptyState(
        icon: Icons.lan_outlined,
        title: '局域网内未发现已配对的电脑',
        message: '切换到「全部电脑」即可尝试跨网连接。',
        action: Padding(
          padding: const EdgeInsets.only(top: 8),
          child: TextButton(
            onPressed: onResetFilter,
            child: const Text('查看全部已配对电脑'),
          ),
        ),
      );
    }

    return LayoutBuilder(
      builder: (context, constraints) {
        const gap = 16.0;
        final columns = constraints.maxWidth >= 920
            ? 3
            : constraints.maxWidth >= 560
                ? 2
                : 1;
        final cardWidth =
            (constraints.maxWidth - gap * (columns - 1)) / columns;
        final compact = columns == 1;
        return Wrap(
          spacing: gap,
          runSpacing: gap,
          children: [
            for (final host in hosts)
              SizedBox(
                width: cardWidth,
                child: _PairedHostCard(
                  host: host,
                  busy: busy,
                  compact: compact,
                  isStreamingThis:
                      session.phase == ClientSessionPhase.streaming &&
                          session.hostId == host.id,
                  route: session.route,
                  onConnect: () => onConnect(host),
                  onFocusActive: onFocusActive,
                  onRename: () => onRename(host),
                  onRemove: () => onRemove(host),
                ),
              ),
          ],
        );
      },
    );
  }
}

class _PairedHostCard extends StatelessWidget {
  const _PairedHostCard({
    required this.host,
    required this.busy,
    required this.compact,
    required this.isStreamingThis,
    required this.route,
    required this.onConnect,
    required this.onFocusActive,
    required this.onRename,
    required this.onRemove,
  });

  final PairedHostInfo host;
  final bool busy;
  final bool compact;
  final bool isStreamingThis;
  final String? route;
  final VoidCallback onConnect;
  final VoidCallback onFocusActive;
  final VoidCallback onRename;
  final VoidCallback onRemove;

  Widget _buildMenuButton(FlPalette palette, {required bool dark}) {
    return Material(
      color: palette.surface.withValues(alpha: dark ? .78 : .86),
      shape: const CircleBorder(),
      clipBehavior: Clip.antiAlias,
      child: PopupMenuButton<String>(
        tooltip: '更多操作',
        icon: Icon(
          Icons.more_horiz_rounded,
          size: 18,
          color: palette.ink,
        ),
        padding: const EdgeInsets.all(6),
        constraints: const BoxConstraints(
          minWidth: 32,
          minHeight: 32,
        ),
        onSelected: (value) {
          if (value == 'rename') onRename();
          if (value == 'remove') onRemove();
        },
        itemBuilder: (_) => [
          const PopupMenuItem<String>(
            value: 'rename',
            child: Row(
              children: [
                Icon(Icons.edit_outlined, size: 18),
                SizedBox(width: 8),
                Text('重命名备注'),
              ],
            ),
          ),
          PopupMenuItem<String>(
            value: 'remove',
            enabled: !busy,
            child: Row(
              children: [
                Icon(
                  Icons.delete_outline_rounded,
                  size: 18,
                  color: palette.danger,
                ),
                const SizedBox(width: 8),
                Text(
                  '移除配对',
                  style: TextStyle(color: palette.danger),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildStatusBadge(FlPalette palette) {
    return _CoverBadge(
      label: isStreamingThis
          ? '正在控制'
          : host.onlineLan
              ? '局域网在线'
              : '已配对',
      dotColor: isStreamingThis || host.onlineLan ? palette.online : null,
      icon: !isStreamingThis && !host.onlineLan ? Icons.link_rounded : null,
    );
  }

  Widget _buildActionButton(FlPalette palette) {
    return FilledButton.icon(
      style: isStreamingThis
          ? null
          : FilledButton.styleFrom(
              backgroundColor: palette.pinkSoft,
              foregroundColor: palette.ink,
            ),
      onPressed: isStreamingThis ? onFocusActive : (busy ? null : onConnect),
      icon: Icon(
        isStreamingThis ? Icons.open_in_new_rounded : Icons.play_arrow_rounded,
        size: 19,
      ),
      label: Text(isStreamingThis ? '回到串流窗口' : '进入桌面'),
    );
  }

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    final dark = Theme.of(context).brightness == Brightness.dark;
    final subtitle = isStreamingThis
        ? '当前连接 · ${route ?? "正在串流"}'
        : host.onlineLan && host.address.isNotEmpty
            ? '${host.address}:${host.port}'
            : host.lastRoute == null
                ? '尚无连接记录'
                : '上次连接 · ${host.lastRoute}';

    if (compact) {
      return FlPressable(
        enabled: !busy || isStreamingThis,
        child: FlCard(
          padding: const EdgeInsets.all(14),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            mainAxisSize: MainAxisSize.min,
            children: [
              Row(
                crossAxisAlignment: CrossAxisAlignment.center,
                children: [
                  ClipRRect(
                    borderRadius: BorderRadius.circular(10),
                    child: const SizedBox(
                      width: 88,
                      height: 54,
                      child: DeviceCover(),
                    ),
                  ),
                  const SizedBox(width: 12),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Wrap(
                          spacing: 8,
                          runSpacing: 4,
                          crossAxisAlignment: WrapCrossAlignment.center,
                          children: [
                            Row(
                              mainAxisSize: MainAxisSize.min,
                              children: [
                                Icon(
                                  Icons.desktop_windows_rounded,
                                  size: 16,
                                  color: host.onlineLan || isStreamingThis
                                      ? palette.pink
                                      : palette.muted,
                                ),
                                const SizedBox(width: 6),
                                Flexible(
                                  child: Text(
                                    host.name,
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style:
                                        Theme.of(context).textTheme.titleMedium,
                                  ),
                                ),
                              ],
                            ),
                            _buildStatusBadge(palette),
                          ],
                        ),
                        const SizedBox(height: 4),
                        Text(
                          subtitle,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(fontSize: 12, color: palette.muted),
                        ),
                      ],
                    ),
                  ),
                  const SizedBox(width: 6),
                  _buildMenuButton(palette, dark: dark),
                ],
              ),
              const SizedBox(height: 12),
              _buildActionButton(palette),
            ],
          ),
        ),
      );
    }

    return FlPressable(
      enabled: !busy || isStreamingThis,
      child: FlCard(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          mainAxisSize: MainAxisSize.min,
          children: [
            AspectRatio(
              aspectRatio: 16 / 9,
              child: Stack(
                fit: StackFit.expand,
                children: [
                  const DeviceCover(),
                  Positioned.fill(
                    child: DecoratedBox(
                      decoration: BoxDecoration(
                        gradient: LinearGradient(
                          begin: Alignment.topCenter,
                          end: Alignment.bottomCenter,
                          stops: const [0.45, 1.0],
                          colors: [
                            Colors.transparent,
                            Colors.black.withValues(alpha: dark ? .45 : .18),
                          ],
                        ),
                      ),
                    ),
                  ),
                  Positioned(
                    left: 10,
                    top: 10,
                    child: _buildStatusBadge(palette),
                  ),
                  Positioned(
                    right: 6,
                    top: 6,
                    child: _buildMenuButton(palette, dark: dark),
                  ),
                ],
              ),
            ),
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 14, 16, 16),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Row(
                    children: [
                      Icon(
                        Icons.desktop_windows_rounded,
                        size: 17,
                        color: host.onlineLan || isStreamingThis
                            ? palette.pink
                            : palette.muted,
                      ),
                      const SizedBox(width: 7),
                      Expanded(
                        child: Text(
                          host.name,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: Theme.of(context).textTheme.titleMedium,
                        ),
                      ),
                    ],
                  ),
                  const SizedBox(height: 4),
                  Text(
                    subtitle,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(fontSize: 12, color: palette.muted),
                  ),
                  const SizedBox(height: 14),
                  _buildActionButton(palette),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _CoverBadge extends StatelessWidget {
  const _CoverBadge({
    required this.label,
    this.dotColor,
    this.icon,
  });

  final String label;
  final Color? dotColor;
  final IconData? icon;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    final dark = Theme.of(context).brightness == Brightness.dark;
    return DecoratedBox(
      decoration: BoxDecoration(
        color: palette.surface.withValues(alpha: dark ? .86 : .92),
        borderRadius: BorderRadius.circular(FlRadius.pill),
        border: Border.all(color: palette.outline),
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            if (dotColor != null) ...[
              Container(
                width: 7,
                height: 7,
                decoration: BoxDecoration(
                  shape: BoxShape.circle,
                  color: dotColor,
                ),
              ),
              const SizedBox(width: 5),
            ] else if (icon != null) ...[
              Icon(icon, size: 12, color: palette.pink),
              const SizedBox(width: 4),
            ],
            Text(
              label,
              style: TextStyle(
                fontSize: 11,
                fontWeight: FontWeight.w600,
                color: palette.ink,
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _NearbyLanSection extends StatelessWidget {
  const _NearbyLanSection({
    required this.hosts,
    required this.scanning,
    required this.busy,
    required this.onConnectLan,
    required this.onScanLan,
    required this.onOpenManualIp,
  });

  final List<DiscoveredHostInfo> hosts;
  final bool scanning;
  final bool busy;
  final ValueChanged<DiscoveredHostInfo> onConnectLan;
  final VoidCallback onScanLan;
  final VoidCallback onOpenManualIp;

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    return FlCard(
      padding: const EdgeInsets.all(20),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SizedBox(
              width: double.infinity,
              child: Wrap(
                alignment: WrapAlignment.spaceBetween,
                runSpacing: 8,
                spacing: 12,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  Row(mainAxisSize: MainAxisSize.min, children: [
                    const FlIconBadge(Icons.radar_rounded, size: 40),
                    const SizedBox(width: 12),
                    Text('附近的电脑',
                        style: Theme.of(context).textTheme.titleMedium),
                  ]),
                  Wrap(spacing: 8, runSpacing: 8, children: [
                    TextButton.icon(
                      onPressed: busy ? null : onOpenManualIp,
                      icon: const Icon(Icons.lan_outlined, size: 17),
                      label: const Text('手动输入 IP'),
                    ),
                    OutlinedButton.icon(
                      onPressed: scanning ? null : onScanLan,
                      icon: scanning
                          ? const SizedBox.square(
                              dimension: 18,
                              child: CircularProgressIndicator(
                                  strokeWidth: 2, semanticsLabel: '扫描中'))
                          : const Icon(Icons.refresh_rounded, size: 18),
                      // Keep this row's width stable across scan refreshes.
                      label: const Text('扫描局域网'),
                    ),
                  ]),
                ],
              )),
          const SizedBox(height: 16),
          if (hosts.isEmpty)
            Text(
              scanning
                  ? '正在扫描局域网…'
                  : '未发现新电脑。请确认对方已开启「允许其他设备连接本机」，也可以使用跨网配对码。',
              style: TextStyle(fontSize: 13, color: palette.muted, height: 1.5),
            )
          else
            Column(
              children: [
                for (var i = 0; i < hosts.length; i++) ...[
                  if (i > 0) Divider(height: 18, color: palette.outline),
                  Row(
                    children: [
                      ClipRRect(
                        borderRadius: BorderRadius.circular(8),
                        child: const SizedBox(
                          width: 72,
                          height: 44,
                          child: DeviceCover(available: true),
                        ),
                      ),
                      const SizedBox(width: 14),
                      Expanded(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Text(
                              hosts[i].name,
                              style: Theme.of(context).textTheme.titleSmall,
                            ),
                            const SizedBox(height: 3),
                            Text(
                              '${hosts[i].address}:${hosts[i].port}',
                              style: TextStyle(
                                fontSize: 12,
                                color: palette.muted,
                              ),
                            ),
                          ],
                        ),
                      ),
                      const SizedBox(width: 12),
                      FilledButton.tonalIcon(
                        onPressed: busy ? null : () => onConnectLan(hosts[i]),
                        icon:
                            const Icon(Icons.cast_connected_rounded, size: 18),
                        label: const Text('配对并连接'),
                      ),
                    ],
                  ),
                ],
              ],
            ),
        ],
      ),
    );
  }
}

class _SessionStatusCard extends StatelessWidget {
  const _SessionStatusCard({
    required this.controller,
    required this.session,
    required this.turn,
    required this.onNewCode,
  });

  final ClientTurnInfo turn;
  final VoidCallback onNewCode;

  final HostUiController controller;
  final ClientSessionInfo session;

  String _failureBadge(FailureCategory category) => switch (category) {
        FailureCategory.hostOffline => '无法联系被控电脑',
        FailureCategory.authRevoked => '设备身份验证失败',
        FailureCategory.connectionSetupFailed => '连接准备失败',
        FailureCategory.directConnectFailed => '无法建立直连',
        FailureCategory.relayFailed => '个人中继连接失败',
        FailureCategory.streamConnectionFailed => '串流连接失败',
        FailureCategory.signalingUnavailable => '信令请求失败',
        FailureCategory.pairingFailed => '配对未完成',
        FailureCategory.playerFailed => '播放器异常',
        FailureCategory.none => '连接异常',
      };

  // Only display and copy known metrics. The selection comes from the active
  // session, never a transport preference or a previous attempt in the trace.
  String? _liveDiagnostic() {
    final trace = session.diagnostic;
    if (session.transport != 'quic-v2' || trace == null || trace.isEmpty) {
      return null;
    }
    final fields = trace.split(RegExp(r'\s+'));
    final metrics = <String, int>{};
    final numeric = RegExp(
      r'^(rtt_us|lost|mtu|control_wait_us|control_drop|audio_drop|video_drop)=([0-9]{1,18})$',
    );
    for (final field in fields) {
      final match = numeric.firstMatch(field);
      if (match != null) metrics[match[1]!] = int.parse(match[2]!);
    }
    String ms(int us) => us > 0 && us < 100
        ? '<0.1 ms'
        : '${(us / 1000).toStringAsFixed(1)} ms';
    final link = [
      'QUIC v2',
      if (session.actualPath == 'ice_direct') 'ICE 直连',
      if (session.actualPath == 'personal_turn') '个人中继',
      if (fields.contains('family=ipv4')) 'IPv4',
      if (fields.contains('family=ipv6')) 'IPv6',
      if (metrics['mtu'] case final mtu?) 'MTU $mtu',
    ];
    final quality = [
      if (metrics['rtt_us'] case final rtt?) '往返延迟（RTT）${ms(rtt)}',
      if (metrics['lost'] case final lost?) '累计丢包 $lost 个',
    ];
    final drops = [
      if (metrics['control_drop'] case final n?) '控制 $n',
      if (metrics['audio_drop'] case final n?) '音频 $n',
      if (metrics['video_drop'] case final n?) '视频 $n',
    ];
    return [
      link.join(' · '),
      if (quality.isNotEmpty) quality.join(' · '),
      if (metrics['control_wait_us'] case final wait?) '控制包最长排队 ${ms(wait)}',
      if (drops.isNotEmpty) '本地丢弃（包）${drops.join(' · ')}',
    ].join('\n');
  }

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    final isError = session.phase == ClientSessionPhase.failed;
    final isStreaming = session.phase == ClientSessionPhase.streaming;
    final diagnostic = isStreaming
        ? _liveDiagnostic()
        : isError
            ? session.diagnostic
            : null;
    final showRelay = isError &&
        (session.failureCategory == FailureCategory.directConnectFailed ||
            session.failureCategory == FailureCategory.relayFailed);
    final isPairing = session.phase == ClientSessionPhase.pairing;
    final accent = isError
        ? palette.danger
        : isStreaming
            ? palette.online
            : palette.pink;

    return FlCard(
      padding: const EdgeInsets.all(20),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Container(
                width: 42,
                height: 42,
                decoration: BoxDecoration(
                  shape: BoxShape.circle,
                  color: accent.withValues(alpha: .12),
                  border: Border.all(color: accent.withValues(alpha: .35)),
                ),
                child: isStreaming
                    ? Icon(Icons.desktop_windows_rounded,
                        color: accent, size: 22)
                    : isError
                        ? Icon(Icons.error_outline_rounded,
                            color: accent, size: 22)
                        : Padding(
                            padding: const EdgeInsets.all(10),
                            child: CircularProgressIndicator(
                              strokeWidth: 2.5,
                              color: accent,
                            ),
                          ),
              ),
              const SizedBox(width: 14),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Wrap(
                      spacing: 8,
                      runSpacing: 6,
                      crossAxisAlignment: WrapCrossAlignment.center,
                      children: [
                        Text(
                          isPairing
                              ? '请在被控电脑核对确认码'
                              : isStreaming
                                  ? '正在控制 ${session.hostName ?? "远程电脑"}'
                                  : isError
                                      ? _failureBadge(session.failureCategory)
                                      : '正在连接 ${session.hostName ?? "远程电脑"}',
                          style: Theme.of(context).textTheme.titleMedium,
                        ),
                        if ((isError || isPairing) &&
                            session.hostName != null &&
                            session.hostName!.isNotEmpty)
                          Text('目标 · ${session.hostName}',
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(
                                  color: palette.muted, fontSize: 13)),
                        if (!isError && session.route != null)
                          FlChip(
                            label: session.route!,
                            icon: session.route!.contains('局域网')
                                ? Icons.lan_rounded
                                : Icons.public_rounded,
                            pink: isStreaming,
                          ),
                      ],
                    ),
                    const SizedBox(height: 4),
                    Text(
                      isError
                          ? (session.errorMessage ?? session.stage)
                          : session.stage,
                      style: TextStyle(color: palette.muted, height: 1.5),
                    ),
                    if (isError && session.needsPairCode)
                      Text('配对码只能使用一次。如已使用或过期，请在被控电脑上重新生成。',
                          style: TextStyle(color: palette.muted, height: 1.5)),
                  ],
                ),
              ),
            ],
          ),
          if (isPairing && session.pairingCode != null) ...[
            const SizedBox(height: 16),
            Container(
              width: double.infinity,
              padding: const EdgeInsets.symmetric(horizontal: 18, vertical: 14),
              decoration: BoxDecoration(
                color: palette.paper,
                borderRadius: BorderRadius.circular(12),
                border: Border.all(color: palette.pink.withValues(alpha: .35)),
              ),
              child: Row(
                children: [
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          '本次连接的确认码',
                          style: TextStyle(fontSize: 12, color: palette.muted),
                        ),
                        const SizedBox(height: 6),
                        SelectableText(
                          session.pairingCode!,
                          style: TextStyle(
                            fontFamily: FlTheme.monoFontFamily,
                            fontFamilyFallback: FlTheme.monoFontFamilyFallback,
                            fontSize: 24,
                            fontWeight: FontWeight.w700,
                            letterSpacing: 1.4,
                            color: palette.ink,
                          ),
                        ),
                      ],
                    ),
                  ),
                  HostCopyButton(
                    text: session.pairingCode!,
                    tooltip: '复制确认码',
                  ),
                ],
              ),
            ),
          ],
          if (diagnostic != null && diagnostic.isNotEmpty) ...[
            const SizedBox(height: 12),
            ExpansionTile(
              tilePadding: EdgeInsets.zero,
              minTileHeight: 36,
              shape: const Border(),
              collapsedShape: const Border(),
              title: Text('连接诊断',
                  style: TextStyle(color: palette.muted, fontSize: 13)),
              children: [
                Row(children: [
                  Expanded(
                      child: SelectableText(
                    diagnostic,
                    style: TextStyle(
                        fontFamily: FlTheme.monoFontFamily,
                        fontFamilyFallback: FlTheme.monoFontFamilyFallback,
                        fontSize: 12,
                        color: palette.muted),
                  )),
                  HostCopyButton(
                    text: isError
                        ? '${_failureBadge(session.failureCategory)}\n${session.errorMessage ?? ""}\n$diagnostic'
                        : diagnostic,
                    tooltip: '复制诊断信息',
                  ),
                ]),
              ],
            ),
          ],
          const SizedBox(height: 16),
          Wrap(
            spacing: 10,
            runSpacing: 10,
            children: [
              if (isStreaming)
                FilledButton.icon(
                  key: const ValueKey<String>('focus-player'),
                  onPressed: () => unawaited(controller.clientFocusPlayer()),
                  icon: const Icon(Icons.open_in_new_rounded, size: 18),
                  label: const Text('回到串流窗口'),
                ),
              if (isError && session.needsPairCode)
                FilledButton.icon(
                  onPressed: onNewCode,
                  icon: const Icon(Icons.key_rounded, size: 18),
                  label: const Text('重新输入配对码'),
                )
              else if (isError && session.canRetry)
                FilledButton.icon(
                  onPressed: () => unawaited(controller.clientRetrySession(
                    StreamResolutions.forView(View.of(context)),
                  )),
                  icon: const Icon(Icons.refresh_rounded, size: 18),
                  label: const Text('重试连接'),
                ),
              if (showRelay)
                OutlinedButton.icon(
                  onPressed: () => unawaited(
                      showPersonalTurnDialog(context, controller, turn)),
                  icon: const Icon(Icons.swap_horiz_rounded, size: 18),
                  label: Text(turn.configured ? '检查个人中继' : '配置个人中继'),
                ),
              TextButton.icon(
                onPressed: () => unawaited(controller.clientCancelSession()),
                icon: Icon(
                  isStreaming
                      ? Icons.stop_rounded
                      : isError
                          ? Icons.close_rounded
                          : Icons.cancel_outlined,
                  size: 18,
                ),
                label: Text(
                  isStreaming
                      ? '断开串流'
                      : isError
                          ? '关闭提示'
                          : '取消连接',
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }
}

class _ConnectNewDialog extends StatefulWidget {
  const _ConnectNewDialog({required this.initial, required this.controller});
  final HostUiController controller;
  final _ConnectMethod initial;

  @override
  State<_ConnectNewDialog> createState() => _ConnectNewDialogState();
}

class _ConnectNewDialogState extends State<_ConnectNewDialog> {
  final _codeController = TextEditingController();
  final _ipController = TextEditingController();
  final _portController = TextEditingController();
  final _portField = GlobalKey<FormFieldState<String>>();
  late _ConnectMethod _method = widget.initial;
  String? _error;

  @override
  void dispose() {
    _codeController.dispose();
    _ipController.dispose();
    _portController.dispose();
    super.dispose();
  }

  void _submit() {
    if (_method == _ConnectMethod.wanCode) {
      final raw = _codeController.text.trim().toUpperCase();
      final code = raw.replaceAll(RegExp(r'[\s-]'), '');
      if (!RegExp(r'^[A-HJ-NP-Z2-9]{8}$').hasMatch(code)) {
        setState(() => _error = '请输入 8 位配对码，不含数字 0、1 和字母 I、O。');
        return;
      }
      Navigator.pop(context, (_ConnectMethod.wanCode, raw, null));
    } else {
      final ip = _ipController.text.trim();
      if (ip.isEmpty) {
        setState(() => _error = '请输入被控电脑的局域网 IPv4 地址。');
        return;
      }
      if (!(_portField.currentState?.validate() ?? true)) return;
      final port = int.tryParse(_portController.text.trim());
      Navigator.pop(context, (_ConnectMethod.manualIp, ip, port));
    }
  }

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    return FlModalDialog(
      icon: Icons.add_to_queue_rounded,
      title: '连接新电脑',
      subtitle: '首次连接需要在被控电脑上确认',
      maxWidth: 460,
      actions: [
        OutlinedButton(
          onPressed: () => Navigator.pop(context),
          child: const Text('取消'),
        ),
        FilledButton.icon(
          key: const ValueKey<String>('connect-new-submit'),
          onPressed: _submit,
          icon: Icon(
            _method == _ConnectMethod.wanCode
                ? Icons.link_rounded
                : Icons.lan_rounded,
            size: 18,
          ),
          label: Text(
            _method == _ConnectMethod.wanCode ? '配对并连接' : '连接局域网电脑',
          ),
        ),
      ],
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          SegmentedButton<_ConnectMethod>(
            showSelectedIcon: false,
            segments: const [
              ButtonSegment<_ConnectMethod>(
                value: _ConnectMethod.wanCode,
                icon: Icon(Icons.public_rounded, size: 17),
                label: Text('跨网配对码'),
              ),
              ButtonSegment<_ConnectMethod>(
                value: _ConnectMethod.manualIp,
                icon: Icon(Icons.lan_rounded, size: 17),
                label: Text('局域网 IP'),
              ),
            ],
            selected: <_ConnectMethod>{_method},
            onSelectionChanged: (sel) => setState(() {
              _method = sel.first;
              _error = null;
            }),
          ),
          const SizedBox(height: 16),
          if (_method == _ConnectMethod.wanCode) ...[
            Text(
              '两台电脑无需连接同一网络。在被控电脑的「本机被控」生成配对码，2 分钟内有效。',
              style: TextStyle(
                fontSize: 13,
                color: palette.muted,
                height: 1.5,
              ),
            ),
            const SizedBox(height: 14),
            TextField(
              key: const ValueKey<String>('wan-pair-code-input'),
              controller: _codeController,
              autofocus: true,
              textAlign: TextAlign.center,
              textCapitalization: TextCapitalization.characters,
              style: TextStyle(
                fontFamily: FlTheme.monoFontFamily,
                fontFamilyFallback: FlTheme.monoFontFamilyFallback,
                fontSize: 22,
                fontWeight: FontWeight.w700,
                letterSpacing: 2.0,
                color: palette.ink,
              ),
              inputFormatters: [
                FilteringTextInputFormatter.allow(RegExp(r'[0-9A-Za-z\- ]')),
                LengthLimitingTextInputFormatter(11),
              ],
              onChanged: (_) {
                if (_error != null) setState(() => _error = null);
              },
              onSubmitted: (_) => _submit(),
              decoration: flInputDecoration(
                context,
                labelText: '8 位配对码',
                hintText: 'AB34-CD56',
              ),
            ),
            const SizedBox(height: 14),
            ListenableBuilder(
              listenable: widget.controller,
              builder: (context, _) {
                final turn = widget.controller.snapshot?.client?.turn ??
                    const ClientTurnInfo();
                return Material(
                  color: palette.paper,
                  shape: RoundedRectangleBorder(
                    borderRadius: BorderRadius.circular(FlRadius.sm),
                    side: BorderSide(color: palette.outline),
                  ),
                  child: ListTile(
                    key: const ValueKey<String>('pair-relay-settings'),
                    dense: true,
                    leading:
                        Icon(Icons.swap_horiz_rounded, color: palette.pink),
                    title: Text(_relayLabel(turn)),
                    subtitle: Text(!turn.enabled
                        ? turn.configured
                            ? '已停用，本次仅尝试直连'
                            : '默认尝试直连。无法直连时，可配置个人中继'
                        : turn.relayOnly
                            ? '配对和串流仅使用个人中继'
                            : '优先直连，无法直连时自动尝试个人中继'),
                    trailing: const Icon(Icons.chevron_right_rounded),
                    onTap: () => unawaited(showPersonalTurnDialog(
                        context, widget.controller, turn)),
                  ),
                );
              },
            ),
          ] else ...[
            Text(
              '在同一局域网内，可输入被控电脑的 IPv4 地址查找设备。跨网络连接请选择「跨网配对码」。',
              style: TextStyle(
                fontSize: 13,
                color: palette.muted,
                height: 1.5,
              ),
            ),
            const SizedBox(height: 14),
            TextField(
              key: const ValueKey<String>('manual-ip-input'),
              controller: _ipController,
              autofocus: true,
              onChanged: (_) {
                if (_error != null) setState(() => _error = null);
              },
              onSubmitted: (_) => _submit(),
              decoration: flInputDecoration(
                context,
                labelText: '局域网 IPv4 地址',
                hintText: '例如 192.168.1.100',
                prefixIcon: const Icon(Icons.computer_rounded, size: 18),
              ),
            ),
            const SizedBox(height: 12),
            TextFormField(
              key: _portField,
              controller: _portController,
              validator: (text) {
                final value = text?.trim() ?? '';
                if (value.isEmpty) return null;
                final port = int.tryParse(value);
                return port == null || port < 1032 || port > 65514
                    ? '请输入 1032 至 65514 之间的端口'
                    : null;
              },
              keyboardType: TextInputType.number,
              onFieldSubmitted: (_) => _submit(),
              decoration: flInputDecoration(
                context,
                labelText: '基准端口（留空自动发现）',
                hintText: '默认 47989',
                prefixIcon: const Icon(Icons.numbers_rounded, size: 18),
              ),
            ),
          ],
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

class _RenameHostDialog extends StatefulWidget {
  const _RenameHostDialog({required this.initialName});
  final String initialName;

  @override
  State<_RenameHostDialog> createState() => _RenameHostDialogState();
}

class _RenameHostDialogState extends State<_RenameHostDialog> {
  late final _nameController = TextEditingController(text: widget.initialName);
  String? _error;

  @override
  void dispose() {
    _nameController.dispose();
    super.dispose();
  }

  void _submit() {
    final value = _nameController.text.trim();
    if (value.isEmpty || value.length > 64) {
      setState(() => _error = '请输入 1 至 64 个字符的设备备注名。');
      return;
    }
    Navigator.pop(context, value);
  }

  @override
  Widget build(BuildContext context) {
    final palette = FlPalette.of(context);
    return FlModalDialog(
      icon: Icons.edit_rounded,
      title: '重命名设备备注',
      subtitle: '仅保存在本机控制端列表，便于区分多台电脑',
      maxWidth: 420,
      actions: [
        OutlinedButton(
          onPressed: () => Navigator.pop(context),
          child: const Text('取消'),
        ),
        FilledButton(
          onPressed: _submit,
          child: const Text('保存名称'),
        ),
      ],
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          TextField(
            controller: _nameController,
            autofocus: true,
            maxLength: 64,
            onSubmitted: (_) => _submit(),
            decoration: flInputDecoration(
              context,
              labelText: '设备备注名',
              hintText: '例如 工作室台式机',
            ),
          ),
          if (_error != null) ...[
            const SizedBox(height: 6),
            Text(
              _error!,
              style: TextStyle(color: palette.danger, fontSize: 12.5),
            ),
          ],
        ],
      ),
    );
  }
}
