import 'package:flutter/services.dart';

final class NearbyDevice {
  const NearbyDevice(
      {required this.id, required this.name, required this.host});
  final String id;
  final String name;
  final String host;

  factory NearbyDevice.fromMap(Map<dynamic, dynamic> row) {
    final id = row['id'];
    final name = row['name'];
    final host = row['host'];
    if (id is! String ||
        id.isEmpty ||
        name is! String ||
        name.trim().isEmpty ||
        host is! String ||
        host.isEmpty) {
      throw const FormatException('Invalid discovery entry');
    }
    return NearbyDevice(id: id, name: name.trim(), host: host);
  }
}

/// Files in Android's private cache, owned by the native pairing record.
final class PairedDeviceCover {
  const PairedDeviceCover(this.device, {this.posterPath, this.motionPath});
  final NearbyDevice device;
  final String? posterPath, motionPath;

  factory PairedDeviceCover.fromMap(Map<dynamic, dynamic> row) =>
      PairedDeviceCover(NearbyDevice.fromMap(row),
          posterPath: row['posterPath'] as String?,
          motionPath: row['motionPath'] as String?);
}

abstract interface class Player {
  Future<List<NearbyDevice>> discover({String? address});
  Future<List<PairedDeviceCover>> loadPairedCovers();
  Future<PairedDeviceCover?> refreshDeviceCover(NearbyDevice device);
  Future<void> launch(String host, String name, String deviceId, int attemptId,
      VoidCallback onOpened);
  Future<void> launchPairCode(
      String pairCode, int attemptId, VoidCallback onOpened);
  Future<void> openSettings();
  Future<void> openWanSettings(String deviceId);
}

/// The native launch result completes when the embedded activity returns.
final class AndroidPlayer implements Player {
  AndroidPlayer([this.channel = const MethodChannel('dev.flashlink/player')]);
  final MethodChannel channel;

  @override
  Future<List<NearbyDevice>> discover({String? address}) async {
    final rows = await channel.invokeListMethod<Object?>(
        'discover', address == null ? null : {'address': address});
    if (rows == null) throw const FormatException('Missing discovery result');
    return [for (final row in rows) NearbyDevice.fromMap(row as Map)];
  }

  @override
  Future<List<PairedDeviceCover>> loadPairedCovers() async {
    final rows = await channel.invokeListMethod<Object?>('loadPairedCovers');
    if (rows == null) throw const FormatException('Missing paired devices');
    return [for (final row in rows) PairedDeviceCover.fromMap(row as Map)];
  }

  @override
  Future<PairedDeviceCover?> refreshDeviceCover(NearbyDevice device) async {
    final row = await channel.invokeMapMethod<Object?, Object?>(
        'refreshDeviceCover',
        {'id': device.id, 'host': device.host, 'name': device.name});
    return row == null ? null : PairedDeviceCover.fromMap(row);
  }

  @override
  Future<void> openSettings() => channel.invokeMethod<void>('settings');

  @override
  Future<void> openWanSettings(String deviceId) =>
      channel.invokeMethod<void>('wanSettings', {'id': deviceId});

  @override
  Future<void> launch(String host, String name, String deviceId, int attemptId,
      VoidCallback onOpened) async {
    channel.setMethodCallHandler((call) async {
      final arguments = call.arguments;
      if (call.method == 'opened' &&
          arguments is Map &&
          arguments['attemptId'] == attemptId) {
        onOpened();
      }
    });
    try {
      await channel.invokeMethod<void>('launch',
          {'host': host, 'name': name, 'id': deviceId, 'attemptId': attemptId});
    } finally {
      channel.setMethodCallHandler(null);
    }
  }

  @override
  Future<void> launchPairCode(
      String pairCode, int attemptId, VoidCallback onOpened) async {
    channel.setMethodCallHandler((call) async {
      final arguments = call.arguments;
      if (call.method == 'opened' &&
          arguments is Map &&
          arguments['attemptId'] == attemptId) {
        onOpened();
      }
    });
    try {
      await channel.invokeMethod<void>(
          'launchPairCode', {'pairCode': pairCode, 'attemptId': attemptId});
    } finally {
      channel.setMethodCallHandler(null);
    }
  }
}
