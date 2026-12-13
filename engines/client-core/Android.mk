# SPDX-License-Identifier: GPL-3.0-only
# The Android shell passes this directory to ndk-build, including when the
# generated Gradle project and the FlashLink checkout live on different drives.
LOCAL_PATH := $(call my-dir)
include $(CLEAR_VARS)

LOCAL_MODULE := flashlink-client-core
LOCAL_SRC_FILES := $(patsubst $(LOCAL_PATH)/%,%,$(wildcard \
    $(LOCAL_PATH)/src/*.c $(LOCAL_PATH)/enet/*.c $(LOCAL_PATH)/reedsolomon/*.c))
LOCAL_C_INCLUDES := $(LOCAL_PATH)/enet/include $(LOCAL_PATH)/reedsolomon $(LOCAL_PATH)/src
LOCAL_EXPORT_C_INCLUDES := $(LOCAL_PATH)/src
LOCAL_CFLAGS := -DHAS_SOCKLEN_T=1 -DLC_ANDROID -DHAVE_CLOCK_GETTIME=1
ifeq ($(NDK_DEBUG),1)
LOCAL_CFLAGS += -DLC_DEBUG
endif
LOCAL_STATIC_LIBRARIES := libcrypto

include $(BUILD_STATIC_LIBRARY)
