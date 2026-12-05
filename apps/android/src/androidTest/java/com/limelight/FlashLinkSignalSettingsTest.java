// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.app.Instrumentation;
import android.content.Context;
import android.os.Bundle;
import java.io.PrintWriter;
import java.io.StringWriter;
import org.json.JSONObject;
import java.util.Scanner;

public final class FlashLinkSignalSettingsTest extends Instrumentation {
    private void check(boolean ok) { if (!ok) throw new AssertionError(); }
    @Override public void onCreate(Bundle saved) {
        super.onCreate(saved);
        start();
    }

    @Override public void onStart() {
        Context app = getTargetContext();
        Bundle result = new Bundle();
        try {
            String host = "paired-device";
            String source;
            try (Scanner scanner = new Scanner(app.getAssets().open("wan-service.json"), "UTF-8").useDelimiter("\\A")) { source = scanner.next(); }
            String official = FlashLinkSignalStore.active(app, host).origin.toString();
            String custom = new JSONObject(source).put("url", "https://private.example:9443")
                    .put("stun", "stun:private.example:4347").toString();
            FlashLinkSignalStore.save(app, host, custom, true);
            FlashLinkSignalProfile applied = FlashLinkSignalStore.active(app, host);
            check(applied.origin.toString().equals("https://private.example:9443") && applied.stun.equals("stun:private.example:4347"));
            Context reopened = app.createPackageContext(app.getPackageName(), 0);
            check(FlashLinkSignalStore.active(reopened, host).origin.equals(applied.origin));
            check(FlashLinkSignalStore.active(reopened, "other").origin.toString().equals(official));
            FlashLinkSignalStore.save(app, host, custom, false);
            check(FlashLinkSignalStore.active(reopened, host).origin.toString().equals(official));
            check(FlashLinkSignalStore.saved(app, host).equals(custom));
            FlashLinkSignalStore.save(app, host, "{}", true);
            try { FlashLinkSignalStore.active(app, host); throw new AssertionError("fallback"); } catch (IllegalArgumentException ok) {}
            FlashLinkSignalStore.save(app, host, custom, true);
            for (String s : new String[]{new JSONObject(custom).put("password", "secret").toString(),
                    custom + "{}", custom.substring(0, custom.length() - 1) + ",\"url\":\"https://other\"}"}) {
                try { FlashLinkSignalStore.parse(s); throw new AssertionError("accepted bad JSON"); } catch (Exception ok) {}
            }
            FlashLinkTurn privateTurn = FlashLinkTurn.fromInput("relay.example", "user", "private-password", true);
            FlashLinkTurnStore.save(app, host, privateTurn, false);
            check(FlashLinkTurnStore.active(reopened, host) == null);
            check(FlashLinkWanProbe.tryKnownAddresses(false, FlashLinkTurnStore.active(reopened, host)));
            check(FlashLinkTurnStore.load(reopened, host).relayOnly);
            check(FlashLinkSignalStore.custom(app, host));
            FlashLinkTurnStore.save(app, host, privateTurn, true);
            check(FlashLinkTurnStore.active(reopened, host).relayOnly);
            FlashLinkSignalStore.save(app, host, custom, false);
            check(FlashLinkTurnStore.active(reopened, host).relayOnly && !FlashLinkSignalStore.custom(app, host));
            FlashLinkSignalStore.save(app, host, custom, true);
            app.getSharedPreferences("flashlink-turn", Context.MODE_PRIVATE).edit().remove("enabled-" + host).commit();
            check(FlashLinkTurnStore.active(app, host).password.equals("private-password")); // v1.1.0 migration
            FlashLinkTurnStore.save(app, host, privateTurn, false);
            app.getSharedPreferences("flashlink-turn", Context.MODE_PRIVATE).edit().putString(host, "broken").commit();
            check(FlashLinkTurnStore.active(app, host) == null); // disabled must not even open the credential
            FlashLinkTurnStore.clear(app, host);
            check(FlashLinkTurnStore.active(app, host) == null && FlashLinkSignalStore.custom(app, host));
            result.putString("settings", "passed");
            finish(-1, result);
        } catch (Throwable e) {
            StringWriter trace = new StringWriter();
            e.printStackTrace(new PrintWriter(trace));
            result.putString("failure", trace.toString());
            finish(0, result);
        }
    }
}
