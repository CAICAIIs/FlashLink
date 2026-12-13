// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.animation.ValueAnimator;
import android.app.Dialog;
import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.Typeface;
import android.graphics.drawable.ColorDrawable;
import android.graphics.drawable.GradientDrawable;
import android.view.Gravity;
import android.view.View;
import android.view.Window;
import android.view.WindowManager;
import android.view.animation.LinearInterpolator;
import android.widget.Button;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

/** Covers the player until it has a desktop frame, while its SurfaceView starts underneath. */
final class FlashLinkConnectionScreen extends Dialog {
    private final TextView detail;
    private final String routeLabel;

    FlashLinkConnectionScreen(FlashLinkGame game, boolean reconnecting, String routeLabel) {
        super(game, android.R.style.Theme_Material_NoActionBar_Fullscreen);
        this.routeLabel = routeLabel;
        Window window = getWindow();
        window.setBackgroundDrawable(new ColorDrawable(Color.TRANSPARENT));
        window.clearFlags(WindowManager.LayoutParams.FLAG_DIM_BEHIND);
        setCanceledOnTouchOutside(false);
        setOnCancelListener(dialog -> game.finish());

        FlashLinkDesign.Palette palette = FlashLinkDesign.of(game);
        ScrollView scroll = new ScrollView(game);
        scroll.setFillViewport(true);
        scroll.setBackground(backdrop(palette));
        scroll.setOnApplyWindowInsetsListener((view, insets) -> {
            int[] safe = FlashLinkDesign.safeInsets(insets);
            view.setPadding(safe[0], safe[1], safe[2], safe[3]);
            return insets;
        });

        LinearLayout content = new LinearLayout(game);
        content.setGravity(Gravity.CENTER);
        content.setOrientation(LinearLayout.VERTICAL);
        int space = FlashLinkDesign.dp(game, 16);
        content.setPadding(space, space, space, space);
        scroll.addView(content);

        int badgeSize = FlashLinkDesign.dp(game, 58);
        content.addView(mark(game, palette), badgeSize, badgeSize);
        TextView wordmark = new TextView(game);
        wordmark.setText("FlashLink");
        wordmark.setTextSize(25);
        wordmark.setTypeface(Typeface.DEFAULT, Typeface.BOLD);
        wordmark.setTextColor(palette.ink);
        wordmark.setGravity(Gravity.CENTER);
        wordmark.setPadding(0, space, 0, 0);
        content.addView(wordmark);

        detail = new TextView(game);
        detail.setText(FlashLinkConnectionProgress.preparingStreamDetail(reconnecting, routeLabel));
        detail.setTextSize(15);
        detail.setGravity(Gravity.CENTER);
        detail.setTextColor(palette.muted);
        detail.setPadding(0, space / 2, 0, space);
        detail.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        content.addView(detail);

        Progress progress = new Progress(game, palette);
        content.addView(progress, FlashLinkDesign.dp(game, 152), FlashLinkDesign.dp(game, 4));
        progress.setRunning(true);

        Button cancel = new Button(game);
        cancel.setText(reconnecting ? "取消重连" : "取消连接");
        cancel.setTextColor(palette.accentText);
        cancel.setMinHeight(FlashLinkDesign.dp(game, 48));
        cancel.setBackground(FlashLinkDesign.pressable(palette.surface, palette.outline,
                FlashLinkDesign.RADIUS_SM, FlashLinkDesign.alpha(palette.accent, 0.16f), game));
        cancel.setPadding(space, 0, space, 0);
        cancel.setOnClickListener(view -> cancel());
        LinearLayout.LayoutParams button = new LinearLayout.LayoutParams(-2, -2);
        button.topMargin = space;
        content.addView(cancel, button);
        setContentView(scroll);
    }

    @Override protected void onStart() {
        super.onStart();
        getWindow().setLayout(WindowManager.LayoutParams.MATCH_PARENT, WindowManager.LayoutParams.MATCH_PARENT);
    }

    void awaitFirstFrame(boolean restricted) {
        detail.setText(FlashLinkConnectionProgress.awaitingFirstFrameDetail(
                restricted, getContext().getString(R.string.fl_desktop_restricted), routeLabel));
    }

    static GradientDrawable backdrop(FlashLinkDesign.Palette palette) {
        return new GradientDrawable(GradientDrawable.Orientation.TL_BR, new int[]{
                FlashLinkDesign.mix(palette.paper, palette.cover[0], 0.34f), palette.paper,
                FlashLinkDesign.mix(palette.paper, palette.cover[2], 0.20f)});
    }

    static ImageView mark(Context context, FlashLinkDesign.Palette palette) {
        ImageView mark = new ImageView(context);
        mark.setImageResource(R.drawable.fl_brand_mark);
        GradientDrawable badge = new GradientDrawable(GradientDrawable.Orientation.TL_BR,
                new int[]{0xFFFFF9FC, 0xFFF6FAFF});
        badge.setCornerRadius(FlashLinkDesign.dp(context, 15));
        badge.setStroke(FlashLinkDesign.dp(context, 1), 0x248291BE);
        mark.setBackground(badge);
        int inset = FlashLinkDesign.dp(context, 4);
        mark.setPadding(inset, inset, inset, inset);
        mark.setScaleType(ImageView.ScaleType.FIT_CENTER);
        mark.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        return mark;
    }

    /** Shared by the pairing, reconnect and first-frame screens. */
    static final class Progress extends View {
        private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final int track, band;
        private final ValueAnimator animator = ValueAnimator.ofFloat(0f, 1f);
        private boolean running;
        private float position = 0.5f;

        Progress(Context context, FlashLinkDesign.Palette palette) {
            super(context);
            track = FlashLinkDesign.mix(palette.surface, palette.accent, 0.24f);
            band = palette.accent;
            animator.setDuration(1250);
            animator.setRepeatCount(ValueAnimator.INFINITE);
            animator.setRepeatMode(ValueAnimator.REVERSE);
            animator.setInterpolator(new LinearInterpolator());
            animator.addUpdateListener(a -> {
                position = (float) a.getAnimatedValue();
                invalidate();
            });
            setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        }

        void setRunning(boolean running) {
            this.running = running;
            updateMotion();
        }

        private void updateMotion() {
            if (running && isAttachedToWindow() && getWindowVisibility() == VISIBLE
                    && !FlashLinkDesign.reduced(getContext())) {
                if (!animator.isStarted()) animator.start();
            } else {
                animator.cancel();
                position = 0.5f;
                invalidate();
            }
        }

        @Override protected void onAttachedToWindow() {
            super.onAttachedToWindow();
            updateMotion();
        }

        @Override protected void onWindowVisibilityChanged(int visibility) {
            super.onWindowVisibilityChanged(visibility);
            updateMotion();
        }

        @Override protected void onDetachedFromWindow() {
            animator.cancel();
            super.onDetachedFromWindow();
        }

        @Override protected void onDraw(Canvas canvas) {
            float width = getWidth(), height = getHeight(), radius = height / 2f;
            paint.setColor(track);
            canvas.drawRoundRect(0, 0, width, height, radius, radius, paint);
            if (!running) return;
            float length = width * 0.34f;
            float left = (width - length) * position;
            paint.setColor(band);
            canvas.drawRoundRect(left, 0, left + length, height, radius, radius, paint);
        }
    }
}
