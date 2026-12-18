// SPDX-License-Identifier: GPL-3.0-only

import Foundation

public struct ParsedAccessUnit: Sendable, Equatable {
    public let codec: AppleVideoCodec
    public let vps: [Data]
    public let sps: [Data]
    public let pps: [Data]
    public let sliceNALUs: [Data]
    public let containsKeyFrameSlice: Bool

    public var hasParameterSets: Bool {
        switch codec {
        case .h264:
            return !sps.isEmpty && !pps.isEmpty
        case .hevc:
            return !vps.isEmpty && !sps.isEmpty && !pps.isEmpty
        }
    }

    /// Converts parsed VCL/slice NALUs into 4-byte big-endian length-prefixed AVCC/HVCC payload
    /// suitable for CMBlockBuffer / CMSampleBuffer ingestion by VideoToolbox.
    public func makeLengthPrefixedPayload() -> Data {
        let totalLength = sliceNALUs.reduce(0) { $0 + 4 + $1.count }
        var output = Data()
        output.reserveCapacity(totalLength)
        for nalu in sliceNALUs {
            var lengthBE = UInt32(nalu.count).bigEndian
            withUnsafeBytes(of: &lengthBE) { output.append(contentsOf: $0) }
            output.append(nalu)
        }
        return output
    }
}

public enum AnnexBParser {
    /// Splits an Annex B elementary bitstream (`0x000001` or `0x00000001` start codes)
    /// into raw NALU payloads (start codes stripped).
    public static func splitNALUs(_ data: Data) -> [Data] {
        guard data.count >= 4 else { return [] }
        return data.withUnsafeBytes { rawBuffer -> [Data] in
            guard let base = rawBuffer.bindMemory(to: UInt8.self).baseAddress else {
                return []
            }
            let count = rawBuffer.count
            var startCodeRanges: [(start: Int, payloadStart: Int)] = []

            var i = 0
            while i + 2 < count {
                if base[i] == 0x00 && base[i + 1] == 0x00 {
                    if base[i + 2] == 0x01 {
                        startCodeRanges.append((i, i + 3))
                        i += 3
                        continue
                    } else if i + 3 < count && base[i + 2] == 0x00 && base[i + 3] == 0x01 {
                        startCodeRanges.append((i, i + 4))
                        i += 4
                        continue
                    }
                }
                i += 1
            }

            guard !startCodeRanges.isEmpty else { return [] }

            var nalus: [Data] = []
            nalus.reserveCapacity(startCodeRanges.count)

            for idx in 0..<startCodeRanges.count {
                let payloadStart = startCodeRanges[idx].payloadStart
                let payloadEnd = (idx + 1 < startCodeRanges.count)
                    ? startCodeRanges[idx + 1].start
                    : count
                if payloadEnd > payloadStart {
                    nalus.append(Data(bytes: base.advanced(by: payloadStart), count: payloadEnd - payloadStart))
                }
            }
            return nalus
        }
    }

    public static func parse(annexB data: Data, codec: AppleVideoCodec) -> ParsedAccessUnit {
        let nalus = splitNALUs(data)
        var vps: [Data] = []
        var sps: [Data] = []
        var pps: [Data] = []
        var slices: [Data] = []
        var containsKeyFrame = false

        switch codec {
        case .h264:
            for nalu in nalus {
                guard let first = nalu.first else { continue }
                let nalType = first & 0x1F
                switch nalType {
                case 7: // SPS
                    sps.append(nalu)
                case 8: // PPS
                    pps.append(nalu)
                case 9: // Access Unit Delimiter — skip
                    continue
                case 5: // IDR slice
                    containsKeyFrame = true
                    slices.append(nalu)
                default:
                    slices.append(nalu)
                }
            }
        case .hevc:
            for nalu in nalus {
                guard let first = nalu.first else { continue }
                let nalType = (first >> 1) & 0x3F
                switch nalType {
                case 32: // VPS
                    vps.append(nalu)
                case 33: // SPS
                    sps.append(nalu)
                case 34: // PPS
                    pps.append(nalu)
                case 35: // AUD
                    continue
                case 19, 20, 21: // IDR_W_RADL, IDR_N_LP, CRA_NUT
                    containsKeyFrame = true
                    slices.append(nalu)
                default:
                    slices.append(nalu)
                }
            }
        }

        return ParsedAccessUnit(
            codec: codec,
            vps: vps,
            sps: sps,
            pps: pps,
            sliceNALUs: slices,
            containsKeyFrameSlice: containsKeyFrame
        )
    }
}
