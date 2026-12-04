// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.os.SystemClock;
import android.view.View;
import android.view.ViewGroup;

/** A touch-through sibling above the video surface, in the stationary input layer's coordinates. */
final class FlashLinkTouchFeedback extends View {
    private static final int PULSE_MS = 220, TRAIL_MS = 140, SAMPLES = 32;
    private final Paint ink = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final float density;
    private final float[] xs = new float[SAMPLES], ys = new float[SAMPLES];
    private final long[] times = new long[SAMPLES];
    private int next, count;
    private float downX, downY;
    private long downTime;

    FlashLinkTouchFeedback(View video) {
        super(video.getContext());
        density = getResources().getDisplayMetrics().density;
        ink.setStyle(Paint.Style.STROKE);
        ink.setStrokeCap(Paint.Cap.ROUND);
        setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        setVisibility(INVISIBLE);
        // A regular child participates in SurfaceView transparent-region calculation.
        ViewGroup parent = (ViewGroup)video.getParent();
        parent.addView(this, parent.indexOfChild(video) + 1, new ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
    }

    void contact(float x, float y, long time, boolean start) {
        if (start) {
            next = count = 0;
            downX = x;
            downY = y;
            downTime = time;
        } else {
            if (count == 0) return;
            int last = (next + SAMPLES - 1) % SAMPLES;
            float dx = x - xs[last], dy = y - ys[last];
            if (dx * dx + dy * dy < 4 * density * density) return;
        }
        xs[next] = x;
        ys[next] = y;
        times[next] = time;
        next = (next + 1) % SAMPLES;
        count = Math.min(count + 1, SAMPLES);
        setVisibility(VISIBLE);
        invalidate();
    }

    void clear() {
        count = 0;
        setVisibility(INVISIBLE);
    }

    private void stroke(int color, float opacity, float dp) {
        ink.setColor(color);
        ink.setAlpha(Math.round(255 * opacity));
        ink.setStrokeWidth(dp * density);
    }

    @Override protected void onDraw(Canvas canvas) {
        if (count == 0) return;
        long now = SystemClock.uptimeMillis();
        float pulse = 1f - (now - downTime) / (float)PULSE_MS;
        if (pulse > 0) {
            float radius = (18 - 10 * pulse) * density;
            stroke(Color.BLACK, .22f * pulse, 3);
            canvas.drawCircle(downX, downY, radius, ink);
            stroke(Color.WHITE, .46f * pulse, 1.5f);
            canvas.drawCircle(downX, downY, radius, ink);
        }
        boolean animating = pulse > 0;
        int current = (next + SAMPLES - 1) % SAMPLES;
        for (int i = 1; i < count; i++) {
            float trail = 1f - (now - times[current]) / (float)TRAIL_MS;
            if (trail <= 0) break;
            int prev = (current + SAMPLES - 1) % SAMPLES;
            stroke(Color.BLACK, .18f * trail, 3.5f);
            canvas.drawLine(xs[prev], ys[prev], xs[current], ys[current], ink);
            stroke(Color.WHITE, .36f * trail, 1.8f);
            canvas.drawLine(xs[prev], ys[prev], xs[current], ys[current], ink);
            current = prev;
            animating = true;
        }
        if (animating) postInvalidateOnAnimation();
        else setVisibility(INVISIBLE);
    }
}
