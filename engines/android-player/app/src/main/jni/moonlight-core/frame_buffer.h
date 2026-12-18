// SPDX-License-Identifier: GPL-3.0-only
#pragma once

#include <jni.h>
#include <stdbool.h>

// Only the video submit thread accesses the buffer between setup and cleanup.
typedef struct {
    jbyteArray data;
    jsize capacity;
} FrameBuffer;

static inline bool reserveFrameBuffer(JNIEnv* env, FrameBuffer* buffer, jsize length) {
    if (length <= 0) {
        return false;
    }
    if (length <= buffer->capacity) {
        return true;
    }

    jbyteArray local = (*env)->NewByteArray(env, length);
    jbyteArray replacement = NULL;
    if (local != NULL) {
        replacement = (*env)->NewGlobalRef(env, local);
        // A native decoder thread stays attached for the entire stream. A local
        // reference left here would keep each superseded frame array alive.
        (*env)->DeleteLocalRef(env, local);
    }
    if (replacement == NULL) {
        // Report the allocation failure through the decoder callback. Leave
        // the previous buffer usable for smaller frames and the next keyframe.
        if ((*env)->ExceptionCheck(env)) {
            (*env)->ExceptionClear(env);
        }
        return false;
    }

    if (buffer->data != NULL) {
        (*env)->DeleteGlobalRef(env, buffer->data);
    }
    buffer->data = replacement;
    buffer->capacity = length;
    return true;
}

static inline void releaseFrameBuffer(JNIEnv* env, FrameBuffer* buffer) {
    if (buffer->data != NULL) {
        (*env)->DeleteGlobalRef(env, buffer->data);
        buffer->data = NULL;
        buffer->capacity = 0;
    }
}
