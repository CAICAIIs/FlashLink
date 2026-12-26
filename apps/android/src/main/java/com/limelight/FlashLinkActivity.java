// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;

import io.flutter.embedding.android.FlutterActivity;
import io.flutter.embedding.engine.FlutterEngine;
import io.flutter.plugin.common.MethodChannel;

import java.net.URI;
import java.net.URISyntaxException;
import java.util.Collections;
import java.util.UUID;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** Flutter owns discovery and selection; the native session pairs and opens the advertised PC. */
public final class FlashLinkActivity extends FlutterActivity {
    static final String HOST = "dev.flashlink.host";
    static final String PORT = "dev.flashlink.port";
    static final String ID = "dev.flashlink.peerId";
    static final String NAME = "dev.flashlink.peerName";
    static final String PAIR_CODE_MODE = "dev.flashlink.pairCodeMode";
    static final String ROUTE_INTERFACE = "dev.flashlink.routeInterface";
    static final String ROUTE_LOCAL = "dev.flashlink.routeLocal";
    static final String ROUTE_HOTSPOT = "dev.flashlink.routeHotspot";
    private static final int PLAYER_REQUEST = 43;
    private static final String SAVED_ATTEMPT = "dev.flashlink.attempt";
    private static final String SAVED_PROCESS = "dev.flashlink.process";
    private static final String PROCESS_TOKEN = UUID.randomUUID().toString();
    private MethodChannel.Result pendingLaunch;
    private long attemptId;
    private FlashLinkUpdates updates;
    private static final ExecutorService COVER_DOWNLOADS = Executors.newFixedThreadPool(2);
    private volatile boolean coverForeground;

    private static native void releaseRecoveredAttempt(long id);

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        if (savedInstanceState != null && PROCESS_TOKEN.equals(savedInstanceState.getString(SAVED_PROCESS))) {
            attemptId = savedInstanceState.getLong(SAVED_ATTEMPT);
        }
        super.onCreate(savedInstanceState);
        FlashLinkWanRoute.cleanupAbandoned(this);
        updates = new FlashLinkUpdates(this, savedInstanceState);
    }

    @Override
    protected void onSaveInstanceState(Bundle state) {
        super.onSaveInstanceState(state);
        state.putLong(SAVED_ATTEMPT, attemptId);
        state.putString(SAVED_PROCESS, PROCESS_TOKEN);
        updates.save(state);
    }

    boolean playerOpen() { return attemptId != 0; }

    static void putRequest(Intent intent, long request) {
        intent.putExtra(SAVED_ATTEMPT, request).putExtra(SAVED_PROCESS, PROCESS_TOKEN);
    }

    static long requestOf(Intent intent) {
        // Native request numbers are process-local. Never adopt a restored
        // Intent from a dead process, even if its number has been reused.
        return PROCESS_TOKEN.equals(intent.getStringExtra(SAVED_PROCESS))
                ? intent.getLongExtra(SAVED_ATTEMPT, 0) : 0;
    }

    @Override public void onPostResume() {
        super.onPostResume();
        coverForeground = true;
        updates.onResume();
    }

    @Override protected void onPause() {
        coverForeground = false;
        updates.onPause();
        super.onPause();
    }

    @Override protected void onDestroy() {
        updates.destroy();
        super.onDestroy();
    }

    @Override
    public void configureFlutterEngine(FlutterEngine engine) {
        super.configureFlutterEngine(engine);
        MethodChannel channel = new MethodChannel(
                engine.getDartExecutor().getBinaryMessenger(), "dev.flashlink/player");
        FlashLinkWallpapers wallpapers = new FlashLinkWallpapers(this);
        channel.setMethodCallHandler((call, result) -> {
            if (call.method.equals("loadPairedCovers") || call.method.equals("refreshDeviceCover")) {
                boolean load = call.method.equals("loadPairedCovers");
                String id = call.argument("id");
                String host = call.argument("host");
                String name = call.argument("name");
                Runnable task = () -> {
                    try {
                        Object value = load ? wallpapers.load() : wallpapers.refresh(id, host, name, () -> coverForeground);
                        runOnUiThread(() -> result.success(value));
                    } catch (Exception e) {
                        runOnUiThread(() -> result.error("cover_unavailable", "设备封面暂时不可用。", null));
                    }
                };
                if (load) new Thread(task, "FlashLink paired devices").start();
                else COVER_DOWNLOADS.execute(task);
                return;
            }
            if (call.method.equals("getAccent")) {
                result.success(FlashLinkDesign.accentKey(this));
                return;
            }
            if (call.method.equals("setAccent")) {
                FlashLinkDesign.setAccent(this, (String) call.arguments);
                result.success(null);
                return;
            }
            if (call.method.equals("appVersion")) {
                result.success(updates.version());
                return;
            }
            if (call.method.equals("icpFilingNumber")) {
                result.success(FlashLinkAndroidRelease.PACKAGE.equals(getPackageName())
                        ? "赣ICP备2026034769号-1A" : null);
                return;
            }
            if (call.method.equals("openIcpFiling")) {
                try {
                    startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse("https://beian.miit.gov.cn/")));
                    result.success(null);
                } catch (ActivityNotFoundException | SecurityException e) {
                    result.error("browser_unavailable", "无法打开浏览器，请访问 beian.miit.gov.cn 查询备案。", null);
                }
                return;
            }
            if (call.method.equals("checkUpdates")) {
                updates.check(true);
                result.success(null);
                return;
            }
            if (call.method.equals("discover")) {
                String address = call.argument("address");
                new Thread(() -> {
                    try {
                        java.util.List<java.util.Map<String, String>> devices = FlashLinkDiscovery.scan(this, address);
                        runOnUiThread(() -> result.success(devices));
                    } catch (IllegalArgumentException e) {
                        runOnUiThread(() -> result.error("invalid_address", "请输入同一局域网内电脑的 IPv4 地址。", null));
                    } catch (Exception e) {
                        runOnUiThread(() -> result.error("discovery_failed", "无法搜索附近电脑，请检查局域网连接。", null));
                    }
                }, "FlashLink LAN discovery").start();
                return;
            }
            if (call.method.equals("wanSettings")) {
                String id = call.argument("id");
                if (attemptId != 0 || id == null || !id.matches("[a-f0-9]{64}")) {
                    result.error("unavailable", "请先选择一台已配对的电脑。", null);
                    return;
                }
                FlashLinkWanSettings.show(this, id);
                result.success(null);
                return;
            }
            if (call.method.equals("settings")) {
                if (attemptId != 0) {
                    result.error("busy", "Close the player before changing settings.", null);
                    return;
                }
                try {
                    startActivity(new Intent(this, FlashLinkStreamSettings.class));
                    result.success(null);
                } catch (ActivityNotFoundException e) {
                    result.error("settings_failed", e.getMessage(), null);
                }
                return;
            }
            if (call.method.equals("launchPairCode")) {
                if (attemptId != 0) {
                    result.error("busy", "A Moonlight session is already open.", null);
                    return;
                }
                if (!FlashLinkWanRoute.hasLegacyBridge(this)) {
                    result.error("launch_failed", FlashLinkWanRoute.PAIRING_UNAVAILABLE, null);
                    return;
                }
                String pairCode = call.argument("pairCode");
                Number attempt = call.argument("attemptId");
                try {
                    if (attempt == null || attempt.longValue() <= 0 || pairCode == null
                            || !FlashLinkSession.stagePairCode(attempt.longValue(), pairCode)) {
                        throw new IllegalArgumentException("配对码格式无效，请输入电脑端显示的 8 位配对码。");
                    }
                    Intent intent = new Intent(this, FlashLinkSessionActivity.class);
                    intent.putExtra(PAIR_CODE_MODE, true);
                    pendingLaunch = result;
                    attemptId = attempt.longValue();
                    putRequest(intent, attemptId);
                    startActivityForResult(intent, PLAYER_REQUEST);
                } catch (IllegalArgumentException | ActivityNotFoundException e) {
                    pendingLaunch = null;
                    attemptId = 0;
                    result.error("launch_failed", e.getMessage(), null);
                    return;
                }
                channel.invokeMethod("opened", Collections.singletonMap("attemptId", attempt));
                return;
            }
            if (!call.method.equals("launch")) {
                result.notImplemented();
                return;
            }
            if (attemptId != 0) {
                result.error("busy", "A Moonlight session is already open.", null);
                return;
            }
            String host = call.argument("host");
            String id = call.argument("id");
            String name = call.argument("name");
            Number attempt = call.argument("attemptId");
            try {
                if (host == null || attempt == null || attempt.longValue() <= 0 ||
                        id == null || !id.matches("[a-f0-9]{64}") || name == null || name.isEmpty()) {
                    throw new IllegalArgumentException("请选择已发现的 FlashLink 电脑。");
                }
                URI address = parseAddress(host);
                Intent intent = new Intent(this, FlashLinkSessionActivity.class);
                intent.putExtra(HOST, address.getHost());
                intent.putExtra(ID, id);
                intent.putExtra(NAME, name);
                intent.putExtra(PORT, address.getPort() < 0 ? 47989 : address.getPort());
                FlashLinkHotspot.LocalRoute route = FlashLinkDiscovery.routeFor(id, address.getHost());
                if (route != null) {
                    intent.putExtra(ROUTE_INTERFACE, route.interfaceName);
                    intent.putExtra(ROUTE_LOCAL, route.localAddress);
                    intent.putExtra(ROUTE_HOTSPOT, route.hotspot);
                }
                pendingLaunch = result;
                attemptId = attempt.longValue();
                putRequest(intent, attemptId);
                startActivityForResult(intent, PLAYER_REQUEST);
            } catch (IllegalArgumentException | ActivityNotFoundException e) {
                pendingLaunch = null;
                attemptId = 0;
                result.error("launch_failed", e.getMessage(), null);
                return;
            }
            channel.invokeMethod("opened", Collections.singletonMap("attemptId", attempt));
        });
    }

    static URI parseAddress(String host) {
        String value = host.trim();
        if (value.indexOf(':') != value.lastIndexOf(':') && !value.startsWith("[")) {
            value = "[" + value + "]";
        }
        try {
            URI uri = new URI("moonlight://" + value);
            if (uri.getHost() != null && uri.getRawUserInfo() == null
                    && uri.getRawPath().isEmpty() && uri.getRawQuery() == null
                    && uri.getRawFragment() == null && uri.getPort() != 0
                    && uri.getPort() <= 65535 && !value.endsWith(":")) {
                return uri;
            }
        } catch (URISyntaxException ignored) {
            // Return the same actionable message for invalid hostnames and invalid ports.
        }
        throw new IllegalArgumentException("电脑返回的地址无效，请刷新设备列表。");
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == FlashLinkUpdates.ALLOW_SOURCE) {
            updates.permissionResult();
            return;
        }
        if (requestCode != PLAYER_REQUEST || attemptId == 0) {
            return;
        }
        long returnedAttempt = attemptId;
        MethodChannel.Result result = pendingLaunch;
        attemptId = 0;
        pendingLaunch = null;
        if (result != null) {
            result.success(null);
        } else {
            // A recreated Flutter engine no longer owns the original method call.
            System.loadLibrary("flashlink_client");
            releaseRecoveredAttempt(returnedAttempt);
        }
    }
}
