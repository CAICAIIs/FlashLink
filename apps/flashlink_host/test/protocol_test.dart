import 'dart:convert';

import 'package:flashlink_host/protocol.dart';
import 'package:flashlink_host/stream_resolution.dart';
import 'package:flutter_test/flutter_test.dart';

const Map<String, Object?> _welcomeJson = <String, Object?>{
  'type': 'welcome',
  'protocol': 1,
  'snapshot': <String, Object?>{
    'host_name': 'DESKTOP-1',
    'host_version': '0.4.0',
    'engine': <String, Object?>{
      'state': 'online',
      'title': '已就绪',
      'details': '等待连接',
    },
    'address': '192.168.1.5',
    'port': 47989,
    'wan': <String, Object?>{
      'registration': 'coordinator_unavailable',
      'connected': 1,
      'relayed': 1,
      'connecting': 0,
      'mapping': 'unavailable',
    },
    'consent': <String, Object?>{
      'id': 'pair-1',
      'name': 'Pixel',
      'address': '192.168.1.9',
      'code': '482913',
    },
    'privacy': <String, Object?>{
      'control': 'disable',
      'active': true,
      'message': '防窥已开启',
    },
    'gamepad': <String, Object?>{
      'control': 'install',
      'message': '未安装虚拟手柄驱动。',
    },
    'devices': <Object?>[
      <String, Object?>{'id': 'dev-1', 'name': 'Pixel', 'enabled': true},
    ],
    'update': <String, Object?>{
      'state': 'downloading',
      'text': '正在下载更新',
      'progress': <String, Object?>{'done': 50, 'total': 200},
      'offer': <String, Object?>{
        'from': '0.4.0',
        'version': '0.5.0',
        'notes': '修复若干问题',
      },
    },
    'firewall_available': true,
    'firewall_busy': false,
    'report_busy': true,
  },
};

void main() {
  test('privacy setup is separate from permission to enable privacy', () {
    final setup = PrivacyInfo.fromJson(<String, Object?>{
      'control': 'install',
      'active': false,
      'can_enable': false,
      'message': '请准备防窥组件',
      'condition': '已收到防窥心跳',
    });
    expect(setup.control, PrivacyControl.install);
    expect(setup.canEnable, isFalse);
    expect(setup.busy, isFalse);
    expect(setup.message, '请准备防窥组件');
    expect(setup.condition, '已收到防窥心跳');
  });

  test('welcome decodes the full snapshot', () {
    final message = ServerMessage.decode(jsonEncode(_welcomeJson));
    expect(message, isA<WelcomeMessage>());
    final welcome = message as WelcomeMessage;
    expect(welcome.protocol, 1);
    final snapshot = welcome.snapshot;
    expect(snapshot.hostName, 'DESKTOP-1');
    expect(snapshot.hostVersion, '0.4.0');
    expect(snapshot.engine.state, EngineState.online);
    expect(snapshot.engine.title, '已就绪');
    expect(snapshot.endpoint, '192.168.1.5:47989');
    expect(snapshot.wan?.registration, 'coordinator_unavailable');
    expect(snapshot.wan?.connected, 1);
    expect(snapshot.wan?.relayed, 1);
    expect(snapshot.wan?.mapping, 'unavailable');
    expect(snapshot.consent?.code, '482913');
    expect(snapshot.privacy.control, PrivacyControl.disable);
    expect(snapshot.privacy.active, isTrue);
    expect(snapshot.gamepad.control, GamepadControl.install);
    expect(snapshot.gamepad.canInstall, isTrue);
    expect(snapshot.gamepad.message, '未安装虚拟手柄驱动。');
    expect(snapshot.devices, hasLength(1));
    expect(snapshot.devices!.single.id, 'dev-1');
    expect(snapshot.update.state, UpdateState.downloading);
    expect(snapshot.update.progress?.fraction, .25);
    expect(snapshot.update.offer?.version, '0.5.0');
    expect(snapshot.firewallAvailable, isTrue);
    expect(snapshot.reportBusy, isTrue);
  });

  test('snapshot nullables and defaults are tolerated', () {
    final snapshot = Snapshot.fromJson(<String, Object?>{
      'host_name': 'PC',
      'host_version': '1.0',
      'engine': <String, Object?>{'state': 'unknown', 'title': '', 'details': ''},
      'address': null,
      'port': null,
      'consent': null,
      'privacy': <String, Object?>{'control': 'busy', 'active': false, 'message': ''},
      'devices': null,
      'update': <String, Object?>{'state': 'idle', 'text': '', 'progress': null, 'offer': null},
      'firewall_available': false,
      'firewall_busy': false,
      'report_busy': false,
    });
    expect(snapshot.endpoint, isNull);
    expect(snapshot.consent, isNull);
    expect(snapshot.devices, isNull);
    expect(snapshot.wan, isNull);
    expect(snapshot.engine.state, EngineState.starting);
    expect(snapshot.privacy.control, PrivacyControl.busy);
    expect(snapshot.privacy.canEnable, isTrue);
    expect(snapshot.privacy.condition, isNull);
    final conditioned = PrivacyInfo.fromJson(const <String, Object?>{
      'control': 'enable',
      'active': false,
      'message': '当前会话暂不支持防窥模式。',
      'can_enable': false,
      'condition': '当前仅连接了不支持防窥心跳的设备（如 Windows 控制端）。',
    });
    expect(conditioned.canEnable, isFalse);
    expect(conditioned.condition, '当前仅连接了不支持防窥心跳的设备（如 Windows 控制端）。');
    expect(snapshot.gamepad.control, GamepadControl.busy);
    expect(snapshot.gamepad.canInstall, isFalse);
    expect(snapshot.update.progress, isNull);
    expect(snapshot.update.offer, isNull);
  });

  test('an empty snapshot stays usable', () {
    final snapshot = Snapshot.fromJson(const <String, Object?>{});
    expect(snapshot.hostName, '');
    expect(snapshot.engine.state, EngineState.starting);
    expect(snapshot.privacy.control, PrivacyControl.enable);
    expect(snapshot.update.state, UpdateState.idle);
    expect(snapshot.devices, isNull);
  });

  test('every server message type decodes', () {
    const snapshot = <String, Object?>{};
    final cases = <String, Matcher>{
      jsonEncode(<String, Object?>{'type': 'snapshot', 'snapshot': snapshot}):
          isA<SnapshotMessage>(),
      jsonEncode(<String, Object?>{'type': 'devices', 'devices': <Object?>[]}):
          isA<DevicesMessage>(),
      jsonEncode(<String, Object?>{
        'type': 'logs',
        'text': 'a\nb',
        'truncated': true,
      }): isA<LogsMessage>(),
      jsonEncode(<String, Object?>{'type': 'licenses', 'text': 'GPL-3.0'}):
          isA<LicensesMessage>(),
      jsonEncode(<String, Object?>{
        'type': 'report_result',
        'ok': true,
        'message': 'report.zip',
      }): isA<ReportResultMessage>(),
      jsonEncode(<String, Object?>{
        'type': 'firewall_result',
        'message': '已放行',
      }): isA<FirewallResultMessage>(),
      jsonEncode(<String, Object?>{
        'type': 'update_offer',
        'from': '0.4.0',
        'version': '0.5.0',
        'notes': 'notes',
      }): isA<UpdateOfferMessage>(),
      jsonEncode(<String, Object?>{'type': 'update_notice', 'message': '已下载'}):
          isA<UpdateNoticeMessage>(),
      jsonEncode(<String, Object?>{'type': 'navigate', 'page': 'devices'}):
          isA<NavigateMessage>(),
      jsonEncode(<String, Object?>{'type': 'error', 'code': 'logs', 'message': 'x'}):
          isA<ErrorMessage>(),
      '{"type":"show_window"}': isA<ShowWindowMessage>(),
      '{"type":"hide_window"}': isA<HideWindowMessage>(),
      '{"type":"quit"}': isA<QuitMessage>(),
    };
    for (final entry in cases.entries) {
      expect(ServerMessage.decode(entry.key), entry.value,
          reason: entry.key);
    }

    final logs = ServerMessage.decode(
        '{"type":"logs","text":"a\\nb","truncated":true}') as LogsMessage;
    expect(logs.text, 'a\nb');
    expect(logs.truncated, isTrue);

    final devices = ServerMessage.decode(
            '{"type":"devices","devices":[{"id":"d","name":"n","enabled":false}]}')
        as DevicesMessage;
    expect(devices.devices.single.enabled, isFalse);

    expect(
      (ServerMessage.decode('{"type":"navigate","page":"update"}')
              as NavigateMessage)
          .page,
      HostPage.update,
    );
    expect(
      (ServerMessage.decode('{"type":"navigate","page":"unknown"}')
              as NavigateMessage)
          .page,
      HostPage.console,
    );
  });

  test('every error code round-trips', () {
    for (final code in <String>[
      'devices',
      'not_ready',
      'stale_consent',
      'logs',
      'restore_blocked',
      'restore',
      'report',
    ]) {
      final message = ServerMessage.decode(
              '{"type":"error","code":"$code","message":"failed"}')
          as ErrorMessage;
      expect(message.code, code);
      expect(message.message, 'failed');
    }
  });

  test('malformed frames throw HostProtocolException', () {
    expect(
      () => ServerMessage.decode('not json'),
      throwsA(isA<HostProtocolException>()),
    );
    expect(
      () => ServerMessage.decode('[1, 2, 3]'),
      throwsA(isA<HostProtocolException>()),
    );
    expect(
      () => ServerMessage.decode('{"type":"nope"}'),
      throwsA(isA<HostProtocolException>()),
    );
  });

  test('parameterless commands encode as single NDJSON lines', () {
    final commands = <(HostCommand, String)>[
      (HostCommand.requestSnapshot, 'request_snapshot'),
      (HostCommand.listDevices, 'list_devices'),
      (HostCommand.togglePrivacy, 'toggle_privacy'),
      (HostCommand.installGamepadDriver, 'install_gamepad_driver'),
      (HostCommand.restoreDisplay, 'restore_display'),
      (HostCommand.configureFirewall, 'configure_firewall'),
      (HostCommand.exportReport, 'export_report'),
      (HostCommand.requestLogs, 'request_logs'),
      (HostCommand.requestLicenses, 'request_licenses'),
      (HostCommand.checkUpdate, 'check_update'),
      (HostCommand.restartEngine, 'restart_engine'),
      (HostCommand.stopEngine, 'stop_engine'),
      (HostCommand.quitHost, 'quit_host'),
    ];
    for (final (command, type) in commands) {
      expect(command.toJson(), <String, Object?>{'type': type});
      expect(command.encode(), '{"type":"$type"}\n');
    }
  });

  test('parameterised commands encode snake_case fields', () {
    expect(HostCommand.hello('abc123').toJson(), <String, Object?>{
      'type': 'hello',
      'token': 'abc123',
      'protocol': 1,
    });
    expect(HostCommand.hello('abc123').encode(),
        '{"type":"hello","token":"abc123","protocol":1}\n');
    expect(HostCommand.revokeDevice('dev-1').encode(),
        '{"type":"revoke_device","id":"dev-1"}\n');
    expect(HostCommand.respondConsent('pair-1', true).encode(),
        '{"type":"respond_consent","id":"pair-1","allow":true}\n');
    expect(HostCommand.respondConsent('pair-1', false).toJson(),
        <String, Object?>{
          'type': 'respond_consent',
          'id': 'pair-1',
          'allow': false,
        });
    expect(HostCommand.respondUpdate(false).encode(),
        '{"type":"respond_update","accept":false}\n');
    expect(HostCommand.windowVisibility(true).encode(),
        '{"type":"window_visibility","visible":true}\n');
  });

  test('fraction clamps and ignores unknown totals', () {
    expect(const UpdateProgress(done: 0, total: 0).fraction, isNull);
    expect(const UpdateProgress(done: 5, total: 10).fraction, .5);
    expect(const UpdateProgress(done: 20, total: 10).fraction, 1);
  });

  test('windows client snapshot and WAN pairing commands encode/decode', () {
    final snap = Snapshot.fromJson(<String, Object?>{
      'host_name': 'LAPTOP-1',
      'host_version': '1.2.0',
      'host_enabled': false,
      'wan_pair': <String, Object?>{
        'code': 'AB34-CD56',
        'expires_in_secs': 95,
        'status': '等待控制端输入配对码…',
      },
      'client': <String, Object?>{
        'device_name': 'FlashLink Windows LAPTOP-1',
        'scanning': true,
        'discovered': <Object?>[
          <String, Object?>{
            'id': 'aa',
            'name': 'Home-PC',
            'address': '192.168.1.20',
            'port': 47989,
            'paired': false,
          },
        ],
        'paired': <Object?>[
          <String, Object?>{
            'id': 'bb',
            'name': 'Office-PC',
            'address': '10.0.0.5',
            'port': 47989,
            'last_route': '跨网 P2P 直连',
            'online_lan': false,
          },
        ],
        'session': <String, Object?>{
          'phase': 'failed',
          'host_id': 'bb',
          'host_name': 'Office-PC',
          'route': '跨网 P2P 直连',
          'stage': '连接未完成',
          'failure_category': 'direct_connect_failed',
          'error_message': 'NAT 打洞失败',
          'diagnostic': 'stun_mapping_changed',
        },
      },
    });
    expect(snap.hostEnabled, isFalse);
    expect(snap.wanPair?.code, 'AB34-CD56');
    expect(snap.wanPair?.expiresInSecs, 95);
    expect(snap.client?.scanning, isTrue);
    expect(snap.client?.discovered.single.name, 'Home-PC');
    expect(snap.client?.paired.single.lastRoute, '跨网 P2P 直连');
    expect(snap.client?.session.failureCategory, FailureCategory.directConnectFailed);
    expect(snap.client?.session.actualPath, isNull);
    expect(snap.client?.session.transport, isNull);

    final relayed = ClientSessionInfo.fromJson(<String, Object?>{
      'phase': 'streaming',
      'actual_path': 'personal_turn',
      'transport': 'quic-v2',
    });
    expect(relayed.actualPath, 'personal_turn');
    expect(relayed.transport, 'quic-v2');

    expect(HostCommand.setHostEnabled(false).encode(),
        '{"type":"set_host_enabled","enabled":false}\n');
    expect(HostCommand.generateWanPairCode.encode(),
        '{"type":"generate_wan_pair_code"}\n');
    expect(HostCommand.clientPairWanCode('AB34-CD56').encode(),
        '{"type":"client_pair_wan_code","code":"AB34-CD56"}\n');
    expect(HostCommand.clientConnectPaired('bb').encode(),
        '{"type":"client_connect_paired","id":"bb"}\n');

    final withTurn = Snapshot.fromJson(<String, Object?>{
      'client': <String, Object?>{
        'turn': <String, Object?>{
          'configured': true,
          'address': 'turn.example.org:3478',
          'username': 'alice',
          'enabled': true,
          'relay_only': false,
        },
        'stream_settings': <String, Object?>{
          'width': 2560,
          'height': 1440,
          'fps': 120,
          'bitrate_kbps': 25000,
          'relay_bitrate_kbps': 8000,
          'capture_system_keys': false,
          'compatibility_mode': true,
        },
      },
    });
    expect(withTurn.client?.turn.configured, isTrue);
    expect(withTurn.client?.turn.address, 'turn.example.org:3478');
    expect(withTurn.client?.turn.enabled, isTrue);
    expect(withTurn.client?.turn.relayOnly, isFalse);
    expect(withTurn.client?.streamSettings.width, 2560);
    expect(withTurn.client?.streamSettings.compatibilityMode, isTrue);
    expect(ClientStreamSettings.fromJson({}).compatibilityMode, isFalse);
    expect(withTurn.client?.streamSettings.resolutionMode,
        StreamResolutionMode.fixed);
    expect(ClientStreamSettings.fromJson({}).resolutionMode,
        StreamResolutionMode.auto);
    for (final mode in ['fixed', 'smooth', 'hd', 'ultra']) {
      final settings = ClientStreamSettings.fromJson({
        'resolution_mode': mode,
        'width': 1920,
        'height': 1080,
      });
      expect(settings.resolutionMode, StreamResolutionMode.fixed);
    }
    expect(withTurn.client?.streamSettings.fps, 120);
    expect(withTurn.client?.streamSettings.relayBitrateKbps, 8000);
    expect(withTurn.client?.streamSettings.captureSystemKeys, isFalse);

    expect(
      HostCommand.clientSavePersonalTurn(
        address: 'turn.example.org:3478',
        username: 'alice',
        password: 'pw',
        enabled: true,
        relayOnly: false,
      ).encode(),
      '{"type":"client_save_personal_turn","address":"turn.example.org:3478","username":"alice","password":"pw","enabled":true,"relay_only":false}\n',
    );
    expect(
      HostCommand.clientClearPersonalTurn.encode(),
      '{"type":"client_clear_personal_turn"}\n',
    );
    expect(
      HostCommand.clientSaveStreamSettings(
        const ClientStreamSettings(
          width: 1920,
          height: 1080,
          fps: 60,
          bitrateKbps: 15000,
          relayBitrateKbps: 6000,
          captureSystemKeys: true,
          startFullscreen: true,
          showStatsHud: true,
          scaleMode: 'fill',
          compatibilityMode: true,
        ),
      ).encode(),
      '{"type":"client_save_stream_settings","width":1920,"height":1080,"resolution_mode":"auto","fps":60,"bitrate_kbps":15000,"relay_bitrate_kbps":6000,"capture_system_keys":true,"start_fullscreen":true,"show_stats_hud":true,"scale_mode":"fill","compatibility_mode":true}\n',
    );
    expect(
      HostCommand.clientRenamePaired('host-1', '工作室台式机').encode(),
      '{"type":"client_rename_paired","id":"host-1","name":"工作室台式机"}\n',
    );
    expect(
      HostCommand.clientFocusPlayer.encode(),
      '{"type":"client_focus_player"}\n',
    );
    expect(
      HostCommand.clientSetAppearance(accent: 'blue', dark: true).encode(),
      '{"type":"client_set_appearance","accent":"blue","dark":true}\n',
    );
  });
}
