// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import android.os.Build;

import com.limelight.binding.video.MediaCodecHelper;

import java.util.ArrayList;
import java.util.List;
import java.util.function.BiPredicate;

/** Query the platform without initializing the player's process-wide decoder policy before GL is ready. */
final class FlashLinkVideoCapabilities {
    private static final FlashLinkVideoCapabilities PLATFORM = query();
    private final List<BiPredicate<FlashLinkVideoMode, String>> decoders = new ArrayList<>();
    boolean hevc, av1, hevcHdr, av1Hdr;

    static FlashLinkVideoCapabilities read() { return PLATFORM; }

    private static FlashLinkVideoCapabilities query() {
        FlashLinkVideoCapabilities result = new FlashLinkVideoCapabilities();
        for (MediaCodecInfo codec : new MediaCodecList(MediaCodecList.REGULAR_CODECS).getCodecInfos()) {
            if (codec.isEncoder()) continue;
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q &&
                    (codec.isAlias() || (codec.isSoftwareOnly() && !MediaCodecHelper.SHOULD_BYPASS_SOFTWARE_BLOCK))) {
                continue;
            }
            for (String type : codec.getSupportedTypes()) {
                if (!"video/avc".equals(type) && !"video/hevc".equals(type) && !"video/av01".equals(type)) continue;
                try {
                    MediaCodecInfo.CodecCapabilities caps = codec.getCapabilitiesForType(type);
                    MediaCodecInfo.VideoCapabilities video = caps.getVideoCapabilities();
                    if (video == null) continue;
                    result.decoders.add((mode, format) -> FlashLinkVideoMode.codecAllowed(type, format)
                            && video.isSizeSupported(mode.width, mode.height));
                    if ("video/hevc".equals(type)) {
                        result.hevc = true;
                        result.hevcHdr |= hasProfile(caps, MediaCodecInfo.CodecProfileLevel.HEVCProfileMain10HDR10);
                    } else if ("video/av01".equals(type)) {
                        result.av1 = true;
                        result.av1Hdr |= hasProfile(caps, MediaCodecInfo.CodecProfileLevel.AV1ProfileMain10HDR10);
                    }
                } catch (IllegalArgumentException ignored) {
                    // Some vendor decoders reject a type from their own supported types list.
                }
            }
        }
        return result;
    }

    private static boolean hasProfile(MediaCodecInfo.CodecCapabilities caps, int profile) {
        for (MediaCodecInfo.CodecProfileLevel level : caps.profileLevels) {
            if (level.profile == profile) return true;
        }
        return false;
    }

    boolean supportsSize(FlashLinkVideoMode mode, String format) {
        for (BiPredicate<FlashLinkVideoMode, String> decoder : decoders) {
            if (decoder.test(mode, format)) return true;
        }
        return false;
    }

    boolean supportsHdr(String format) {
        // The player only offers AV1 to the host when explicitly selected.
        return !"neverh265".equals(format) && (hevcHdr || (av1Hdr && "forceav1".equals(format)));
    }
}
