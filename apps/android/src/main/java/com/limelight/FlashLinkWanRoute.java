// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Context;
import android.os.SystemClock;
import android.util.Base64;
import android.util.JsonReader;
import android.util.JsonToken;

import com.limelight.nvstream.http.ComputerDetails;
import com.limelight.nvstream.http.LimelightCryptoProvider;
import com.limelight.preferences.PreferenceConfiguration;
import org.json.JSONArray;
import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.io.StringReader;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.Signature;
import java.security.cert.CertificateException;
import java.security.cert.CertificateFactory;
import java.security.cert.X509Certificate;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashSet;
import java.util.List;
import java.util.UUID;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.function.Consumer;
import javax.net.ssl.HttpsURLConnection;
import javax.net.ssl.SSLContext;
import javax.net.ssl.SSLSocketFactory;
import javax.net.ssl.TrustManager;
import javax.net.ssl.X509TrustManager;

/** One paired connection attempt. The coordinator handles signaling only. */
final class FlashLinkWanRoute implements AutoCloseable {
    static final class Failure extends IOException {
        Failure(String message, Throwable cause) { super(message, cause); }
    }

    // A rejected identity, session or selection must not enter network recovery.
    static final class Rejected extends Exception {
        Rejected(String message, Throwable cause) { super(message, cause); }
    }

    private static final class RegistrationPending extends Exception { }

    static final String UNPAIRED_HOST =
            "0000000000000000000000000000000000000000000000000000000000000000";
    static final String PAIRING_UNAVAILABLE =
            "此版本不支持跨网配对码。请先在同一局域网内完成配对，再通过 QUIC 跨网连接。";

    private static File bridgeExecutable(Context context) {
        return new File(context.getApplicationInfo().nativeLibraryDir, "libwan_bridge.so");
    }

    static boolean hasLegacyBridge(Context context) {
        File file = bridgeExecutable(context);
        return file.isFile() && file.canExecute();
    }

    static final class LocatedPair {
        final String hostId, hostName;
        final X509Certificate hostCert;
        final int remoteBase;
        final FlashLinkWanRoute route;
        final ComputerDetails.AddressTuple address;

        LocatedPair(String hostId, String hostName, X509Certificate hostCert, int remoteBase,
                    FlashLinkWanRoute route, ComputerDetails.AddressTuple address) {
            this.hostId = hostId;
            this.hostName = hostName;
            this.hostCert = hostCert;
            this.remoteBase = remoteBase;
            this.route = route;
            this.address = address;
        }
    }

    private enum Wait {
        OFFER(35000, "收集手机的连接地址"), ANSWER(60000, "从协调服务取回电脑应答"),
        CHANNEL(125000, "与电脑建立加密串流通道");
        final int timeout;
        final String description;
        Wait(int timeout, String description) { this.timeout = timeout; this.description = description; }
        long deadline() { return SystemClock.elapsedRealtime() + timeout; }
    }
    private static final int MAX_SDP = FlashLinkWanTransport.MAX_SDP;
    private final Context app;
    private X509Certificate hostCert;
    private final LimelightCryptoProvider identity;
    private final FlashLinkReconnect recovery;
    final long requestedAt;
    private long wanStartedAt;
    private String host;
    private final String client;
    private final String session = UUID.randomUUID().toString().replace("-", "");
    private final File directory;
    FlashLinkWanDiagnostics diagnostic;
    private URL endpoint;
    private SSLSocketFactory tls;
    private boolean strictJson;
    private boolean hostQuicOnly;
    private boolean waitForRegistration;
    private long setupDeadline = Long.MAX_VALUE;
    private volatile long quicHandle;
    private int quicBase;
    private volatile String quicPath;
    private boolean optionalRelay;
    private boolean unusedRelay;
    private boolean liveRejected;
    private final FlashLinkLiveTiming liveTiming = new FlashLinkLiveTiming();
    private String iceMapping;
    private Process child;
    private Thread bridgeOutput;
    private volatile HttpsURLConnection activeHttp;
    private volatile boolean closed;
    private String bridgePath;
    private String selectedRoute = "P2P 直连";
    // SessionCore admits one foreground player. Its bridge must outlive a stopped
    // connection Activity that Android may reclaim while the Game remains visible.
    private static FlashLinkWanRoute playing;
    private static final ExecutorService shutdown = Executors.newSingleThreadExecutor(task -> {
        Thread worker = new Thread(task, "FlashLink WAN shutdown");
        worker.setDaemon(true);
        return worker;
    });
    private static volatile Future<?> pendingShutdown;
    private static boolean checkedCache;

    static synchronized void cleanupAbandoned(Context context) {
        if (checkedCache) return;
        checkedCache = true;
        // Snapshot before the first session in this process can create its directory.
        File[] old = context.getCacheDir().listFiles(file -> file.isDirectory()
                && file.getName().matches("wan-[0-9a-f]{32}"));
        if (old != null && old.length > 0) shutdown.execute(() -> {
            for (File directory : old) clearDirectory(directory);
        });
    }

    static synchronized String beginPlayback(FlashLinkWanRoute route) {
        if (playing != null) throw new IllegalStateException("Another WAN player is active");
        playing = route;
        return route.session;
    }

    static synchronized boolean ownsPlayback(String id) {
        return playing != null && playing.session.equals(id);
    }

    static synchronized void playbackEvent(String id, String event) {
        if (!ownsPlayback(id)) return;
        playing.diagnostic.mark(event);
        if (playing.usingQuic()) {
            playing.diagnostic.mark("quic_stats " + playing.quicStats());
            String metrics = playing.pathMetrics();
            if (!metrics.isEmpty()) playing.diagnostic.mark("quic_metrics " + metrics);
            playing.publishLive(true);
        }
    }

    static synchronized void liveSample(String id, int base, boolean persistent, long setupUs, long rttUs) {
        if (!ownsQuicChannel(id, base)) return;
        playing.liveTiming.add(persistent, setupUs, rttUs);
        playing.publishLive(false);
    }

    private String pathMetrics() {
        return FlashLinkQuicExperiment.safeMetrics(FlashLinkQuicTunnel.metrics(quicHandle));
    }

    private void publishLive(boolean flush) {
        String live = liveTiming.snapshot(SystemClock.elapsedRealtime(), flush);
        if (live != null) diagnostic.live(live, pathMetrics());
    }

    static synchronized String quicPlaybackPath(String id) {
        return ownsPlayback(id) ? playing.quicPath : null;
    }

    static synchronized void firstFrame(String id, long presentedAt) {
        if (!ownsPlayback(id) || presentedAt < playing.requestedAt) return;
        playbackEvent(id, "first_frame_presented");
        // Use the frame's presentation timestamp, not the UI callback time.
        playing.diagnostic.mark("first_frame_ms=" + (presentedAt - playing.requestedAt));
        playing.markRecovery("recovery_first_frame_ms", presentedAt);
    }

    private void markRecovery(String metric, long at) {
        long elapsed = recovery.recoveryElapsed(at);
        if (elapsed >= 0) diagnostic.mark(metric + "=" + elapsed);
    }

    private void elapsed(String metric, long startedAt) {
        diagnostic.mark(metric + "=" + (SystemClock.elapsedRealtime() - startedAt));
    }

    private void tunnelReady() {
        // The request includes known-address probes. Both clocks span any
        // authorized handoff. Per-stage timings refer to the final room.
        long readyAt = SystemClock.elapsedRealtime();
        diagnostic.mark("tunnel_ready_ms=" + (readyAt - wanStartedAt));
        diagnostic.mark("request_to_tunnel_ms=" + (readyAt - requestedAt));
        markRecovery("recovery_to_attempt_ms", requestedAt);
        markRecovery("recovery_tunnel_ms", readyAt);
    }

    static synchronized boolean ownsQuicChannel(String id, int base) {
        return ownsPlayback(id) && !playing.liveRejected && playing.usingQuic()
                && playing.quicBase == base && playing.canStartPlayback();
    }

    // Latch a terminal live-channel failure before closing its TLS socket.
    // A later transport timeout must never turn it into a relay request.
    static synchronized void rejectLiveChannel(String id) {
        if (ownsPlayback(id) && playing.usingQuic()) playing.liveRejected = true;
    }

    static synchronized int quicPlaybackPacketSize(String id) {
        if (!ownsPlayback(id) || !playing.usingQuic() || playing.closed) return 0;
        int bytes = FlashLinkQuicTunnel.videoPacketSize(playing.quicHandle);
        if (bytes == 0) {
            // The route was ready at handoff. A busy native try_lock can report
            // "connecting" here, but a revoked or ended tunnel has no budget.
            String status = playing.quicStats();
            if (!status.startsWith("state=ready") && !status.equals("state=connecting")) return 0;
        }
        return FlashLinkQuicExperiment.safeVideoPacketSize(bytes);
    }

    enum Recovery {
        STOP(null), RETRY(null), PERSONAL("direct_lost"), KEEP_PERSONAL("relay_reconnect");

        final String reason;
        Recovery(String reason) { this.reason = reason; }
    }

    // Take one native status snapshot. A terminal state must never be
    // mistaken for an ordinary interruption with no relay preference.
    static synchronized Recovery playbackRecovery(String id) {
        if (id == null) return Recovery.RETRY;
        if (!ownsPlayback(id) || playing.closed || playing.liveRejected || playing.quicTerminal())
            return Recovery.STOP;
        if (!playing.optionalRelay) return Recovery.RETRY;
        return FlashLinkQuicDescription.Wire.ICE.path.equals(playing.quicPath)
                ? Recovery.PERSONAL : Recovery.KEEP_PERSONAL;
    }

    static synchronized boolean maySwitchLive(String id) {
        return ownsPlayback(id) && playing.optionalRelay && !playing.closed && !playing.liveRejected
                && FlashLinkQuicDescription.Wire.ICE.path.equals(playing.quicPath);
    }

    static synchronized FlashLinkReconnect.TunnelStatus playbackStatus(String id) {
        if (!ownsPlayback(id) || playing.closed || playing.liveRejected)
            return FlashLinkReconnect.TunnelStatus.STOP;
        if (!playing.usingQuic()) return FlashLinkReconnect.TunnelStatus.WAIT;
        return FlashLinkReconnect.tunnelStatus(FlashLinkQuicTunnel.stats(playing.quicHandle));
    }

    // Activity results can be delivered before onDestroy. Publish the old
    // room's shutdown job before the parent can open its replacement.
    static synchronized Recovery finishForRecovery(String id) {
        Recovery action = playbackRecovery(id);
        endPlayback(id);
        return action;
    }

    static synchronized void endPlayback(String id) {
        if (ownsPlayback(id)) {
            playing.publishLive(true);
            playing.close();
            playing = null;
        }
    }

    FlashLinkWanRoute(Context context, X509Certificate hostCert, LimelightCryptoProvider identity,
                      FlashLinkReconnect recovery) throws Exception {
        this(context, hostCert, identity, recovery, SystemClock.elapsedRealtime());
    }

    FlashLinkWanRoute(Context context, X509Certificate hostCert, LimelightCryptoProvider identity,
                      FlashLinkReconnect recovery, long requestedAt) throws Exception {
        app = context.getApplicationContext();
        this.requestedAt = requestedAt;
        cleanupAbandoned(app);
        this.hostCert = hostCert;
        this.identity = identity;
        this.recovery = recovery;
        host = FlashLinkConsent.fingerprint(hostCert);
        client = FlashLinkConsent.fingerprint(identity.getClientCertificate());
        directory = new File(app.getCacheDir(), "wan-" + session);
        diagnostic = new FlashLinkWanDiagnostics(app, host, session);
    }

    FlashLinkWanRoute(Context context, LimelightCryptoProvider identity,
                      FlashLinkReconnect recovery) throws Exception {
        app = context.getApplicationContext();
        this.requestedAt = SystemClock.elapsedRealtime();
        cleanupAbandoned(app);
        this.hostCert = null;
        this.identity = identity;
        this.recovery = recovery;
        this.host = UNPAIRED_HOST;
        this.client = FlashLinkConsent.fingerprint(identity.getClientCertificate());
        this.directory = new File(app.getCacheDir(), "wan-" + session);
        this.diagnostic = new FlashLinkWanDiagnostics(app, "pair", session);
    }

    void expectNewRegistration() {
        waitForRegistration = true;
    }

    LocatedPair openPairing(String oneTimeCode, FlashLinkSignalProfile config,
                            Consumer<String> onProgress) throws Exception {
        if (!hasLegacyBridge(app)) throw new Rejected(PAIRING_UNAVAILABLE, null);
        if (oneTimeCode == null || oneTimeCode.isEmpty()) {
            throw new Rejected("配对码无效或已使用，请重新输入电脑端的 8 位跨网配对码。", null);
        }
        configure(config, true);
        FlashLinkConnectionProgress progress = new FlashLinkConnectionProgress(false);
        Consumer<String> emitProgress = detail -> {
            if (!closed) onProgress.accept(detail);
        };
        emitProgress.accept("正在使用配对码查找电脑…");
        JSONObject location = exchange("pair-locate", oneTimeCode);
        if (location == null) {
            throw new Rejected("配对码无效或已过期，请在电脑端重新获取 8 位跨网配对码。", null);
        }
        String hostId = location.optString("host", "");
        String certB64 = location.optString("cert", "");
        int base = location.optInt("base", 0);
        if (!hostId.matches("[0-9a-f]{64}") || certB64.isEmpty() || base < 1032 || base > 65514) {
            throw new Rejected("信令返回的电脑信息无效，请重新获取配对码后重试。", null);
        }
        byte[] certDer;
        X509Certificate parsedCert;
        try {
            certDer = Base64.decode(certB64, Base64.DEFAULT);
            if (!FlashLinkSession.verifyCertificate(hostId, certDer)) {
                throw new CertificateException("Host certificate fingerprint mismatch");
            }
            parsedCert = (X509Certificate) CertificateFactory.getInstance("X.509")
                    .generateCertificate(new ByteArrayInputStream(certDer));
            if (!MessageDigest.isEqual(certDer, parsedCert.getEncoded())
                    || !FlashLinkConsent.matches(hostId, parsedCert)) {
                throw new CertificateException("Host certificate verification failed");
            }
        } catch (Exception e) {
            throw new Rejected("信令返回的电脑证书与指纹不一致，已停止配对。", e);
        }
        String hostName = sanitizeHostName(location.optString("name", ""));
        this.host = hostId;
        this.hostCert = parsedCert;
        this.diagnostic = new FlashLinkWanDiagnostics(app, hostId, session);
        if (!config.alternate.isEmpty()) diagnostic.mark("stun_alternate_configured");
        diagnostic.mark("pair_host_located");
        FlashLinkTurn savedTurn = null;
        try {
            savedTurn = FlashLinkTurnStore.active(app, hostId);
        } catch (Exception ignored) {
            // An unreadable optional relay config must not block first-time pairing.
        }
        FlashLinkTurn turn = personalTurn(location, savedTurn);
        progress.onMilestone("host_online");
        emitProgress.accept(progress.detailText());
        Future<?> previous = pendingShutdown;
        if (previous != null) previous.get();
        checkOpen();
        startBridge(config.stun, config.alternate, base, turn, true, progress, emitProgress);
        String offer = FlashLinkWanProbe.offer(waitFile("local.sdp", Wait.OFFER, MAX_SDP), turn != null);
        diagnostic.mark("pair_offer_collected");
        exchange("pair-offer", oneTimeCode + "\n" + offer);
        diagnostic.mark("pair_offer_accepted");
        progress.onMilestone("offer_accepted");
        emitProgress.accept(progress.detailText());
        long deadline = Wait.ANSWER.deadline();
        JSONObject answer;
        while ((answer = exchange("pair-read", "")) == null) {
            diagnostic.mark("pair_answer_pending");
            pause(Wait.ANSWER, deadline, 1150);
        }
        diagnostic.mark("pair_answer_received");
        String description;
        try {
            description = verifiedAnswer(answer, "pair-answer");
        } catch (Exception e) {
            diagnostic.mark("pair_answer_verification_failed");
            throw new Rejected("已收到电脑应答，但配对身份、签名或有效时间验证失败。", e);
        }
        diagnostic.mark("pair_answer_verified");
        if (FlashLinkWanProbe.hasRelayCandidate(description)) {
            diagnostic.mark("unexpected_host_relay");
            throw new Rejected("电脑提供了旧版中转线路。请更新 Windows 端后重试。", null);
        }
        synchronized (this) {
            checkOpen();
            File pending = new File(directory, "answer.tmp");
            try (OutputStream out = new FileOutputStream(pending)) {
                out.write(description.getBytes(StandardCharsets.UTF_8));
            }
            if (!pending.renameTo(new File(directory, "remote.sdp"))) {
                throw new IOException("ICE handoff failed");
            }
        }
        diagnostic.mark("pair_answer_handed_to_bridge");
        progress.onMilestone("answer_handed_to_bridge");
        emitProgress.accept(progress.detailText());
        if (!("127.0.0.1:" + base).equals(waitFile("ready", Wait.CHANNEL, 128).trim())) {
            throw new IOException("Unexpected bridge endpoint");
        }
        String selected;
        try (InputStream in = new FileInputStream(new File(directory, "route"))) {
            selected = read(in, 32).trim();
        }
        if (!FlashLinkWanProbe.allowsRoute(selected, turn)) {
            diagnostic.mark("unexpected_route");
            throw new Rejected("实际连接路径与中继设置不符。请检查自建中继并重试。", null);
        }
        checkOpen();
        bridgePath = selected;
        selectedRoute = FlashLinkWanProbe.routeLabel(selected);
        unusedRelay = turn != null && !turn.relayOnly && !"relay".equals(selected);
        progress.onRouteSelected(selected);
        emitProgress.accept(progress.detailText());
        diagnostic.mark("pair_bridge_ready path=" + selected);
        return new LocatedPair(hostId, hostName, parsedCert, base, this,
                new ComputerDetails.AddressTuple("127.0.0.1", base));
    }

    private static String sanitizeHostName(String raw) {
        if (raw == null) return "Windows 电脑";
        String trimmed = raw.trim();
        if (trimmed.isEmpty() || trimmed.length() > 100
                || trimmed.codePoints().anyMatch(c -> Character.isISOControl(c)
                || Character.getType(c) == Character.FORMAT || c == 0xfffd)) {
            return "Windows 电脑";
        }
        return trimmed;
    }

    private JSONObject locatePaired(Consumer<String> onProgress) throws Exception {
        long started = SystemClock.elapsedRealtime();
        while (true) {
            try {
                JSONObject location = locate();
                waitForRegistration = false;
                return location;
            } catch (RegistrationPending pending) {
                long delay = FlashLinkSession.registrationRetryDelay(
                        waitForRegistration, 404, SystemClock.elapsedRealtime() - started);
                if (delay < 0) {
                    waitForRegistration = false;
                    throw new Rejected("当前信令服务器找不到这台已配对电脑。请确认电脑在线、两端选择了同一信令服务，并检查手机授权。", null);
                }
                if (onProgress != null && !closed) {
                    onProgress.accept("配对已完成，正在等待电脑更新授权信息…");
                }
                sleepInterruptibly(delay);
            }
        }
    }

    private void sleepInterruptibly(long millis) throws Exception {
        long end = SystemClock.elapsedRealtime() + Math.max(0, millis);
        while (true) {
            checkOpen();
            long left = end - SystemClock.elapsedRealtime();
            if (left <= 0) break;
            Thread.sleep(Math.min(150, left));
        }
    }

    private synchronized void configure(FlashLinkSignalProfile config, boolean strictJson) throws Exception {
        if (endpoint != null) throw new Rejected("本次连接请求已发送。", null);
        if (config == null) {
            throw new Rejected("信令配置无效。请在高级连接设置中重新导入，或选择官方信令。", null);
        }
        endpoint = config.origin.resolve("/v2/exchange").toURL();
        tls = pinnedService(config.pin);
        this.strictJson = strictJson;
    }

    // The native tunnel will independently verify both envelopes and the local nonce.
    static final class QuicTranscript {
        final String offer, answer, session;
        final int base;

        QuicTranscript(JSONObject offer, JSONObject answer, String session, int base) {
            this.offer = offer.toString();
            this.answer = answer.toString();
            this.session = session;
            this.base = base;
        }
    }

    interface NewRoom {
        FlashLinkWanRoute create() throws Exception;
    }

    static final class Opened {
        final FlashLinkWanRoute route;
        final ComputerDetails.AddressTuple address;

        Opened(FlashLinkWanRoute route, ComputerDetails.AddressTuple address) {
            this.route = route;
            this.address = address;
        }
    }

    // This is the only place an automatic attempt may start a second room.
    // A failed signature, TLS exception or generic timeout never reaches it.
    Opened openPreferred(FlashLinkQuicExperiment policy, FlashLinkTurn turn,
                         FlashLinkSignalProfile config, Consumer<String> progress,
                         NewRoom fresh) throws Exception {
        wanStartedAt = SystemClock.elapsedRealtime();
        diagnostic.mark("transport_preference=" + FlashLinkQuicExperiment.preference(policy));
        String recovering = recovery.relayReason();
        if (recovering != null && (policy == null || !policy.mixed(turn)))
            throw new Rejected("个人中继或配对设置已变更，请重新连接。", null);
        // Automatic discovery and forced ICE both omit a numeric endpoint.
        if (policy == null || (!policy.ice && !FlashLinkQuicDescription.eligible(true, true, turn, policy.endpoint))) {
            return new Opened(this, openBridge(turn, config, progress, null, null));
        }
        if (!policy.automatic && !BuildConfig.DEBUG)
            throw new Rejected("此版本不支持强制 QUIC 测试。", null);
        if (policy.wire == FlashLinkQuicDescription.Wire.TURN) {
            if (turn == null || !turn.relayOnly)
                throw new Rejected("QUIC 中继需要配置个人 TURN 并启用始终使用中继。", null);
        } else if (policy.ice && turn != null && (turn.relayOnly || !policy.automatic)) {
            throw new Rejected("QUIC ICE 直连测试不能启用自建中继。", null);
        }

        long now = SystemClock.elapsedRealtime();
        // One overall setup budget across both transports. Recovery may be shorter.
        setupDeadline = recovery.deadline > 0 ? recovery.deadline :
                now + Wait.OFFER.timeout + Wait.ANSWER.timeout + Wait.CHANNEL.timeout;
        if (policy.automatic && policy.ice) {
            diagnostic.mark("quic_auto_requested");
            String reason = policy.bridgeReason(FlashLinkQuicExperiment.supportsIce(),
                    PreferenceConfiguration.readPreferences(app).audioConfiguration.channelCount);
            if (reason != null) {
                diagnostic.mark(reason);
                if (recovering != null) throw new Rejected("无法继续本次个人中继连接，请重新连接。", null);
                return new Opened(this, openBridge(turn, config, progress, null, reason));
            }
        }
        if (recovering != null) return openPersonal(policy, turn, config, progress, recovering);
        String key = policy.key(host, networkHandle());
        configure(config, true);
        progress.accept("正在查找电脑…");
        JSONObject location = locatePaired(progress);
        // A new personal TURN backup changes the fallback policy even if
        // the primary ICE description and network handle have not changed.
        if (policy.automatic && !policy.mixed(turn) && !hostQuicOnly && hasLegacyBridge(app)
                && FlashLinkQuicExperiment.cooldown.active(key, now)) {
            diagnostic.mark("quic_cooldown");
            return new Opened(this, openBridge(turn, config, progress, location, "quic_cooldown"));
        }
        String unsupported = availability(location, policy.wire, policy.mixed(turn));
        if (unsupported != null) {
            diagnostic.mark(unsupported);
            if (policy.automatic) {
                // No offer has been sent. Use the authorized locate response
                // directly, with no extra GET or second locate for old hosts.
                return new Opened(this, openBridge(turn, config, progress, location, unsupported));
            }
            if (!policy.ice && "quic_description_host_unavailable".equals(unsupported)
                    && recovery.retryRegistration(SystemClock.elapsedRealtime(), closed))
                throw new Failure("等待电脑重新注册 QUIC 直连端点。", null);
            throw new Rejected("当前信令服务或电脑不支持所选的 QUIC 测试。", null);
        }
        recovery.located();
        ComputerDetails.AddressTuple address = openQuic(policy, location, config, turn, progress, "none");
        if (address != null) return new Opened(this, address);

        checkOpen();
        close();
        progress.accept("直连没有响应，正在尝试其他跨网线路…");
        FlashLinkWanRoute next = fresh.create();
        next.wanStartedAt = wanStartedAt;
        next.elapsed("previous_attempt_ms", wanStartedAt);
        next.setupDeadline = setupDeadline;
        next.checkOpen();
        next.diagnostic.mark("transport_preference=" + FlashLinkQuicExperiment.preference(policy));
        if (iceMapping != null) next.diagnostic.mark("previous_ice_mapping=" + iceMapping);
        if (policy.mixed(turn)) {
            // If this is already a playback recovery, subsequent registration
            // retries must stay on the selected personal relay too.
            recovery.requestRelay("ice_no_response");
            return next.openPersonal(policy, turn, config, progress, "ice_no_response");
        }
        String reason = policy.ice ? "ice_no_response" : "quic_no_response";
        next.diagnostic.mark("transport_fallback=" + reason);
        FlashLinkQuicExperiment.cooldown.missed(key, SystemClock.elapsedRealtime());
        return new Opened(next, next.openBridge(turn, config, progress, null, reason));
    }

    // Always locate and verify again. A recovery is pinned to personal TURN
    // for its lifetime and cannot recurse into automatic path selection.
    private Opened openPersonal(FlashLinkQuicExperiment direct, FlashLinkTurn turn,
                                FlashLinkSignalProfile config, Consumer<String> progress,
                                String reason) throws Exception {
        FlashLinkQuicExperiment relay = direct.personalRelay(turn);
        diagnostic.mark("path_fallback=" + reason);
        checkOpen();
        configure(config, true);
        progress.accept("正在通过个人 TURN 重新连接…");
        JSONObject location = locatePaired(progress);
        String unsupported = availability(location, relay.wire, false);
        if (unsupported != null) {
            diagnostic.mark(unsupported);
            throw new Rejected("电脑或信令服务已不支持本次个人中继连接。", null);
        }
        recovery.located();
        return new Opened(this, openQuic(relay, location, config, turn, progress, reason));
    }

    private long networkHandle() {
        android.net.ConnectivityManager manager = app.getSystemService(android.net.ConnectivityManager.class);
        android.net.Network network = manager == null ? null : manager.getActiveNetwork();
        return network == null ? 0 : network.getNetworkHandle();
    }

    private String availability(JSONObject location, FlashLinkQuicDescription.Wire wire, boolean mixed)
            throws Exception {
        try {
            boolean host = FlashLinkQuicDescription.hostSupports(location.opt(wire.flag), location.opt("base"));
            FlashLinkQuicDescription.Wire turn = FlashLinkQuicDescription.Wire.TURN;
            boolean turnHost = !mixed || FlashLinkQuicDescription.hostSupports(location.opt(turn.flag), location.opt("base"));
            boolean relay = (!mixed && wire != turn) || FlashLinkQuicDescription.hostRelay(
                    location.opt("clientTurnSupported"), location.opt("relaySupported"));
            if (!host || !turnHost || !relay)
                return "quic_description_host_unavailable";
            long started = SystemClock.elapsedRealtime();
            JSONObject service = request("capabilities", null, false);
            elapsed("capabilities_ms", started);
            return service == null || !supportsQuicDescriptions(service, wire)
                    || (mixed && !supportsQuicDescriptions(service, turn))
                    ? "quic_description_service_unavailable" : null;
        } catch (IllegalArgumentException | org.json.JSONException invalid) {
            throw new Rejected("跨网服务或电脑返回了无效的传输能力。", invalid);
        }
    }

    private QuicTranscript negotiateQuic(JSONObject location, String trusted, String description,
                                          FlashLinkQuicDescription.Wire wire) throws Exception {
        try {
            JSONObject offer = postOffer(description);
            JSONObject answer = readAnswer();
            Object time = answer.opt("time");
            if (answer.length() != 8 || !(time instanceof Integer || time instanceof Long)
                    || answer.getString("cert").length() > 8192 || answer.getString("sig").length() > 1400)
                throw new CertificateException("Invalid WAN envelope");
            String reply = verifiedAnswer(answer);
            String hash = dataHash(description);
            int base = location.getInt("base");
            if (trusted == null) FlashLinkQuicDescription.checkIceAnswer(reply, hash, base, wire);
            else FlashLinkQuicDescription.checkAnswer(reply, hash, trusted, base);
            checkOpen();
            diagnostic.mark("quic_description_verified");
            return new QuicTranscript(offer, answer, session, base);
        } catch (java.security.GeneralSecurityException | IllegalArgumentException | org.json.JSONException invalid) {
            throw new Rejected("无法验证本次 QUIC 连接的签名、授权或端点。", invalid);
        }
    }

    // A null result requires native proof of silence in the expected phase.
    private ComputerDetails.AddressTuple openQuic(FlashLinkQuicExperiment policy, JSONObject location,
                                                  FlashLinkSignalProfile config, FlashLinkTurn turn,
                                                  Consumer<String> onProgress, String fallback) throws Exception {
        try {
            String trusted = policy.ice ? null : FlashLinkQuicDescription.endpoint(policy.endpoint);
            X509Certificate cert = identity.getClientCertificate();
            FlashLinkQuicSigner signer = new FlashLinkQuicSigner(identity.getClientPrivateKey(), cert.getPublicKey());
            Future<?> previous = pendingShutdown;
            if (previous != null) previous.get();
            synchronized (this) {
                checkOpen();
                quicHandle = FlashLinkQuicTunnel.create();
                if (quicHandle <= 0) throw new Rejected("已有 QUIC 连接正在运行。", null);
            }
            onProgress.accept("正在验证已配对电脑的 QUIC 连接信息…");
            boolean relay = policy.wire == FlashLinkQuicDescription.Wire.TURN;
            // Keep the full direct checklist when there is no second path.
            boolean bridgeFallback = policy.automatic && !hostQuicOnly && hasLegacyBridge(app);
            boolean canRetry = bridgeFallback || policy.mixed(turn);
            String description;
            long gather = SystemClock.elapsedRealtime();
            if (relay) {
                diagnostic.mark("relay_required");
                description = FlashLinkQuicTunnel.turnOffer(quicHandle, "turn:" + turn.address(),
                        turn.username, turn.password);
            } else {
                description = policy.ice ? FlashLinkQuicTunnel.iceOfferObserved(quicHandle, config.stun,
                        config.alternate, canRetry && policy.automaticDirectIce(turn))
                        : FlashLinkQuicDescription.OFFER;
                if (policy.ice) {
                    iceMapping = FlashLinkQuicExperiment.safeMapping(FlashLinkQuicTunnel.iceMapping(quicHandle));
                    diagnostic.mark("ice_mapping=" + iceMapping);
                }
            }
            if (policy.ice) elapsed("gather_ms", gather);
            checkOpen();
            if (description == null) {
                if (relay) {
                    diagnostic.mark("quic_turn_gather_failed");
                    throw new Rejected("无法获取个人 TURN 中继地址。请检查账号、网络和服务端的 IPv4 中继支持。", null);
                }
                diagnostic.mark("quic_ice_gather_failed");
                if (bridgeFallback && policy.automaticDirectIce(turn)) {
                    // Local candidate gathering only. No signed QUIC offer or
                    // TURN authentication has occurred. Reuse this locate.
                    synchronized (this) {
                        checkOpen();
                        FlashLinkQuicTunnel.close(quicHandle);
                        quicHandle = 0;
                    }
                    return openBridge(turn, config, onProgress, location, "quic_ice_gather_failed");
                }
                throw new Rejected("无法收集 QUIC 直连地址，请检查调试组件和网络设置。", null);
            }
            QuicTranscript pair = negotiateQuic(location, trusted, description, policy.wire);
            onProgress.accept(relay ? "正在通过个人中继建立 QUIC 连接…" : "正在建立 QUIC 直连…");
            String error = policy.ice
                    ? FlashLinkQuicTunnel.connectIceForSession(quicHandle, pair.offer, pair.answer, pair.session,
                            host, pair.base, cert.getEncoded(), signer, policy.mixed(turn))
                    : FlashLinkQuicTunnel.connect(quicHandle, pair.offer, pair.answer, pair.session, host,
                            trusted, pair.base, cert.getEncoded(), signer, bridgeFallback);
            checkOpen();
            String status = error == null ? quicStats() : FlashLinkQuicExperiment.safeStats("state=" + error);
            if (error != null || !status.startsWith("state=ready")) {
                diagnostic.mark("quic_connect_failed " + status);
                long now = SystemClock.elapsedRealtime();
                if (canRetry && (policy.maySwitch(error, closed, now, setupDeadline)
                        || policy.mayRetrySilentIce(error, turn, closed, now, setupDeadline))) return null;
                if ("ice_no_response".equals(error) || "no_response".equals(error))
                    throw new Rejected("跨网直连无响应，请检查网络或配置个人 TURN。", null);
                FlashLinkWanProbe.checkQuicPeer(status);
                if (FlashLinkQuicExperiment.terminal(status))
                    throw new Rejected("QUIC 连接已拒绝。请核对配对身份、端点和电脑端授权。", null);
                if (policy.automatic || policy.ice)
                    throw new Rejected("未能完成 QUIC 验证，请检查两端网络后重新连接。", null);
                throw new Failure("无法建立 QUIC 直连，请检查两端 UDP 网络。", null);
            }
            synchronized (this) {
                checkOpen();
                if (policy.ice) {
                    int elapsed = FlashLinkQuicTunnel.iceNominationMillis(quicHandle);
                    if (elapsed >= 0) diagnostic.mark("ice_nomination_ms=" + elapsed);
                    int handshake = FlashLinkQuicTunnel.quicHandshakeMillis(quicHandle);
                    if (handshake >= 0) diagnostic.mark("quic_handshake_ms=" + handshake);
                }
                quicBase = pair.base;
                optionalRelay = policy.recoverOnPersonalRelay(turn);
                quicPath = FlashLinkQuicExperiment.readyPath(status, policy.wire.path);
                if (relay && !FlashLinkQuicDescription.Wire.TURN.path.equals(quicPath))
                    throw new Rejected("实际连接路径与要求的个人中继不符，已停止连接。", null);
                unusedRelay = optionalRelay && FlashLinkQuicDescription.Wire.ICE.path.equals(quicPath);
                selectedRoute = "personal_turn".equals(quicPath) ? "QUIC 个人中继" : "QUIC 直连";
                diagnostic.mark("quic_ready path=" + quicPath + " transport=quic-v2 fallback=" + fallback);
                tunnelReady();
                return new ComputerDetails.AddressTuple("127.0.0.1", pair.base);
            }
        } catch (LinkageError missing) {
            close();
            throw new Rejected("此版本缺少 QUIC 传输组件。", missing);
        } catch (Exception failure) {
            close();
            throw failure;
        }
    }

    boolean usingQuic() { return quicPath != null; }
    String quicStats() {
        return FlashLinkQuicExperiment.safeStats(FlashLinkQuicTunnel.stats(quicHandle));
    }

    boolean quicTerminal() {
        return usingQuic() && FlashLinkQuicExperiment.terminal(quicStats());
    }

    int playbackFailure() {
        int kind = usingQuic() ? FlashLinkWanProbe.quicFailure(quicStats()) : 0;
        return kind == 0 && closed ? FlashLinkSession.NETWORK_ERROR : kind;
    }

    boolean canStartPlayback() {
        return playbackFailure() == 0;
    }

    private static boolean supportsQuicDescriptions(JSONObject service, FlashLinkQuicDescription.Wire wire)
            throws org.json.JSONException {
        JSONArray list = service.getJSONArray("capabilities");
        Object[] names = new Object[list.length()];
        for (int i = 0; i < names.length; i++) names[i] = list.get(i);
        return FlashLinkQuicDescription.supports(service.opt("protocol"), names, wire);
    }

    // Android JSONObject accepts duplicate keys and trailing input by default.
    // A malformed feature response must never be mistaken for an older peer.
    private static void requireUniqueFields(String body) throws Rejected {
        try (JsonReader reader = new JsonReader(new StringReader(body))) {
            HashSet<String> fields = new HashSet<>();
            reader.beginObject();
            while (reader.hasNext()) {
                if (!fields.add(reader.nextName())) throw new IOException("Duplicate signaling field");
                reader.skipValue();
            }
            reader.endObject();
            if (reader.peek() != JsonToken.END_DOCUMENT) throw new IOException("Trailing signaling data");
        } catch (IOException | IllegalStateException invalid) {
            throw new Rejected("协调服务返回了无效的连接信息。", invalid);
        }
    }

    private ComputerDetails.AddressTuple openBridge(FlashLinkTurn savedTurn, FlashLinkSignalProfile config,
            Consumer<String> onProgress, JSONObject location, String fallback) throws Exception {
        if (!hasLegacyBridge(app)) {
            diagnostic.mark("legacy_bridge_unavailable");
            throw new Rejected(FlashLinkQuicExperiment.withoutBridgeMessage(fallback), null);
        }
        if (location == null) configure(config, fallback != null);
        FlashLinkConnectionProgress progress = new FlashLinkConnectionProgress(savedTurn != null && savedTurn.relayOnly);
        Consumer<String> emitProgress = detail -> {
            if (!closed) onProgress.accept(detail);
        };
        if (!config.alternate.isEmpty()) diagnostic.mark("stun_alternate_configured");
        progress.onMilestone("locating");
        emitProgress.accept(progress.detailText());
        if (location == null) location = locatePaired(emitProgress);
        if (hostQuicOnly) {
            diagnostic.mark("host_legacy_bridge_unavailable");
            throw new Rejected(fallback == null
                    ? "此电脑仅支持 QUIC 跨网连接。请在高级连接设置中将跨网传输改为自动模式。"
                    : FlashLinkQuicExperiment.withoutBridgeMessage(fallback), null);
        }
        int base = location.getInt("base");
        if (base < 1032 || base > 65514) throw new IOException("Invalid host port");
        recovery.located();
        diagnostic.mark("host_online");
        FlashLinkTurn turn = personalTurn(location, savedTurn);
        progress.onMilestone("host_online");
        emitProgress.accept(progress.detailText());
        // A previous player can still be releasing its loopback ports and TURN allocation.
        Future<?> previous = pendingShutdown;
        if (previous != null) previous.get();
        checkOpen();
        long gather = SystemClock.elapsedRealtime();
        startBridge(config.stun, config.alternate, base, turn, false, progress, emitProgress);
        String offer = FlashLinkWanTransport.offer(waitFile("local.sdp", Wait.OFFER, MAX_SDP), turn != null);
        elapsed("gather_ms", gather);
        diagnostic.mark("offer_collected");
        postOffer(offer);
        diagnostic.mark("offer_accepted");
        progress.onMilestone("offer_accepted");
        emitProgress.accept(progress.detailText());
        JSONObject answer = readAnswer();
        diagnostic.mark("answer_received");
        String description;
        try {
            description = verifiedAnswer(answer);
        } catch (Exception e) {
            diagnostic.mark("answer_verification_failed");
            throw new Rejected("已收到电脑应答，但配对身份、签名或有效时间验证失败。", e);
        }
        diagnostic.mark("answer_verified");
        if (FlashLinkWanProbe.hasRelayCandidate(description)) {
            diagnostic.mark("unexpected_host_relay");
            throw new Rejected("电脑提供了旧版中转线路。请更新 Windows 端后重试。", null);
        }
        FlashLinkWanTransport.Selection selection;
        try {
            selection = FlashLinkWanTransport.selection(dataHash(offer), description);
        } catch (IllegalArgumentException invalid) {
            diagnostic.mark("answer_transport_rejected");
            throw new Rejected("电脑应答中的传输方式无效或与本次请求不匹配。", invalid);
        }
        synchronized (this) {
            checkOpen();
            File pending = new File(directory, "answer.tmp");
            try (OutputStream out = new FileOutputStream(pending)) { out.write(description.getBytes(StandardCharsets.UTF_8)); }
            if (!pending.renameTo(new File(directory, "remote.sdp"))) throw new IOException("ICE handoff failed");
        }
        diagnostic.mark("answer_handed_to_bridge");
        progress.onMilestone("answer_handed_to_bridge");
        emitProgress.accept(progress.detailText());
        if (!("127.0.0.1:" + base).equals(waitFile("ready", Wait.CHANNEL, 128).trim())) {
            throw new IOException("Unexpected bridge endpoint");
        }
        String selected;
        // The bridge publishes its selected route atomically before the ready marker.
        try (InputStream in = new FileInputStream(new File(directory, "route"))) {
            selected = read(in, 32).trim();
        }
        if (!FlashLinkWanProbe.allowsRoute(selected, turn)) {
            diagnostic.mark("unexpected_route");
            throw new Rejected("实际连接路径与此电脑的中继设置不符。请检查自建中继并重试。", null);
        }
        checkOpen();
        bridgePath = selected;
        selectedRoute = FlashLinkWanProbe.routeLabel(selected);
        unusedRelay = turn != null && !turn.relayOnly && !"relay".equals(selected);
        progress.onRouteSelected(selected);
        emitProgress.accept(progress.detailText());
        diagnostic.mark(selection.readyEvent(selected, fallback));
        tunnelReady();
        return new ComputerDetails.AddressTuple("127.0.0.1", base);
    }

    String selectedPath() { return usingQuic() ? quicPath : bridgePath; }
    String selectedRoute() { return selectedRoute; }
    boolean hasUnusedRelay() { return unusedRelay; }

    private FlashLinkTurn personalTurn(JSONObject location, FlashLinkTurn saved) throws Failure {
        if (saved == null) return null;
        if (!location.optBoolean("clientTurnSupported", false) || !location.optBoolean("relaySupported", false)) {
            diagnostic.mark("relay_custom_unsupported");
            if (saved.relayOnly) {
                throw new Failure("已设为始终使用自建中继。请更新电脑端和协调服务以支持此连接方式。", null);
            }
            return null;
        }
        diagnostic.mark("relay_custom_configured");
        if (saved.relayOnly) diagnostic.mark("relay_required");
        return saved;
    }

    private synchronized void startBridge(String stun, String alternateStun, int base, FlashLinkTurn turn,
                                          boolean allowPair, FlashLinkConnectionProgress progress,
                                          Consumer<String> emitProgress)
            throws Exception {
        checkOpen();
        if (!directory.mkdir()) throw new IOException("Cannot create private session directory");
        if (turn != null) {
            // The bridge consumes the file from this app-private session before gathering candidates.
            try (OutputStream out = new FileOutputStream(new File(directory, "turn.json"))) {
                out.write(FlashLinkTurnStore.json(turn).toString().getBytes(StandardCharsets.UTF_8));
            }
        }
        File executable = bridgeExecutable(app);
        List<String> command = new ArrayList<>(Arrays.asList(executable.toString(), "--role", "client",
                "--base", String.valueOf(base), "--signal-dir", directory.toString(), "--stun", stun));
        if (!alternateStun.isEmpty()) {
            command.add("--stun-alternate");
            command.add(alternateStun);
        }
        if (allowPair) {
            command.add("--allow-pair");
            command.add("1");
        }
        child = new ProcessBuilder(command).redirectErrorStream(true).start();
        final Process process = child;
        bridgeOutput = new Thread(() -> {
            try (BufferedReader in = new BufferedReader(new InputStreamReader(
                    process.getInputStream(), StandardCharsets.UTF_8))) {
                String line;
                while ((line = in.readLine()) != null) {
                    diagnostic.nativeEvent(line);
                    observeBridgeProgress(line, progress, emitProgress);
                }
            } catch (IOException ignored) { }
        }, "FlashLink WAN bridge");
        bridgeOutput.start();
    }

    private void observeBridgeProgress(String line, FlashLinkConnectionProgress progress,
                                       Consumer<String> emitProgress) {
        if (line.length() > 512 || !line.startsWith("{")) return;
        try {
            JSONObject item = new JSONObject(line);
            String event = item.optString("event");
            synchronized (progress) {
                FlashLinkConnectionProgress.Stage before = progress.stage();
                if ("wan_trace".equals(event)) {
                    progress.onMilestone(item.optString("stage"));
                } else if ("connected".equals(event)) {
                    progress.onNativeConnected(item.optString("local_candidate"), item.optString("remote_candidate"));
                }
                if (progress.stage() != before) emitProgress.accept(progress.detailText());
            }
        } catch (org.json.JSONException ignored) { }
    }

    private String waitFile(String name, Wait stage, int limit) throws Exception {
        File file = new File(directory, name);
        long deadline = stage.deadline();
        while (!file.isFile()) pause(stage, deadline, 100);
        checkOpen();
        try (InputStream in = new FileInputStream(file)) { return read(in, limit); }
    }

    private void pause(Wait stage, long deadline, long millis) throws Exception {
        checkOpen();
        try {
            int code = child.exitValue();
            // The child has exited; allow its reader to consume the final ICE events.
            bridgeOutput.join(500);
            diagnostic.mark(stage.name() + "_bridge_exit=" + code);
            if (stage == Wait.CHANNEL || stage == Wait.OFFER) {
                String reason = diagnostic.failureMessage();
                if (reason != null) throw new Failure(reason, null);
            }
            throw new Failure(stage.description + "时，手机的连接引擎已退出。可复制连接诊断。", null);
        } catch (IllegalThreadStateException running) { }
        waitForResponse(stage, deadline, millis);
    }

    private void waitForResponse(Wait stage, long deadline, long millis) throws Exception {
        long remaining = deadline - SystemClock.elapsedRealtime();
        if (remaining <= 0) {
            diagnostic.mark(stage.name() + "_timeout");
            if (stage == Wait.OFFER || stage == Wait.CHANNEL) {
                String reason = diagnostic.failureMessage();
                if (reason != null) throw new Failure(reason, null);
            }
            throw new Failure(stage.description + "超时。可复制连接诊断。", null);
        }
        long sleepEnd = SystemClock.elapsedRealtime() + Math.min(millis, remaining);
        while (true) {
            checkOpen();
            long left = sleepEnd - SystemClock.elapsedRealtime();
            if (left <= 0) break;
            Thread.sleep(Math.min(150, left));
        }
    }

    private void checkOpen() throws IOException {
        if (closed) throw new IOException("Session closed");
        if (SystemClock.elapsedRealtime() >= setupDeadline) throw new Failure("跨网连接超时。", null);
        if (recovery.deadline > 0 && SystemClock.elapsedRealtime() >= recovery.deadline) {
            throw new IOException("Recovery expired");
        }
    }

    private JSONObject exchange(String op, String data) throws Exception {
        return request(op, signedRequest(op, data), false);
    }

    private JSONObject locate() throws Exception {
        long started = SystemClock.elapsedRealtime();
        JSONObject location = request("locate", signedRequest("locate", ""), false);
        try {
            hostQuicOnly = FlashLinkQuicDescription.hostQuicOnly(location::opt);
        } catch (IllegalArgumentException invalid) {
            throw new Rejected("信令服务返回的电脑传输能力无效。", invalid);
        }
        elapsed("locate_ms", started);
        return location;
    }

    private JSONObject postOffer(String data) throws Exception {
        long started = SystemClock.elapsedRealtime();
        JSONObject offer = signedRequest("offer", data);
        request("offer", offer, false);
        elapsed("offer_ms", started);
        return offer;
    }

    private JSONObject readAnswer() throws Exception {
        long started = SystemClock.elapsedRealtime();
        long deadline = Wait.ANSWER.deadline();
        for (int reads = 1; ; reads++) {
            JSONObject answer = request("read", signedRequest("read", ""), reads == 1);
            if (answer != null) {
                elapsed("answer_ms", started);
                diagnostic.mark("answer_reads=" + reads);
                return answer;
            }
            diagnostic.mark("answer_pending");
            int pauseMs = FlashLinkWanTransport.answerPauseMillis(reads);
            if (child == null) waitForResponse(Wait.ANSWER, deadline, pauseMs);
            else pause(Wait.ANSWER, deadline, pauseMs);
        }
    }

    private JSONObject signedRequest(String op, String data) throws Exception {
        checkOpen();
        long time = System.currentTimeMillis() / 1000;
        Signature signature = Signature.getInstance("SHA256withRSA");
        signature.initSign(identity.getClientPrivateKey());
        signature.update(signedBytes(op, time, data));
        return new JSONObject().put("op", op).put("host", host).put("client", client)
                .put("session", session).put("time", time).put("data", data)
                .put("cert", Base64.encodeToString(identity.getClientCertificate().getEncoded(), Base64.NO_WRAP))
                .put("sig", Base64.encodeToString(signature.sign(), Base64.NO_WRAP));
    }

    private JSONObject request(String op, JSONObject request, boolean waitForAnswer) throws Exception {
        boolean capabilities = "capabilities".equals(op);
        URL url = capabilities ? new URL(endpoint, "/v2/capabilities") : endpoint;
        HttpsURLConnection connection = (HttpsURLConnection) url.openConnection();
        activeHttp = connection;
        try {
            checkOpen();
            connection.setSSLSocketFactory(tls);
            connection.setInstanceFollowRedirects(false);
            connection.setConnectTimeout(4500);
            connection.setReadTimeout(5500);
            connection.setUseCaches(false);
            if (capabilities) {
                connection.setRequestMethod("GET");
            } else {
                connection.setRequestMethod("POST");
                connection.setDoOutput(true);
                connection.setRequestProperty("Content-Type", "application/json");
                if ("read".equals(op) && waitForAnswer)
                    connection.setRequestProperty("FlashLink-Answer-Wait", "1");
                byte[] bytes = request.toString().getBytes(StandardCharsets.UTF_8);
                connection.setFixedLengthStreamingMode(bytes.length);
                checkOpen();
                try (OutputStream out = connection.getOutputStream()) { out.write(bytes); }
            }
            int status = connection.getResponseCode();
            checkOpen();
            if (capabilities && status == 404) return null;
            boolean pairingOp = op.startsWith("pair-");
            if (status == 204 && (op.equals("offer") || op.equals("read")
                    || op.equals("pair-offer") || op.equals("pair-read"))) return null;
            if (status == 200 && (capabilities || op.equals("read") || op.equals("locate")
                    || op.equals("pair-read") || op.equals("pair-locate"))) {
                try (InputStream in = connection.getInputStream()) {
                    String body = read(in, capabilities ? 8192 : 96 * 1024);
                    if (strictJson || op.equals("locate")) requireUniqueFields(body);
                    return new JSONObject(body);
                } catch (org.json.JSONException malformed) {
                    diagnostic.mark(op + "_invalid_json");
                    throw new Rejected("协调服务返回了无法解析的连接信息。", malformed);
                }
            }
            diagnostic.mark(op + "_http_" + status);
            if (pairingOp) {
                if (status == 404 || status == 410 || status == 204) {
                    throw new Rejected("配对码无效或已过期，请在电脑端重新获取 8 位跨网配对码。", null);
                }
                if (status == 429) {
                    throw new Rejected("配对请求过于频繁，请稍后再试。", null);
                }
                if (status == 400 || status == 409) {
                    throw new Rejected("信令服务器拒绝了本次配对请求，请核对配对码和信令设置。", null);
                }
                if (status == 401 || status == 403) {
                    throw new Rejected("配对请求验证失败，请检查两端的系统时间。", null);
                }
                throw new IOException("Coordinator returned " + status);
            }
            if ("locate".equals(op) && status == 404 && waitForRegistration) {
                throw new RegistrationPending();
            }
            // A restarted coordinator cannot distinguish an unregistered host from an
            // unauthorized client. Each retry uses a newly signed locate, never an old answer.
            if (recovery.retryLocate(op, status, SystemClock.elapsedRealtime(), closed)) {
                throw new Failure("正在等待已配对电脑重新上线。", null);
            }
            if (status == 404) {
                throw new Rejected("当前信令服务器找不到这台已配对电脑。请确认电脑在线、两端选择了同一信令服务，并检查手机授权。", null);
            }
            if (status == 400 || status == 409) {
                throw new Rejected("信令服务器拒绝了本次协商，请检查两端的连接设置。", null);
            }
            if (status == 401 || status == 403) {
                throw new Rejected("连接请求验证失败。请检查两端的系统时间，并确认配对仍有效。", null);
            }
            throw new IOException("Coordinator returned " + status);
        } catch (RegistrationPending pending) {
            throw pending;
        } catch (Failure retry) {
            throw retry;
        } catch (IOException e) {
            if (FlashLinkWanProbe.identityFailure(e)) {
                diagnostic.mark("coordinator_identity_rejected");
                throw new Rejected("无法核实信令服务器身份，请检查信令设置。", e);
            }
            diagnostic.mark(op + "_io_failure");
            throw new Failure("无法连接信令服务器。请检查网络连接和信令设置后重试。", e);
        } finally {
            if (activeHttp == connection) activeHttp = null;
            connection.disconnect();
        }
    }

    private String verifiedAnswer(JSONObject answer) throws Exception {
        return verifiedAnswer(answer, "answer");
    }

    private String verifiedAnswer(JSONObject answer, String expectedOp) throws Exception {
        long now = System.currentTimeMillis() / 1000;
        long time = answer.getLong("time");
        String data = answer.getString("data");
        byte[] bytes = data.getBytes(StandardCharsets.UTF_8);
        if (!expectedOp.equals(answer.getString("op")) || !host.equals(answer.getString("host"))
                || !client.equals(answer.getString("client")) || !session.equals(answer.getString("session"))
                || time < now - 90 || time > now + 90 || bytes.length == 0 || bytes.length > MAX_SDP
                || !MessageDigest.isEqual(hostCert.getEncoded(), Base64.decode(answer.getString("cert"), Base64.DEFAULT))) {
            throw new CertificateException("Unexpected host answer");
        }
        Signature verifier = Signature.getInstance("SHA256withRSA");
        verifier.initVerify(hostCert);
        verifier.update(signedBytes(expectedOp, time, data));
        if (!verifier.verify(Base64.decode(answer.getString("sig"), Base64.DEFAULT))) {
            throw new CertificateException("Invalid host signature");
        }
        return data;
    }

    private static String dataHash(String data) throws Exception {
        return FlashLinkConsent.hex(MessageDigest.getInstance("SHA-256").digest(data.getBytes(StandardCharsets.UTF_8)));
    }

    private byte[] signedBytes(String op, long time, String data) throws Exception {
        String hash = dataHash(data);
        return ("FlashLink-WAN/2\n" + op + "\n" + host + "\n" + client + "\n" + session + "\n" + time + "\n" + hash)
                .getBytes(StandardCharsets.UTF_8);
    }

    private static String read(InputStream in, int limit) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buffer = new byte[2048];
        int n;
        while ((n = in.read(buffer)) != -1) {
            if (out.size() + n > limit) throw new IOException("Response too large");
            out.write(buffer, 0, n);
        }
        return new String(out.toByteArray(), StandardCharsets.UTF_8);
    }

    private static SSLSocketFactory pinnedService(String pin) throws Exception {
        X509TrustManager trust = new X509TrustManager() {
            public X509Certificate[] getAcceptedIssuers() { return new X509Certificate[0]; }
            public void checkClientTrusted(X509Certificate[] c, String auth) throws CertificateException {
                throw new CertificateException("Expected server certificate");
            }
            public void checkServerTrusted(X509Certificate[] chain, String auth) throws CertificateException {
                if (chain == null || chain.length == 0) throw new CertificateException("Missing server certificate");
                chain[0].checkValidity();
                try {
                    if (FlashLinkConsent.matches(pin, chain[0])) return;
                } catch (Exception e) { throw new CertificateException(e); }
                throw new CertificateException("Coordinator identity changed");
            }
        };
        SSLContext context = SSLContext.getInstance("TLS");
        context.init(null, new TrustManager[]{trust}, null);
        return context.getSocketFactory();
    }

    @Override public synchronized void close() {
        if (closed) return;
        closed = true;
        HttpsURLConnection http = activeHttp;
        activeHttp = null;
        if (http != null) http.disconnect();
        Process process = child;
        pendingShutdown = shutdown.submit(() -> {
            if (quicHandle > 0) {
                try {
                    if (usingQuic()) diagnostic.mark("quic_final " + quicStats());
                } finally {
                    FlashLinkQuicTunnel.close(quicHandle);
                }
            } else {
                stopBridge(process, directory);
            }
        });
    }

    private static void stopBridge(Process process, File directory) {
        if (process != null) {
            try {
                // Both ICE negotiation and the running bridge observe this marker.
                new File(directory, "stop").createNewFile();
                if (!exitedWithin(process, 2000)) {
                    process.destroy();
                    if (!exitedWithin(process, 500)) {
                        if (android.os.Build.VERSION.SDK_INT >= 26) process.destroyForcibly();
                        else process.destroy();
                        exitedWithin(process, 500);
                    }
                }
            } catch (IOException e) {
                process.destroy();
            } catch (InterruptedException e) {
                process.destroy();
                Thread.currentThread().interrupt();
            }
        }
        clearDirectory(directory);
    }

    private static void clearDirectory(File directory) {
        File[] files = directory.listFiles();
        if (files != null) for (File file : files) file.delete();
        directory.delete();
    }

    private static boolean exitedWithin(Process process, long timeoutMs) throws InterruptedException {
        long deadline = SystemClock.elapsedRealtime() + timeoutMs;
        do {
            try { process.exitValue(); return true; }
            catch (IllegalThreadStateException running) { Thread.sleep(30); }
        } while (SystemClock.elapsedRealtime() < deadline);
        return false;
    }
}
