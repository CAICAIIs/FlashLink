// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;

public final class FlashLinkDisplayControlTest implements FlashLinkDisplayControl.Listener {
    private final FlashLinkDisplayControl control = new FlashLinkDisplayControl(this);
    private long token;
    private String requested, selected;
    private int requests, changes;

    @Override public void request(long value, String display) { token = value; requested = display; requests++; }
    @Override public void changed() { changes++; }
    @Override public void selected(String display) { selected = display; }

    private static FlashLinkDisplayControl.Reply parse(String text) throws IOException {
        return FlashLinkDisplayControl.readReply(new ByteArrayInputStream(text.getBytes(StandardCharsets.UTF_8)));
    }

    public static void main(String[] args) throws IOException {
        String rows = "internal-1 内置屏幕\next_2 Dell 外接显示器\n";
        FlashLinkDisplayControl.Reply two = parse("DISPLAYS/1 OK internal-1 2\n" + rows);
        FlashLinkDisplayControl.Reply external = parse("DISPLAYS/1 OK ext_2 2\n" + rows);
        FlashLinkVideoMode.Desktop primary = FlashLinkVideoMode.Desktop.parse("DESKTOP/1 OK 2560 1600 PRIMARY");
        assert primary.forCapture(two) == null && primary.forCapture(external) == null;
        assert primary.forCapture(parse("DISPLAYS/1 OK - 1\nd 屏幕\n")) == null;
        assert primary.forCapture(null) == null && primary.forCapture(parse("DISPLAYS/1 UNAVAILABLE\n")) == null;
        assert primary.forCapture(parse("DISPLAYS/1 OK d 1\nd 主屏\n")) == primary;
        FlashLinkVideoMode.Desktop vdd = FlashLinkVideoMode.Desktop.parse("DESKTOP/1 OK 2560 1600 VIRTUAL");
        assert vdd.forCapture(parse("DISPLAYS/1 PRIVATE\n")) == vdd && vdd.forCapture(null) == vdd;
        assert parse("DISPLAYS/1 OK - 1\nd 屏\u202e幕\n").names.get("d").equals("屏 幕");
        assert parse("NO\n").status == FlashLinkDisplayControl.Status.LEGACY;
        assert parse("DISPLAYS/1 PRIVATE\n").names.isEmpty();
        assert parse("DISPLAYS/1 UNAVAILABLE\n").status == FlashLinkDisplayControl.Status.UNAVAILABLE;
        for (String broken : new String[]{"DISPLAYS/1 OK - 99\n", "DISPLAYS/1 OK - 0\n",
                "DISPLAYS/1 OK - 1\nd missing newline", "DISPLAYS/1 OK other 1\nd monitor\n",
                "DISPLAYS/1 OK - 2\nd one\nd two\n", "DISPLAYS/1 OK - 1\n- name\n",
                "DISPLAYS/1 OK - 1\na/b monitor\n", "DISPLAYS/1 OK - 1\nd \u202e \n",
                "DISPLAYS/1 OK - 1\nd " + new String(new char[512]).replace('\0','a') + "\n"}) {
            try { parse(broken); throw new AssertionError("Accepted malformed reply"); }
            catch (IOException expected) {}
        }

        FlashLinkDisplayControlTest host = new FlashLinkDisplayControlTest();
        host.control.menu(true);
        assert host.control.pending() && host.requested == null;
        host.control.complete(host.token, two);
        host.control.select("not-in-list");
        host.control.select("internal-1");
        assert host.requests == 1;
        host.control.select("ext_2");
        host.control.select("ext_2");
        assert host.requests == 2 && host.requested.equals("ext_2");
        host.control.complete(host.token, two);
        assert host.selected == null && !host.control.notice().isEmpty();
        host.control.select("ext_2");
        host.control.complete(host.token, external);
        assert host.selected.equals("显示屏2");
        host.control.complete(host.token, null); // Late timeout after confirmation.
        assert host.control.reply() == external;
        host.control.select("internal-1");
        long late = host.token;
        host.control.menu(false);
        host.control.menu(true);
        assert host.control.reply() == null && host.requested == null;
        host.control.complete(late, two); // Closed/reopened while Windows was switching.
        assert host.control.reply() == null && host.control.pending();
        host.control.complete(host.token, parse("DISPLAYS/1 PRIVATE\n"));
        host.control.select("internal-1");
        assert host.requested == null && host.control.reply().names.isEmpty();
        host.control.refresh();
        host.control.complete(host.token, null);
        assert !host.control.pending() && !host.control.notice().isEmpty();
        host.control.refresh();
        host.control.complete(host.token, parse("DISPLAYS/1 OK internal-1 1\ninternal-1 内置屏幕\n"));
        assert host.control.reply().names.size() == 1;
        assert host.control.label("internal-1").equals("显示屏1");

        // A second viewer switched the source while our menu remained open.
        FlashLinkDisplayControl.Reply reordered = parse("DISPLAYS/1 OK ext_2 2\next_2 Dell\ninternal-1 Dell\n");
        host.control.poll();
        assert !host.control.pending() && host.control.reply().names.size() == 1;
        assert host.control.complete(host.token, reordered);
        assert host.control.reply().current.equals("ext_2");
        assert host.control.visibleIds().equals(Arrays.asList("internal-1", "ext_2"));
        assert host.control.label("ext_2").equals("显示屏2");
        int previousChanges = host.changes;
        host.control.poll();
        assert host.control.complete(host.token, external) && host.changes == previousChanges;

        // A tap on the live list supersedes a poll; late results must not undo the switch.
        host.control.poll();
        long poll = host.token;
        host.control.select("internal-1");
        assert host.control.pending() && host.requested.equals("internal-1");
        assert !host.control.complete(poll, external) && host.control.pending();
        host.control.complete(host.token, two);
        assert host.selected.equals("显示屏1");
        host.control.poll();
        assert host.control.complete(host.token, parse("DISPLAYS/1 PRIVATE\n"));
        assert host.control.visibleIds().isEmpty();
        host.control.poll();
        host.control.complete(host.token, parse("DISPLAYS/1 OK ext_2 1\next_2 Dell\n"));
        assert host.control.visibleIds().equals(Arrays.asList("ext_2")) && host.control.label("ext_2").equals("显示屏2");
        host.control.menu(false);
        int beforeClosed = host.requests;
        host.control.poll();
        assert host.requests == beforeClosed;
        host.control.menu(true);
        assert !host.control.complete(host.token, parse("NO\n"));
        int beforeLegacy = host.requests;
        host.control.poll();
        assert host.requests == beforeLegacy;
    }
}
