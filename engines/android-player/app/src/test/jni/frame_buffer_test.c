// SPDX-License-Identifier: GPL-3.0-only
#include "../../main/jni/moonlight-core/frame_buffer.h"

#define CHECK(condition) do { if (!(condition)) return __LINE__; } while (0)

JNIEXPORT jint JNICALL Java_FrameBufferTest_exercise(JNIEnv* env, jclass clazz) {
    (void)clazz;
    FrameBuffer buffer = {0};
    // Keep all allocations in a single JNI frame, as on the attached video
    // thread. The 72.25 MiB of arrays cannot all fit on a 32 MiB heap.
    for (jsize i = 1; i <= 256; i++) {
        jsize size = 32768 + i * 2048;
        CHECK(reserveFrameBuffer(env, &buffer, size));
        CHECK((*env)->GetArrayLength(env, buffer.data) >= size);
        jbyteArray current = buffer.data;
        CHECK(reserveFrameBuffer(env, &buffer, size - 1));
        CHECK(buffer.data == current);
    }

    // A failed growth must not leave a pending exception or invalidate the
    // last usable frame. Verify the data survives, then grow again.
    jbyte marker = 42, value = 0;
    jsize size = buffer.capacity;
    (*env)->SetByteArrayRegion(env, buffer.data, size - 1, 1, &marker);
    CHECK(!reserveFrameBuffer(env, &buffer, 64 * 1024 * 1024));
    CHECK(!(*env)->ExceptionCheck(env));
    CHECK(buffer.capacity == size);
    (*env)->GetByteArrayRegion(env, buffer.data, size - 1, 1, &value);
    CHECK(value == marker);
    CHECK(reserveFrameBuffer(env, &buffer, size + 1));
    releaseFrameBuffer(env, &buffer);
    CHECK(buffer.data == NULL && buffer.capacity == 0);
    CHECK(reserveFrameBuffer(env, &buffer, 32768));
    releaseFrameBuffer(env, &buffer);
    return 0;
}
