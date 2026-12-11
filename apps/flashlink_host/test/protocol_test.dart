import 'dart:convert';

import 'package:flashlink_host/protocol.dart';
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
}
