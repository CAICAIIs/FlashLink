// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Context;
import android.content.SharedPreferences;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;

import org.json.JSONObject;

import java.nio.charset.StandardCharsets;
import java.security.KeyStore;
import java.util.Arrays;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

final class FlashLinkTurnStore {
    private static final String KEY = "FlashLink paired TURN settings";
    private static final int IV_BYTES = 12;

    static JSONObject json(FlashLinkTurn turn) throws org.json.JSONException {
        return new JSONObject().put("host", turn.host).put("port", turn.port)
                .put("username", turn.username).put("password", turn.password).put("relayOnly", turn.relayOnly);
    }

    static FlashLinkTurn decode(JSONObject obj) throws org.json.JSONException {
        if (!(obj.get("host") instanceof String) || !(obj.get("port") instanceof Integer)
                || !(obj.get("username") instanceof String) || !(obj.get("password") instanceof String)
                || (obj.has("relayOnly") && !(obj.get("relayOnly") instanceof Boolean)))
            throw new IllegalArgumentException("TURN 中转配置格式无效。");
        return new FlashLinkTurn(obj.getString("host"), obj.getInt("port"), obj.getString("username"),
                obj.getString("password"), obj.optBoolean("relayOnly"));
    }

    private static synchronized SecretKey key() throws Exception {
        KeyStore store = KeyStore.getInstance("AndroidKeyStore");
        store.load(null);
        SecretKey existing = (SecretKey) store.getKey(KEY, null);
        if (existing != null) return existing;
        KeyGenerator generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
        generator.init(new KeyGenParameterSpec.Builder(KEY, KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).build());
        return generator.generateKey();
    }

    private static SharedPreferences prefs(Context context) {
        return context.getSharedPreferences("flashlink-turn", Context.MODE_PRIVATE);
    }

    static FlashLinkTurn load(Context context, String id) throws Exception {
        String encoded = prefs(context).getString(id, null);
        if (encoded == null) return null;
        byte[] bytes = Base64.decode(encoded, Base64.NO_WRAP);
        if (bytes.length < IV_BYTES + 16) throw new java.io.IOException("Invalid encrypted settings");
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.DECRYPT_MODE, key(), new GCMParameterSpec(128, bytes, 0, IV_BYTES));
        cipher.updateAAD(id.getBytes(StandardCharsets.UTF_8));
        byte[] clear = cipher.doFinal(bytes, IV_BYTES, bytes.length - IV_BYTES);
        return decode(new JSONObject(new String(clear, StandardCharsets.UTF_8)));
    }

    static boolean enabled(Context context, String id) {
        SharedPreferences p = prefs(context);
        // An existing encrypted v1.1.0 record was active as soon as it was saved.
        return p.contains(id) && p.getBoolean("enabled-" + id, true);
    }

    static synchronized FlashLinkTurn active(Context context, String id) throws Exception {
        return enabled(context, id) ? load(context, id) : null;
    }

    static synchronized void save(Context context, String id, FlashLinkTurn turn, boolean enabled) throws Exception {
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.ENCRYPT_MODE, key());
        cipher.updateAAD(id.getBytes(StandardCharsets.UTF_8));
        byte[] ciphertext = cipher.doFinal(json(turn).toString().getBytes(StandardCharsets.UTF_8));
        byte[] iv = cipher.getIV();
        if (iv.length != IV_BYTES) throw new java.security.GeneralSecurityException("Unexpected AES-GCM IV");
        byte[] bytes = Arrays.copyOf(iv, iv.length + ciphertext.length);
        System.arraycopy(ciphertext, 0, bytes, iv.length, ciphertext.length);
        prefs(context).edit().putString(id, Base64.encodeToString(bytes, Base64.NO_WRAP))
                .putBoolean("enabled-" + id, enabled).apply();
    }

    static synchronized void clear(Context context, String id) {
        prefs(context).edit().remove(id).remove("enabled-" + id).apply();
    }
}
