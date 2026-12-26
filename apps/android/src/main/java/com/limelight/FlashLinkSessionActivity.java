// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.animation.ObjectAnimator;
import android.animation.PropertyValuesHolder;
import android.animation.ValueAnimator;
import android.app.Activity;
import android.content.Intent;
import android.graphics.Color;
import android.graphics.Typeface;
import android.opengl.GLSurfaceView;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.SystemClock;
import android.util.Log;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.view.animation.AccelerateDecelerateInterpolator;
import android.view.animation.OvershootInterpolator;
import android.view.animation.PathInterpolator;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import com.limelight.binding.PlatformBinding;
import com.limelight.computers.ComputerDatabaseManager;
import com.limelight.computers.IdentityManager;
import com.limelight.nvstream.http.ComputerDetails;
import com.limelight.nvstream.http.HostHttpResponseException;
import com.limelight.nvstream.http.LimelightCryptoProvider;
import com.limelight.nvstream.http.NvApp;
import com.limelight.nvstream.http.NvHTTP;
import com.limelight.nvstream.http.PairingManager;
import com.limelight.preferences.GlPreferences;
import com.limelight.preferences.PreferenceConfiguration;
import com.limelight.utils.ServerHelper;

import java.io.IOException;
import java.security.cert.CertificateException;
import java.security.cert.X509Certificate;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.HashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;

public final class FlashLinkSessionActivity extends Activity {
    private static final String REAUTHORIZE = "dev.flashlink.reauthorize";
    private static final String EXPECT_NEW_REGISTRATION = "dev.flashlink.expectNewRegistration";
    private static final String DIRECT_PATH = "dev.flashlink.directPath";
    private static final String PREVIOUS = "dev.flashlink.previousAttempt";
    private static final String REVOKED = "此电脑已取消授权。请回到同一局域网后重新配对。";

    private enum Phase { CONNECTING, PAIRING, ERROR }

    private TextView hostLabel, status, detail, pinText, closeButton, retryButton, diagnosticButton;
    private View phaseDot, pinCard;
    private FlashLinkConnectionScreen.Progress progress;
    private ScrollView scroll;
    private LinearLayout column;
    private GLSurfaceView rendererProbe;
    private ObjectAnimator pulse;
    private Phase phase = Phase.CONNECTING;
    private final Handler handler = new Handler();
    private boolean resumed;
    private final FlashLinkReconnect recovery = new FlashLinkReconnect();
    private long requestId, generation, player, retryOnResume;
    private boolean setupPending;
    private String playbackId;
    private boolean offerPairing;
    private boolean useIce;
    private boolean startupRelay;
    private Intent ready;
    private volatile boolean stopped;
    private volatile NvHTTP current;
    private volatile FlashLinkConsent consent;
    private FlashLinkWanRoute wan;
    private volatile boolean attemptedWan;
    private volatile boolean pendingRegistration;
    private volatile String resolvedHostId;
    private volatile String resolvedHostName;

    @Override protected void onCreate(Bundle state) {
        FlashLinkDesign.applyAccent(this);
        super.onCreate(state);
        requestId = FlashLinkActivity.requestOf(getIntent());
        if (requestId == 0) {
            finish();
            return;
        }
        if (state != null) {
            attemptedWan = state.getBoolean("attemptedWan");
            pendingRegistration = state.getBoolean("pendingRegistration");
            resolvedHostId = state.getString("resolvedHostId");
            resolvedHostName = state.getString("resolvedHostName");
        } else {
            pendingRegistration = getIntent().getBooleanExtra(EXPECT_NEW_REGISTRATION, false);
        }
        if (resolvedHostId == null || resolvedHostId.isEmpty()) {
            String committedId = FlashLinkSession.committedHostId(requestId);
            if (committedId != null && !committedId.isEmpty()) resolvedHostId = committedId;
        }
        if (resolvedHostName == null || resolvedHostName.isEmpty()) {
            String committedName = FlashLinkSession.committedHostName(requestId);
            if (committedName != null && !committedName.isEmpty()) resolvedHostName = committedName;
        }
        buildInterface();
        setContentView(root);
        applyChrome();
        if (state == null) {
            generation = getIntent().getLongExtra(PREVIOUS, 0);
            prepare(generation == 0 ? FlashLinkSession.FIRST : FlashLinkSession.MANUAL);
            return;
        }
        generation = state.getLong(PREVIOUS);
        player = state.getLong(FlashLinkGame.ATTEMPT);
        useIce = state.getBoolean("useIce");
        startupRelay = state.getBoolean("startupRelay");
        recovery.playbackScope = state.getByteArray("playbackScope");
        if (player != 0) {
            // Android will deliver the existing child's result. Its player and
            // deadline still belong to the same Rust session in this process.
            playbackId = state.getString(FlashLinkGame.WAN_BRIDGE);
            if (readRecovery() == null) return;
            recovery.locateRetries = state.getInt("locateRetries");
            recovery.interruptedAt = state.getLong(FlashLinkGame.INTERRUPTED_AT);
            recovery.requestRelay(state.getString(FlashLinkGame.RELAY_REASON));
            return;
        }
        if (state.getBoolean("failed")) {
            offerPairing = state.getBoolean(REAUTHORIZE);
            if (offerPairing) retryButton.setText("重新配对");
            fail(state.getString("title"), state.getString("reason"));
            return;
        }
        if (state.getBoolean("recovering")) {
            setupPending = true;
            fail("连接已中断，点返回后可重新连接。");
            return;
        }
        prepare(FlashLinkSession.RECREATE);
    }

    // ---- Connection layout -------------------------------------------------

    private FrameLayout root;

    private void applyChrome() {
        FlashLinkDesign.Palette palette = FlashLinkDesign.of(this);
        Window window = getWindow();
        window.addFlags(WindowManager.LayoutParams.FLAG_DRAWS_SYSTEM_BAR_BACKGROUNDS);
        if (Build.VERSION.SDK_INT >= 29) {
            window.setStatusBarColor(Color.TRANSPARENT);
            window.setNavigationBarColor(Color.TRANSPARENT);
            window.setNavigationBarContrastEnforced(false);
        } else {
            window.setStatusBarColor(palette.paper);
            window.setNavigationBarColor(palette.paper);
        }
        if (Build.VERSION.SDK_INT >= 30) {
            window.setDecorFitsSystemWindows(false);
            WindowInsetsController controller = window.getInsetsController();
            if (controller != null) {
                int light = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                        | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
                controller.setSystemBarsAppearance(palette.dark ? 0 : light, light);
            }
        } else {
            int flags = View.SYSTEM_UI_FLAG_LAYOUT_STABLE | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN;
            if (!palette.dark) {
                flags |= View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR;
                if (Build.VERSION.SDK_INT >= 26) {
                    flags |= View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
                }
            }
            window.getDecorView().setSystemUiVisibility(flags);
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            WindowManager.LayoutParams params = window.getAttributes();
            params.layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
            window.setAttributes(params);
        }
    }

    private int pageSide() {
        int width = getResources().getConfiguration().screenWidthDp;
        return width >= 1100 ? 40 : width >= 800 ? 32 : 16;
    }

    private void buildInterface() {
        final FlashLinkDesign.Palette palette = FlashLinkDesign.of(this);
        root = new FrameLayout(this);
        root.setBackground(FlashLinkConnectionScreen.backdrop(palette));

        scroll = new ScrollView(this);
        scroll.setFillViewport(true);
        scroll.setClipToPadding(false);
        scroll.setVerticalScrollBarEnabled(false);
        root.addView(scroll, new FrameLayout.LayoutParams(-1, -1));

        FrameLayout frame = new FrameLayout(this);
        scroll.addView(frame, new ScrollView.LayoutParams(-1, -2));

        column = new LinearLayout(this) {
            @Override protected void onMeasure(int widthSpec, int heightSpec) {
                int width = MeasureSpec.getSize(widthSpec);
                if (MeasureSpec.getMode(widthSpec) != MeasureSpec.UNSPECIFIED
                        && width > dp(560)) {
                    widthSpec = MeasureSpec.makeMeasureSpec(dp(560), MeasureSpec.EXACTLY);
                }
                super.onMeasure(widthSpec, heightSpec);
            }
        };
        column.setOrientation(LinearLayout.VERTICAL);
        column.setGravity(Gravity.CENTER_HORIZONTAL);
        column.setPadding(dp(pageSide()), dp(28), dp(pageSide()), dp(24));
        frame.addView(column, new FrameLayout.LayoutParams(-1, -2, Gravity.CENTER));

        buildBrand(palette);
        buildStatusCard(palette);
        buildActions(palette);
        buildFooter(palette);

        root.setOnApplyWindowInsetsListener((view, insets) -> {
            int[] safe = FlashLinkDesign.safeInsets(insets);
            scroll.setPadding(0, safe[1], 0, safe[3]);
            int side = dp(pageSide());
            column.setPadding(side + safe[0], dp(28), side + safe[2], dp(24));
            return insets;
        });
        root.requestApplyInsets();
        updatePhase(Phase.CONNECTING);
        playEntrance();
    }

    private void buildBrand(FlashLinkDesign.Palette palette) {
        LinearLayout brand = new LinearLayout(this);
        brand.setOrientation(LinearLayout.VERTICAL);
        brand.setGravity(Gravity.CENTER_HORIZONTAL);

        ImageView mark = FlashLinkConnectionScreen.mark(this, palette);
        brand.addView(mark, new LinearLayout.LayoutParams(dp(58), dp(58)));

        TextView wordmark = text("FlashLink", 25, palette.ink, Typeface.BOLD);
        wordmark.setGravity(Gravity.CENTER);
        wordmark.setLetterSpacing(0.01f);
        LinearLayout.LayoutParams wordParams = new LinearLayout.LayoutParams(-2, -2);
        wordParams.topMargin = dp(14);
        brand.addView(wordmark, wordParams);

        String name = resolvedHostName != null && !resolvedHostName.isEmpty()
                ? resolvedHostName : getIntent().getStringExtra(FlashLinkActivity.NAME);
        boolean pairCodeMode = getIntent().getBooleanExtra(FlashLinkActivity.PAIR_CODE_MODE, false);
        hostLabel = text(name != null && !name.isEmpty() ? "连接到 " + name
                : pairCodeMode ? "通过跨网配对码连接" : "这台电脑",
                15, palette.muted, Typeface.NORMAL);
        hostLabel.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams hostParams = new LinearLayout.LayoutParams(-2, -2);
        hostParams.topMargin = dp(6);
        brand.addView(hostLabel, hostParams);

        column.addView(brand, new LinearLayout.LayoutParams(-1, -2));
    }

    private void buildStatusCard(FlashLinkDesign.Palette palette) {
        LinearLayout card = new LinearLayout(this);
        card.setOrientation(LinearLayout.VERTICAL);
        card.setBackground(FlashLinkDesign.outlined(palette.surface, palette.outline,
                FlashLinkDesign.RADIUS_MD, this));
        card.setPadding(dp(20), dp(18), dp(20), dp(18));

        LinearLayout row = new LinearLayout(this);
        row.setOrientation(LinearLayout.HORIZONTAL);
        row.setGravity(Gravity.CENTER_VERTICAL);

        FrameLayout dotHolder = new FrameLayout(this);
        phaseDot = new View(this);
        phaseDot.setBackground(FlashLinkDesign.circle(palette.accent));
        dotHolder.addView(phaseDot, new FrameLayout.LayoutParams(dp(9), dp(9), Gravity.CENTER));
        row.addView(dotHolder, new LinearLayout.LayoutParams(dp(18), dp(18)));

        status = text("正在连接电脑…", 17, palette.ink, Typeface.BOLD);
        status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        LinearLayout.LayoutParams statusParams = new LinearLayout.LayoutParams(0, -2, 1f);
        statusParams.leftMargin = dp(6);
        row.addView(status, statusParams);
        card.addView(row);

        detail = text("正在准备安全连接…", 13, palette.muted, Typeface.NORMAL);
        detail.setLineSpacing(0, 1.35f);
        LinearLayout.LayoutParams detailParams = new LinearLayout.LayoutParams(-1, -2);
        detailParams.topMargin = dp(8);
        card.addView(detail, detailParams);

        progress = new FlashLinkConnectionScreen.Progress(this, palette);
        LinearLayout.LayoutParams progressParams = new LinearLayout.LayoutParams(-1, dp(4));
        progressParams.topMargin = dp(14);
        card.addView(progress, progressParams);

        pinCard = buildPinCard(palette);
        LinearLayout.LayoutParams pinParams = new LinearLayout.LayoutParams(-1, -2);
        pinParams.topMargin = dp(14);
        card.addView(pinCard, pinParams);

        LinearLayout.LayoutParams cardParams = new LinearLayout.LayoutParams(-1, -2);
        cardParams.topMargin = dp(26);
        column.addView(card, cardParams);
    }

    private View buildPinCard(FlashLinkDesign.Palette palette) {
        LinearLayout pin = new LinearLayout(this);
        pin.setOrientation(LinearLayout.VERTICAL);
        pin.setBackground(FlashLinkDesign.shape(palette.soft, FlashLinkDesign.RADIUS_MD, this));
        pin.setPadding(dp(16), dp(14), dp(16), dp(14));
        pin.setVisibility(View.GONE);

        TextView label = text("在电脑上核对验证码", 13, palette.accentText, Typeface.BOLD);
        pin.addView(label);

        pinText = text("", 34, palette.ink, Typeface.BOLD);
        pinText.setTypeface(Typeface.MONOSPACE, Typeface.BOLD);
        pinText.setLetterSpacing(0.16f);
        LinearLayout.LayoutParams pinParams = new LinearLayout.LayoutParams(-1, -2);
        pinParams.topMargin = dp(4);
        pin.addView(pinText, pinParams);

        TextView hint = text("核对一致后，点击电脑上的「允许」", 13, palette.muted, Typeface.NORMAL);
        LinearLayout.LayoutParams hintParams = new LinearLayout.LayoutParams(-1, -2);
        hintParams.topMargin = dp(2);
        pin.addView(hint, hintParams);
        return pin;
    }

    private void buildActions(FlashLinkDesign.Palette palette) {
        LinearLayout actions = new LinearLayout(this);
        actions.setOrientation(LinearLayout.HORIZONTAL);

        retryButton = action("重试连接", true, palette);
        retryButton.setOnClickListener(v -> retryConnect());
        retryButton.setVisibility(View.GONE);
        actions.addView(retryButton, new LinearLayout.LayoutParams(0, dp(48), 1f));

        closeButton = action("取消连接", false, palette);
        closeButton.setOnClickListener(v -> finish());
        LinearLayout.LayoutParams closeParams = new LinearLayout.LayoutParams(0, dp(48), 1f);
        closeParams.leftMargin = dp(10);
        actions.addView(closeButton, closeParams);

        LinearLayout.LayoutParams actionParams = new LinearLayout.LayoutParams(-1, -2);
        actionParams.topMargin = dp(22);
        column.addView(actions, actionParams);
        diagnosticButton = action("复制连接诊断", false, palette);
        diagnosticButton.setOnClickListener(v -> {
            String diagnosticId = resolvedHostId != null ? resolvedHostId
                    : getIntent().getStringExtra(FlashLinkActivity.ID);
            if (diagnosticId != null && !diagnosticId.isEmpty()) {
                FlashLinkWanSettings.copyDiagnostic(this, diagnosticId);
            }
        });
        diagnosticButton.setVisibility(View.GONE);
        LinearLayout.LayoutParams copyParams = new LinearLayout.LayoutParams(-1, dp(48));
        copyParams.topMargin = dp(8);
        column.addView(diagnosticButton, copyParams);
    }

    private void buildFooter(FlashLinkDesign.Palette palette) {
        TextView footer = text(FlashLinkWanRoute.hasLegacyBridge(this)
                ? "支持局域网首次配对或使用跨网配对码 · 已配对电脑可跨网连接"
                : "请先在同一局域网内配对 · 已配对电脑可通过 QUIC 跨网连接",
                12, palette.muted, Typeface.NORMAL);
        footer.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(-1, -2);
        params.topMargin = dp(18);
        column.addView(footer, params);

        cacheGlRenderer(column);
    }

    private TextView action(String label, boolean filled, FlashLinkDesign.Palette palette) {
        TextView view = text(label, 15, filled ? palette.onAccent : palette.accentText,
                Typeface.BOLD);
        view.setGravity(Gravity.CENTER);
        view.setMinHeight(dp(48));
        view.setPadding(dp(18), 0, dp(18), 0);
        view.setClickable(true);
        view.setFocusable(true);
        view.setBackground(filled
                ? FlashLinkDesign.pressable(palette.accent, Color.TRANSPARENT,
                        FlashLinkDesign.RADIUS_SM, FlashLinkDesign.alpha(palette.onAccent, 0.22f), this)
                : FlashLinkDesign.pressable(palette.surface, palette.outline,
                        FlashLinkDesign.RADIUS_SM, FlashLinkDesign.alpha(palette.accent, 0.16f), this));
        return view;
    }

    private TextView text(String value, float size, int color, int style) {
        TextView view = new TextView(this);
        view.setText(value);
        view.setTextColor(color);
        view.setTextSize(TypedValue.COMPLEX_UNIT_SP, size);
        view.setTypeface(Typeface.create("sans-serif", style), style);
        return view;
    }

    private int dp(float value) {
        return FlashLinkDesign.dp(this, value);
    }

    private void cacheGlRenderer(LinearLayout column) {
        // The upstream PC picker normally populates this cache for MediaCodec's driver workarounds.
        GlPreferences prefs = GlPreferences.readPreferences(this);
        if (Build.FINGERPRINT.equals(prefs.savedFingerprint) && !prefs.glRenderer.isEmpty()) return;
        rendererProbe = new GLSurfaceView(this);
        rendererProbe.setRenderer(new GLSurfaceView.Renderer() {
            public void onSurfaceCreated(javax.microedition.khronos.opengles.GL10 gl, javax.microedition.khronos.egl.EGLConfig config) {
                prefs.glRenderer = gl.glGetString(javax.microedition.khronos.opengles.GL10.GL_RENDERER);
                if (prefs.glRenderer != null && !prefs.glRenderer.isEmpty()) {
                    prefs.savedFingerprint = Build.FINGERPRINT;
                    prefs.writePreferences();
                }
            }
            public void onSurfaceChanged(javax.microedition.khronos.opengles.GL10 gl, int width, int height) { }
            public void onDrawFrame(javax.microedition.khronos.opengles.GL10 gl) { }
        });
        rendererProbe.setRenderMode(GLSurfaceView.RENDERMODE_WHEN_DIRTY);
        column.addView(rendererProbe, 1, 1);
    }

    // ---- State and motion -------------------------------------------------

    private void playEntrance() {
        if (FlashLinkDesign.reduced(this) || column == null) return;
        PathInterpolator curve = new PathInterpolator(0.33f, 1f, 0.68f, 1f);
        for (int i = 0; i < column.getChildCount(); i++) {
            View child = column.getChildAt(i);
            if (child == rendererProbe) continue;
            child.setAlpha(0f);
            child.setTranslationY(dp(14));
            child.animate()
                    .alpha(1f)
                    .translationY(0f)
                    .setStartDelay(40L * Math.min(i, 5))
                    .setDuration(FlashLinkDesign.SLOW)
                    .setInterpolator(curve)
                    .start();
        }
    }

    private void setStatus(CharSequence value) {
        if (status == null || value == null) return;
        String next = value.toString();
        if (next.contentEquals(status.getText())) return;
        status.animate().cancel();
        status.setText(next);
        if (FlashLinkDesign.reduced(this)) {
            status.setAlpha(1f);
        } else {
            status.setAlpha(0.35f);
            status.animate().alpha(1f).setDuration(FlashLinkDesign.MEDIUM).start();
        }
    }

    private void setDetail(CharSequence value) {
        if (detail != null && value != null
                && !detail.getText().toString().equals(value.toString())) {
            detail.setText(value);
        }
    }

    private boolean ownsPreparation(long id) {
        return !stopped && !isFinishing() && setupPending && generation == id;
    }

    private void setStage(long id, String stage) {
        setProgressDetail(id, "正在" + stage + "…");
    }

    private void setProgressDetail(long id, String text) {
        runOnUiThread(() -> {
            if (ownsPreparation(id) && phase != Phase.PAIRING && phase != Phase.ERROR) {
                setDetail(text);
            }
        });
    }

    private void showPin(String code) {
        if (pinText == null || code == null || code.isEmpty()) return;
        pinText.setText(code);
        updatePhase(Phase.PAIRING);
        if (pinCard.getVisibility() != View.VISIBLE) {
            pinCard.setVisibility(View.VISIBLE);
            if (!FlashLinkDesign.reduced(this)) {
                pinCard.setAlpha(0f);
                pinCard.setScaleX(0.92f);
                pinCard.setScaleY(0.92f);
                pinCard.animate()
                        .alpha(1f)
                        .scaleX(1f)
                        .scaleY(1f)
                        .setDuration(FlashLinkDesign.SLOW)
                        .setInterpolator(new OvershootInterpolator(0.9f))
                        .start();
            }
        }
    }

    private void hidePin() {
        if (pinCard != null) pinCard.setVisibility(View.GONE);
        if (pinText != null) pinText.setText("");
        if (phase == Phase.PAIRING) updatePhase(Phase.CONNECTING);
    }

    private void showRetry() {
        FlashLinkSession.Snapshot view = FlashLinkSession.snapshot(requestId, generation);
        boolean allowRetry = view == null ? !getIntent().getBooleanExtra(FlashLinkActivity.PAIR_CODE_MODE, false)
                : view.canRetry && !view.needsPairCode;
        if (retryButton != null) retryButton.setVisibility(allowRetry ? View.VISIBLE : View.GONE);
        String diagnosticId = resolvedHostId != null ? resolvedHostId
                : getIntent().getStringExtra(FlashLinkActivity.ID);
        if (attemptedWan && diagnosticId != null && !diagnosticId.isEmpty()) {
            diagnosticButton.setVisibility(View.VISIBLE);
        }
    }

    private void hideRetry() {
        if (retryButton != null) retryButton.setVisibility(View.GONE);
        if (diagnosticButton != null) diagnosticButton.setVisibility(View.GONE);
    }

    private void updatePhase(Phase next) {
        phase = next;
        if (phaseDot != null) {
            FlashLinkDesign.Palette palette = FlashLinkDesign.of(this);
            int color = next == Phase.ERROR ? palette.danger
                    : palette.accent;
            phaseDot.setBackground(FlashLinkDesign.circle(color));
        }
        if (resumed) applyMotion();
        else if (progress != null) progress.setRunning(false);
    }

    private void applyMotion() {
        boolean active = phase != Phase.ERROR;
        if (progress != null) progress.setRunning(active);
        pulseDot(active);
    }

    private void pulseDot(boolean active) {
        stopPulse();
        if (!active || phaseDot == null || FlashLinkDesign.reduced(this)) return;
        pulse = ObjectAnimator.ofPropertyValuesHolder(phaseDot,
                PropertyValuesHolder.ofFloat(View.SCALE_X, 1f, 1.55f),
                PropertyValuesHolder.ofFloat(View.SCALE_Y, 1f, 1.55f),
                PropertyValuesHolder.ofFloat(View.ALPHA, 1f, 0.35f));
        pulse.setDuration(900);
        pulse.setRepeatCount(ValueAnimator.INFINITE);
        pulse.setRepeatMode(ValueAnimator.REVERSE);
        pulse.setInterpolator(new AccelerateDecelerateInterpolator());
        pulse.start();
    }

    private void stopPulse() {
        if (pulse != null) {
            pulse.cancel();
            pulse = null;
        }
        if (phaseDot != null) {
            phaseDot.setScaleX(1f);
            phaseDot.setScaleY(1f);
            phaseDot.setAlpha(1f);
        }
    }

    private void retryConnect() {
        if (!resumed || isFinishing() || isDestroyed()) return;
        FlashLinkSession.Snapshot view = FlashLinkSession.snapshot(requestId, generation);
        if (view == null || !view.canRetry || view.needsPairCode) {
            finish();
            return;
        }
        // Keep Flutter's activity-result recipient and isolate callbacks still
        // unwinding from the failed attempt, including its expired deadline.
        Intent retry = new Intent(getIntent()).addFlags(Intent.FLAG_ACTIVITY_FORWARD_RESULT);
        if (retry.getBooleanExtra(FlashLinkActivity.PAIR_CODE_MODE, false)) {
            String committedId = FlashLinkSession.committedHostId(requestId);
            if (committedId == null || committedId.isEmpty()) {
                finish();
                return;
            }
            String committedName = FlashLinkSession.committedHostName(requestId);
            retry.putExtra(FlashLinkActivity.PAIR_CODE_MODE, false);
            retry.putExtra(FlashLinkActivity.ID, committedId);
            retry.putExtra(FlashLinkActivity.HOST, "0.0.0.0");
            retry.putExtra(FlashLinkActivity.PORT, NvHTTP.DEFAULT_HTTP_PORT);
            retry.putExtra(EXPECT_NEW_REGISTRATION, pendingRegistration);
            if (committedName != null && !committedName.isEmpty()) {
                retry.putExtra(FlashLinkActivity.NAME, committedName);
            }
        } else if (pendingRegistration) {
            retry.putExtra(EXPECT_NEW_REGISTRATION, true);
        }
        retry.putExtra(PREVIOUS, generation);
        retry.putExtra(REAUTHORIZE, offerPairing);
        startActivity(retry);
        finish();
    }

    // ---- Connection flow --------------------------------------------------

    private FlashLinkSession.Snapshot readRecovery() {
        FlashLinkSession.Snapshot view = FlashLinkSession.snapshot(requestId, generation);
        if (view == null) {
            finish();
            return null;
        }
        recovery.deadline = view.deadline;
        recovery.attempts = view.retryCount;
        return view;
    }

    private void prepare(int mode) {
        if (stopped || isFinishing() || player != 0) return;
        // An audio preflight retry can reuse this Activity, but not its old room.
        if (mode == FlashLinkSession.RECREATE) closeSetupResources();
        long requestedAt = SystemClock.elapsedRealtime();
        long next = FlashLinkSession.prepare(requestId, generation, mode, requestedAt);
        if (next <= 0) {
            setupPending = next == FlashLinkSession.EXPIRED;
            if (next == FlashLinkSession.EXPIRED) expireRecovery();
            else finish();
            return;
        }
        generation = next;
        setupPending = true;
        if (readRecovery() == null) return;
        armRecoveryTimeout();
        new Thread(() -> connect(next, requestedAt), "FlashLink Desktop").start();
    }

    private static boolean authorized(ComputerDetails saved, ComputerDetails peer) throws CertificateException {
        boolean same = peer.uuid != null && !peer.uuid.isEmpty() && (saved == null || peer.uuid.equals(saved.uuid));
        int status = FlashLinkSession.peerStatus(same, peer.pairState == PairingManager.PairState.PAIRED);
        if (!same || status == FlashLinkSession.IDENTITY_ERROR)
            throw new CertificateException("Unexpected paired computer");
        return status == FlashLinkSession.VERIFIED;
    }

    private NvHTTP client(ComputerDetails.AddressTuple address, String uid, X509Certificate cert,
                          LimelightCryptoProvider identity) throws IOException {
        NvHTTP http = new NvHTTP(address, address.port - 5, uid, cert, identity);
        current = http;
        if (stopped) throw new IOException("Session closed");
        return http;
    }

    private synchronized void closeWan() {
        if (wan != null) {
            wan.close();
            wan = null;
        }
    }

    private synchronized FlashLinkWanRoute newWanRoute(X509Certificate cert, LimelightCryptoProvider identity,
                                                      long requestedAt)
            throws Exception {
        if (stopped) throw new IOException("Session closed");
        closeWan();
        wan = new FlashLinkWanRoute(this, cert, identity, recovery, requestedAt);
        attemptedWan = true;
        return wan;
    }

    private synchronized FlashLinkWanRoute newPairingRoute(LimelightCryptoProvider identity)
            throws Exception {
        if (stopped) throw new IOException("Session closed");
        closeWan();
        wan = new FlashLinkWanRoute(this, identity, recovery);
        attemptedWan = true;
        return wan;
    }

    private static boolean isPlaceholderAddress(ComputerDetails.AddressTuple candidate) {
        return candidate == null || candidate.address == null
                || "0.0.0.0".equals(candidate.address) || "::".equals(candidate.address);
    }

    private static boolean isRealAddress(ComputerDetails.AddressTuple candidate) {
        return !isPlaceholderAddress(candidate) && !"127.0.0.1".equals(candidate.address);
    }

    private static void preserveSavedAddresses(ComputerDetails target, ComputerDetails saved) {
        if (saved == null) return;
        if (!isRealAddress(target.localAddress) && isRealAddress(saved.localAddress)) {
            target.localAddress = saved.localAddress;
        }
        if (!isRealAddress(target.manualAddress) && isRealAddress(saved.manualAddress)) {
            target.manualAddress = saved.manualAddress;
        }
        if (!isRealAddress(target.remoteAddress) && isRealAddress(saved.remoteAddress)) {
            target.remoteAddress = saved.remoteAddress;
        }
        if (!isRealAddress(target.ipv6Address) && isRealAddress(saved.ipv6Address)) {
            target.ipv6Address = saved.ipv6Address;
        }
        if ((target.macAddress == null || target.macAddress.isEmpty())
                && saved.macAddress != null && !saved.macAddress.isEmpty()) {
            target.macAddress = saved.macAddress;
        }
    }

    private static void normalizePersistedAddresses(ComputerDetails details, int remoteBase) {
        if (details.localAddress != null && "127.0.0.1".equals(details.localAddress.address)) {
            details.localAddress = null;
        }
        if (details.manualAddress != null && "127.0.0.1".equals(details.manualAddress.address)) {
            details.manualAddress = null;
        }
        if (details.localAddress == null && details.manualAddress == null) {
            if (details.remoteAddress != null && !"127.0.0.1".equals(details.remoteAddress.address)) {
                details.manualAddress = details.remoteAddress;
            } else {
                details.localAddress = new ComputerDetails.AddressTuple("0.0.0.0", remoteBase);
            }
        }
    }

    // The first room has closed. Re-read trust and preferences before signing anything else.
    private FlashLinkWanRoute newFallbackRoute(FlashLinkWanRoute first, ComputerDatabaseManager pairedDevices,
            X509Certificate paired, String digest, String uuid, byte[] scope, String path) throws Exception {
        boolean stillPaired = false;
        for (ComputerDetails current : pairedDevices.getAllComputers()) {
            if (uuid.equals(current.uuid) && current.serverCert != null
                    && paired.equals(current.serverCert)) {
                stillPaired = true;
                break;
            }
        }
        if (!stillPaired) throw new FlashLinkWanProbe.PeerRejected(FlashLinkSession.AUTH_REVOKED);
        LimelightCryptoProvider currentIdentity = PlatformBinding.getCryptoProvider(this);
        FlashLinkTurn currentTurn = FlashLinkTurnStore.active(this, digest);
        byte[] currentScope = FlashLinkReconnect.scope(digest, uuid,
                FlashLinkConsent.fingerprint(currentIdentity.getClientCertificate()),
                new IdentityManager(this).getUniqueId(),
                FlashLinkSignalStore.active(this, digest), currentTurn,
                FlashLinkWanSettings.address(this, digest),
                FlashLinkQuicExperiment.choose(getFilesDir(), BuildConfig.DEBUG, digest,
                        currentTurn, FlashLinkWanSettings.quicEndpoint(this, digest)));
        synchronized (this) {
            if (wan != first || scope == null
                    || !java.security.MessageDigest.isEqual(scope, currentScope))
                throw new UserVisibleError("连接设置已变更，请重新连接。");
            FlashLinkWanRoute next = newWanRoute(paired, currentIdentity, first.requestedAt);
            next.diagnostic.mark(path);
            return next;
        }
    }

    private List<ComputerDetails.AddressTuple> knownAddresses(String digest, ComputerDetails saved,
            ComputerDetails.AddressTuple address, FlashLinkHotspot.LocalRoute discoveredRoute,
            ComputerDetails.AddressTuple manual) {
        Set<ComputerDetails.AddressTuple> known = new LinkedHashSet<>();
        if (!isPlaceholderAddress(address)) known.add(address);
        if (!isPlaceholderAddress(saved.localAddress)) known.add(saved.localAddress);
        if (!isPlaceholderAddress(manual)) known.add(manual);
        if (!isPlaceholderAddress(saved.ipv6Address)) known.add(saved.ipv6Address);
        if (!isPlaceholderAddress(saved.remoteAddress)) known.add(saved.remoteAddress);

        String previous = FlashLinkWanSettings.lastEndpoint(this, digest);
        Map<ComputerDetails.AddressTuple, Integer> priority = new HashMap<>();
        for (ComputerDetails.AddressTuple candidate : known) {
            FlashLinkHotspot.LocalRoute link = address.equals(candidate)
                    ? discoveredRoute : FlashLinkDiscovery.routeFor(digest, candidate.address);
            // Snapshot only for sorting. Recheck the route before each actual probe.
            boolean local = FlashLinkDiscovery.onLocalLink(this, candidate.address, candidate.port, link);
            priority.put(candidate, FlashLinkWanProbe.addressPriority(candidate.address, candidate.port,
                    local, previous, candidate.equals(manual)));
        }
        List<ComputerDetails.AddressTuple> ordered = new ArrayList<>(known);
        ordered.sort(Comparator.comparingInt(priority::get));
        return ordered;
    }

    private void connect(long id, long requestedAt) {
        if (stopped) return;
        Runnable timeout = () -> {
            if (ownsPreparation(id)) {
                setupFailure("配对已超时，请在两端重新发起连接。", FlashLinkSession.PAIRING_TIMEOUT);
            }
        };
        ComputerDatabaseManager database = null;
        FlashLinkWanRoute attempt = null;
        Runnable completion = null;
        String stage = "打开本机证书库";
        try {
            boolean pairCodeMode = getIntent().getBooleanExtra(FlashLinkActivity.PAIR_CODE_MODE, false);
            String committedId = pairCodeMode ? FlashLinkSession.committedHostId(requestId) : null;
            boolean usingPairCode = pairCodeMode && (committedId == null || committedId.isEmpty());
            boolean justPairedOverWan = pendingRegistration;
            String digest = getIntent().getStringExtra(FlashLinkActivity.ID);
            String host = getIntent().getStringExtra(FlashLinkActivity.HOST);
            int port = getIntent().getIntExtra(FlashLinkActivity.PORT, NvHTTP.DEFAULT_HTTP_PORT);
            String displayName = getIntent().getStringExtra(FlashLinkActivity.NAME);
            if (pairCodeMode && !usingPairCode) {
                digest = committedId;
                resolvedHostId = digest;
                host = "0.0.0.0";
                port = NvHTTP.DEFAULT_HTTP_PORT;
                String committedName = FlashLinkSession.committedHostName(requestId);
                if (committedName != null && !committedName.isEmpty()) {
                    displayName = committedName;
                    resolvedHostName = displayName;
                    final String restoredLabel = displayName;
                    runOnUiThread(() -> {
                        if (ownsPreparation(id) && hostLabel != null) {
                            hostLabel.setText("连接到 " + restoredLabel);
                        }
                    });
                }
            }
            FlashLinkHotspot.LocalRoute discoveredRoute = pairCodeMode ? null : FlashLinkHotspot.parseRoute(
                    getIntent().getStringExtra(FlashLinkActivity.ROUTE_INTERFACE),
                    getIntent().getStringExtra(FlashLinkActivity.ROUTE_LOCAL),
                    getIntent().getBooleanExtra(FlashLinkActivity.ROUTE_HOTSPOT, false));
            if (!pairCodeMode && discoveredRoute == null) {
                discoveredRoute = FlashLinkDiscovery.routeFor(digest, host);
            }
            setStage(id, stage);
            String uid = new IdentityManager(this).getUniqueId();
            LimelightCryptoProvider identity = PlatformBinding.getCryptoProvider(this);
            String clientId = FlashLinkConsent.fingerprint(identity.getClientCertificate());
            database = new ComputerDatabaseManager(this);
            X509Certificate trusted = null;
            ComputerDetails saved = null;
            if (usingPairCode) {
                String oneTimeCode = FlashLinkSession.redeemPairCode(requestId, id);
                if (oneTimeCode == null) {
                    throw new UserVisibleError("此配对码已使用或已失效，请返回设备列表重新输入新的跨网配对码。");
                }
                FlashLinkSignalProfile pairSignal;
                try {
                    pairSignal = FlashLinkSignalStore.active(this, "");
                } catch (Exception invalid) {
                    throw new UserVisibleError("无法读取跨网信令配置，请检查应用安装后重试。");
                }
                stage = "使用配对码查找电脑";
                setStage(id, stage);
                FlashLinkWanRoute pairingBridge = newPairingRoute(identity);
                attempt = pairingBridge;
                FlashLinkWanRoute.LocatedPair located = pairingBridge.openPairing(
                        oneTimeCode, pairSignal, message -> setProgressDetail(id, message));
                oneTimeCode = null;
                digest = located.hostId;
                resolvedHostId = digest;
                displayName = located.hostName;
                resolvedHostName = displayName;
                trusted = located.hostCert;
                port = located.remoteBase;
                host = "0.0.0.0";
                final String targetLabel = displayName;
                runOnUiThread(() -> {
                    if (ownsPreparation(id) && hostLabel != null) {
                        hostLabel.setText("连接到 " + targetLabel);
                    }
                });
                for (ComputerDetails known : database.getAllComputers()) {
                    if (known.serverCert != null && FlashLinkConsent.matches(digest, known.serverCert)) {
                        saved = known;
                        break;
                    }
                }
                stage = "检查电脑配对状态";
                setStage(id, stage);
                ComputerDetails.AddressTuple tempAddress = located.address;
                NvHTTP tempHttp = client(tempAddress, uid, trusted, identity);
                ComputerDetails probed = null;
                int probeFailure = 0;
                Exception probeException = null;
                for (int probeTry = 0; probeTry < 2; probeTry++) {
                    try {
                        probed = tempHttp.getComputerDetails(
                                tempHttp.getAuthenticatedServerInfo(probeTry == 0 ? 4000 : 8000));
                        probeFailure = 0;
                        probeException = null;
                        break;
                    } catch (HostHttpResponseException e) {
                        probeException = e;
                        probeFailure = FlashLinkWanProbe.authorizationRejected(e.getErrorCode())
                                ? FlashLinkSession.AUTH_REVOKED : FlashLinkSession.SETUP_ERROR;
                        break;
                    } catch (IOException e) {
                        if (stopped) return;
                        probeException = e;
                        if (FlashLinkWanProbe.identityFailure(e)) {
                            probeFailure = FlashLinkSession.IDENTITY_CHANGED;
                            break;
                        }
                        probeFailure = FlashLinkSession.NETWORK_ERROR;
                    }
                }
                int decision = FlashLinkSession.bridgeProbeDecision(
                        saved == null ? null : saved.uuid,
                        probed == null ? null : probed.uuid,
                        probed != null && probed.pairState == PairingManager.PairState.PAIRED,
                        probeFailure);
                if (decision == FlashLinkSession.BRIDGE_IDENTITY_ERROR) {
                    throw new CertificateException("Unexpected paired computer");
                }
                if (decision == FlashLinkSession.BRIDGE_REVOKED) {
                    throw new FlashLinkWanProbe.PeerRejected(FlashLinkSession.AUTH_REVOKED);
                }
                if (decision == FlashLinkSession.BRIDGE_FAILED) {
                    if (probeException != null) throw probeException;
                    throw new UserVisibleError("无法核验电脑配对状态，请重新获取配对码后重试。");
                }
                if (decision == FlashLinkSession.BRIDGE_RESTORE && probed != null) {
                    probed.serverCert = trusted;
                    probed.name = displayName;
                    preserveSavedAddresses(probed, saved);
                    normalizePersistedAddresses(probed, port);
                    if (stopped) return;
                    if (!database.updateComputer(probed)) {
                        throw new UserVisibleError("无法保存配对凭证，请检查设备存储。");
                    }
                    FlashLinkSession.commitPairing(requestId, id, digest, displayName);
                    saved = probed;
                } else {
                    if (!FlashLinkSession.authorizing(requestId, id)) {
                        throw new UserVisibleError("当前会话无法发起配对，请重新连接。");
                    }
                    consent = new FlashLinkConsent(digest);
                    if (stopped) return;
                    handler.postDelayed(timeout, 90000);
                    stage = "发送加密授权请求";
                    setStage(id, stage);
                    X509Certificate leaf = consent.queue(null, tempAddress.address, tempAddress.port, null);
                    if (!java.security.MessageDigest.isEqual(leaf.getEncoded(), trusted.getEncoded())) {
                        throw new CertificateException("Pairing certificate mismatch");
                    }
                    tempHttp = client(tempAddress, uid, null, identity);
                    stage = "读取电脑串流信息";
                    setStage(id, stage);
                    String metadata = tempHttp.getServerInfo(false);
                    tempHttp.setFlashLinkPairing(consent.token, leaf);
                    runOnUiThread(() -> {
                        if (ownsPreparation(id)) {
                            setStatus("请核对电脑上的验证码");
                            setDetail("在电脑上点击允许 · 本机设备：" + FlashLinkConsent.deviceName());
                            showPin(consent.verificationCode());
                        }
                    });
                    PairingManager manager = tempHttp.getPairingManager();
                    stage = "完成配对挑战";
                    setStage(id, stage);
                    PairingManager.PairState paired = manager.pair(metadata, consent.pin);
                    if (stopped) return;
                    if (paired != PairingManager.PairState.PAIRED) {
                        throw new UserVisibleError("电脑未授权此连接，或验证码已失效。请重新获取跨网配对码。");
                    }
                    X509Certificate pairedCert = manager.getPairedCert();
                    if (!leaf.equals(pairedCert) || !FlashLinkConsent.matches(digest, pairedCert)) {
                        throw new CertificateException("Pairing certificate mismatch");
                    }
                    tempHttp = client(tempAddress, uid, trusted, identity);
                    stage = "验证配对结果";
                    setStage(id, stage);
                    ComputerDetails verified = tempHttp.getComputerDetails(tempHttp.getAuthenticatedServerInfo());
                    if (!authorized(saved, verified)) {
                        throw new UserVisibleError("电脑没有确认配对，请重新获取跨网配对码。");
                    }
                    handler.removeCallbacks(timeout);
                    verified.serverCert = trusted;
                    verified.name = displayName;
                    normalizePersistedAddresses(verified, port);
                    if (stopped) return;
                    if (!database.updateComputer(verified)) {
                        throw new UserVisibleError("无法保存配对凭证，请检查设备存储。");
                    }
                    FlashLinkSession.commitPairing(requestId, id, digest, displayName);
                    saved = verified;
                }
                // Drop the temporary --allow-pair bridge before opening a normal paired session.
                closeWan();
                attempt = null;
                justPairedOverWan = true;
                pendingRegistration = true;
                runOnUiThread(() -> {
                    if (ownsPreparation(id)) {
                        hidePin();
                        hideRetry();
                        updatePhase(Phase.CONNECTING);
                        setStatus("配对成功，正在准备远程桌面…");
                        setDetail("已保存配对身份，正在建立加密跨网通道…");
                    }
                });
            }
            // Read credentials and route preference together before attempting any LAN or public address.
            FlashLinkTurn turn;
            try {
                turn = FlashLinkTurnStore.active(this, digest);
            } catch (Exception unreadable) {
                throw new UserVisibleError("无法读取此电脑的自建中继设置。请在高级连接设置中重新保存凭据或移除中继。");
            }
            String configuredAddress = FlashLinkWanSettings.address(this, digest);
            FlashLinkSignalProfile signal = null;
            try {
                signal = FlashLinkSignalStore.active(this, digest);
            } catch (Exception invalid) {
                // Offline LAN connections remain independent of coordinator settings.
            }
            if (saved == null) {
                for (ComputerDetails known : database.getAllComputers()) {
                    if (known.serverCert != null && FlashLinkConsent.matches(digest, known.serverCert)) {
                        trusted = known.serverCert;
                        saved = known;
                        break;
                    }
                }
            }
            FlashLinkQuicExperiment experiment;
            boolean invalidEndpoint = false;
            try {
                experiment = FlashLinkQuicExperiment.choose(getFilesDir(), BuildConfig.DEBUG,
                        saved == null ? null : digest, turn, FlashLinkWanSettings.quicEndpoint(this, digest));
            } catch (IOException | IllegalArgumentException invalid) {
                if (BuildConfig.DEBUG || recovery.deadline > 0)
                    throw new UserVisibleError("QUIC 设置无效。请检查此电脑的高级连接设置或调试文件。");
                // A damaged optional setting must not break native LAN access.
                invalidEndpoint = true;
                experiment = null;
            }
            // High-quality 7.1 may exceed the direct ICE datagram budget
            // even before RTP and encryption. Do not silently lose audio.
            if (experiment != null && experiment.ice && !experiment.automatic
                    && PreferenceConfiguration.readPreferences(this).audioConfiguration.channelCount > 6) {
                throw new UserVisibleError("QUIC ICE 测试暂不支持 7.1 声道。请选择立体声或 5.1 声道，或关闭该测试。");
            }
            if (recovery.deadline > 0 || useIce) {
                if (saved == null) throw new FlashLinkWanProbe.PeerRejected(FlashLinkSession.AUTH_REVOKED);
                if (!recovery.samePlayback(FlashLinkReconnect.scope(digest, saved.uuid, clientId, uid,
                        signal, turn, configuredAddress, experiment))) {
                    throw new UserVisibleError("配对身份或连接设置已变更，请从设备列表重新连接。");
                }
            }
            if (saved == null && turn != null && turn.relayOnly) {
                throw new UserVisibleError("使用自建中继需要已配对的电脑。请检查本机配对记录。");
            }
            // A locate miss only retries that lookup, without repeating discovery or trying
            // another route. Reload the pairing and settings even on those retries.
            boolean forcedTest = experiment != null && !experiment.automatic;
            boolean tryKnownAddresses = !justPairedOverWan && !forcedTest && recovery.relayReason() == null
                    && !recovery.waitingForRegistration()
                    && FlashLinkWanProbe.tryKnownAddresses(useIce, turn);
            if (recovery.attempts > 1 && tryKnownAddresses) {
                try {
                    for (java.util.Map<String, String> nearby : FlashLinkDiscovery.scan(this, null, digest)) {
                        if (digest.equals(nearby.get("id"))) {
                            java.net.URI updated = FlashLinkActivity.parseAddress(nearby.get("host"));
                            host = updated.getHost();
                            port = updated.getPort();
                            discoveredRoute = FlashLinkDiscovery.routeFromMap(nearby);
                            break;
                        }
                    }
                } catch (IOException ignored) {
                    // A failed broadcast should not prevent a direct retry of the paired host.
                }
            }
            ComputerDetails.AddressTuple address = new ComputerDetails.AddressTuple(host, port);
            NvHTTP http = null;
            ComputerDetails details = null;
            boolean bridged = false;
            boolean rememberAddress = true;
            String route = "局域网直连";
            String directPath = "lan";
            FlashLinkHotspot.LocalRoute activeRoute = null;
            int verifiedCapability = -1;
            if (saved != null) {
                stage = "验证已配对的电脑";
                setStage(id, stage);
                FlashLinkWanAddress override = !tryKnownAddresses || configuredAddress.isEmpty() ? null :
                        FlashLinkWanAddress.parse(configuredAddress, port);
                ComputerDetails.AddressTuple manual = override == null ? null :
                        new ComputerDetails.AddressTuple(override.host, override.port);
                List<ComputerDetails.AddressTuple> candidates = tryKnownAddresses
                        ? knownAddresses(digest, saved, address, discoveredRoute, manual)
                        : java.util.Collections.emptyList();
                boolean revoked = false;
                for (ComputerDetails.AddressTuple candidate : candidates) {
                    FlashLinkHotspot.LocalRoute candidateRoute = address.equals(candidate)
                            ? discoveredRoute
                            : FlashLinkDiscovery.routeFor(digest, candidate.address);
                    boolean localLink = FlashLinkDiscovery.onLocalLink(this, candidate.address, candidate.port, candidateRoute);
                    boolean custom = candidate.equals(manual);
                    setStage(id, custom ? "验证指定的公网地址" : "尝试已知地址直连");
                    http = client(candidate, uid, trusted, identity);
                    ComputerDetails checked;
                    try {
                        // Limit only the TCP connect on known-address probes. Keep normal read
                        // timeouts and all TLS, paired-host and audio checks intact.
                        checked = http.getComputerDetails(http.getAuthenticatedServerInfo(custom ? 2500 : 1200));
                        if (!authorized(saved, checked)) checked = null;
                        // Port forwarding can make the engine reachable while the authenticated
                        // controls still have no route. Keep looking before committing to this peer.
                        if (checked != null && (custom || !localLink)) {
                            int caps = FlashLinkPrivacyLease.audioCapability(this, candidate.address,
                                    candidate.port, trusted.getEncoded(), null);
                            if (caps < 1) continue;
                            verifiedCapability = caps;
                        }
                    } catch (HostHttpResponseException e) {
                        if (!FlashLinkWanProbe.authorizationRejected(e.getErrorCode())) throw e;
                        checked = null;
                    } catch (IOException unreachable) {
                        if (stopped) return;
                        if (FlashLinkWanProbe.identityFailure(unreachable)) throw unreachable;
                        continue;
                    }
                    if (checked == null) {
                        if (custom || !localLink || recovery.deadline > 0)
                            throw new FlashLinkWanProbe.PeerRejected(FlashLinkSession.AUTH_REVOKED);
                        // A revoked session must stop. Only a separate user action can
                        // request fresh approval, after rediscovery on the same LAN.
                        if (!getIntent().getBooleanExtra(REAUTHORIZE, false)) {
                            completion = () -> {
                                closeSetupResources();
                                long action = FlashLinkSession.preparationFailed(requestId, id,
                                        SystemClock.elapsedRealtime(), FlashLinkSession.AUTH_REVOKED);
                                if (action != FlashLinkSession.STOP) return;
                                setupPending = false;
                                offerPairing = true;
                                retryButton.setText("重新配对");
                                fail("此电脑已取消授权", "请确认电脑身份后，在同一局域网内重新配对。");
                            };
                            return;
                        }
                        getIntent().removeExtra(REAUTHORIZE);
                        revoked = true;
                        address = candidate;
                        break;
                    }
                    details = checked;
                    FlashLinkWanDiagnostics.direct(this, digest, localLink && !custom);
                    directPath = custom ? "ip" : localLink ? "lan" : "public";
                    route = custom ? "指定地址直连" : localLink ? "局域网直连" : "公网地址直连";
                    activeRoute = (custom || !localLink) ? null : candidateRoute;
                    rememberAddress = address.equals(candidate);
                    address = candidate;
                    break;
                }
                if (details == null && !revoked) {
                    if (invalidEndpoint)
                        throw new UserVisibleError("请在高级连接设置的跨网传输中检查指定的 UDP 地址，或选择自动模式。");
                    stage = "协商跨网连接";
                    setProgressDetail(id, "正在查找电脑…");
                    X509Certificate paired = trusted;
                    FlashLinkWanRoute first = newWanRoute(paired, identity, requestedAt);
                    if (justPairedOverWan) first.expectNewRegistration();
                    attempt = first;
                    // Use the verified settings above unchanged for future recoveries.
                    // A legacy bridge has no QUIC recovery hint. Keep its
                    // temporary relay requirement until the user disconnects.
                    boolean relay = startupRelay && recovery.relayReason() == null;
                    if (relay) {
                        if (turn == null || turn.relayOnly || forcedTest)
                            throw new UserVisibleError("中继设置已变更，请重新连接。");
                        experiment = experiment != null && experiment.mixed(turn)
                                ? experiment.personalRelay(turn) : null;
                        turn = new FlashLinkTurn(turn.host, turn.port, turn.username, turn.password, true);
                    }
                    String path = relay ? "path_fallback=direct_lost" : forcedTest ? "path_fallback=none"
                            : FlashLinkWanProbe.pathFallback(useIce, turn);
                    if (recovery.relayReason() == null) first.diagnostic.mark(path);
                    String prior = experiment != null && experiment.mixed(turn) ? "previous_" + path : path;
                    String uuid = saved.uuid;
                    String peerDigest = digest;
                    ComputerDatabaseManager pairedDevices = database;
                    byte[] scope = experiment != null && experiment.automatic
                            ? FlashLinkReconnect.scope(peerDigest, uuid, clientId, uid, signal, turn,
                                    configuredAddress, experiment) : null;
                    FlashLinkWanRoute.Opened opened = first.openPreferred(experiment, turn, signal,
                            message -> setProgressDetail(id, message), () -> newFallbackRoute(first, pairedDevices, paired,
                                    peerDigest, uuid, scope, prior));
                    attempt = opened.route;
                    address = opened.address;
                    bridged = true;
                    activeRoute = null;
                    route = attempt.selectedRoute();
                    rememberAddress = false;
                    http = client(address, uid, trusted, identity);
                    try {
                        details = http.getComputerDetails(http.getAuthenticatedServerInfo());
                    } catch (HostHttpResponseException response) {
                        FlashLinkWanProbe.checkPairedHttp(response.getErrorCode());
                        throw response;
                    }
                    if (!authorized(saved, details))
                        throw new FlashLinkWanProbe.PeerRejected(FlashLinkSession.AUTH_REVOKED);
                    pendingRegistration = false;
                    getIntent().removeExtra(EXPECT_NEW_REGISTRATION);
                }
                if (bridged) {
                    synchronized (this) {
                        if (wan != null) wan.diagnostic.mark("host_tls_verified");
                    }
                    Log.i(FlashLinkGame.LOG, attempt.usingQuic()
                            ? "WAN_QUIC_VERIFIED" : "WAN_BRIDGE_VERIFIED");
                }
            }
            host = address.address;
            port = address.port;
            boolean newPairing = details == null;
            if (newPairing) {
                if (!FlashLinkSession.authorizing(requestId, id)) {
                    throw new UserVisibleError("此电脑已取消配对。请从设备列表重新连接并授权。");
                }
                // A cached address alone cannot initiate pairing away from the original LAN.
                boolean local = false;
                FlashLinkHotspot.LocalRoute pairingRoute = null;
                try {
                    for (java.util.Map<String, String> pc : FlashLinkDiscovery.scan(this, host, digest)) {
                        if (digest.equals(pc.get("id"))) {
                            local = true;
                            pairingRoute = FlashLinkDiscovery.routeFromMap(pc);
                            break;
                        }
                    }
                } catch (IOException | IllegalArgumentException ignored) { }
                if (!local) throw new UserVisibleError("请让两端连接同一局域网后完成配对。");
                if (pairingRoute != null && !FlashLinkDiscovery.matchesPairingRoute(this, host, port, pairingRoute)) {
                    throw new UserVisibleError("当前网络路由与发现该电脑的网卡不一致（可能与 Wi-Fi、热点网段冲突或受 VPN 影响），请关闭冲突网络或 VPN 后重试配对。");
                }
                activeRoute = pairingRoute;
                consent = new FlashLinkConsent(digest);
                if (stopped) return;
                handler.postDelayed(timeout, 90000);
                stage = "发送加密授权请求";
                setStage(id, stage);
                X509Certificate leaf = consent.queue(this, host, port, activeRoute);
                http = client(address, uid, null, identity);
                stage = "读取电脑串流信息";
                setStage(id, stage);
                String metadata = http.getServerInfo(false);
                http.setFlashLinkPairing(consent.token, leaf);
                runOnUiThread(() -> {
                    if (ownsPreparation(id)) {
                        setStatus("请核对电脑上的验证码");
                        setDetail("在电脑上点击允许 · 本机设备：" + FlashLinkConsent.deviceName());
                        showPin(consent.verificationCode());
                    }
                });
                PairingManager manager = http.getPairingManager();
                stage = "完成配对挑战";
                setStage(id, stage);
                PairingManager.PairState paired = manager.pair(metadata, consent.pin);
                if (stopped) return;
                if (paired != PairingManager.PairState.PAIRED) {
                    throw new UserVisibleError("电脑未授权此连接，或验证码已失效。请重新连接。");
                }
                trusted = manager.getPairedCert();
                if (!leaf.equals(trusted) || !FlashLinkConsent.matches(digest, trusted))
                    throw new CertificateException("Pairing certificate mismatch");
                http = client(address, uid, trusted, identity);
                stage = "验证配对结果";
                setStage(id, stage);
                details = http.getComputerDetails(http.getAuthenticatedServerInfo());
                if (!authorized(saved, details)) {
                    throw new UserVisibleError("电脑没有确认配对，请重新连接。");
                }
                handler.removeCallbacks(timeout);
            }
            details.serverCert = trusted;
            if (recovery.deadline == 0 && !useIce) {
                recovery.playbackScope = FlashLinkReconnect.scope(digest, details.uuid, clientId, uid,
                        signal, turn, configuredAddress, experiment);
            }
            details.activeAddress = address;
            if (!bridged) details.manualAddress = address;
            if (displayName != null && !displayName.trim().isEmpty()) details.name = displayName;
            if (stopped) return;
            // Commit a newly approved identity now, even if playback fails.
            // An existing record keeps its old addresses until presentation.
            if (newPairing) {
                if (!database.updateComputer(details)) {
                    throw new UserVisibleError("无法保存配对凭证，请检查设备存储。");
                }
                FlashLinkSession.commitPairing(requestId, id, digest, details.name);
            }
            runOnUiThread(() -> {
                if (ownsPreparation(id)) {
                    hidePin();
                    hideRetry();
                    updatePhase(Phase.CONNECTING);
                    setStatus("正在打开 Windows 桌面…");
                    setDetail("已配对 · 正在准备串流");
                }
            });
            stage = "读取桌面列表";
            setStage(id, stage);
            List<NvApp> apps = http.getAppList();
            int[] appIds = new int[apps.size()];
            String[] appNames = new String[apps.size()];
            for (int i = 0; i < apps.size(); i++) {
                NvApp app = apps.get(i);
                appIds[i] = app.getAppId();
                appNames[i] = app.getAppName();
            }
            FlashLinkSession.DesktopChoice selected =
                    FlashLinkSession.selectDesktop(details.runningGameId, appIds, appNames);
            if (selected == null || selected.state == FlashLinkSession.DESKTOP_MISSING) {
                throw new UserVisibleError("电脑未提供 Desktop 桌面，请检查 Windows 被控端。");
            }
            if (selected.state == FlashLinkSession.DESKTOP_BUSY) {
                throw new UserVisibleError("电脑正在串流另一个应用，请先结束那次串流。");
            }
            NvApp desktop = null;
            for (NvApp app : apps) {
                if (app.getAppId() == selected.appId && "Desktop".equalsIgnoreCase(app.getAppName())) {
                    desktop = app;
                    break;
                }
            }
            if (desktop == null) throw new UserVisibleError("电脑未提供 Desktop 桌面，请检查 Windows 被控端。");
            Intent game = ServerHelper.createStartIntent(this, desktop, details, uid);
            if (rememberAddress && !newPairing)
                FlashLinkWanSettings.deferAddressUpdate(getApplicationContext(), game, details);
            game.putExtra(FlashLinkActivity.ID, digest);
            game.putExtra(FlashLinkWanSettings.ROUTE, route);
            game.putExtra(FlashLinkGame.PUBLIC_DIRECT, verifiedCapability >= 0);
            if (!bridged) game.putExtra(DIRECT_PATH, directPath);
            game.putExtra(FlashLinkGame.UNUSED_RELAY, !forcedTest && saved != null
                    && (bridged ? attempt.hasUnusedRelay() : turn != null && !turn.relayOnly));
            game.putExtra(Game.EXTRA_HTTPS_PORT, port - 5);
            if (!bridged && activeRoute != null) {
                game.putExtra(FlashLinkActivity.ROUTE_INTERFACE, activeRoute.interfaceName);
                game.putExtra(FlashLinkActivity.ROUTE_LOCAL, activeRoute.localAddress);
                game.putExtra(FlashLinkActivity.ROUTE_HOTSPOT, activeRoute.hotspot);
            }
            game.setClass(this, FlashLinkGame.class);
            stage = "连接电脑声音控制通道";
            setStage(id, stage);
            int capability;
            try {
                capability = verifiedCapability >= 0 ? verifiedCapability :
                        FlashLinkPrivacyLease.audioCapability(getApplicationContext(), host, port,
                                trusted.getEncoded(), activeRoute);
            } catch (IOException unavailable) {
                if (forcedTest || (attempt != null && attempt.usingQuic()) || recovery.deadline > 0
                        || FlashLinkWanProbe.identityFailure(unavailable))
                    throw unavailable;
                boolean allowCompatibility = !FlashLinkAudio.knownManaged(this, digest);
                completion = () -> audioUnavailable(game, allowCompatibility);
                return;
            }
            if (capability > 0) FlashLinkAudio.rememberManaged(this, digest);
            game.putExtra(FlashLinkAudio.MANAGED, capability >= 1);
            game.putExtra(FlashLinkAudio.PREFLIGHT, capability >= 2);
            completion = () -> { ready = game; openIfResumed(); };
        } catch (Exception e) {
            if (stopped) return;
            int kind = FlashLinkWanProbe.preparationKind(e, e instanceof HostHttpResponseException,
                    attempt == null ? 0 : attempt.playbackFailure());
            android.util.Log.w("FlashLink", stage + " · " + e.getClass().getSimpleName());
            String message = e instanceof UserVisibleError || e instanceof FlashLinkWanRoute.Failure
                    || e instanceof FlashLinkWanRoute.Rejected ? e.getMessage()
                    : "协商跨网连接".equals(stage)
                    ? "无法启动跨网连接，请确认两端已经更新 FlashLink。"
                    : ("读取电脑串流信息".equals(stage) || "验证已配对的电脑".equals(stage))
                    ? stage + "失败。请在电脑端「设置 → 防火墙规则」放行串流端口，并确认当前 Wi-Fi/热点为“专用网络”。"
                    : stage + "失败。请确认电脑仍在运行 FlashLink，并检查电脑上的授权提示。";
            completion = () -> setupFailure(message, kind);
        } finally {
            if (database != null) database.close();
            handler.removeCallbacks(timeout);
            Runnable result = completion;
            if (result != null) runOnUiThread(() -> {
                if (ownsPreparation(id)) result.run();
            });
        }
    }

    private void audioUnavailable(Intent game, boolean allowCompatibility) {
        if (stopped || isFinishing() || isDestroyed()) return;
        long id = generation;
        setDetail("电脑声音控制通道暂时不可用");
        android.app.AlertDialog.Builder builder = FlashLinkDesign.dialogBuilder(this, false)
                .setTitle("电脑声音控制通道暂时无法连接")
                .setPositiveButton("重试", (d, w) -> {
                    if (ownsPreparation(id)) prepare(FlashLinkSession.RECREATE);
                })
                .setNegativeButton("返回设备列表", (d, w) -> finish())
                .setOnCancelListener(d -> finish());
        if (allowCompatibility) {
            builder.setMessage("可以重试声音控制，或按兼容模式打开桌面。本次使用兼容模式时，无法在串流中切换播放位置，也无法应用断开后的电脑音量设置。")
                    .setNeutralButton("使用兼容模式", (d, w) -> {
                        if (!ownsPreparation(id)) return;
                        ready = game;
                        openIfResumed();
                    });
        } else {
            builder.setMessage("这台电脑支持声音控制。请检查电脑和网络后重试，以使用已设置的播放位置和断开策略。");
        }
        android.app.AlertDialog dialog = builder.create();
        dialog.setOnShowListener(d -> {
            FlashLinkDesign.Palette palette = FlashLinkDesign.of(this);
            FlashLinkDesign.styleDialog(dialog, this, palette.surface, FlashLinkDesign.RADIUS_LG, 440);
            FlashLinkDesign.tintDialogButtons(dialog, palette.accentText, palette.muted);
        });
        dialog.show();
    }

    private void openIfResumed() {
        if (ready == null || !setupPending || player != 0 || !resumed || stopped || isFinishing()) return;
        // The user may have left this screen between TLS verification and playback.
        // Never hand a loopback endpoint to the player after its tunnel has closed.
        int failure = wan == null ? 0 : wan.playbackFailure();
        if (failure != 0) {
            setupFailure("串流通道已关闭，请检查网络和电脑端授权后重试。", failure);
            return;
        }
        handler.removeCallbacksAndMessages(null);
        int route = wan != null ? FlashLinkSession.BRIDGE
                : ready.getBooleanExtra(FlashLinkGame.PUBLIC_DIRECT, false)
                ? FlashLinkSession.PUBLIC : FlashLinkSession.ADDRESS;
        String path = wan == null ? ready.getStringExtra(DIRECT_PATH) : wan.selectedPath();
        long admission = FlashLinkSession.openLink(requestId, generation, route, SystemClock.elapsedRealtime(), path);
        if (admission != FlashLinkSession.ACCEPTED) {
            if (admission == FlashLinkSession.EXPIRED) expireRecovery();
            else {
                setupPending = false;
                fail("当前连接已失效或播放器已打开，请返回设备列表。");
            }
            return;
        }
        setupPending = false;
        player = generation;
        FlashLinkActivity.putRequest(ready, requestId);
        ready.putExtra(FlashLinkGame.ATTEMPT, player);
        try {
            if (wan != null) {
                playbackId = FlashLinkWanRoute.beginPlayback(wan);
                ready.putExtra(FlashLinkGame.WAN_BRIDGE, playbackId);
                wan = null; // The Game now owns the bridge until playback ends.
            }
            startActivityForResult(ready, playerRequestCode());
        } catch (RuntimeException unavailable) {
            FlashLinkSession.event(requestId, player, FlashLinkSession.FAILED, SystemClock.elapsedRealtime(), false);
            finishPlayer(false, null);
            fail("无法打开串流播放器，请重试。");
        }
        ready = null;
    }

    // Android reserves the high bits. The full generation also travels with
    // explicit results. A system cancellation can arrive with null data.
    private int playerRequestCode() { return (int) (player & 0xffff); }

    private long finishPlayer(boolean resume, String reason) {
        // onActivityResult can precede Game.onDestroy. Only end the matching
        // room, including a system cancellation without an Intent.
        FlashLinkWanRoute.endPlayback(playbackId);
        playbackId = null;
        closeSetupResources();
        long action = FlashLinkSession.finished(requestId, player, SystemClock.elapsedRealtime(), resume,
                recovery.immediateRelay(reason));
        player = 0;
        return action;
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (isDestroyed() || player == 0 || player != generation || request != playerRequestCode()
                || (data != null && data.getLongExtra(FlashLinkGame.ATTEMPT, 0) != player)) return;
        // Only an explicit recovery result follows native teardown. A null
        // system cancellation, a late close or a terminal error vetoes retry.
        boolean resume = !stopped && !isFinishing() && data != null &&
                (result == FlashLinkGame.RETRY_WITH_ICE || result == FlashLinkGame.RETRY_WITH_RELAY
                        || result == FlashLinkGame.NETWORK_LOST);
        String reason = resume ? data.getStringExtra(FlashLinkGame.RELAY_REASON) : null;
        long action = finishPlayer(resume, reason);
        if (stopped || isFinishing()) return;
        if (action == FlashLinkSession.TRY_BRIDGE || action == FlashLinkSession.TRY_RELAY) {
            useIce = true;
            startupRelay = action == FlashLinkSession.TRY_RELAY;
            setStatus(startupRelay ? "直连中断，正在尝试个人中继…" : "公网串流端口无法连接，正在协商跨网连接…");
            prepare(FlashLinkSession.NEXT);
        } else if (action > 0 && data != null) {
            if (recovery.deadline != action)
                recovery.interrupted(data.getLongExtra(FlashLinkGame.INTERRUPTED_AT, 0), action);
            recovery.requestRelay(reason);
            scheduleRecovery();
        } else if (action == FlashLinkSession.IGNORED) {
            finish();
        } else if (action == FlashLinkSession.EXPIRED || result == FlashLinkGame.EXPIRED) {
            expireRecovery();
        } else if (result == FlashLinkGame.STREAM_FAILED && data != null) {
            fail(data.getStringExtra(FlashLinkGame.ERROR_TITLE), data.getStringExtra(FlashLinkGame.ERROR_DETAIL));
        } else {
            finish();
        }
    }

    private void setupFailure(String message, int kind) {
        closeSetupResources();
        long action = FlashLinkSession.preparationFailed(requestId, generation, SystemClock.elapsedRealtime(), kind);
        // A duplicate completion must leave an already scheduled retry intact.
        if (action == FlashLinkSession.IGNORED) return;
        setupPending = false;
        if (action > 0) scheduleRecovery();
        else if (action == FlashLinkSession.EXPIRED) expireRecovery();
        else if (kind == FlashLinkSession.AUTH_REVOKED) fail(REVOKED);
        else if (kind == FlashLinkSession.IDENTITY_CHANGED) fail("无法核实电脑身份，请重新搜索并核对电脑。");
        else fail(message);
    }

    private void scheduleRecovery() {
        if (stopped || isFinishing()) return;
        setupPending = true;
        FlashLinkSession.Snapshot view = readRecovery();
        if (view == null || !"backoff".equals(view.phase)) return;
        long now = SystemClock.elapsedRealtime();
        long delay = view.retryIn(now);
        if (now >= recovery.deadline) {
            expireRecovery();
            return;
        }
        hidePin();
        hideRetry();
        updatePhase(Phase.CONNECTING);
        boolean relay = recovery.relayReason() != null;
        setStatus(relay ? "正在通过个人 TURN 重新连接…" : "连接中断，正在尝试重连…");
        setDetail("direct_degraded".equals(recovery.relayReason()) ? "直连持续丢帧，正在切换线路"
                : "正在重新查找已配对电脑的可用连接");
        closeButton.setText("取消重连");
        retryOnResume = 0;
        armRecoveryTimeout();
        long id = generation;
        if (delay >= 0) handler.postDelayed(() -> startRecoveryAttempt(id), delay);
    }

    // This Handler only owns pairing and recovery timers for one generation.
    // Carry the absolute deadline over to the next preparation, including setup.
    private void armRecoveryTimeout() {
        handler.removeCallbacksAndMessages(null);
        if (recovery.deadline == 0) return;
        long id = generation;
        handler.postDelayed(() -> {
            if (ownsPreparation(id)) expireRecovery();
        }, Math.max(0, recovery.deadline - SystemClock.elapsedRealtime()));
    }

    private void startRecoveryAttempt(long id) {
        if (!ownsPreparation(id) || player != 0) return;
        // An immediate relay handoff can arrive before onResume.
        retryOnResume = resumed ? 0 : id;
        if (!resumed) return;
        long now = SystemClock.elapsedRealtime();
        if (now >= recovery.deadline) {
            expireRecovery();
            return;
        }
        // Handler uses uptimeMillis. Recheck the session's elapsedRealtime
        // clock after a pause or a timer firing on the millisecond boundary.
        FlashLinkSession.Snapshot view = readRecovery();
        if (view == null || !"backoff".equals(view.phase)) return;
        long remaining = view.retryIn(now);
        if (remaining != 0) {
            if (remaining > 0) handler.postDelayed(() -> startRecoveryAttempt(id), remaining);
            return;
        }
        Log.i(FlashLinkGame.LOG, "RETRY_ATTEMPT");
        prepare(FlashLinkSession.NEXT);
    }

    private void expireRecovery() {
        if (stopped || isFinishing()) return;
        FlashLinkSession.event(requestId, generation, FlashLinkSession.SETUP_TIMEOUT, SystemClock.elapsedRealtime(), false);
        Log.i(FlashLinkGame.LOG, "RETRY_EXHAUSTED");
        fail("自动重连已超时，请确认电脑和网络状态后重新连接。");
    }

    @Override protected void onSaveInstanceState(Bundle state) {
        state.putLong(PREVIOUS, generation);
        state.putLong(FlashLinkGame.ATTEMPT, player);
        state.putString(FlashLinkGame.WAN_BRIDGE, playbackId);
        state.putBoolean("useIce", useIce);
        state.putBoolean("startupRelay", startupRelay);
        state.putBoolean("attemptedWan", attemptedWan);
        state.putBoolean("pendingRegistration", pendingRegistration);
        if (resolvedHostId != null) state.putString("resolvedHostId", resolvedHostId);
        if (resolvedHostName != null) state.putString("resolvedHostName", resolvedHostName);
        state.putByteArray("playbackScope", recovery.playbackScope);
        state.putBoolean("recovering", recovery.deadline > 0);
        if (player != 0 && recovery.deadline > 0) {
            state.putInt("locateRetries", recovery.locateRetries);
            state.putLong(FlashLinkGame.INTERRUPTED_AT, recovery.interruptedAt);
            state.putString(FlashLinkGame.RELAY_REASON, recovery.relayReason());
        }
        if (phase == Phase.ERROR) {
            state.putBoolean("failed", true);
            state.putBoolean(REAUTHORIZE, offerPairing);
            state.putString("title", status.getText().toString());
            state.putString("reason", detail.getText().toString());
        }
        super.onSaveInstanceState(state);
    }

    @Override protected void onStop() {
        if (player == 0 && !isFinishing() && recovery.deadline > 0) finish();
        super.onStop();
    }

    private void closeSetupResources() {
        ready = null;
        closeWan();
        FlashLinkConsent pending = consent;
        if (pending != null) pending.close();
        NvHTTP http = current;
        if (http != null) http.cancelFlashLinkRequests();
    }

    private void stopWork() {
        stopped = true;
        handler.removeCallbacksAndMessages(null);
        closeSetupResources();
    }

    private void abandonSetup() {
        stopWork();
        if (setupPending) {
            setupPending = false;
            FlashLinkSession.cancel(requestId, generation, SystemClock.elapsedRealtime());
        }
    }

    private void fail(String message) {
        fail(message, "请确认电脑仍在运行 FlashLink，并检查两端的网络连接。");
    }

    private void fail(String title, String reason) {
        if (stopped || isFinishing()) return;
        abandonSetup();
        hidePin();
        setStatus(title);
        setDetail(reason);
        showRetry();
        closeButton.setText("返回设备列表");
        updatePhase(Phase.ERROR);
    }

    @Override protected void onResume() {
        super.onResume();
        if (rendererProbe != null) rendererProbe.onResume();
        resumed = true;
        applyMotion();
        if (retryOnResume != 0) startRecoveryAttempt(retryOnResume);
        openIfResumed();
    }
    @Override protected void onPause() {
        resumed = false;
        stopPulse();
        if (progress != null) progress.setRunning(false);
        if (rendererProbe != null) rendererProbe.onPause();
        super.onPause();
    }
    @Override public void finish() { abandonSetup(); super.finish(); }
    @Override protected void onDestroy() {
        // Recreation detaches this UI. The replacement will claim a fresh
        // preparation or wait for the existing player under the same request.
        stopWork();
        stopPulse();
        if (progress != null) progress.setRunning(false);
        super.onDestroy();
    }

    private static final class UserVisibleError extends Exception {
        UserVisibleError(String message) { super(message); }
    }

}
