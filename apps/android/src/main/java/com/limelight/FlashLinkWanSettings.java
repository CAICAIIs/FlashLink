// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.SharedPreferences;
import android.text.InputType;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.Button;
import android.widget.ScrollView;
import android.widget.Toast;

final class FlashLinkWanSettings {
    static final String ROUTE = "dev.flashlink.connectionRoute";
    private static SharedPreferences prefs(Context context) {
        return context.getSharedPreferences("flashlink-wan-routes", Context.MODE_PRIVATE);
    }

    static FlashLinkWanAddress address(Context context, String id, int port) {
        String value = prefs(context).getString("address-" + id, "");
        return value.isEmpty() ? null : FlashLinkWanAddress.parse(value, port);
    }

    static void record(Context context, String id, String route) {
        if (id != null && route != null) prefs(context).edit().putString("last-" + id, route).apply();
    }

    static void copyDiagnostic(Context context, String id) {
        String report = FlashLinkWanDiagnostics.latest(context, id);
        ClipboardManager clipboard = (ClipboardManager) context.getSystemService(Context.CLIPBOARD_SERVICE);
        if (clipboard != null && !report.isEmpty()) {
            clipboard.setPrimaryClip(ClipData.newPlainText("FlashLink 跨网连接诊断", report));
            Toast.makeText(context, "已复制跨网连接诊断", Toast.LENGTH_SHORT).show();
        }
    }

    static void show(Activity activity, String id) {
        SharedPreferences prefs = prefs(activity);
        String key = "address-" + id;
        String previous = prefs.getString(key, "");
        String last = prefs.getString("last-" + id, null);
        AlertDialog.Builder builder = FlashLinkDesign.dialogBuilder(activity, false);
        EditText field = new EditText(builder.getContext());
        field.setSingleLine();
        field.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        field.setHint("例如 pc.example.org:47989");
        field.setText(previous);
        field.setSelection(previous.length());
        LinearLayout layout = new LinearLayout(builder.getContext());
        layout.setOrientation(LinearLayout.VERTICAL);
        int pad = FlashLinkDesign.dp(activity, 24);
        layout.setPadding(pad, 0, pad, 0);
        layout.addView(field, new LinearLayout.LayoutParams(-1, -2));
        Button relay = new Button(builder.getContext());
        relay.setText("自建 TURN 中转");
        relay.setOnClickListener(v -> showTurn(activity, id));
        layout.addView(relay);
        if (!FlashLinkWanDiagnostics.latest(activity, id).isEmpty()) {
            Button copy = new Button(builder.getContext());
            copy.setText("复制最近跨网诊断");
            copy.setOnClickListener(v -> copyDiagnostic(activity, id));
            layout.addView(copy, new LinearLayout.LayoutParams(-1, -2));
        }
        String help = "自动选择直连或可用的中转。若电脑有可访问的公网 IP 或域名，也可在下方填写。";
        AlertDialog dialog = builder.setTitle("高级连接设置")
                .setMessage(last == null ? help : "上次连接：" + last + "\n\n" + help)
                .setView(layout).setNegativeButton("取消", null)
                .setNeutralButton("恢复自动", (d, w) -> prefs.edit().remove(key).apply())
                .setPositiveButton("保存", null).create();
        dialog.setOnShowListener(d -> dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            String value = field.getText().toString().trim();
            if (value.isEmpty()) prefs.edit().remove(key).apply();
            else {
                try { FlashLinkWanAddress.parse(value, 47989); }
                catch (IllegalArgumentException e) { field.setError(e.getMessage()); return; }
                prefs.edit().putString(key, value).apply();
            }
            dialog.dismiss();
        }));
        dialog.show();
    }

    private static EditText input(LinearLayout layout, String hint, int type) {
        EditText field = new EditText(layout.getContext());
        field.setSingleLine();
        field.setInputType(InputType.TYPE_CLASS_TEXT | type);
        field.setHint(hint);
        layout.addView(field);
        return field;
    }

    private static void showTurn(Activity activity, String id) {
        FlashLinkTurn existing = null;
        try {
            existing = FlashLinkTurnStore.load(activity, id);
        } catch (Exception unreadable) {
            Toast.makeText(activity, "无法读取已保存的凭据，请重新填写或恢复默认。", Toast.LENGTH_LONG).show();
        }
        final FlashLinkTurn previous = existing;
        AlertDialog.Builder builder = FlashLinkDesign.dialogBuilder(activity, false);
        LinearLayout fields = new LinearLayout(builder.getContext());
        fields.setOrientation(LinearLayout.VERTICAL);
        int pad = FlashLinkDesign.dp(activity, 24);
        fields.setPadding(pad, 0, pad, 0);
        EditText server = input(fields, "服务器地址，例如 turn.example.org:3478", InputType.TYPE_TEXT_VARIATION_URI);
        EditText user = input(fields, "TURN 用户名", InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        EditText password = input(fields, previous == null ? "TURN 密码" : "密码已保存，留空以保留",
                InputType.TYPE_TEXT_VARIATION_PASSWORD);
        password.setSaveEnabled(false);
        if (previous != null) {
            server.setText(previous.address());
            user.setText(previous.username);
        }
        ScrollView scroll = new ScrollView(builder.getContext());
        scroll.addView(fields);
        AlertDialog dialog = builder.setTitle("自建 TURN 中转")
                .setMessage("仅对此电脑生效。需要中转时使用你指定的 TURN/UDP 服务，恢复默认后使用服务端提供的中转。")
                .setView(scroll).setNegativeButton("取消", null)
                .setNeutralButton("恢复默认", (d, w) -> FlashLinkTurnStore.clear(activity, id))
                .setPositiveButton("保存", null).create();
        dialog.setOnShowListener(d -> dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            String address = server.getText().toString().trim();
            String username = user.getText().toString();
            String secret = password.getText().toString();
            if (secret.isEmpty() && previous != null && previous.username.equals(username)
                    && previous.address().equals(address)) secret = previous.password;
            if (username.isEmpty()) { user.setError("请输入 TURN 用户名"); return; }
            if (secret.isEmpty()) { password.setError("请输入 TURN 密码"); return; }
            try {
                FlashLinkTurn turn = FlashLinkTurn.fromInput(address, username, secret);
                FlashLinkTurnStore.save(activity, id, turn);
                dialog.dismiss();
            } catch (IllegalArgumentException e) {
                server.setError(e.getMessage());
            } catch (Exception e) {
                Toast.makeText(activity, "无法加密保存中转凭据，请重试。", Toast.LENGTH_LONG).show();
            }
        }));
        dialog.show();
    }
}
