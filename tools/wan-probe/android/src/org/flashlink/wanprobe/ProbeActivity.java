// SPDX-License-Identifier: GPL-3.0-only
package org.flashlink.wanprobe;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;
import android.view.WindowManager;
import android.widget.*;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;

public final class ProbeActivity extends Activity {
    private static final int OPEN_INVITE = 1;
    private EditText input;
    private Button run, open;
    private TextView output;
    private Thread worker;

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        setTitle("FlashLink 直连测试");
        LinearLayout layout = new LinearLayout(this);
        layout.setOrientation(LinearLayout.VERTICAL);
        int padding = (int)(16 * getResources().getDisplayMetrics().density);
        layout.setPadding(padding, padding, padding, padding);
        TextView help = new TextView(this);
        help.setText("从 Windows 主机导入本次测试邀请。测试 5G 时，先关闭 Wi-Fi。");
        layout.addView(help);
        input = new EditText(this);
        input.setHint("或粘贴 JSON 邀请");
        input.setMaxLines(3);
        input.setSaveEnabled(false);
        input.setImportantForAutofill(android.view.View.IMPORTANT_FOR_AUTOFILL_NO);
        layout.addView(input);
        open = new Button(this);
        open.setText("导入邀请文件");
        open.setOnClickListener(v -> startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT)
                .addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), OPEN_INVITE));
        layout.addView(open);
        run = new Button(this);
        run.setText("开始直连测试");
        run.setOnClickListener(v -> start(input.getText().toString()));
        layout.addView(run);
        ScrollView scroll = new ScrollView(this);
        output = new TextView(this);
        output.setTextIsSelectable(true);
        scroll.addView(output);
        layout.addView(scroll);
        setContentView(layout);
        // Debug automation writes this via run-as and stdin instead of putting secrets in intents.
        File preset = new File(getFilesDir(), "launch.json");
        if (preset.isFile()) {
            try (InputStream in = new FileInputStream(preset)) {
                String invite = new String(ProbeSession.readBounded(in, 8192), StandardCharsets.UTF_8);
                Files.delete(preset.toPath());
                start(invite);
            } catch (IOException e) {
                output.setText("读取测试邀请失败");
            }
        }
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request != OPEN_INVITE || result != RESULT_OK || data == null || data.getData() == null) return;
        try (InputStream in = getContentResolver().openInputStream(data.getData())) {
            if (in == null) throw new IOException();
            input.setText(new String(ProbeSession.readBounded(in, 8192), StandardCharsets.UTF_8));
        } catch (IOException | SecurityException e) {
            output.setText("无法读取邀请文件");
        }
    }

    private void start(String json) {
        if (worker != null) return;
        output.setText("");
        input.setText("");
        run.setEnabled(false);
        open.setEnabled(false);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        worker = new Thread(() -> {
            try (PrintWriter result = new PrintWriter(new OutputStreamWriter(openFileOutput("result.log",
                    MODE_PRIVATE), StandardCharsets.UTF_8), true)) {
                try {
                    new ProbeSession(this, line -> {
                        result.println(line);
                        show(line);
                    }).run(json);
                    result.println("probe_exit=0");
                    show("测试完成");
                } catch (Exception e) {
                    // Never print an invitation, remote body, SDP, or arbitrary JSON parse error.
                    String reason = e instanceof ProbeSession.Failure ? e.getMessage() : e.getClass().getSimpleName();
                    result.println("probe_exit=1 " + reason);
                    show("测试失败：" + reason);
                }
            } catch (IOException e) {
                show("无法记录测试结果");
            } finally {
                runOnUiThread(() -> {
                    worker = null;
                    run.setEnabled(true);
                    open.setEnabled(true);
                    getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
                });
            }
        }, "wan-probe");
        worker.start();
    }

    private void show(String line) {
        runOnUiThread(() -> output.append(line + "\n"));
    }

    @Override public void onDestroy() {
        if (worker != null) worker.interrupt();
        super.onDestroy();
    }
}
