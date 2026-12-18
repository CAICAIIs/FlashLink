// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.app.Activity;
import android.content.Context;
import android.content.SharedPreferences;
import android.media.AudioManager;
import android.os.Build;
import android.preference.PreferenceManager;
import java.io.IOException;
import javax.net.ssl.SSLContext;

import static com.limelight.FlashLinkPairedConnection.authenticatedTls;
import static com.limelight.FlashLinkPairedConnection.exchange;

/** Controller-only playback can wait for an initial mute confirmation. Heartbeats run off the UI thread. */
final class FlashLinkPrivacyLease {
    private static final int INTERVAL_MS = 1800;
    static final int VIRTUAL_MODE_TIMEOUT_MS = 5500;
    private final Context app;
    private final String host;
    private final int base;
    private final byte[] serverCert;
    private final FlashLinkHotspot.LocalRoute route;
    private final String quicRoom;
    private SSLContext tls;
    private final boolean managed;
    private final FlashLinkAudioControl.Session session;
    interface Preflight {
        void result(FlashLinkPrivacyLease lease, FlashLinkAudioControl.Reply reply);
    }

    interface DesktopListener {
        void changed(FlashLinkPrivacyLease lease, boolean restricted);
    }

    private final DesktopListener desktopListener;
    private final Preflight preflight;
    private String finalSample;
    private String lastVolume;
    private int revision;
    private Runnable onFinalReport;
    private boolean workerDone;

    static FlashLinkPrivacyLease start(Activity activity, String host, int base, byte[] serverCert,
                                       boolean managed, Preflight preflight, DesktopListener desktopListener) {
        return start(activity, host, base, serverCert, null, managed, preflight, desktopListener);
    }

    static FlashLinkPrivacyLease start(Activity activity, String host, int base, byte[] serverCert,
                                       FlashLinkHotspot.LocalRoute route,
                                       boolean managed, Preflight preflight, DesktopListener desktopListener) {
        String room = activity.getIntent().getStringExtra(FlashLinkGame.WAN_BRIDGE);
        boolean liveChannel = Build.VERSION.SDK_INT >= 29 && route == null && "127.0.0.1".equals(host)
                && FlashLinkWanRoute.quicPlaybackPath(room) != null;
        return new FlashLinkPrivacyLease(activity.getApplicationContext(), host, base, serverCert,
                route, liveChannel ? room : null, managed, preflight, desktopListener);
    }

    // The host can discard a late final report from an Activity replaced by a newer stream.
    private static synchronized long nextSession(Context context) {
        SharedPreferences prefs = PreferenceManager.getDefaultSharedPreferences(context);
        long next = Math.max(System.currentTimeMillis(), prefs.getLong("flashlink_audio_session", 0) + 1);
        prefs.edit().putLong("flashlink_audio_session", next).apply();
        return next;
    }

    private FlashLinkPrivacyLease(Context context, String host, int base, byte[] serverCert,
                                  FlashLinkHotspot.LocalRoute route, String quicRoom,
                                  boolean managed, Preflight preflight, DesktopListener desktopListener) {
        this.preflight = preflight;
        this.desktopListener = desktopListener;
        this.app = context;
        this.host = host;
        this.base = base;
        this.serverCert = serverCert;
        this.route = route;
        this.quicRoom = quicRoom;
        this.managed = managed;
        this.session = new FlashLinkAudioControl.Session(managed ? nextSession(context) : 0, preflight != null);
        Thread worker = new Thread(this::run, "FlashLink stream state");
        worker.setDaemon(true);
        worker.start();
    }

    synchronized boolean canStart() {
        return session.canStart(android.os.SystemClock.elapsedRealtime());
    }

    synchronized void connected() {
        session.connected();
        refresh();
    }

    synchronized void refresh() {
        revision++;
        notifyAll();
    }

    void close(boolean ended) {
        finish(ended ? "end" : "drop");
    }

    synchronized void closeAfterReport(Runnable completed) {
        if (workerDone) {
            completed.run();
        } else {
            onFinalReport = completed;
            close(true);
        }
    }

    void handoff() {
        finish("handoff");
    }

    private synchronized void finish(String phase) {
        if (!session.finish(phase)) return;
        if (managed && !session.phase().equals("drop")) finalSample = sample();
        notifyAll();
    }

    // Called from the session's connection worker after the host and client are paired.
    static int audioCapability(Context context, String host, int base, byte[] serverCert) throws Exception {
        return audioCapability(context, host, base, serverCert, null);
    }

    static int audioCapability(Context context, String host, int base, byte[] serverCert,
                               FlashLinkHotspot.LocalRoute route) throws Exception {
        SSLContext tls = authenticatedTls(context, serverCert);
        return FlashLinkAudioControl.capability(message -> exchange(
                tls, host, base, message, FlashLinkAudioControl::readReply,
                FlashLinkDiscovery.resolveBinding(context, route, host)));
    }

    private synchronized SSLContext tls() throws Exception {
        if (tls == null) tls = authenticatedTls(app, serverCert);
        return tls;
    }

    FlashLinkPrivacyControl.Reply privacy(FlashLinkPrivacyControl.Action action) throws Exception {
        if (action == FlashLinkPrivacyControl.Action.QUERY) {
            synchronized (this) {
                if (!session.canQueryPrivacy(android.os.SystemClock.elapsedRealtime())) return null;
            }
        }
        return exchange(tls(), host, base, "FLASHLINK_PRIVACY/1 " + action.value,
                FlashLinkPrivacyControl::readReply,
                FlashLinkDiscovery.resolveBinding(app, route, host));
    }

    FlashLinkDisplayControl.Reply displays(String id) throws Exception {
        String request = id == null ? "list" : "select " + id;
        return exchange(tls(), host, base, "FLASHLINK_DISPLAYS/1 " + request,
                FlashLinkDisplayControl::readReply, 5500,
                FlashLinkDiscovery.resolveBinding(app, route, host));
    }

    FlashLinkVideoMode.Desktop desktopMode() throws Exception {
        String reply = exchange(tls(), host, base, "FLASHLINK_DESKTOP/1 query",
                FlashLinkDisplayControl::readLine, 2500, FlashLinkDiscovery.resolveBinding(app, route, host));
        FlashLinkVideoMode.Desktop desktop = FlashLinkVideoMode.Desktop.parse(reply);
        if (desktop == null || desktop.virtual) return desktop;
        return desktop.forCapture(displays(null));
    }

    boolean matchVirtualMode(int width, int height) throws Exception {
        synchronized (this) {
            if (!"live".equals(session.phase())) return false;
        }
        // Never hold the lease lock during a display change. The heartbeat must continue.
        String reply = exchange(tls(), host, base, "FLASHLINK_DESKTOP/1 virtual " + width + " " + height,
                FlashLinkDisplayControl::readLine, VIRTUAL_MODE_TIMEOUT_MS, FlashLinkDiscovery.resolveBinding(app, route, host));
        FlashLinkVideoMode.Desktop desktop = FlashLinkVideoMode.Desktop.parse(reply);
        return desktop != null && desktop.matchesVirtual(width, height);
    }

    FlashLinkGamepadStatus.Reply gamepadStatus() throws Exception {
        return exchange(tls(), host, base, "FLASHLINK_GAMEPAD/1 query",
                FlashLinkGamepadStatus::readReply, 2500,
                FlashLinkDiscovery.resolveBinding(app, route, host));
    }

    String shortcut(String message) throws Exception {
        return exchange(tls(), host, base, message, FlashLinkDisplayControl::readLine,
                FlashLinkDiscovery.resolveBinding(app, route, host));
    }

    private String sample() {
        AudioManager audio = (AudioManager) app.getSystemService(Context.AUDIO_SERVICE);
        int music = AudioManager.STREAM_MUSIC;
        if (audio != null) {
            int max = audio.getStreamMaxVolume(music);
            if (max > 0) {
                int min = Build.VERSION.SDK_INT >= 28 ? audio.getStreamMinVolume(music) : 0;
                int level = audio.getStreamVolume(music);
                int percent = max > min ? Math.round(100f * (level - min) / (max - min)) : 100;
                lastVolume = Math.max(0, Math.min(100, percent)) + " " + (audio.isStreamMute(music) ? "1" : "0");
            }
        }
        String route = (session.preparing() || session.phase().equals("cancel")) ? FlashLinkAudio.CONTROLLER : FlashLinkAudio.route(app);
        return lastVolume == null ? null : route + " " + FlashLinkAudio.after(app) + " " + lastVolume;
    }

    private void run() {
        boolean reportedFailure = false;
        boolean restricted = false;
        FlashLinkAudioControl.LiveHeartbeat heartbeat = new FlashLinkAudioControl.LiveHeartbeat();
        FlashLinkPairedConnection.LiveChannel channel = null;
        try {
            SSLContext tls = tls();
            if (quicRoom != null) channel = new FlashLinkPairedConnection.LiveChannel(tls, host, base, quicRoom);
            FlashLinkAudioControl.WireRequest liveRequest = channel != null ? channel : message -> exchange(
                    tls, host, base, message, FlashLinkAudioControl::readLine,
                    FlashLinkDiscovery.resolveBinding(app, route, host));
            FlashLinkAudioControl.Request request = message -> exchange(
                    tls, host, base, message, FlashLinkAudioControl::readReply,
                    FlashLinkDiscovery.resolveBinding(app, route, host));
            while (true) {
                final String phase;
                final String message;
                final boolean terminal;
                final boolean hasAudio;
                final int version;
                synchronized (this) {
                    terminal = session.terminal();
                    phase = session.phase();
                    if ("drop".equals(phase) || (!managed && terminal)) return;
                    String audio = managed ? (terminal ? finalSample : sample()) : null;
                    hasAudio = audio != null;
                    message = session.report(audio);
                    version = revision;
                }
                FlashLinkAudioControl.Reply reply = FlashLinkAudioControl.Reply.NO;
                if (terminal && channel != null) channel.close();
                try {
                    if (phase.equals("live")) {
                        reply = heartbeat.send(liveRequest, message);
                        if (heartbeat.restricted != restricted) {
                            restricted = heartbeat.restricted;
                            desktopListener.changed(this, restricted);
                        }
                    } else if (message != null) {
                        int attempts = terminal || phase.equals("prepare") ? 2 : 1;
                        reply = FlashLinkAudioControl.exchange(request, message, attempts);
                    }
                } catch (IOException ignored) {
                    if (phase.equals("live") && channel != null && channel.isClosed()) {
                        // A rejected handshake ends this heartbeat worker.
                        // The authenticated media route owns its own teardown.
                        synchronized (this) {
                            if (session.finish("drop") && managed && !reportedFailure)
                                warnUnconfirmed(FlashLinkAudioControl.Reply.NO);
                        }
                        FlashLinkWanRoute.playbackEvent(quicRoom, "quic_live_tls_failed");
                        return;
                    }
                    // The next beat retries live state. Final messages retry the same sequence.
                }
                if (phase.equals("live")) {
                    synchronized (this) {
                        session.liveReply(reply, android.os.SystemClock.elapsedRealtime());
                    }
                }
                if (phase.equals("prepare")) {
                    // A duplicate prepare can be in flight while the UI promotes this lease to live.
                    synchronized (this) {
                        if (session.preparing()) {
                            session.confirmed(reply, android.os.SystemClock.elapsedRealtime());
                            preflight.result(this, reply);
                            if (reply != FlashLinkAudioControl.Reply.OK) finish("cancel");
                        }
                    }
                } else if (managed && (reply != FlashLinkAudioControl.Reply.OK || !hasAudio)
                        && !reportedFailure && !phase.equals("cancel")) {
                    warnUnconfirmed(reply);
                    reportedFailure = true;
                } else if (reply == FlashLinkAudioControl.Reply.OK && hasAudio) {
                    reportedFailure = false;
                }
                if (terminal) return;
                synchronized (this) {
                    if (!session.terminal() && revision == version) wait(INTERVAL_MS);
                }
            }
        } catch (Exception e) {
            android.util.Log.w("FlashLink", "串流状态同步不可用：" + e.getClass().getSimpleName());
            synchronized (this) {
                if (session.preparing()) preflight.result(this, FlashLinkAudioControl.Reply.NO);
                else if (!session.terminal() && managed) warnUnconfirmed(FlashLinkAudioControl.Reply.NO);
            }
        } finally {
            if (channel != null) channel.close();
            synchronized (this) {
                workerDone = true;
                if (onFinalReport != null) onFinalReport.run();
                onFinalReport = null;
            }
        }
    }

    private void warnUnconfirmed(FlashLinkAudioControl.Reply reply) {
        String message = reply == FlashLinkAudioControl.Reply.AUDIO_ROUTE_IN_USE
                ? "其他控制端正在使用电脑声音，电脑未应用本次声音设置。"
                : "电脑未确认本次声音设置，请检查主机和局域网连接。";
        new android.os.Handler(android.os.Looper.getMainLooper()).post(() ->
                android.widget.Toast.makeText(app, message, android.widget.Toast.LENGTH_LONG).show());
    }
}
