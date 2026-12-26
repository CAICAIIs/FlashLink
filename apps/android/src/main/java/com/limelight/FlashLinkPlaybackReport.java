// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.util.ArrayDeque;

/** One player's summary, owned by the UI thread. Only elapsed time and bounded metrics leave it. */
final class FlashLinkPlaybackReport {
    private static final int LIMIT = 64;
    private final ArrayDeque<String> events = new ArrayDeque<>();
    private final long request, started, opened;
    private long interrupted = -1, lastWindow = -1, longestWindowGap = -1;
    private long received, gaps, underruns;
    private int dropped, lastUnderruns = -1;
    private boolean measuredAudio;
    private String frameTiming = "player_first_frame_ms=unknown";
    final int attempt;
    final String path;

    FlashLinkPlaybackReport(FlashLinkPlaybackReport previous, long request, boolean recovering, long now,
                            String route, String transport) {
        this.request = request;
        opened = now;
        if (recovering && previous != null && request == previous.request && previous.interrupted >= 0) {
            attempt = previous.attempt + 1;
            started = previous.started;
            interrupted = previous.interrupted;
            events.addAll(previous.events);
            dropped = previous.dropped;
        } else {
            attempt = 1;
            started = now;
        }
        switch (route == null ? "" : route) {
            case "lan": case "ip": case "public": case "ice_direct": case "direct_udp":
            case "ipv4": case "ipv6": case "personal_turn": break;
            default: route = "unknown";
        }
        switch (transport == null ? "" : transport) {
            case "native": case "bridge-v1": case "quic-v2": break;
            default: transport = "unknown";
        }
        path = "path=" + route + " transport=" + transport;
        mark(now, path);
    }

    private void mark(long now, String event) {
        if (events.size() == LIMIT) {
            events.removeFirst();
            dropped++;
        }
        events.addLast("+" + (now - started) + "ms attempt=" + attempt + " " + event);
    }

    long presented(long now) {
        long after = Math.max(0, now - opened);
        frameTiming = "player_first_frame_ms=" + after
                + (interrupted < 0 ? "" : " recovery_first_frame_ms=" + (now - interrupted));
        mark(now, frameTiming);
        interrupted = -1;
        lastWindow = now;
        return after;
    }

    void bitrate(long now, boolean automatic, int ceiling, FlashLinkLiveSetting.Result result, int value) {
        mark(now, "bitrate=" + result + " auto=" + automatic + " ceiling_kbps=" + ceiling
                + " confirmed_kbps=" + (value > 0 ? value : "unknown"));
    }

    // A decoder window can stop arriving on a static desktop. Do not report this as a freeze.
    private void observeGap(long now) {
        if (lastWindow >= 0) longestWindowGap = Math.max(longestWindowGap, now - lastWindow);
    }

    void window(long now, FlashLinkStreamMetrics.VideoWindow window) {
        observeGap(now);
        lastWindow = now;
        received += window.received;
        gaps += Math.max(0, window.lost);
    }

    void sample(long now, int count, boolean foreground) {
        if (foreground) observeGap(now);
        else lastWindow = -1;
        if (count >= 0 && lastUnderruns >= 0 && count >= lastUnderruns) {
            underruns += count - lastUnderruns;
            measuredAudio = true;
        }
        lastUnderruns = count;
    }

    String loss(long now, boolean degraded) {
        if (interrupted < 0) interrupted = now;
        String reason = degraded ? "direct_degraded" : "network";
        mark(now, "interrupted=" + reason);
        return reason;
    }

    String finish(long now) {
        observeGap(now);
        mark(now, "summary " + path + " " + frameTiming + " received=" + received + " frame_gaps=" + gaps
                + " max_window_gap_ms=" + (longestWindowGap < 0 ? "unknown" : longestWindowGap)
                + " audio_underruns_delta=" + (measuredAudio ? underruns : "unknown"));
        StringBuilder summary = new StringBuilder("FlashLink playback/1 dropped_events=").append(dropped);
        for (String event : events) summary.append('\n').append(event);
        return summary.toString();
    }
}
