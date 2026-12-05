// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Context;
import android.content.SharedPreferences;
import android.util.JsonReader;
import android.util.JsonToken;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.StringReader;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.util.HashMap;
import java.util.Map;

final class FlashLinkSignalStore {
    static final int MAX = 16384;

    private static SharedPreferences prefs(Context context) {
        return context.getSharedPreferences("flashlink-signal", Context.MODE_PRIVATE);
    }

    static boolean custom(Context context, String id) {
        return prefs(context).getBoolean("custom-" + id, false);
    }

    static String saved(Context context, String id) {
        return prefs(context).getString("profile-" + id, "");
    }

    static synchronized void save(Context context, String id, String profile, boolean custom) {
        prefs(context).edit().putString("profile-" + id, profile).putBoolean("custom-" + id, custom).apply();
    }

    static synchronized FlashLinkSignalProfile active(Context context, String id) throws IOException, GeneralSecurityException {
        if (custom(context, id)) return parse(saved(context, id));
        try (InputStream in = context.getAssets().open("wan-service.json")) {
            ByteArrayOutputStream bytes = new ByteArrayOutputStream();
            byte[] buf = new byte[2048];
            for (int n; (n = in.read(buf)) != -1;) {
                if (bytes.size() + n > MAX) throw new IOException("信令配置过大。");
                bytes.write(buf, 0, n);
            }
            return parse(new String(bytes.toByteArray(), StandardCharsets.UTF_8));
        }
    }

    static FlashLinkSignalProfile parse(String json) throws IOException, GeneralSecurityException {
        if (json.isEmpty() || json.length() > MAX || json.getBytes(StandardCharsets.UTF_8).length > MAX)
            throw new IllegalArgumentException("请粘贴部署时生成的公开信令配置。");
        Map<String, String> values = new HashMap<>();
        try (JsonReader r = new JsonReader(new StringReader(json))) {
            r.beginObject();
            while (r.hasNext()) {
                String key = r.nextName();
                if (!(key.equals("url") || key.equals("stun") || key.equals("stunAlternate")
                        || key.equals("certSha256") || key.equals("caPem")) || values.containsKey(key))
                    throw new IllegalArgumentException("配置含有未知或重复字段。");
                if ("stunAlternate".equals(key) && r.peek() == JsonToken.NULL) {
                    r.nextNull();
                    values.put(key, "");
                } else {
                    if (r.peek() != JsonToken.STRING) throw new IllegalArgumentException("信令配置字段格式无效。");
                    values.put(key, r.nextString());
                }
            }
            r.endObject();
            if (r.peek() != JsonToken.END_DOCUMENT) throw new IllegalArgumentException("信令配置含多余内容。");
        }
        return new FlashLinkSignalProfile(values.getOrDefault("url", ""), values.getOrDefault("stun", ""),
                values.getOrDefault("stunAlternate", ""), values.getOrDefault("certSha256", ""), values.getOrDefault("caPem", ""));
    }
}
