// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.IOException;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

public final class FlashLinkShortcutCaptureTest {
    private static final class Session {
        final ArrayDeque<Runnable> worker = new ArrayDeque<>();
        final Map<Runnable, Long> ui = new LinkedHashMap<>();
        final List<String> actions = new ArrayList<>();
        final List<String> status = new ArrayList<>();
        final List<FlashLinkShortcutCapture.Result> results = new ArrayList<>();
        long now;
        String reply;
        String token;
        final FlashLinkShortcutCapture capture;

        Session() {
            capture = new FlashLinkShortcutCapture(worker::add, this::post, ui::remove,
                    this::exchange, status::add, results::add);
            capture.start();
            assert actions.isEmpty();
        }

        void post(Runnable task, long delay) {
            ui.put(task, now + delay);
        }

        String exchange(String command) throws IOException {
            assert command.matches("FLASHLINK_SHORTCUT/1 (start|poll|cancel) [0-9a-f]{32}");
            String[] parts = command.split(" ");
            if (token == null) token = parts[2];
            assert token.equals(parts[2]);
            actions.add(parts[1]);
            if (reply == null) throw new IOException();
            return reply;
        }

        void respond(String line) {
            reply = line;
            worker.remove().run();
            advance(0);
        }

        void advance(long ms) {
            now += ms;
            for (Runnable task : new ArrayList<>(ui.keySet())) {
                Long due = ui.get(task);
                if (due != null && due <= now) {
                    ui.remove(task);
                    task.run();
                }
            }
        }

        FlashLinkShortcutCapture.Result result() {
            assert results.size() == 1;
            assert ui.isEmpty() == (results.get(0).error != null);
            return results.get(0);
        }
    }

    private static void recording() {
        Session chord = new Session();
        chord.respond("SHORTCUT/1 WAIT");
        chord.advance(699);
        assert chord.worker.isEmpty();
        chord.advance(1);
        chord.respond("SHORTCUT/1 WAIT");
        chord.advance(700);
        chord.respond("SHORTCUT/1 OK 0 6");
        assert chord.result().error == null && chord.result().vk == 0 && chord.result().modifiers == 6;
        assert chord.actions.equals(java.util.Arrays.asList("start", "poll", "poll"));
        chord.capture.stop();
        chord.respond("SHORTCUT/1 CANCELLED");
        assert chord.actions.equals(java.util.Arrays.asList("start", "poll", "poll", "cancel"));
        assert chord.worker.isEmpty() && chord.ui.isEmpty() && chord.results.size() == 1;

        Session alt = new Session();
        alt.respond("SHORTCUT/1 OK 0 4");
        assert !chord.token.equals(alt.token);
        assert alt.result().error == null && alt.result().vk == 0 && alt.result().modifiers == 4;
        Session copy = new Session();
        copy.respond("SHORTCUT/1 OK 67 2");
        assert copy.result().error == null && copy.result().vk == 'C' && copy.result().modifiers == 2;
    }

    private static void pendingConfirmation() {
        Session s = new Session();
        s.respond("SHORTCUT/1 WAIT");
        s.advance(700);
        s.respond("SHORTCUT/1 OK 0 6");
        for (String next : new String[]{"OK 0 6", "WAIT", "OK 65 0"}) {
            s.advance(700);
            s.respond("SHORTCUT/1 " + next);
            assert s.result().vk == 0 && s.result().modifiers == 6;
        }
        s.capture.stop();
        s.respond("SHORTCUT/1 CANCELLED");
        s.advance(700);
        assert s.results.size() == 1 && s.ui.isEmpty() && s.worker.isEmpty();
        assert s.actions.get(s.actions.size() - 1).equals("cancel");

        for (String response : new String[]{"SHORTCUT/1 CANCELLED", "SHORTCUT/1 UNAVAILABLE", null}) {
            Session lost = new Session();
            lost.respond("SHORTCUT/1 OK 0 4");
            lost.advance(700);
            lost.respond(response);
            if (response == null) {
                for (int i = 0; i < 3; i++) {
                    lost.advance(400);
                    lost.respond(null);
                }
            }
            assert lost.results.size() == 2 && lost.results.get(1).error != null && lost.ui.isEmpty();
            if (response == null) lost.respond(null);
            assert lost.worker.isEmpty();
        }
    }

    private static void approvalOnlyWhenNeeded() {
        Session s = new Session();
        s.respond("SHORTCUT/1 NOT_READY");
        s.advance(400);
        s.respond("SHORTCUT/1 STARTING");
        assert s.actions.equals(java.util.Arrays.asList("start", "start")) && s.status.isEmpty();
        s.advance(200);
        s.respond("SHORTCUT/1 APPROVAL");
        assert s.status.size() == 1 && s.status.get(0).contains("允许录制");
        s.advance(700);
        s.respond("SHORTCUT/1 WAIT");
        assert s.status.size() == 2 && s.status.get(1).contains("按下");
        s.advance(700);
        s.respond("SHORTCUT/1 OK 0 6");
        s.advance(700);
        s.respond("SHORTCUT/1 BUSY");
        s.advance(400);
        s.respond("SHORTCUT/1 WAIT");
        assert s.result().modifiers == 6 && s.status.size() == 2;
    }

    private static void waitsForUser() {
        Session s = new Session();
        s.respond("SHORTCUT/1 WAIT");
        for (int i = 0; i < 60; i++) {
            s.advance(700);
            s.respond("SHORTCUT/1 WAIT");
            assert s.results.isEmpty();
        }
        for (int i = 0; i < 60; i++) {
            s.advance(700);
            s.respond("SHORTCUT/1 OK 0 6");
            assert s.result().error == null && s.result().vk == 0 && s.result().modifiers == 6;
        }
        s.capture.stop();
        s.respond("SHORTCUT/1 CANCELLED");
        assert s.results.size() == 1 && s.worker.isEmpty() && s.ui.isEmpty();
    }

    private static void unavailable() {
        for (String response : new String[]{"NO", "SHORTCUT/1 UNAVAILABLE", "SHORTCUT/1 CANCELLED",
                "SHORTCUT/1 BUSY"}) {
            Session s = new Session();
            s.respond(response);
            assert s.result().error != null && s.worker.isEmpty();
            if ("NO".equals(response)) assert s.result().error.contains("更新");
        }
        for (String bad : new String[]{null, "", "SHORTCUT/1 OK 0 0", "SHORTCUT/1 OK 162 0",
                "SHORTCUT/1 OK 67 16", "SHORTCUT/2 OK 65 0", "SHORTCUT/1 OK -1 2",
                "SHORTCUT/1 OK 65 256", "SHORTCUT/1 OK 65 0 trailing", "SHORTCUT/1 OK 4294967296 1"}) {
            Session s = new Session();
            s.respond(bad);
            assert s.result().error != null;
            s.respond(null); // A failed best-effort cancel never produces a second result.
            assert s.actions.equals(java.util.Arrays.asList("start", "cancel"));
            assert s.results.size() == 1 && s.worker.isEmpty();
        }
    }

    private static void cancellation() {
        Session queued = new Session();
        queued.capture.stop();
        while (!queued.worker.isEmpty()) queued.worker.remove().run();
        assert queued.actions.isEmpty() && queued.ui.isEmpty() && queued.results.isEmpty();

        Session racing = new Session();
        racing.respond("SHORTCUT/1 WAIT");
        racing.advance(700);
        racing.reply = "SHORTCUT/1 OK 65 0";
        racing.worker.remove().run(); // The result is queued on the UI thread.
        racing.capture.stop();
        racing.capture.stop();
        racing.respond("SHORTCUT/1 CANCELLED");
        assert racing.actions.equals(java.util.Arrays.asList("start", "poll", "cancel"));
        assert racing.ui.isEmpty() && racing.worker.isEmpty() && racing.results.isEmpty();

        Session waiting = new Session();
        waiting.respond("SHORTCUT/1 WAIT");
        waiting.advance(700); // The worker has not started the next poll.
        waiting.capture.stop();
        while (!waiting.worker.isEmpty()) waiting.respond("SHORTCUT/1 OK 65 0");
        assert waiting.actions.equals(java.util.Arrays.asList("start", "cancel"));
        assert waiting.results.isEmpty() && waiting.ui.isEmpty();
    }

    public static void main(String[] args) {
        recording();
        approvalOnlyWhenNeeded();
        pendingConfirmation();
        waitsForUser();
        unavailable();
        cancellation();
        System.out.println("Android computer shortcut recording checks passed");
    }
}
