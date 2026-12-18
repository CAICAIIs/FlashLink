# FlashLink Android player

This directory derives from [Moonlight Android v12.1](https://github.com/moonlight-stream/moonlight-android/tree/1b1b100e63e8ffcf1496e324ff7b57ee9f2db2a9)
under GPLv3 (LICENSE.txt). FlashLink contributors imported the non-root player
and integrated the application, rendering, input, audio and live settings changes
previously distributed as moonlight-v12.1.patch and moonlight-live-settings.patch.
The repository contains the corresponding sources under engines/android-player,
engines/client-core and apps/android at the same FlashLink revision.

The import omits the nested moonlight-common-c, root flavor, evdev helper,
store and CI assets, 32-bit ABIs, unused libssl and upstream library build helpers.
The only client protocol implementation comes from engines/client-core.
The package identity, product sources and resources remain under FlashLink control.

The FlashLink JNI video bridge reuses its frame array, releases local
references on the attached decoder thread and retains the previous buffer
if a larger allocation fails.

## Prebuilt dependencies

The Android NDK consumes the following archives and headers from the pinned
upstream tree at app/src/main/jni/moonlight-core. See prebuilt.json for the
SHA-256 of each arm64-v8a and x86_64 archive.

* libcrypto.a from [OpenSSL 1.1.1q](https://github.com/openssl/openssl/tree/OpenSSL_1_1_1q)
  (licenses/OpenSSL.txt). This product includes software developed by the OpenSSL
  Project for use in the OpenSSL Toolkit (https://www.openssl.org/). This product
  includes cryptographic software written by Eric Young (eay@cryptsoft.com).
* libopus.a from [Opus 1.3](https://github.com/xiph/opus/tree/v1.3)
  (licenses/Opus.txt).

When synchronizing upstream, compare against the pinned commit, import only
reviewed changes, preserve copyright notices, and update these records and
the packaged notices alongside any dependency changes.
