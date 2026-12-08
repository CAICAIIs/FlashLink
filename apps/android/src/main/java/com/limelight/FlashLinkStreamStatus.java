// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.os.Build;
import android.os.SystemClock;
import android.text.SpannableStringBuilder;
import android.text.Spanned;
import android.text.style.ForegroundColorSpan;
import android.view.DisplayCutout;
import android.view.Gravity;
import android.view.View;
import android.widget.FrameLayout;
import android.widget.TextView;

import com.limelight.nvstream.jni.MoonBridge;

import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;

/** Read-only badge. Network RTT continues to refresh when video frames stop arriving. */
final class FlashLinkStreamStatus extends TextView {
    private final FlashLinkGame owner;
    private final int warningColor;
    private volatile ScheduledExecutorService sampler;
    private FlashLinkStreamMetrics metrics;
    private boolean poorConnection;
    private boolean restricted;
    private final Runnable frameTimeout = this::render;

    FlashLinkStreamStatus(FlashLinkGame activity) {
        super(activity);
        owner = activity;
        FlashLinkDesign.Palette palette = FlashLinkDesign.overVideo(activity);
        warningColor = palette.danger;
        setVisibility(GONE);
        setTextSize(12);
        setTextColor(palette.ink);
        setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        setGravity(Gravity.CENTER);
        setPadding(dp(12), dp(4), dp(12), dp(4));
        GradientDrawable pill = new GradientDrawable();
        pill.setColor(FlashLinkDesign.alpha(palette.soft, 0.90f));
        pill.setStroke(dp(1), palette.outline);
        pill.setCornerRadius(dp(20));
        setBackground(pill);
        setClickable(false);
        setFocusable(false);
        FrameLayout.LayoutParams position = new FrameLayout.LayoutParams(-2, -2, Gravity.TOP | Gravity.CENTER_HORIZONTAL);
        position.topMargin = dp(8);
        activity.addContentView(this, position);
        setOnApplyWindowInsetsListener((v, insets) -> {
            int top = insets.getSystemWindowInsetTop();
            if (Build.VERSION.SDK_INT >= 28) {
                DisplayCutout cutout = insets.getDisplayCutout();
                if (cutout != null) top = Math.max(top, cutout.getSafeInsetTop());
            }
            int margin = top + dp(8);
            FrameLayout.LayoutParams params = (FrameLayout.LayoutParams) getLayoutParams();
            if (params.topMargin != margin) {
                params.topMargin = margin;
                setLayoutParams(params);
            }
            return insets;
        });
    }

    private int dp(int value) {
        return Math.round(value * getResources().getDisplayMetrics().density);
    }

    void setRestricted(boolean value) {
        if (restricted == value) return;
        restricted = value;
        setVisibility(restricted || sampler != null ? VISIBLE : GONE);
        if (restricted || sampler != null) render();
        if (restricted) requestApplyInsets();
    }

    void setShown(boolean shown) {
        if ((sampler != null) == shown) return;
        removeCallbacks(frameTimeout);
        setVisibility(shown || restricted ? View.VISIBLE : View.GONE);
        if (!shown) {
            ScheduledExecutorService session = sampler;
            sampler = null;
            session.shutdownNow();
            return;
        }
        metrics = new FlashLinkStreamMetrics(SystemClock.uptimeMillis());
        render();
        requestApplyInsets();
        postDelayed(frameTimeout, FlashLinkStreamMetrics.FRAME_TIMEOUT_MS);

        ScheduledExecutorService session = Executors.newSingleThreadScheduledExecutor(
                task -> new Thread(task, "FlashLink stream RTT"));
        sampler = session;
        session.scheduleWithFixedDelay(() -> {
            long packedRtt = MoonBridge.getEstimatedRttInfo(owner);
            post(() -> {
                if (sampler != session) return;
                metrics.updateRtt(packedRtt);
                render();
            });
        }, 0, 1, TimeUnit.SECONDS);
    }

    void onSample(int renderedFps) {
        ScheduledExecutorService session = sampler;
        if (session == null) return;
        long sampledAt = SystemClock.uptimeMillis();
        post(() -> {
            if (sampler != session) return;
            metrics.updateFrames(renderedFps, sampledAt);
            render();
            removeCallbacks(frameTimeout);
            long expiresAt = sampledAt + FlashLinkStreamMetrics.FRAME_TIMEOUT_MS;
            postDelayed(frameTimeout, Math.max(0, expiresAt - SystemClock.uptimeMillis()));
        });
    }

    void setPoorConnection(boolean poor) {
        poorConnection = poor;
        if (sampler != null) render();
    }

    @Override protected void onDetachedFromWindow() {
        setShown(false);
        super.onDetachedFromWindow();
    }

    private void render() {
        if (restricted) {
            setText(R.string.fl_desktop_restricted);
            return;
        }
        SpannableStringBuilder text = new SpannableStringBuilder(metrics.latencyText());
        if (metrics.highlightLatency(poorConnection)) {
            text.setSpan(new ForegroundColorSpan(warningColor), 0, text.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
        }
        text.append("  ·  ").append(metrics.frameRateText(SystemClock.uptimeMillis()));
        setText(text);
    }
}
