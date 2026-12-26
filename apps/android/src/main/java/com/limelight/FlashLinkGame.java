// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Intent;
import android.content.SharedPreferences;
import android.content.res.Configuration;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.SystemClock;
import android.preference.PreferenceManager;
import android.util.Log;
import android.view.Gravity;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.SurfaceHolder;
import android.view.View;
import android.widget.FrameLayout;
import android.widget.Toast;

import com.limelight.binding.audio.AndroidAudioRenderer;
import com.limelight.nvstream.NvConnection;
import com.limelight.nvstream.StreamConfiguration;
import com.limelight.nvstream.input.KeyboardPacket;
import com.limelight.nvstream.jni.MoonBridge;
import com.limelight.preferences.PreferenceConfiguration;

import java.util.HashMap;
import java.util.Map;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;
import java.util.function.Consumer;

/** Thin shell around Moonlight's real Activity and its native callbacks. */
public final class FlashLinkGame extends Game {
    static final String ATTEMPT = "dev.flashlink.playerAttempt";
    static final String INTERRUPTED_AT = "dev.flashlink.interruptedAt";
    static final String RELAY_REASON = "dev.flashlink.relayReason";
    static final String WAN_BRIDGE = "dev.flashlink.wanBridge";
    static final String PUBLIC_DIRECT = "dev.flashlink.publicDirect";
    static final String UNUSED_RELAY = "dev.flashlink.unusedRelay";
    static final int NETWORK_LOST = RESULT_FIRST_USER + 1;
    static final int EXPIRED = RESULT_FIRST_USER + 2;
    static final int STREAM_FAILED = RESULT_FIRST_USER + 3;
    static final int RETRY_WITH_ICE = RESULT_FIRST_USER + 4;
    static final int RETRY_WITH_RELAY = RESULT_FIRST_USER + 5;
    static final String ERROR_TITLE = "dev.flashlink.errorTitle";
    static final String ERROR_DETAIL = "dev.flashlink.errorDetail";
    static final String LOG = "FlashLinkSession";
    private static final String SHOW_STATUS = "flashlink_stream_status";
    private static final String DIRECT_CURSOR = "flashlink_direct_cursor";
    private static final String LOCK_ON_PRIVACY_EXIT = "flashlink_lock_on_privacy_exit";
    private final Handler timer = new Handler();
    private final Runnable expire = this::expirePlayback;
    private final Runnable tunnelCheck = this::checkPlaybackTunnel;
    private boolean manualExit;
    private long requestId, attemptId;
    private long presentedAt;
    private long recoveryDeadline;
    private long interruptedAt;
    private final FlashLinkReconnect.PlaybackLoss playbackLoss = new FlashLinkReconnect.PlaybackLoss();
    private final FlashLinkReconnect.RelayHealth relayHealth = new FlashLinkReconnect.RelayHealth();
    private boolean degradedDirect;
    private FlashLinkPlaybackReport playback;
    private long startedAt;
    private boolean stoppingPlayback;
    private boolean returningResult;
    private boolean foreground;
    private FlashLinkConnectionScreen connectingScreen;
    private String startupDiagnostic;
    private FlashLinkStreamTools tools;
    private FlashLinkVirtualKeyboard virtualKeyboard;
    private FlashLinkStreamStatus streamStatus;
    private boolean poorConnection;
    private boolean desktopRestricted;
    private FlashLinkStreamTouch streamTouch;
    private final SharedPreferences.OnSharedPreferenceChangeListener trackpadPreferenceChanged = (prefs, key) -> {
        if (key == null || FlashLinkTrackpadPreferences.KEY.equals(key)) {
            trackpadMotion.setSensitivity(FlashLinkTrackpadPreferences.read(this));
        }
    };
    private FlashLinkPrivacyLease privacyLease;
    // A delayed privacy reply must not stall the periodic audio/stream heartbeat.
    private final ExecutorService privacySender = Executors.newSingleThreadExecutor();
    private final Runnable privacyPoll = () -> {
        if (foreground && !isFinishing() && !isDestroyed() && !stoppingPlayback) privacy().poll();
    };
    private final Runnable privacyTimeout = () -> privacy().slowQuery();
    private final ExecutorService displaySender = Executors.newSingleThreadExecutor();
    private Future<?> displayTask;
    // A display list refresh can supersede another refresh, never an explicit virtual mode request.
    private Future<?> virtualMatchTask;
    private int virtualMatchToken;
    private FlashLinkPrivacyLease requestedVirtualLease;
    private FlashLinkVideoMode.Tier requestedTier;
    private final FlashLinkLiveSetting.PendingQuality pendingQuality = new FlashLinkLiveSetting.PendingQuality();
    private boolean adaptAfterPrivacy;
    private boolean adapting;
    private boolean qualityOpen;
    private int fitGeneration;
    private final Runnable displayPoll = () -> displays().poll();
    private final ExecutorService gamepadSender = Executors.newSingleThreadExecutor();
    private final ExecutorService shortcutSender = Executors.newSingleThreadExecutor();
    private FlashLinkShortcutCapture computerRecording;
    private Future<?> gamepadStatusTask;
    private FlashLinkGamepadStatus.Reply gamepadStatusReply =
            new FlashLinkGamepadStatus.Reply(FlashLinkGamepadStatus.State.UNKNOWN, "");
    private final FlashLinkDisplayControl displays = new FlashLinkDisplayControl(new FlashLinkDisplayControl.Listener() {
        @Override public void request(long token, String id) { requestDisplays(token, id); }
        @Override public void changed() { if (tools != null) tools.refreshDisplays(); }
        @Override public void selected(String name) {
            if (tools != null && tools.displaysOpen()) tools.collapse();
            notifySetting("已切换到 " + name);
            captureDisplayChanged();
        }
    });
    private final FlashLinkPrivacyControl privacy = new FlashLinkPrivacyControl(new FlashLinkPrivacyControl.Listener() {
        @Override public void send(FlashLinkPrivacyControl.Action action) { sendPrivacy(action); }
        @Override public void changed() {
            if (tools != null) tools.refreshPrivacy();
            timer.removeCallbacks(privacyPoll);
            if (!foreground || isFinishing() || isDestroyed() || stoppingPlayback) return;
            if (adaptAfterPrivacy && (privacy().state() == FlashLinkPrivacyControl.State.ON
                    || privacy().state() == FlashLinkPrivacyControl.State.OFF)) {
                adaptAfterPrivacy = false;
                captureDisplayChanged();
            }
            if (tools != null && privacy().canPoll())
                timer.postDelayed(privacyPoll, privacy().pollDelayMs());
        }
        @Override public void disconnected(FlashLinkPrivacyControl.Reply reply) {
            privacySender.shutdownNow();
            if (reply == null) notifySetting("已断开，电脑未确认本次退出设置。");
            else if (reply.state == FlashLinkPrivacyControl.State.UNAVAILABLE) notifySetting(reply.reason);
            // Only the explicit privacy leave command authorizes an immediate unlocked restore.
            // The ordinary final lease report still closes the audio session on older hosts.
            finishWithAudioReport();
        }
    });
    private AndroidAudioRenderer audioRenderer;
    private boolean mediaRequested;
    private SurfaceHolder pendingSurface;
    private Runnable startMedia;
    private FlashLinkQuality activeQuality;
    private FlashLinkQuality requestedQuality;

    private final ScheduledExecutorService settingSender = Executors.newSingleThreadScheduledExecutor();
    private final FlashLinkLiveSetting liveBitrate = newSetting(FlashLinkLiveSetting.Kind.BITRATE);
    private final FlashLinkAdaptiveBitrate adaptiveBitrate = new FlashLinkAdaptiveBitrate(liveBitrate);
    private int deferredOversizedFrame;
    private final FlashLinkLiveSetting liveFps = newSetting(FlashLinkLiveSetting.Kind.FRAME_RATE);
    private final FlashLinkLiveSetting liveSize = newSetting(FlashLinkLiveSetting.Kind.RESOLUTION);
    private final FlashLinkCursor cursor = new FlashLinkCursor(new FlashLinkCursor.Listener() {
        @Override public void send(int id, int value) {
            settingSender.execute(() -> {
                if (!MoonBridge.requestCursor(FlashLinkGame.this, id, value))
                    timer.post(() -> cursor.timeout(id));
            });
            timer.postDelayed(() -> cursor.timeout(id), 2000);
        }

        @Override public void changed(boolean failed) {
            refreshCursorUi();
            if (failed) notifySetting("电脑未确认鼠标指针设置。");
        }
    });
    private final FlashLinkResolution resolution = new FlashLinkResolution(new FlashLinkResolution.Listener() {
        @Override public boolean request(int size) {
            setDecoderResizing(true);
            if (!liveSize.set(size)) {
                setDecoderResizing(false);
                return false;
            }
            scheduleResolutionTimeout();
            return true;
        }

        @Override public void finished(int size, boolean saved) {
            setDecoderResizing(false);
            int width = size >>> 16, height = size & 0xffff;
            if (adapting) {
                adapting = false;
                if (saved && FlashLinkDisplaySettings.tier(FlashLinkGame.this) == FlashLinkVideoMode.Tier.AUTO) {
                    PreferenceConfiguration.saveStreamSize(FlashLinkGame.this, width, height);
                }
            } else if (saved) {
                PreferenceConfiguration.saveStreamSize(FlashLinkGame.this, width, height);
                // A confirmed oversized-buffer rollback has no pending user quality request.
                if (requestedQuality == null) FlashLinkDisplaySettings.keepRestoredSize(FlashLinkGame.this);
                else rememberTier();
                Log.i(LOG, "RESOLUTION_APPLIED " + width + "x" + height);
                continueQualityChange();
            } else {
                failQualityChange("电脑未能切换至所选分辨率。");
            }
            runPendingQuality();
        }

        @Override public void unconfirmed() {
            setDecoderResizing(false);
            adapting = false;
            failQualityChange("尚未确认电脑画面尺寸。");
            runPendingQuality();
        }
    });

    private void scheduleResolutionTimeout() {
        int token = resolution.generation();
        timer.postDelayed(() -> resolution.timeout(token), 6500);
    }

    private FlashLinkLiveSetting newSetting(FlashLinkLiveSetting.Kind kind) {
        boolean fps = kind == FlashLinkLiveSetting.Kind.FRAME_RATE;
        boolean size = kind == FlashLinkLiveSetting.Kind.RESOLUTION;
        return new FlashLinkLiveSetting(kind, new FlashLinkLiveSetting.Listener() {
            @Override public void send(int id, int value) {
                FlashLinkLiveSetting setting = size ? liveSize : fps ? liveFps : liveBitrate;
                if (!size && !fps && tools != null) tools.refreshQuality();
                settingSender.execute(() -> {
                    boolean queued;
                    if (size || fps) {
                        queued = frameRate.sendRequest(value, () -> size
                                ? MoonBridge.requestResolution(FlashLinkGame.this, id, value)
                                : MoonBridge.requestFrameRate(FlashLinkGame.this, id, value));
                    } else {
                        queued = MoonBridge.requestBitrate(FlashLinkGame.this, id, value);
                    }
                    if (!queued) timer.post(() -> setting.timeout(id));
                });
                timer.postDelayed(() -> setting.timeout(id), 2000);
            }

            @Override public void result(FlashLinkLiveSetting.Result result, int value) {
                if (size) {
                    resolution.response(result, value);
                    // During rollback the last visible frame can still have the old size.
                    // Ask the renderer to report another frame even if its format is unchanged.
                    if (resolution.pending() && result == FlashLinkLiveSetting.Result.APPLIED)
                        confirmNextOutputAt(value);
                } else onSettingResult(fps, result, value);
                runPendingQuality();
            }
        });
    }

    private void onSettingResult(boolean fps, FlashLinkLiveSetting.Result result, int value) {
        String label = fps ? "帧率" : "画质";
        boolean applied = result == FlashLinkLiveSetting.Result.APPLIED;
        long now = SystemClock.uptimeMillis();
        boolean temporary = !fps && adaptiveBitrate.onResult(now, result, value);
        if (!fps && playback != null) {
            playback.bitrate(SystemClock.elapsedRealtime(), temporary || adaptiveBitrate.enabled(),
                    adaptiveBitrate.ceiling(), result, value);
        }
        if (temporary) relayHealth.automaticResult(now);
        if (value > 0 && activeQuality != null) {
            if (fps) {
                // An initial query often reports 59 while the user's saved target is 60.
                if (applied || activeQuality.fps != value) updateStreamFrameRate(value, applied);
                activeQuality = new FlashLinkQuality(activeQuality.width, activeQuality.height,
                        value, activeQuality.bitrateKbps);
            } else {
                updateStreamBitrate(value, applied && !temporary);
                activeQuality = new FlashLinkQuality(activeQuality.width, activeQuality.height, activeQuality.fps, value);
            }
        }
        if (!fps && tools != null) tools.refreshQuality();
        if (temporary) {
            if (result == FlashLinkLiveSetting.Result.UNCONFIRMED) liveBitrate.automaticUnknown(now);
            Log.i(LOG, "AUTO_BITRATE_RESULT " + result + " kbps=" + value);
            if (deferredOversizedFrame != 0) {
                int size = deferredOversizedFrame;
                deferredOversizedFrame = 0;
                recoverOversizedStream(size);
            }
            return;
        }
        switch (result) {
            case APPLIED:
                Log.i(LOG, (fps ? "FPS_APPLIED " : "BITRATE_APPLIED ") + value);
                continueQualityChange();
                break;
            case REJECTED:
                failQualityChange("电脑未应用所选" + label + "。");
                break;
            case UNCONFIRMED:
                failQualityChange("尚未确认电脑当前" + label + "。");
                break;
            case CURRENT:
                break;
        }
    }

    private boolean waitingForSetting() {
        return liveBitrate.waiting() || waitingForOtherSetting();
    }

    private boolean waitingForOtherSetting() {
        return liveFps.waiting() || liveSize.waiting() || resolution.pending() || virtualMatchTask != null;
    }

    private void probeQuality() {
        liveBitrate.probe();
        liveFps.probe();
        liveSize.probe();
    }

    private void captureDisplayChanged() {
        liveBitrate.displayChanged();
        liveFps.displayChanged();
        liveSize.displayChanged();
        if (qualityOpen || requestedQuality != null || virtualMatchTask != null) return;
        pendingQuality.fit();
        probeQuality();
        runPendingQuality();
    }

    private void runPendingQuality() {
        FlashLinkLiveSetting.PendingQuality.Action action =
                pendingQuality.take(waitingForSetting() || requestedQuality != null);
        if (qualityOpen || !foreground || isFinishing() || isDestroyed() || stoppingPlayback || privacy.leaving()) return;
        if (action == FlashLinkLiveSetting.PendingQuality.Action.OPEN) openQualityDialog();
        else if (action == FlashLinkLiveSetting.PendingQuality.Action.FIT
                && liveSize.state() == FlashLinkLiveSetting.State.READY) fitVideoToDesktop();
    }

    private void notifySetting(String message) {
        if (foreground && !isFinishing()) Toast.makeText(this, message, Toast.LENGTH_SHORT).show();
    }

    @Override public void bitrateResult(int id, int status, int kbps) {
        timer.post(() -> liveBitrate.response(id, status, kbps));
    }
    @Override public void frameRateResult(int id, int status, int fps) {
        timer.post(() -> liveFps.response(id, status, fps));
    }
    @Override public void resolutionResult(int id, int status, int size) {
        timer.post(() -> liveSize.response(id, status, size));
    }

    // The host can report its desktop only after a live stream is authenticated. Refine the
    // initial local fit once per transition. Never send a virtual/physical desktop command here.
    private void fitVideoToDesktop() {
        FlashLinkVideoMode.Tier tier = FlashLinkDisplaySettings.tier(this);
        if (tier != FlashLinkVideoMode.Tier.AUTO || activeQuality == null || qualityOpen
                || waitingForSetting() || requestedQuality != null) return;
        int generation = ++fitGeneration;
        queryDesktopMode(desktop -> {
            if (desktop == null || generation != fitGeneration || !foreground || privacy.leaving()
                    || stoppingPlayback || waitingForSetting() || requestedQuality != null) return;
            FlashLinkVideoMode target = FlashLinkDisplaySettings.panel(this).resolve(tier, desktop,
                    mode -> supportsLiveSize(mode.width, mode.height, activeQuality.fps));
            if (target == null || (target.width == activeQuality.width && target.height == activeQuality.height)
                    || liveSize.state() != FlashLinkLiveSetting.State.READY) return;
            adapting = resolution.begin(FlashLinkResolution.pack(activeQuality.width, activeQuality.height),
                    FlashLinkResolution.pack(target.width, target.height));
        });
    }

    void showQualitySettings() {
        ++fitGeneration;
        relayHealth.reset();
        adaptiveBitrate.resetWindows();
        if (qualityOpen || liveBitrate.state() == FlashLinkLiveSetting.State.CLOSED) return;
        if (virtualMatchTask != null) {
            notifySetting("正在确认防窥虚拟屏分辨率…");
            return;
        }
        if (requestedQuality != null) {
            notifySetting("正在确认串流设置…");
            return;
        }
        pendingQuality.open();
        probeQuality();
        runPendingQuality();
    }

    private void openQualityDialog() {
        qualityOpen = true;
        new FlashLinkQualityDialog(this, FlashLinkDisplaySettings.quality(this)).show()
                .setOnDismissListener(dialog -> qualityOpen = false);
    }

    void queryDesktopMode(Consumer<FlashLinkVideoMode.Desktop> onResult) {
        FlashLinkPrivacyLease lease = privacyLease;
        if (lease == null || displaySender.isShutdown()) {
            onResult.accept(null);
            return;
        }
        displaySender.execute(() -> {
            FlashLinkVideoMode.Desktop result = null;
            try {
                result = lease.desktopMode();
            } catch (Exception error) {
                Log.d(LOG, "Desktop mode unavailable: " + error.getClass().getSimpleName());
            }
            FlashLinkVideoMode.Desktop desktop = result;
            timer.post(() -> {
                if (privacyLease == lease && !isFinishing() && !isDestroyed() && !displaySender.isShutdown()) {
                    onResult.accept(desktop);
                }
            });
        });
    }

    private void closeLiveSettings() {
        if (playback != null) {
            FlashLinkWanDiagnostics.finishPlayback(this, getIntent().getStringExtra(FlashLinkActivity.ID),
                    playback, SystemClock.elapsedRealtime());
            playback = null;
        }
        timer.removeCallbacks(tunnelCheck);
        cancelVirtualMatch();
        displays.menu(false);
        timer.removeCallbacks(displayPoll);
        displaySender.shutdownNow();
        gamepadSender.shutdownNow();
        stopComputerRecording();
        shortcutSender.shutdown(); // Allow the final cancellation to reach the computer.
        privacy.close();
        privacySender.shutdownNow();
        timer.removeCallbacks(privacyPoll);
        timer.removeCallbacks(privacyTimeout);
        pendingQuality.cancel();
        cursor.close();
        liveBitrate.close();
        liveFps.close();
        liveSize.close();
        resolution.close();
        requestedQuality = null;
        settingSender.shutdownNow();
    }

    @Override protected void onCreate(Bundle state) {
        requestId = FlashLinkActivity.requestOf(getIntent());
        attemptId = getIntent().getLongExtra(ATTEMPT, 0);
        FlashLinkSession.Snapshot view = FlashLinkSession.snapshot(requestId, attemptId);
        recoveryDeadline = view == null || "playing".equals(view.phase) ? 0 : view.deadline;
        FlashLinkDesign.applyAccent(this);
        FlashLinkDisplaySettings.refresh(this);
        super.onCreate(state);
        PreferenceManager.getDefaultSharedPreferences(this)
                .registerOnSharedPreferenceChangeListener(trackpadPreferenceChanged);
        trackpadMotion.setSensitivity(FlashLinkTrackpadPreferences.read(this));
        String bridge = getIntent().getStringExtra(WAN_BRIDGE);
        if (!FlashLinkSession.active(requestId, attemptId)
                || (bridge != null && !FlashLinkWanRoute.ownsPlayback(bridge))) {
            // A restored child cannot reuse a dead process's seat or loopback address.
            finish();
            return;
        }
        if (view != null) {
            playback = FlashLinkWanDiagnostics.beginPlayback(requestId, recoveryDeadline > 0,
                    SystemClock.elapsedRealtime(), view.path, view.transport);
            Log.i(LOG, "PLAYBACK_ATTEMPT attempt=" + playback.attempt + " recovery=" + (playback.attempt > 1));
            Log.i(LOG, "PLAYBACK_PATH " + playback.path);
        }
        if (recoveryDeadline > 0) {
            timer.postDelayed(expire, Math.max(0, recoveryDeadline - SystemClock.elapsedRealtime()));
        }
    }

    static StreamConfiguration.Builder streamConfigurationForPlayback(String id) {
        StreamConfiguration.Builder config = defaultStreamConfiguration();
        int packetSize = FlashLinkWanRoute.quicPlaybackPacketSize(id);
        if (packetSize != 0) {
            // AUTO would replace the verified budget with 1024 for every loopback host.
            config.setRemoteConfiguration(StreamConfiguration.STREAM_CFG_REMOTE).setMaxPacketSize(packetSize);
            FlashLinkWanRoute.playbackEvent(id, "quic_video_packet_size=" + packetSize);
        }
        return config;
    }

    @Override protected StreamConfiguration.Builder newStreamConfiguration() {
        return streamConfigurationForPlayback(getIntent().getStringExtra(WAN_BRIDGE));
    }

    @Override protected void showConnectionProgress() {
        connectingScreen = new FlashLinkConnectionScreen(
                this,
                recoveryDeadline > 0,
                getIntent().getStringExtra(FlashLinkWanSettings.ROUTE));
        connectingScreen.show();
    }

    private void dismissConnectionProgress() {
        if (connectingScreen == null) return;
        connectingScreen.dismiss();
        connectingScreen = null;
    }

    @Override public void displayMessage(String message) {
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed() || message == null || message.isEmpty()) return;
            // Moonlight sends the startup failure detail just before stageFailed().
            if (connectingScreen != null) startupDiagnostic = message;
            else super.displayMessage(message);
        });
    }

    @Override protected void showConnectionFailure(String title, String detail) {
        if (isFinishing() || isDestroyed() || manualExit) return;
        FlashLinkSession.event(requestId, attemptId, FlashLinkSession.FAILED, SystemClock.elapsedRealtime(), false);
        timer.removeCallbacks(expire);
        if (startupDiagnostic != null && !detail.contains(startupDiagnostic)) {
            detail += "\n\n" + startupDiagnostic;
        }
        finishAfterStop(STREAM_FAILED, new Intent().putExtra(ATTEMPT, attemptId)
                .putExtra(ERROR_TITLE, title).putExtra(ERROR_DETAIL, detail));
    }

    private void expirePlayback() {
        if (isFinishing() || isDestroyed() || manualExit || stoppingPlayback) return;
        long now = SystemClock.elapsedRealtime();
        if (now < recoveryDeadline) {
            timer.postDelayed(expire, recoveryDeadline - now);
        } else if (FlashLinkSession.event(requestId, attemptId, FlashLinkSession.TIMEOUT, now, false)
                == FlashLinkSession.EXPIRED) {
            endWith(EXPIRED);
        }
    }

    // A terminal result enables manual retry in the parent. It needs the same
    // native shutdown barrier as an automatic switch, including on timeout.
    private void finishAfterStop(int result, Intent outcome) {
        if (returningResult || manualExit || isFinishing() || isDestroyed()) return;
        returningResult = true;
        stoppingPlayback = true;
        timer.removeCallbacks(expire);
        timer.removeCallbacks(tunnelCheck);
        stopConnectionForQuality(() -> {
            if (manualExit || isFinishing() || isDestroyed()) return;
            setResult(result, outcome);
            finish();
        });
    }

    @Override public void connectionStarted() {
        super.connectionStarted();
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed() || manualExit || stoppingPlayback || startedAt != 0) return;
            long now = SystemClock.elapsedRealtime();
            long action = FlashLinkSession.event(requestId, attemptId, FlashLinkSession.CONNECTED, now, false);
            if (action == FlashLinkSession.EXPIRED) {
                endWith(EXPIRED);
                return;
            }
            // A rendered frame can beat the connectionStarted UI task.
            if (action != FlashLinkSession.ACCEPTED && presentedAt == 0) return;
            startedAt = now;
            if (connectingScreen != null && activeQuality == null) connectingScreen.awaitFirstFrame(desktopRestricted);
            Log.i(LOG, recoveryDeadline == 0 ? "STREAM_STARTED" : "STREAM_RESUMED");
            FlashLinkWanRoute.playbackEvent(getIntent().getStringExtra(WAN_BRIDGE), "stream_started");
            watchPlaybackTunnel();
            if (privacyLease == null) privacyLease = startLease(null);
            else privacyLease.connected();
            if (!managedAudio() && recoveryDeadline == 0) {
                Toast.makeText(this, "本次使用兼容音频模式，断开后的电脑音量设置不会生效。", Toast.LENGTH_LONG).show();
            }
            streamReady();
        });
    }

    @Override protected void onStreamFrameReady(FlashLinkQuality active) {
        activeQuality = active;
        streamReady();
    }

    @Override protected void onFirstFramePresented(long renderTimeNanos) {
        if (manualExit || stoppingPlayback || isFinishing() || isDestroyed()) return;
        long renderedAt = FlashLinkSession.presentationMillis(renderTimeNanos,
                System.nanoTime(), SystemClock.elapsedRealtimeNanos());
        long action = FlashLinkSession.event(requestId, attemptId, FlashLinkSession.PRESENTED, renderedAt, false);
        if (action == FlashLinkSession.EXPIRED) {
            endWith(EXPIRED);
            return;
        }
        if (action != FlashLinkSession.ACCEPTED) return;
        presentedAt = renderedAt;
        if (playback != null) {
            Log.i(LOG, "PLAYBACK_PRESENTED attempt=" + playback.attempt
                    + " after_ms=" + playback.presented(renderedAt));
        }
        timer.removeCallbacks(expire);
        FlashLinkWanRoute.firstFrame(getIntent().getStringExtra(WAN_BRIDGE), renderedAt);
        FlashLinkWanSettings.record(this, getIntent());
    }

    @Override protected void onStreamSizePresented(int width, int height) {
        if (activeQuality == null || isFinishing()) return;
        if (activeQuality.width != width || activeQuality.height != height) {
            if (virtualMatchTask != null) cancelVirtualMatch();
            updateStreamSize(width, height);
            activeQuality = new FlashLinkQuality(width, height, activeQuality.fps, activeQuality.bitrateKbps);
        }
        Log.i(LOG, "RESOLUTION_PRESENTED " + width + "x" + height);
        resolution.presented(FlashLinkResolution.pack(width, height));
    }

    @Override protected void recoverOversizedStream(int size) {
        // A late decoder rollback is also an encoder SET. Serialize it
        // behind a bitrate change, including the bounded verification query.
        if (adaptiveBitrate.pending() != 0 && liveBitrate.waiting()) {
            deferredOversizedFrame = size;
            return;
        }
        if (resolution.inputTooSmall(size)) {
            cancelVirtualMatch();
            requestedQuality = null;
            requestedTier = null;
            notifySetting("新尺寸的画面超出解码缓冲，正在尝试恢复上次分辨率。");
        }
    }

    private void streamReady() {
        if (startedAt == 0 || activeQuality == null || tools != null || isFinishing() || isDestroyed()
                || settingSender.isShutdown()) return;
        startupDiagnostic = null;
        dismissConnectionProgress();
        // The connecting screen owned window focus, so pointer capture has to be re-armed.
        restoreStreamFocus();
        streamStatus = new FlashLinkStreamStatus(this);
        streamStatus.setPoorConnection(poorConnection);
        refreshStatusOverlay();
        tools = new FlashLinkStreamTools(this);
        tools.attachOverlays();
        virtualKeyboard = new FlashLinkVirtualKeyboard(this, shortcutKeys::key);
        addContentView(virtualKeyboard, new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.WRAP_CONTENT, FrameLayout.LayoutParams.WRAP_CONTENT, Gravity.TOP | Gravity.LEFT));
        virtualKeyboard.setLayerVisible(!isInPictureInPictureMode());
        tools.attachDock();
        tools.setVisible(!isInPictureInPictureMode());
        // Another viewer may already have enabled privacy before our first frame.
        timer.postDelayed(privacyPoll, 2000);
        refreshCursor();
        adaptiveBitrate.configure(FlashLinkDisplaySettings.autoBitrate(this), activeQuality.bitrateKbps);
        probeQuality();
        startStreamSampling();
        refreshGamepadStatus();
    }

    FlashLinkQuality currentQuality() { return activeQuality; }

    FlashLinkPrivacyControl privacy() { return privacy; }

    FlashLinkDisplayControl displays() { return displays; }

    FlashLinkGamepadStatus.Reply gamepadStatus() { return gamepadStatusReply; }

    void refreshGamepadStatus() {
        FlashLinkPrivacyLease lease = privacyLease;
        if (lease == null || gamepadSender.isShutdown()) return;
        if (gamepadStatusTask != null && !gamepadStatusTask.isDone()) return;
        gamepadStatusTask = gamepadSender.submit(() -> {
            FlashLinkGamepadStatus.Reply reply = null;
            try {
                reply = lease.gamepadStatus();
            } catch (Exception error) {
                Log.d(LOG, "Gamepad status unavailable: " + error.getClass().getSimpleName());
            }
            if (reply == null) return;
            FlashLinkGamepadStatus.Reply finalReply = reply;
            timer.post(() -> {
                if (isFinishing() || isDestroyed()) return;
                gamepadStatusReply = finalReply;
                if (tools != null) tools.refreshGamepadStatus();
            });
        });
    }

    @Override protected boolean useBuiltinVirtualController() {
        return false;
    }

    @Override protected boolean hasVirtualGamepadEnabled() {
        return FlashLinkGamepadStore.hasSavedGamepadActive(this);
    }

    void sendOverlayGamepadState(int buttonFlags,
                                 short leftStickX, short leftStickY,
                                 short rightStickX, short rightStickY,
                                 byte leftTrigger, byte rightTrigger) {
        if (startedAt == 0 || isDestroyed()) return;
        sendVirtualGamepadState(buttonFlags, leftStickX, leftStickY,
                rightStickX, rightStickY, leftTrigger, rightTrigger);
    }

    void controlMenuChanged() {
        privacy.menu(foreground && tools != null && tools.homeOpen());
        boolean visible = foreground && tools != null && tools.displaysOpen() && !displaySender.isShutdown();
        if (!visible) timer.removeCallbacks(displayPoll);
        displays.menu(visible);
    }

    private void requestDisplays(long token, String id) {
        if (id != null) {
            ++fitGeneration;
            cancelVirtualMatch();
        }
        FlashLinkPrivacyLease lease = privacyLease;
        timer.removeCallbacks(displayPoll);
        if (displayTask != null) displayTask.cancel(false);
        displayTask = displaySender.submit(() -> {
            Runnable timeout = () -> completeDisplayRequest(token, null);
            timer.postDelayed(timeout, 9000);
            FlashLinkDisplayControl.Reply reply = null;
            try {
                if (lease != null) reply = lease.displays(id);
            } catch (Exception error) {
                Log.d(LOG, "Display request unavailable: " + error.getClass().getSimpleName());
            } finally {
                timer.removeCallbacks(timeout);
            }
            FlashLinkDisplayControl.Reply result = reply;
            timer.post(() -> completeDisplayRequest(token, result));
        });
    }

    private void completeDisplayRequest(long token, FlashLinkDisplayControl.Reply reply) {
        if (displays.complete(token, reply)) timer.postDelayed(displayPoll, 3000);
    }

    boolean lockOnPrivacyExit() {
        return PreferenceManager.getDefaultSharedPreferences(this).getBoolean(LOCK_ON_PRIVACY_EXIT, true);
    }

    void lockOnPrivacyExit(boolean lock) {
        PreferenceManager.getDefaultSharedPreferences(this).edit().putBoolean(LOCK_ON_PRIVACY_EXIT, lock).apply();
    }

    private void sendPrivacy(FlashLinkPrivacyControl.Action action) {
        timer.removeCallbacks(privacyTimeout);
        if (action == FlashLinkPrivacyControl.Action.QUERY) {
            timer.postDelayed(privacyTimeout, 3000);
        } else {
            ++fitGeneration;
            adaptAfterPrivacy = !action.leaving();
            cancelVirtualMatch();
        }
        FlashLinkPrivacyLease lease = privacyLease;
        // Keep media and heartbeats alive until Windows accepts the voluntary exit or the deadline expires.
        if (action.leaving()) timer.postDelayed(() -> privacy.complete(action, null), 3000);
        privacySender.execute(() -> {
            FlashLinkPrivacyControl.Reply result = null;
            try {
                if (lease != null) result = lease.privacy(action);
            } catch (Exception error) {
                Log.d(LOG, "Privacy request unavailable: " + error.getClass().getSimpleName());
            }
            FlashLinkPrivacyControl.Reply reply = result;
            timer.post(() -> {
                timer.removeCallbacks(privacyTimeout);
                privacy.complete(action, reply);
            });
        });
    }

    @Override public void cursorResult(int id, int status, int value) {
        timer.post(() -> cursor.response(id, status, value));
    }

    FlashLinkCursor cursor() { return cursor; }

    void setDirectCursorVisible(boolean visible) {
        PreferenceManager.getDefaultSharedPreferences(this).edit().putBoolean(DIRECT_CURSOR, visible).apply();
        cursor.userSelected();
        refreshCursor();
    }

    void refreshCursor() {
        if (tools == null) return;
        boolean directVisible = PreferenceManager.getDefaultSharedPreferences(this).getBoolean(DIRECT_CURSOR, true);
        cursor.update(directVisible, isTouchscreenTrackpad());
        refreshCursorUi();
    }

    private void refreshCursorUi() {
        if (tools != null) tools.refreshCursorSwitch();
        if (streamTouch != null && !cursor.hiddenForDirectTouch()) streamTouch.clearFeedback();
    }

    boolean isStatusOverlayEnabled() {
        return PreferenceManager.getDefaultSharedPreferences(this).getBoolean(SHOW_STATUS, false);
    }

    void setStatusOverlayEnabled(boolean enabled) {
        PreferenceManager.getDefaultSharedPreferences(this).edit().putBoolean(SHOW_STATUS, enabled).apply();
        refreshStatusOverlay();
    }

    private void refreshStatusOverlay() {
        if (streamStatus != null) {
            boolean visible = foreground && !isInPictureInPictureMode();
            streamStatus.setRestricted(visible && desktopRestricted);
            streamStatus.setShown(visible && isStatusOverlayEnabled());
        }
    }

    private boolean automaticSettingBusy() {
        return !foreground || isFinishing() || isDestroyed() || stoppingPlayback || manualExit || desktopRestricted
                || privacy.leaving() || privacy.state() == FlashLinkPrivacyControl.State.PREPARING
                || displays.pending() || qualityOpen || requestedQuality != null || waitingForOtherSetting();
    }

    private void startStreamSampling() {
        // The session owns the sampler even on a direct path with the badge
        // hidden. The owner-checked JNI call can block during native teardown.
        String quicPath = FlashLinkWanRoute.quicPlaybackPath(getIntent().getStringExtra(WAN_BRIDGE));
        Log.i(LOG, "STREAM_PATH " + (quicPath != null
                ? quicPath + " transport=quic-v2" : getIntent().hasExtra(WAN_BRIDGE) ? "bridge"
                : getIntent().getBooleanExtra(PUBLIC_DIRECT, false) ? "public_direct" : "direct"));
        settingSender.scheduleWithFixedDelay(() -> {
            long packed = MoonBridge.getEstimatedRttInfo(this);
            long now = SystemClock.uptimeMillis();
            int underruns = audioRenderer == null ? -1 : audioRenderer.underruns();
            timer.post(() -> {
                if (settingSender.isShutdown()) return;
                adaptiveBitrate.updateRtt(now, packed);
                if (playback != null) playback.sample(SystemClock.elapsedRealtime(), underruns, foreground);
                if (adaptiveBitrate.enabled() && adaptiveBitrate.pending() != 0
                        && liveBitrate.state() == FlashLinkLiveSetting.State.UNKNOWN) {
                    liveBitrate.verifyAutomatic(SystemClock.uptimeMillis(), !automaticSettingBusy());
                }
                if (streamStatus != null) streamStatus.onRtt(packed);
                Log.d(LOG, "STREAM_RTT ms=" + FlashLinkStreamMetrics.unpackRtt(packed)
                        + " poor=" + poorConnection + " audio_underruns=" + underruns);
            });
        }, 0, 1, TimeUnit.SECONDS);
    }

    @Override public void onVideoWindow(long windowMs, int received, int rendered, int lost,
                                        long decodeMs, long videoBytes) {
        long sampledAt = SystemClock.uptimeMillis();
        timer.post(() -> {
            if (settingSender.isShutdown() || tools == null) return;
            FlashLinkStreamMetrics.VideoWindow window = new FlashLinkStreamMetrics.VideoWindow(
                    windowMs, received, rendered, lost, decodeMs, videoBytes);
            if (streamStatus != null) streamStatus.onSample(window.renderedFps(), sampledAt);
            if (playback != null) playback.window(SystemClock.elapsedRealtime(), window);
            boolean busy = automaticSettingBusy() || SystemClock.uptimeMillis() - sampledAt >= 1000;
            String room = getIntent().getStringExtra(WAN_BRIDGE);
            boolean eligible = !isInPictureInPictureMode() && hasWindowFocus()
                    && keyRecording == null && privacy.state() == FlashLinkPrivacyControl.State.OFF
                    && privacy.notice() == FlashLinkPrivacyControl.Notice.NONE && presentedAt > 0
                    && SystemClock.elapsedRealtime() - presentedAt >= FlashLinkReconnect.RelayHealth.MIN_PLAYBACK_MS
                    && FlashLinkWanRoute.maySwitchLive(room);
            boolean handoff = relayHealth.onWindow(sampledAt, window, activeQuality.fps, poorConnection,
                    busy, eligible, liveBitrate, adaptiveBitrate);
            Log.d(LOG, "STREAM_BITRATE video_rx_kbps=" + window.videoKbps
                    + " auto=" + adaptiveBitrate.enabled() + " ceiling=" + adaptiveBitrate.ceiling()
                    + " confirmed=" + adaptiveBitrate.confirmed() + " recommended=" + relayHealth.recommended()
                    + " pending=" + adaptiveBitrate.pending());
            if (handoff)
                switchToPersonalRelay(room);
        });
    }

    FlashLinkLiveSetting.State bitrateState() { return liveBitrate.state(); }

    int autoBitrateCeiling() { return adaptiveBitrate.enabled() ? adaptiveBitrate.ceiling() : 0; }

    String qualityShortcutMode() {
        return activeQuality.shortcutMode(bitrateState(), autoBitrateCeiling());
    }

    void configureAutoBitrate(boolean enabled) {
        adaptiveBitrate.edit(enabled, FlashLinkDisplaySettings.quality(this).bitrateKbps);
        if (tools != null) tools.refreshQuality();
    }

    @Override public void connectionStatusUpdate(int connectionStatus) {
        // This notification is edge-triggered. Only fresh video windows drive adjustments.
        runOnUiThread(() -> {
            poorConnection = connectionStatus == MoonBridge.CONN_STATUS_POOR;
            if (!poorConnection) relayHealth.reset();
            if (streamStatus != null) streamStatus.setPoorConnection(poorConnection);
        });
    }

    boolean supportsResolutionChoice(int width, int height, int fps) {
        if (width == activeQuality.width && height == activeQuality.height) return true;
        return liveSize.state() == FlashLinkLiveSetting.State.READY
                && FlashLinkResolution.valid(FlashLinkResolution.pack(width, height))
                && supportsLiveSize(width, height, fps);
    }

    String liveQualityRestriction(FlashLinkQuality selected) {
        boolean resize = selected.width != activeQuality.width || selected.height != activeQuality.height;
        if (resize && liveSize.state() != FlashLinkLiveSetting.State.READY) {
            return "当前串流暂时无法调整分辨率。";
        }
        if (selected.fps != activeQuality.fps && liveFps.state() != FlashLinkLiveSetting.State.READY) {
            return "当前串流暂时无法调整帧率。";
        }
        if (selected.bitrateKbps != activeQuality.bitrateKbps && liveBitrate.state() != FlashLinkLiveSetting.State.READY) {
            return "当前串流暂时无法调整码率。";
        }
        if (!supportsResolutionChoice(selected.width, selected.height, selected.fps)) {
            return "当前解码器不支持该分辨率和帧率组合。";
        }
        if (!FlashLinkLiveSetting.Kind.FRAME_RATE.valid(selected.fps) && selected.fps != activeQuality.fps) {
            return "当前串流支持的帧率范围为 1–240帧。";
        }
        return null;
    }

    void applyQuality(FlashLinkQuality selected, FlashLinkVideoMode.Choice choice) {
        if (tools == null || activeQuality == null || waitingForSetting() || requestedQuality != null) return;
        if (isFinishing() || isDestroyed() || stoppingPlayback || privacy.leaving() || displaySender.isShutdown()) return;
        String reason = liveQualityRestriction(selected);
        if (reason != null) {
            notifySetting(reason);
            return;
        }
        if (choice.matchVirtual && privacyLease == null) {
            notifySetting("无法确认当前防窥会话，请重新打开画面设置。");
            return;
        }
        requestedVirtualLease = choice.matchVirtual ? privacyLease : null;
        // A deferred size may differ from the current stream. Adjusting only
        // FPS or bandwidth must not overwrite that next-session choice.
        requestedTier = choice.tier != FlashLinkDisplaySettings.tier(this)
                || selected.width != activeQuality.width || selected.height != activeQuality.height
                ? choice.tier : null;
        requestedQuality = selected;
        continueQualityChange();
    }

    private void rememberTier() {
        if (requestedTier != null) FlashLinkDisplaySettings.remember(this, requestedTier);
        requestedTier = null;
    }

    private void continueQualityChange() {
        FlashLinkQuality target = requestedQuality;
        if (target == null) return;
        FlashLinkLiveSetting.Kind next = activeQuality.nextChange(target);
        if (next == null) {
            requestedQuality = null;
            rememberTier();
            // Only here have all requested media settings (including decoded size) been confirmed.
            FlashLinkPrivacyLease lease = requestedVirtualLease;
            requestedVirtualLease = null;
            if (lease != null) matchVirtualDisplay(lease, target);
            else notifySetting("画质已切换至 " + activeQuality.displayText());
            return;
        }
        boolean queued;
        switch (next) {
            case FRAME_RATE:
                queued = liveFps.set(target.fps);
                break;
            case RESOLUTION:
                queued = resolution.begin(FlashLinkResolution.pack(activeQuality.width, activeQuality.height),
                        FlashLinkResolution.pack(target.width, target.height));
                break;
            case BITRATE:
                queued = liveBitrate.set(target.bitrateKbps);
                break;
            default:
                throw new AssertionError(next);
        }
        if (!queued) failQualityChange("暂时无法切换串流设置。");
    }

    private void failQualityChange(String reason) {
        cancelVirtualMatch();
        requestedQuality = null;
        requestedTier = null;
        notifySetting(reason + " 上次确认的画质为 " + activeQuality.displayText());
    }

    private void matchVirtualDisplay(FlashLinkPrivacyLease lease, FlashLinkQuality target) {
        if (lease != privacyLease || displaySender.isShutdown() || privacy.leaving()
                || stoppingPlayback || isFinishing() || isDestroyed()) return;
        int token = ++virtualMatchToken;
        // Include time queued behind an earlier display operation. A timeout never triggers a retry.
        long deadline = SystemClock.elapsedRealtime() + FlashLinkPrivacyLease.VIRTUAL_MODE_TIMEOUT_MS;
        Runnable timeout = () -> finishVirtualMatch(token, lease, target, false);
        timer.postDelayed(timeout, FlashLinkPrivacyLease.VIRTUAL_MODE_TIMEOUT_MS);
        virtualMatchTask = displaySender.submit(() -> {
            boolean matched = false;
            try {
                if (SystemClock.elapsedRealtime() < deadline) {
                    matched = lease.matchVirtualMode(target.width, target.height);
                }
            } catch (Exception error) {
                Log.d(LOG, "Virtual display mode unconfirmed: " + error.getClass().getSimpleName());
            }
            boolean confirmed = matched;
            timer.post(() -> {
                timer.removeCallbacks(timeout);
                finishVirtualMatch(token, lease, target, confirmed);
            });
        });
    }

    private void finishVirtualMatch(int token, FlashLinkPrivacyLease lease, FlashLinkQuality target, boolean confirmed) {
        if (token != virtualMatchToken || virtualMatchTask == null) return;
        cancelVirtualMatch();
        if (privacyLease != lease || !target.equals(activeQuality) || isDestroyed()) return;
        notifySetting(confirmed ? "串流与防窥虚拟屏已匹配 " + target.width + "×" + target.height
                : "串流已设置，虚拟屏未确认。可在 Windows 显示设置中手动调整。");
    }

    private void cancelVirtualMatch() {
        requestedVirtualLease = null;
        if (virtualMatchTask != null) {
            virtualMatchTask.cancel(true);
            virtualMatchTask = null;
        }
    }

    @Override public void connectionTerminated(int code, boolean controlLost) {
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed() || stoppingPlayback) return;
            if (manualExit || privacy.leaving()) {
                closeLiveSettings();
                closeLease(true);
                finish();
                return;
            }
            if (streamStatus != null) {
                streamStatus.setRestricted(false);
                streamStatus.setShown(false);
                streamStatus = null;
            }
            boolean pendingPublic = recoveryDeadline == 0 && presentedAt == 0
                    && getIntent().getBooleanExtra(PUBLIC_DIRECT, false);
            if (FlashLinkReconnect.transportLost(code, pendingPublic, controlLost) && handleNetworkLoss()) return;
            terminalFailure();
            // Upstream collects connectivity diagnostics off the UI thread.
            new Thread(() -> super.connectionTerminated(code, controlLost), "FlashLink stream error").start();
        });
    }

    @Override public void stageFailed(String stage, int ports, int error) {
        boolean rtsp = (ports & MoonBridge.ML_PORT_FLAG_TCP_48010) != 0;
        boolean control = (ports & MoonBridge.ML_PORT_FLAG_UDP_47999) != 0;
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed() || manualExit || stoppingPlayback || privacy.leaving()) return;
            if (FlashLinkReconnect.retryHandshake(rtsp, control, error) && handleNetworkLoss()) return;
            terminalFailure();
            new Thread(() -> super.stageFailed(stage, ports, error), "FlashLink setup error").start();
        });
    }

    private void terminalFailure() {
        stoppingPlayback = true;
        FlashLinkSession.event(requestId, attemptId, FlashLinkSession.FAILED, SystemClock.elapsedRealtime(), false);
        timer.removeCallbacks(expire);
        timer.removeCallbacks(tunnelCheck);
        releaseControls();
        closeLiveSettings();
        closeLease(true);
    }

    // Snapshot channel eligibility before stopping the native player. Check the
    // final channel status again at handoff in case authorization was revoked.
    private boolean handleNetworkLoss() {
        String room = getIntent().getStringExtra(WAN_BRIDGE);
        FlashLinkWanRoute.Recovery route = FlashLinkWanRoute.playbackRecovery(room);
        if (route == FlashLinkWanRoute.Recovery.STOP) return false;
        long now = SystemClock.elapsedRealtime();
        long action = FlashLinkSession.event(requestId, attemptId, FlashLinkSession.NETWORK, now,
                getIntent().getBooleanExtra(UNUSED_RELAY, false));
        if (action == FlashLinkSession.STOP) return false;
        if (action == FlashLinkSession.IGNORED) return true;
        if (action == FlashLinkSession.EXPIRED) {
            endWith(EXPIRED);
            return true;
        }
        interruptedAt = now;
        if (playback != null) {
            Log.i(LOG, "PLAYBACK_LOSS attempt=" + playback.attempt + " reason=" + playback.loss(now, degradedDirect));
        }
        stoppingPlayback = true;
        timer.removeCallbacks(tunnelCheck);
        timer.removeCallbacks(expire);
        releaseControls();
        closeLiveSettings();
        closeLease(false);
        // Report only after native teardown. The parent asks Rust for the final
        // action after checking the result, including cancellation and PiP.
        stopConnectionForQuality(() -> {
            if (isFinishing() || isDestroyed() || manualExit || privacy.leaving()) return;
            if (action == FlashLinkSession.TRY_BRIDGE || action == FlashLinkSession.TRY_RELAY) {
                boolean relay = action == FlashLinkSession.TRY_RELAY;
                Log.i(LOG, relay ? "RELAY_BEFORE_FIRST_FRAME" : "PUBLIC_ROUTE_LOST_BEFORE_FIRST_FRAME");
                if (foreground) endWith(relay ? RETRY_WITH_RELAY : RETRY_WITH_ICE);
                else finish();
                return;
            }
            playbackLoss.record(action);
            Log.i(LOG, "STREAM_INTERRUPTED");
            returnInterruptedPlayback();
        });
        return true;
    }

    private void switchToPersonalRelay(String room) {
        if (FlashLinkWanRoute.playbackRecovery(room) != FlashLinkWanRoute.Recovery.PERSONAL) return;
        FlashLinkWanRoute.playbackEvent(room, "direct_sustained_loss");
        degradedDirect = true;
        stopForRecovery();
    }

    // The native QUIC timeout can precede Moonlight's control timeout.
    // Do not depend on a decoder callback when the entire path is silent.
    private void watchPlaybackTunnel() {
        timer.removeCallbacks(tunnelCheck);
        if (startedAt > 0 && foreground && !stoppingPlayback && !manualExit
                && !privacySender.isShutdown()
                && FlashLinkWanRoute.quicPlaybackPath(getIntent().getStringExtra(WAN_BRIDGE)) != null)
            timer.postDelayed(tunnelCheck, 500);
    }

    private void checkPlaybackTunnel() {
        if (!foreground || stoppingPlayback || manualExit || isFinishing() || isDestroyed()
                || privacy.leaving() || privacySender.isShutdown()) return;
        String room = getIntent().getStringExtra(WAN_BRIDGE);
        switch (FlashLinkWanRoute.playbackStatus(room)) {
            case WAIT:
                timer.postDelayed(tunnelCheck, 500);
                break;
            case LOST:
                FlashLinkWanRoute.playbackEvent(room, "quic_transport_lost");
                stopForRecovery();
                break;
            case STOP:
                FlashLinkWanRoute.playbackEvent(room, "quic_transport_ended");
                terminalFailure();
                showConnectionFailure("QUIC 连接已终止", "请核对配对身份和电脑端授权后重新连接。");
                break;
        }
    }

    private void stopForRecovery() {
        if (!handleNetworkLoss()) {
            terminalFailure();
            showConnectionFailure("串流通道已关闭", "请检查电脑端授权和网络后重新连接。");
        }
    }

    private boolean returnInterruptedPlayback() {
        long deadline = playbackLoss.takeDeadline(foreground);
        if (deadline == 0) return false;
        endWith(SystemClock.elapsedRealtime() >= deadline ? EXPIRED : NETWORK_LOST);
        return true;
    }

    private void endWith(int result) {
        if (isFinishing() || isDestroyed()) return;
        releaseControls();
        Intent outcome = new Intent().putExtra(ATTEMPT, attemptId);
        if (result == NETWORK_LOST || result == RETRY_WITH_RELAY) {
            outcome.putExtra(INTERRUPTED_AT, interruptedAt);
            FlashLinkWanRoute.Recovery action = FlashLinkWanRoute.finishForRecovery(
                    getIntent().getStringExtra(WAN_BRIDGE));
            if (action == FlashLinkWanRoute.Recovery.STOP) {
                showConnectionFailure("QUIC 连接已终止", "请核对配对身份和电脑端授权后重新连接。");
                return;
            }
            if (action.reason != null)
                outcome.putExtra(RELAY_REASON, degradedDirect ? "direct_degraded" : action.reason);
        }
        finishAfterStop(result, outcome);
    }

    @Override protected boolean handleStreamFingerTouch(View source, View video, MotionEvent event,
                                                        NvConnection connection) {
        if (tools == null || !foreground || !hasWindowFocus() || isFinishing()) return true;
        if (event.getActionMasked() == MotionEvent.ACTION_DOWN && virtualKeyboard != null) {
            virtualKeyboard.desktopPointerDown();
        }
        if (streamTouch == null) streamTouch = new FlashLinkStreamTouch(this, video, connection);
        return streamTouch.onTouch(source, event, isTouchscreenTrackpad());
    }

    @Override protected void onTouchscreenCancelled() {
        if (streamTouch != null) streamTouch.cancel();
    }

    void showViewReset(boolean zoomed) {
        if (tools != null) tools.showViewReset(zoomed);
    }

    void resetViewport() {
        releaseControls();
        if (streamTouch != null) streamTouch.reset();
    }

    void toggleTouchMode() {
        boolean trackpad = !isTouchscreenTrackpad();
        setTouchscreenTrackpad(trackpad);
        PreferenceManager.getDefaultSharedPreferences(this).edit()
                .putBoolean(PreferenceConfiguration.TOUCHSCREEN_TRACKPAD_PREF_STRING, trackpad).apply();
        refreshCursor();
    }

    private boolean managedAudio() {
        return getIntent().getBooleanExtra(FlashLinkAudio.MANAGED, false);
    }

    private FlashLinkPrivacyLease startLease(FlashLinkPrivacyLease.Preflight preflight) {
        Intent intent = getIntent();
        FlashLinkHotspot.LocalRoute route = FlashLinkHotspot.parseRoute(
                intent.getStringExtra(FlashLinkActivity.ROUTE_INTERFACE),
                intent.getStringExtra(FlashLinkActivity.ROUTE_LOCAL),
                intent.getBooleanExtra(FlashLinkActivity.ROUTE_HOTSPOT, false));
        return FlashLinkPrivacyLease.start(this, intent.getStringExtra(EXTRA_HOST),
                intent.getIntExtra(EXTRA_PORT, com.limelight.nvstream.http.NvHTTP.DEFAULT_HTTP_PORT),
                intent.getByteArrayExtra(EXTRA_SERVER_CERT), route, managedAudio(), preflight,
                (lease, restricted) -> runOnUiThread(() -> {
                    if (privacyLease != lease || isFinishing() || isDestroyed()) return;
                    desktopRestricted = restricted;
                    if (connectingScreen != null && startedAt != 0) connectingScreen.awaitFirstFrame(restricted);
                    refreshStatusOverlay();
                }));
    }

    @Override public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
        boolean needsMute = getIntent().getBooleanExtra(FlashLinkAudio.PREFLIGHT, false)
                && FlashLinkAudio.CONTROLLER.equals(FlashLinkAudio.route(this));
        if (mediaRequested || (pendingSurface == null && !needsMute)) {
            mediaRequested = true;
            super.surfaceChanged(holder, format, width, height);
            return;
        }
        pendingSurface = holder;
        startMedia = () -> super.surfaceChanged(holder, format, width, height);
        prepareSurface();
    }

    private void prepareSurface() {
        if (!foreground || pendingSurface == null || privacyLease != null) return;
        privacyLease = startLease((lease, reply) -> runOnUiThread(() -> {
            if (privacyLease != lease || isFinishing() || isDestroyed()) return;
            if (reply != FlashLinkAudioControl.Reply.OK) {
                closeLease(false);
                String reason = reply == FlashLinkAudioControl.Reply.AUDIO_ROUTE_IN_USE
                        ? "其他设备正在串流，电脑无法保证静音。如接受电脑外放，可选择「两端同时播放」后重连。"
                        : "电脑未确认播放设备已静音。请检查电脑的音频输出和局域网后重新连接。";
                showConnectionFailure("电脑声音控制暂时不可用", reason);
                return;
            }
            // A queued confirmation may outlive its Surface or the host's preparation lease.
            if (mediaRequested || !foreground || pendingSurface == null || !pendingSurface.getSurface().isValid()
                    || !lease.canStart()) return;
            mediaRequested = true;
            pendingSurface = null;
            Runnable start = startMedia;
            startMedia = null;
            start.run();
        }));
    }

    @Override public void surfaceDestroyed(SurfaceHolder holder) {
        if (pendingSurface == holder) {
            pendingSurface = null;
            startMedia = null;
            closeLease(false);
        }
        super.surfaceDestroyed(holder);
    }

    @Override protected boolean playAudioOnHost() {
        // The managed host chooses the capture source and handles local playback itself.
        return managedAudio() || !FlashLinkAudio.CONTROLLER.equals(FlashLinkAudio.route(this));
    }

    @Override protected AndroidAudioRenderer createAudioRenderer() {
        audioRenderer = super.createAudioRenderer();
        audioRenderer.setMuted(FlashLinkAudio.HOST.equals(FlashLinkAudio.route(this)));
        return audioRenderer;
    }

    void audioChanged() {
        if (audioRenderer != null) audioRenderer.setMuted(FlashLinkAudio.HOST.equals(FlashLinkAudio.route(this)));
        if (privacyLease != null) privacyLease.refresh();
    }

    /** Receives the outcome of a custom-shortcut recording session. */
    interface KeyRecordingListener {
        void recorded(int vk, byte modifiers);

        /** The input method only produced text, which has no key code to record. */
        void unsupported();

        default void unavailable(String message) {}
        default void status(String message) {}
    }

    private final FlashLinkCustomKeys.Recorder keyRecorder = new FlashLinkCustomKeys.Recorder();
    private KeyRecordingListener keyRecording;
    private final Map<Long, KeyEvent> streamKeyPresses = new HashMap<>();

    final FlashLinkCustomKeys.Presses shortcutKeys = new FlashLinkCustomKeys.Presses(new FlashLinkCustomKeys.Sender() {
        @Override public void key(int vk, boolean down, byte modifiers) {
            sendVirtualKey(vk, down, modifiers);
        }

        @Override public boolean held(int vk) {
            for (KeyEvent press : streamKeyPresses.values()) {
                if (FlashLinkKeyCodes.vk(press.getKeyCode()) == vk) return true;
            }
            return false;
        }
    });

    private void sendVirtualKey(int vk, boolean down, byte modifiers) {
        if (startedAt == 0 || isDestroyed()) return;
        short keyMap = (short) (0x8000 | (vk & 0xFF));
        byte action = down ? KeyboardPacket.KEY_DOWN : KeyboardPacket.KEY_UP;
        sendStreamKey(keyMap, action, modifiers);
    }

    void startComputerRecording(KeyRecordingListener listener) {
        stopComputerRecording();
        stopKeyRecording();
        FlashLinkPrivacyLease lease = privacyLease;
        if (lease == null || startedAt == 0 || !foreground || isFinishing() || isDestroyed()
                || stoppingPlayback || privacy.leaving() || shortcutSender.isShutdown()) {
            listener.unavailable("请在串流连接正常时从电脑录制。");
            return;
        }
        if (virtualKeyboard != null) virtualKeyboard.dockIfExpanded();
        computerRecording = new FlashLinkShortcutCapture(shortcutSender, timer::postDelayed,
                timer::removeCallbacks, lease::shortcut, listener::status, result -> {
                    // Keep the strip visible until the user confirms or cancels on the phone.
                    if (result.error != null) computerRecording = null;
                    if (privacyLease != lease || !foreground || isFinishing() || isDestroyed()) return;
                    if (result.error != null) listener.unavailable(result.error);
                    else listener.recorded(result.vk, result.modifiers);
                });
        computerRecording.start();
    }

    void stopComputerRecording() {
        if (computerRecording == null) return;
        computerRecording.stop();
        computerRecording = null;
    }

    /** Captures the next key press for a custom shortcut instead of sending it to the host. */
    void startKeyRecording(KeyRecordingListener listener) {
        stopComputerRecording();
        keyRecorder.reset();
        keyRecording = listener;
        if (virtualKeyboard != null) virtualKeyboard.dockIfExpanded();
    }

    void stopKeyRecording() {
        keyRecording = null;
        keyRecorder.reset();
    }

    private static long pressId(KeyEvent event) {
        return ((long) event.getDeviceId() << 32) | (event.getKeyCode() & 0xffffffffL);
    }

    private boolean recordKeyDown(KeyEvent event) {
        KeyRecordingListener listener = keyRecording;
        long id = pressId(event);
        boolean repeat = event.getRepeatCount() != 0;
        if (!keyRecorder.consumeDown(id, listener != null, repeat)) return false;
        if (listener != null && !repeat
                && keyRecorder.keyDown(id, FlashLinkKeyCodes.vk(event.getKeyCode()), FlashLinkKeyCodes.modifiers(event))) {
            listener.recorded(keyRecorder.vk(), keyRecorder.modifiers());
        }
        return true;
    }

    private boolean recordKeyUp(KeyEvent event) {
        long id = pressId(event);
        if (!keyRecorder.consumeUp(id)) return false;
        KeyRecordingListener listener = keyRecording;
        if (listener != null && keyRecorder.keyUp(id, event.isCanceled())) {
            listener.recorded(keyRecorder.vk(), keyRecorder.modifiers());
        }
        return true;
    }

    // An editor or IME can gain focus between a key's down and up events.
    boolean routeRecordingKey(KeyEvent event) {
        if (event.getAction() == KeyEvent.ACTION_DOWN) {
            if (recordKeyDown(event)) return true;
            if (event.getRepeatCount() != 0 && streamKeyPresses.containsKey(pressId(event))) {
                return super.handleKeyDown(event);
            }
        }
        if (event.getAction() == KeyEvent.ACTION_UP) {
            if (recordKeyUp(event)) return true;
            if (streamKeyPresses.containsKey(pressId(event))) return handleKeyUp(event);
        }
        return false;
    }

    @Override public boolean dispatchKeyEvent(KeyEvent event) {
        return routeRecordingKey(event) || super.dispatchKeyEvent(event);
    }

    // Moonlight also receives keys directly from StreamView.onKeyPreIme().
    @Override public boolean handleKeyDown(KeyEvent event) {
        if (recordKeyDown(event)) return true;
        boolean handled = super.handleKeyDown(event);
        if (handled && event.getRepeatCount() == 0 && event.isFromSource(InputDevice.SOURCE_KEYBOARD)) {
            streamKeyPresses.put(pressId(event), new KeyEvent(event));
        }
        return handled;
    }

    @Override public boolean handleKeyUp(KeyEvent event) {
        if (recordKeyUp(event)) return true;
        streamKeyPresses.remove(pressId(event));
        return super.handleKeyUp(event);
    }

    @Override public boolean onKeyMultiple(int keyCode, int repeatCount, KeyEvent event) {
        if (keyRecording != null) {
            keyRecording.unsupported();
            return true;
        }
        return super.onKeyMultiple(keyCode, repeatCount, event);
    }

    @Override public void toggleKeyboard() {
        if (virtualKeyboard == null || isInPictureInPictureMode()) return;
        cancelTouchscreenInput();
        virtualKeyboard.toggle();
    }

    void dockVirtualKeyboardForTextInput() {
        if (virtualKeyboard != null) virtualKeyboard.dockIfExpanded();
    }

    /** Releases everything the host may still believe is held. Also used by the control center. */
    void releaseControls() {
        cancelTouchscreenInput();
        // The host keeps whatever we last sent, so held buttons, sticks and triggers
        // have to be released explicitly when an overlay or another window takes over.
        if (tools != null) tools.releaseOverlayControls();
        releaseMouseButtons();
        releaseGamepads();
        stopKeyRecording();
        stopComputerRecording();
        if (tools != null) tools.cancelKeyRecording();
        if (tools != null) tools.clearModeHint();
        if (virtualKeyboard != null) virtualKeyboard.releaseAll();
    }

    /** Also used by the control center, which opens without taking window focus. */
    void releasePhysicalKeys() {
        // A matching physical UP may go to another window after focus loss.
        for (KeyEvent press : streamKeyPresses.values()) {
            super.handleKeyUp(KeyEvent.changeAction(press, KeyEvent.ACTION_UP));
            keyRecorder.suppressUntilUp(pressId(press));
        }
        streamKeyPresses.clear();
    }

    void leaveStream() {
        if (manualExit || privacy.leaving()) return;
        manualExit = true;
        FlashLinkSession.event(requestId, attemptId, FlashLinkSession.CLOSED, SystemClock.elapsedRealtime(), false);
        timer.removeCallbacks(expire);
        timer.removeCallbacks(tunnelCheck);
        releaseControls();
        Log.i(LOG, "MANUAL_EXIT");
        if (startedAt != 0 && privacyLease != null && !privacySender.isShutdown()) {
            privacy.leave(lockOnPrivacyExit());
        } else {
            finishWithAudioReport();
        }
    }

    private void finishWithAudioReport() {
        if (privacyLease != null && getIntent().hasExtra(WAN_BRIDGE)) {
            // The player releases the bridge when its Activity is destroyed.
            // Give the terminal volume policy the same transport as the last heartbeat.
            privacyLease.closeAfterReport(() -> timer.post(this::finish));
        } else {
            closeLease(true);
            finish();
        }
    }

    @Override public void onBackPressed() {
        if (tools != null && tools.collapse()) return;
        if (tools != null && tools.handleCustomKeysBack()) return;
        if (tools != null && tools.handleGamepadBack()) return;
        if (virtualKeyboard != null && virtualKeyboard.handleBackPressed()) return;
        leaveStream();
    }
    @Override protected void onResume() {
        super.onResume();
        foreground = true;
        setUsbGamepadForwarding(hasWindowFocus());
        if (returnInterruptedPlayback()) return;
        watchPlaybackTunnel();
        privacy.foreground(true);
        controlMenuChanged();
        refreshStatusOverlay();
        prepareSurface();
        restoreStreamFocus();
    }
    @Override public void onWindowFocusChanged(boolean focus) {
        super.onWindowFocusChanged(focus);
        // USB gamepads report from their own thread, so they need an explicit pause.
        setUsbGamepadForwarding(focus);
        if (!focus) {
            relayHealth.reset();
            releasePhysicalKeys();
            releaseControls();
        } else if (keyRecording == null) {
            // A dialog or the IME handed focus back; the stream view has to own it again.
            restoreStreamFocus();
        }
    }
    @Override protected void onPause() {
        foreground = false;
        timer.removeCallbacks(tunnelCheck);
        relayHealth.reset();
        adaptiveBitrate.resetWindows();
        privacy.foreground(false);
        controlMenuChanged();
        refreshStatusOverlay();
        if (pendingSurface != null) closeLease(false);
        releasePhysicalKeys();
        setUsbGamepadForwarding(false);
        releaseControls();
        super.onPause();
    }
    @Override public void onConfigurationChanged(Configuration config) {
        releaseControls();
        super.onConfigurationChanged(config);
        if (tools != null) tools.reconfigureCustomDialog();
    }
    @Override public void onPictureInPictureModeChanged(boolean active, Configuration config) {
        super.onPictureInPictureModeChanged(active, config);
        if (active) {
            releaseControls();
            setUsbGamepadForwarding(false);
        }
        if (virtualKeyboard != null && Build.VERSION.SDK_INT >= 26) virtualKeyboard.setLayerVisible(!active);
        if (tools != null && Build.VERSION.SDK_INT >= 26) tools.setVisible(!active);
        refreshStatusOverlay();
    }
    private void closeLease(boolean ended) {
        stopComputerRecording();
        cancelVirtualMatch();
        if (privacyLease != null) {
            privacyLease.close(ended);
            privacyLease = null;
            desktopRestricted = false;
            refreshStatusOverlay();
        }
    }

    @Override protected void onStop() {
        dismissConnectionProgress();
        if (tools != null) tools.dismissCustomDialog();
        closeLiveSettings();
        closeLease(true);
        super.onStop();
    }

    @Override protected void onDestroy() {
        dismissConnectionProgress();
        if (tools != null) tools.dismissCustomDialog();
        PreferenceManager.getDefaultSharedPreferences(this)
                .unregisterOnSharedPreferenceChangeListener(trackpadPreferenceChanged);
        closeLiveSettings();
        releaseControls();
        if (streamTouch != null) streamTouch.close();
        closeLease(true);
        timer.removeCallbacksAndMessages(null);
        super.onDestroy();
        if (!isChangingConfigurations()) FlashLinkWanRoute.endPlayback(getIntent().getStringExtra(WAN_BRIDGE));
    }
}
