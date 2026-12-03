// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.BufferedInputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.util.LinkedHashMap;
import java.util.Map;

/** Display choices belong to one open menu and come from the paired, streaming host. */
final class FlashLinkDisplayControl {
    enum Status { OK, PRIVATE, UNAVAILABLE, LEGACY }

    static final class Reply {
        final Status status;
        final String current;
        final Map<String, String> names = new LinkedHashMap<>();

        Reply(Status status, String current) {
            this.status = status;
            this.current = current;
        }

        String label(String id) {
            String name = names.get(id);
            int count = 0, ordinal = 0;
            for (Map.Entry<String, String> entry : names.entrySet()) {
                if (entry.getValue().equals(name)) {
                    count++;
                    if (entry.getKey().equals(id)) ordinal = count;
                }
            }
            return count > 1 ? name + " (" + ordinal + ")" : name;
        }
    }

    interface Listener {
        void request(long token, String display);
        void changed();
        void selected(String name);
    }

    private final Listener listener;
    private boolean open;
    private long token;
    private String selecting;
    private boolean pending;
    private Reply reply;
    private String notice = "";

    FlashLinkDisplayControl(Listener listener) { this.listener = listener; }

    Reply reply() { return reply; }
    String notice() { return notice; }
    boolean pending() { return pending; }

    void menu(boolean visible) {
        if (open == visible) return;
        open = visible;
        token++;
        pending = false;
        selecting = null;
        reply = null;
        notice = "";
        if (open) refresh();
    }

    void refresh() {
        if (open && !pending) request(null);
    }

    void select(String id) {
        if (open && !pending && reply != null && reply.names.containsKey(id) && !id.equals(reply.current)) {
            request(id);
        }
    }

    private void request(String id) {
        pending = true;
        selecting = id;
        reply = null;
        notice = id == null ? "正在读取显示器…" : "正在切换显示器…";
        listener.changed();
        listener.request(++token, id);
    }

    void complete(long requestToken, Reply result) {
        if (!open || !pending || token != requestToken) return;
        pending = false;
        reply = result;
        String target = selecting;
        selecting = null;
        if (result == null) {
            notice = target == null ? "未能读取显示器，请刷新重试。" : "电脑未确认切换，请刷新查看当前显示器。";
        } else if (result.status == Status.PRIVATE) {
            notice = "防窥模式使用虚拟显示器，关闭防窥后可切换屏幕。";
        } else if (result.status == Status.LEGACY) {
            notice = "请更新 Windows 端以使用多屏切换。";
        } else if (result.status == Status.UNAVAILABLE) {
            notice = "电脑暂时无法确认显示器，请刷新重试。";
        } else if (target != null && target.equals(result.current)) {
            notice = "";
            listener.selected(result.label(target));
        } else if (target != null) {
            notice = "电脑尚未切换到所选显示器，请刷新查看。";
        } else {
            notice = result.current == null ? "正在确认当前显示器。" : "";
        }
        listener.changed();
    }

    private static boolean validId(String id) {
        return id.matches("[A-Za-z0-9_-]{1,128}") && !id.equals("-");
    }

    static Reply readReply(InputStream raw) throws IOException {
        InputStream input = new BufferedInputStream(raw);
        String header = readLine(input);
        if (header.equals("NO")) return new Reply(Status.LEGACY, null);
        if (header.equals("DISPLAYS/1 PRIVATE")) return new Reply(Status.PRIVATE, null);
        if (header.equals("DISPLAYS/1 UNAVAILABLE")) return new Reply(Status.UNAVAILABLE, null);
        String[] fields = header.split(" ", -1);
        if (fields.length != 4 || !fields[0].equals("DISPLAYS/1") || !fields[1].equals("OK")
                || !(fields[2].equals("-") || validId(fields[2])) || !fields[3].matches("[0-9]{1,2}")) {
            throw new IOException("Invalid display response");
        }
        int count = Integer.parseInt(fields[3]);
        if (count < 1 || count > 32) throw new IOException("Invalid display count");
        Reply result = new Reply(Status.OK, fields[2].equals("-") ? null : fields[2]);
        for (int i = 0; i < count; i++) {
            String line = readLine(input);
            int split = line.indexOf(' ');
            if (split < 1) throw new IOException("Invalid display");
            String id = line.substring(0, split);
            String name = line.substring(split + 1).replaceAll("[\\p{Cc}\\p{Cf}\\p{Zl}\\p{Zp}]", " ").trim();
            if (!validId(id) || name.isEmpty() || result.names.put(id, name) != null) {
                throw new IOException("Invalid display entry");
            }
        }
        if (result.current != null && !result.names.containsKey(result.current)) throw new IOException("Unknown current display");
        return result;
    }

    private static String readLine(InputStream input) throws IOException {
        byte[] data = new byte[512];
        for (int i = 0; i < data.length; i++) {
            int b = input.read();
            if (b < 0) throw new EOFException("Incomplete display response");
            if (b == '\n') return new String(data, 0, i, StandardCharsets.UTF_8);
            data[i] = (byte)b;
        }
        throw new IOException("Oversized display response");
    }
}
