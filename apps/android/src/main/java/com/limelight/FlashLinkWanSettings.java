// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.os.ResultReceiver;
import android.util.Log;
import android.content.SharedPreferences;
import android.text.InputType;
import android.text.InputFilter;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.RadioButton;
import android.widget.RadioGroup;
import android.widget.ScrollView;
import android.widget.Toast;

import com.limelight.computers.ComputerDatabaseManager;
import com.limelight.nvstream.http.ComputerDetails;

final class FlashLinkWanSettings {
    static final String ROUTE = "dev.flashlink.connectionRoute";
    private static final String UPDATE_ADDRESS = "dev.flashlink.updateAddress";
    private static SharedPreferences prefs(Context context) {
        return context.getSharedPreferences("flashlink-wan-routes", Context.MODE_PRIVATE);
    }

    static String address(Context context, String id) {
        return prefs(context).getString("address-" + id, "");
    }

    static String lastEndpoint(Context context, String id) {
        return prefs(context).getString("endpoint-" + id, "");
    }

    static String quicEndpoint(Context context, String id) {
        SharedPreferences saved = prefs(context);
        // Older builds stored only a numeric endpoint for manual mode.
        // No preference means automatic. An explicit false opts out per host.
        String address = saved.getString("quic-" + id, null);
        if (saved.getBoolean("quic-discover-" + id, address == null)) return FlashLinkQuicExperiment.DISCOVER;
        return address == null ? "" : address;
    }

    // Older apps read only the numeric endpoint. Don't put a mode token there.
    static void saveQuic(Context context, String id, String value) {
        SharedPreferences.Editor editor = prefs(context).edit();
        String mode = "quic-discover-" + id;
        String address = "quic-" + id;
        if (value.equals(FlashLinkQuicExperiment.DISCOVER)) editor.remove(address).putBoolean(mode, true);
        else if (value.isEmpty()) editor.remove(address).putBoolean(mode, false);
        else editor.remove(mode).putString(address, value);
        editor.apply();
        FlashLinkQuicExperiment.cooldown.reset(id);
    }

    // The callback belongs to this Intent only. The player need not retain
    // the connection Activity or carry the pairing record across JNI.
    static void deferAddressUpdate(Context app, Intent game, ComputerDetails verified) {
        game.putExtra(UPDATE_ADDRESS, new ResultReceiver(null) {
            @Override protected void onReceiveResult(int code, Bundle data) {
                long request = data.getLong("request"), attempt = data.getLong("attempt");
                new Thread(() -> {
                    ComputerDatabaseManager db = null;
                    try {
                        db = new ComputerDatabaseManager(app);
                        db.updatePairedAddresses(verified, () -> FlashLinkSession.active(request, attempt));
                    } catch (android.database.sqlite.SQLiteException unavailable) {
                        Log.w(FlashLinkGame.LOG, "Paired address storage unavailable");
                    } finally {
                        if (db != null) db.close();
                    }
                }, "FlashLink paired address").start();
            }
        });
    }

    static void record(Context context, Intent game) {
        String id = game.getStringExtra(FlashLinkActivity.ID);
        String route = game.getStringExtra(ROUTE);
        if (id == null || route == null) return;
        // A bridge address is a transient loopback listener, never a direct candidate.
        String endpoint = game.hasExtra(FlashLinkGame.WAN_BRIDGE) ? "" :
                game.getStringExtra(Game.EXTRA_HOST) + ":" + game.getIntExtra(Game.EXTRA_PORT, 0);
        prefs(context).edit().putString("last-" + id, route).putString("endpoint-" + id, endpoint).apply();
        ResultReceiver update = game.getParcelableExtra(UPDATE_ADDRESS);
        if (update != null) {
            Bundle data = new Bundle();
            data.putLong("request", FlashLinkActivity.requestOf(game));
            data.putLong("attempt", game.getLongExtra(FlashLinkGame.ATTEMPT, 0));
            update.send(0, data);
        }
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
        Button signal = new Button(builder.getContext());
        layout.addView(signal);
        Button relay = new Button(builder.getContext());
        layout.addView(relay);
        Button quic = new Button(builder.getContext());
        layout.addView(quic);
        Runnable refresh = () -> {
            signal.setText("信令服务器 · " + (FlashLinkSignalStore.custom(activity, id) ? "自建" : "官方"));
            relay.setText("自建 TURN 中继 · " + (FlashLinkTurnStore.enabled(activity, id) ? "已启用" : "未启用"));
            boolean bridge = FlashLinkWanRoute.hasLegacyBridge(activity);
            String mode = bridge ? "兼容模式" : "兼容模式不可用，请改为自动";
            String saved = quicEndpoint(activity, id);
            if (!saved.isEmpty()) {
                try {
                    FlashLinkTurn turn = FlashLinkTurnStore.active(activity, id);
                    if (saved.equals(FlashLinkQuicExperiment.DISCOVER)) {
                        if (!FlashLinkQuicExperiment.supportsIce())
                            mode = bridge ? "此版本使用兼容通道" : "缺少 QUIC 组件";
                        else if (turn == null) mode = bridge ? "自动（优先 QUIC）" : "自动（仅 QUIC）";
                        else mode = turn.relayOnly ? "仅用个人 TURN" : "直连优先 · 个人 TURN 备用";
                    } else mode = turn != null && turn.relayOnly ? "强制中继期间暂停" : "指定 UDP 地址";
                } catch (Exception unreadable) {
                    mode = "请检查中继设置";
                }
            }
            quic.setText("跨网传输 · " + mode);
        };
        refresh.run();
        signal.setOnClickListener(v -> showSignal(activity, id, refresh));
        relay.setOnClickListener(v -> showTurn(activity, id, refresh));
        quic.setOnClickListener(v -> showQuic(activity, id, refresh));
        if (!FlashLinkWanDiagnostics.latest(activity, id).isEmpty()) {
            Button copy = new Button(builder.getContext());
            copy.setText("复制最近跨网诊断");
            copy.setOnClickListener(v -> copyDiagnostic(activity, id));
            layout.addView(copy, new LinearLayout.LayoutParams(-1, -2));
        }
        if (!FlashLinkWanDiagnostics.lastPlayback(activity, id).isEmpty()) {
            Button playback = new Button(builder.getContext());
            playback.setText("复制最近串流诊断");
            playback.setOnClickListener(v -> {
                String report = FlashLinkWanDiagnostics.lastPlayback(activity, id);
                ClipboardManager clipboard = (ClipboardManager) activity.getSystemService(Context.CLIPBOARD_SERVICE);
                if (clipboard != null && !report.isEmpty()) {
                    clipboard.setPrimaryClip(ClipData.newPlainText("FlashLink 串流诊断", report));
                    Toast.makeText(activity, "已复制最近串流诊断", Toast.LENGTH_SHORT).show();
                }
            });
            layout.addView(playback, new LinearLayout.LayoutParams(-1, -2));
        }
        String help = "默认尝试 P2P 直连。信令服务器帮助双方找到彼此。若电脑有可访问的公网地址，可在下方填写。";
        ScrollView scroll = new ScrollView(builder.getContext());
        scroll.addView(layout);
        AlertDialog dialog = builder.setTitle("高级连接设置")
                .setMessage(last == null ? help : "上次连接：" + last + "\n\n" + help)
                .setView(scroll).setNegativeButton("取消", null)
                .setNeutralButton("清除指定地址", (d, w) -> prefs.edit().remove(key).apply())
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

    private static void showQuic(Activity activity, String id, Runnable refresh) {
        AlertDialog.Builder builder = FlashLinkDesign.dialogBuilder(activity, false);
        Context context = builder.getContext();
        String saved = quicEndpoint(activity, id);
        boolean discover = saved.equals(FlashLinkQuicExperiment.DISCOVER);
        boolean available = FlashLinkQuicExperiment.supportsIce();
        boolean bridge = FlashLinkWanRoute.hasLegacyBridge(activity);
        LinearLayout layout = new LinearLayout(context);
        layout.setOrientation(LinearLayout.VERTICAL);
        int pad = FlashLinkDesign.dp(activity, 24);
        layout.setPadding(pad, 0, pad, 0);
        RadioButton automatic = new RadioButton(context);
        EditText field = new EditText(context);
        field.setSingleLine();
        field.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        field.setHint("例如 192.0.2.1:44330");
        field.setText(discover ? "" : saved);
        field.setSelection(field.length());
        RadioGroup modes = new RadioGroup(context);
        RadioButton compatible = new RadioButton(context);
        RadioButton fixed = new RadioButton(context);
        automatic.setText("自动（推荐）");
        compatible.setText(bridge ? "兼容模式（停用 QUIC）" : "兼容模式（此版本不可用）");
        compatible.setEnabled(bridge);
        fixed.setText("指定电脑的 QUIC UDP 地址");
        modes.addView(automatic);
        modes.addView(compatible);
        modes.addView(fixed);
        modes.setOnCheckedChangeListener((group, checked) ->
                field.setVisibility(checked == fixed.getId() ? android.view.View.VISIBLE : android.view.View.GONE));
        modes.check(discover || (!bridge && saved.isEmpty()) ? automatic.getId()
                : saved.isEmpty() ? compatible.getId() : fixed.getId());
        layout.addView(modes);
        layout.addView(field, new LinearLayout.LayoutParams(-1, -2));
        ScrollView scroll = new ScrollView(context);
        scroll.addView(layout);
        String help = bridge ? "自动模式优先使用 QUIC，旧版电脑或信令服务不支持时使用兼容通道。"
                : "此版本只支持 QUIC 跨网通道，请先在局域网内配对，并确认电脑和信令服务支持 QUIC。";
        if (available)
            help += "启用备用个人 TURN 后，直连不通、断线或持续严重丢帧时会尝试通过该中继重新连接，画面会短暂中断。";
        else help = bridge ? "此版本的自动模式使用兼容通道。仅在电脑已开启 QUIC 时填写它的 UDP 地址。"
                : "缺少 QUIC 跨网组件，请更新手机端。";
        AlertDialog dialog = builder.setTitle("跨网传输")
                .setMessage(help + "已知地址直连仍优先。启用始终中继时只走你的个人 TURN。")
                .setView(scroll).setNegativeButton("取消", null)
                .setPositiveButton("保存", null).create();
        dialog.setOnShowListener(d -> dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            String value = automatic.isChecked() ? FlashLinkQuicExperiment.DISCOVER
                    : compatible.isChecked() ? "" : field.getText().toString().trim();
            try {
                if (fixed.isChecked()) FlashLinkQuicExperiment.parse(value, BuildConfig.DEBUG);
            } catch (java.io.IOException | IllegalArgumentException invalid) {
                field.setError("请填写 IP 和 UDP 端口。IPv6 示例为 [2001:db8::1]:44330");
                return;
            }
            saveQuic(activity, id, value);
            refresh.run();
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

    private static void showSignal(Activity activity, String id, Runnable refresh) {
        AlertDialog.Builder builder = FlashLinkDesign.dialogBuilder(activity, false);
        Context context = builder.getContext();
        LinearLayout fields = new LinearLayout(context);
        fields.setOrientation(LinearLayout.VERTICAL);
        int pad = FlashLinkDesign.dp(activity, 24);
        fields.setPadding(pad, 0, pad, 0);
        String saved = FlashLinkSignalStore.saved(activity, id);
        String label = "使用自建信令";
        if (!saved.isEmpty()) {
            try { label += " · " + FlashLinkSignalStore.parse(saved).origin.getAuthority(); }
            catch (Exception invalid) { label += " · 请重新导入"; }
        }
        RadioGroup choices = new RadioGroup(context);
        RadioButton official = new RadioButton(context), personal = new RadioButton(context);
        official.setText("使用官方信令");
        personal.setText(label);
        choices.addView(official);
        choices.addView(personal);
        choices.check(FlashLinkSignalStore.custom(activity, id) ? personal.getId() : official.getId());
        fields.addView(choices);
        EditText profile = new EditText(context);
        profile.setHint(saved.isEmpty() ? "粘贴服务器生成的公开配置 JSON" : "如需更换服务器，粘贴新的公开配置 JSON");
        profile.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE
                | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        profile.setMaxLines(3);
        profile.setFilters(new InputFilter[]{new InputFilter.LengthFilter(FlashLinkSignalStore.MAX + 1)});
        fields.addView(profile);
        Button paste = new Button(context);
        paste.setText("从剪贴板导入");
        paste.setOnClickListener(v -> {
            ClipboardManager clipboard = (ClipboardManager) activity.getSystemService(Context.CLIPBOARD_SERVICE);
            ClipData clip = clipboard == null ? null : clipboard.getPrimaryClip();
            CharSequence text = clip == null || clip.getItemCount() == 0 ? null : clip.getItemAt(0).getText();
            if (text == null || text.length() > FlashLinkSignalStore.MAX) {
                profile.setError("请先复制服务器生成的公开配置 JSON。");
                return;
            }
            profile.setText(text);
            choices.check(personal.getId());
        });
        fields.addView(paste);
        ScrollView scroll = new ScrollView(context);
        scroll.addView(fields);
        AlertDialog dialog = builder.setTitle("信令服务器")
                .setMessage("仅对此电脑生效。使用自建信令时，请在 Windows 端导入同一份公开配置。切换回官方信令会保留已保存的配置。")
                .setView(scroll).setNegativeButton("取消", null).setPositiveButton("保存", null).create();
        dialog.setOnShowListener(d -> dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            boolean custom = personal.isChecked();
            String input = profile.getText().toString().trim();
            String selected = input.isEmpty() ? saved : input;
            if (custom || !input.isEmpty()) {
                try { FlashLinkSignalStore.parse(selected); }
                catch (Exception invalid) {
                    profile.setError("配置无效，请复制完整的公开配置并核对 HTTPS 地址、STUN 地址和证书指纹。");
                    return;
                }
            }
            FlashLinkSignalStore.save(activity, id, selected, custom);
            FlashLinkQuicExperiment.cooldown.reset(id);
            dialog.dismiss();
        }));
        dialog.setOnDismissListener(d -> refresh.run());
        dialog.show();
    }

    private static void showTurn(Activity activity, String id, Runnable refresh) {
        FlashLinkTurn existing = null;
        try {
            existing = FlashLinkTurnStore.load(activity, id);
        } catch (Exception unreadable) {
            Toast.makeText(activity, "无法读取已保存的凭据，请重新填写或移除中继。", Toast.LENGTH_LONG).show();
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
        CheckBox enabled = new CheckBox(builder.getContext());
        enabled.setText("启用个人中继");
        enabled.setChecked(FlashLinkTurnStore.enabled(activity, id));
        fields.addView(enabled);
        CheckBox relayOnly = new CheckBox(builder.getContext());
        relayOnly.setText("始终使用此中继（包括局域网）");
        relayOnly.setChecked(previous != null && previous.relayOnly);
        relayOnly.setEnabled(enabled.isChecked());
        enabled.setOnCheckedChangeListener((button, checked) -> relayOnly.setEnabled(checked));
        fields.addView(relayOnly);
        Button guide = new Button(builder.getContext());
        guide.setText("查看部署说明");
        guide.setOnClickListener(v -> {
            Uri uri = Uri.parse("https://github.com/RicardoMin/FlashLink/blob/main/tools/wan-probe/README.md")
                    .buildUpon().fragment("自建个人中继").build();
            try {
                activity.startActivity(new Intent(Intent.ACTION_VIEW, uri));
            } catch (ActivityNotFoundException e) {
                Toast.makeText(activity, "请使用浏览器打开 FlashLink 项目的自建个人中继说明。", Toast.LENGTH_LONG).show();
            }
        });
        fields.addView(guide);
        ScrollView scroll = new ScrollView(builder.getContext());
        scroll.addView(fields);
        AlertDialog dialog = builder.setTitle("自建 TURN 中继")
                .setMessage("仅对此电脑生效。关闭「启用个人中继」会保留凭据，只尝试直连。启用后默认优先直连，也可以指定每次都经过中继。")
                .setView(scroll).setNegativeButton("取消", null)
                .setNeutralButton("移除中继", (d, w) -> {
                    FlashLinkTurnStore.clear(activity, id);
                    FlashLinkQuicExperiment.cooldown.reset(id);
                })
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
                FlashLinkTurn turn = FlashLinkTurn.fromInput(address, username, secret, relayOnly.isChecked());
                FlashLinkTurnStore.save(activity, id, turn, enabled.isChecked());
                FlashLinkQuicExperiment.cooldown.reset(id);
                dialog.dismiss();
            } catch (IllegalArgumentException e) {
                server.setError(e.getMessage());
            } catch (Exception e) {
                Toast.makeText(activity, "无法加密保存中转凭据，请重试。", Toast.LENGTH_LONG).show();
            }
        }));
        dialog.setOnDismissListener(d -> refresh.run());
        dialog.show();
    }
}
