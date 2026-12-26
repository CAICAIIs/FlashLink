// SPDX-License-Identifier: GPL-3.0-only

import CFlashLinkClientCore
import Foundation

/// Parsed LAN discovery reply returned by Rust `crates/client/src/discovery.rs`.
/// Discovery replies are address hints only, never proof of host identity.
public struct AppleDiscoveredHost: Sendable, Equatable {
    public let id: String
    public let name: String
    public let address: String
    public let port: UInt16

    public var endpoint: String {
        "\(address):\(port)"
    }

    public init(id: String, name: String, address: String, port: UInt16) {
        self.id = id
        self.name = name
        self.address = address
        self.port = port
    }
}

/// Host application list entry supplied to Rust `session::desktop` selection.
public struct AppleHostApp: Sendable, Equatable {
    public let id: Int32
    public let name: String

    public init(id: Int32, name: String) {
        self.id = id
        self.name = name
    }
}

/// Result of selecting the `Desktop` application on a paired host.
public enum AppleDesktopSelection: Sendable, Equatable {
    case launch(appId: Int32)
    case resume(appId: Int32)
    case busy
    case missing
}

/// Verified peer status classification from Rust `pairing::verify_peer` / `verify_status`.
public enum ApplePeerStatus: Sendable, Equatable {
    case ok
    case revoked
    case identityError
}

/// Preparation failure taxonomy shared with Rust `lifecycle::Session` and bridge probe policy.
public enum ApplePreparationFailureKind: Int32, Sendable, Equatable {
    case setup = 1
    case transport = 2
    case identity = 3
    case revoked = 4
    case pairingTimeout = 5
}

/// Decision returned by Rust `pairing::decide_bridge_probe` for temporary WAN pairing bridges.
public enum AppleBridgeProbeDecision: Sendable, Equatable {
    case failed
    case restore
    case authorize
    case identityError
    case revoked
}

/// Swift facade over the unified Rust client core (`crates/client`, Issue #146).
///
/// Shares LAN discovery parsing, certificate fingerprinting and pinning, confirmation codes,
/// one-time WAN pair code normalization/formatting, bridge probe policy, post-pairing
/// registration retry curve, Desktop app selection, and known-address routing priorities
/// with Windows and Android.
public enum AppleRustClientCore {
    public static var abiVersion: UInt32 {
        fl_client_abi_version()
    }

    public static var sessionABIVersion: UInt32 {
        fl_client_session_abi_version()
    }

    /// Parses and optionally filters a `FLASHLINK_HOST/1` LAN discovery reply packet.
    public static func parseDiscovery(
        packet: Data,
        nonce: String,
        sourceIPv4: (UInt8, UInt8, UInt8, UInt8),
        expectedHostId: String? = nil
    ) -> AppleDiscoveredHost? {
        let octets: [UInt8] = [sourceIPv4.0, sourceIPv4.1, sourceIPv4.2, sourceIPv4.3]
        var rawHost = FlClientDiscoveredHost()

        let accepted: Int32 = withDataBytes(packet) { packetPtr, packetLen in
            withUTF8Bytes(nonce) { noncePtr, nonceLen in
                withOptionalUTF8Bytes(expectedHostId) { expectedPtr, expectedLen in
                    octets.withUnsafeBufferPointer { ipBuf in
                        fl_client_parse_discovery(
                            packetPtr,
                            packetLen,
                            noncePtr,
                            nonceLen,
                            ipBuf.baseAddress,
                            expectedPtr,
                            expectedLen,
                            &rawHost
                        )
                    }
                }
            }
        }
        guard accepted == 1 else { return nil }

        let idLen = Int(FL_CLIENT_FINGERPRINT_HEX_LEN)
        let hostId = withUnsafeBytes(of: rawHost.id) { raw -> String in
            let bytes = raw.bindMemory(to: UInt8.self)
            return String(decoding: bytes.prefix(idLen), as: UTF8.self)
        }
        let maxNameLen = Int(FL_CLIENT_DISCOVERY_NAME_MAX_BYTES)
        let nameLen = min(Int(rawHost.name_len), maxNameLen)
        let hostName = withUnsafeBytes(of: rawHost.name) { raw -> String in
            let bytes = raw.bindMemory(to: UInt8.self)
            return String(decoding: bytes.prefix(nameLen), as: UTF8.self)
        }
        let address = "\(rawHost.address.0).\(rawHost.address.1).\(rawHost.address.2).\(rawHost.address.3)"
        return AppleDiscoveredHost(id: hostId, name: hostName, address: address, port: rawHost.port)
    }

    /// Convenience overload accepting a dotted IPv4 address string (e.g. `"192.168.1.42"`).
    public static func parseDiscovery(
        packet: Data,
        nonce: String,
        sourceIPv4Address: String,
        expectedHostId: String? = nil
    ) -> AppleDiscoveredHost? {
        guard let octets = parseIPv4Octets(sourceIPv4Address) else { return nil }
        return parseDiscovery(
            packet: packet,
            nonce: nonce,
            sourceIPv4: octets,
            expectedHostId: expectedHostId
        )
    }

    /// Computes the lowercase 64-hex SHA-256 fingerprint of a DER-encoded X.509 certificate.
    public static func certificateFingerprint(der: Data) -> String? {
        var out = [UInt8](repeating: 0, count: Int(FL_CLIENT_FINGERPRINT_HEX_LEN))
        let written: Int32 = withDataBytes(der) { derPtr, derLen in
            out.withUnsafeMutableBufferPointer { buf in
                fl_client_certificate_fingerprint(derPtr, derLen, buf.baseAddress, buf.count)
            }
        }
        guard written == FL_CLIENT_FINGERPRINT_HEX_LEN else { return nil }
        return String(decoding: out.prefix(Int(written)), as: UTF8.self)
    }

    /// Verifies that `der` matches the expected lowercase 64-hex host certificate fingerprint.
    public static func verifyCertificate(expectedHostId: String, der: Data) -> Bool {
        let ok: Int32 = withUTF8Bytes(expectedHostId) { idPtr, idLen in
            withDataBytes(der) { derPtr, derLen in
                fl_client_verify_certificate(idPtr, idLen, derPtr, derLen)
            }
        }
        return ok == 1
    }

    /// Formats the human confirmation code `"XXXX XXXX XXXX 1234"` from a host fingerprint and 4-digit PIN.
    public static func confirmationCode(hostId: String, pin: String) -> String? {
        var out = [UInt8](repeating: 0, count: Int(FL_CLIENT_CONFIRMATION_CODE_LEN))
        let written: Int32 = withUTF8Bytes(hostId) { idPtr, idLen in
            withUTF8Bytes(pin) { pinPtr, pinLen in
                out.withUnsafeMutableBufferPointer { buf in
                    fl_client_confirmation_code(idPtr, idLen, pinPtr, pinLen, buf.baseAddress, buf.count)
                }
            }
        }
        guard written > 0 else { return nil }
        return String(decoding: out.prefix(Int(written)), as: UTF8.self)
    }

    public static func peerStatus(sameDevice: Bool, paired: Bool) -> ApplePeerStatus {
        mapPeerStatus(fl_client_peer_status(sameDevice ? 1 : 0, paired ? 1 : 0))
    }

    public static func verifyPeer(
        expectedUUID: String,
        actualUUID: String,
        paired: Bool
    ) -> ApplePeerStatus {
        let code: Int32 = withUTF8Bytes(expectedUUID) { expectedPtr, expectedLen in
            withUTF8Bytes(actualUUID) { actualPtr, actualLen in
                fl_client_verify_peer(
                    expectedPtr,
                    expectedLen,
                    actualPtr,
                    actualLen,
                    paired ? 1 : 0
                )
            }
        }
        return mapPeerStatus(code)
    }

    /// Normalizes an 8-character WAN one-time pairing code (stripping whitespace/hyphens and uppercasing).
    public static func normalizePairCode(_ raw: String) -> String? {
        var out = [UInt8](repeating: 0, count: Int(FL_CLIENT_PAIR_CODE_LEN))
        let written: Int32 = withUTF8Bytes(raw) { rawPtr, rawLen in
            out.withUnsafeMutableBufferPointer { buf in
                fl_client_normalize_pair_code(rawPtr, rawLen, buf.baseAddress, buf.count)
            }
        }
        guard written == FL_CLIENT_PAIR_CODE_LEN else { return nil }
        return String(decoding: out.prefix(Int(written)), as: UTF8.self)
    }

    /// Normalizes and formats an 8-character WAN one-time pairing code as `"XXXX-XXXX"`.
    public static func formatPairCode(_ raw: String) -> String? {
        var out = [UInt8](repeating: 0, count: Int(FL_CLIENT_PAIR_CODE_FORMATTED_LEN))
        let written: Int32 = withUTF8Bytes(raw) { rawPtr, rawLen in
            out.withUnsafeMutableBufferPointer { buf in
                fl_client_format_pair_code(rawPtr, rawLen, buf.baseAddress, buf.count)
            }
        }
        guard written == FL_CLIENT_PAIR_CODE_FORMATTED_LEN else { return nil }
        return String(decoding: out.prefix(Int(written)), as: UTF8.self)
    }

    /// Evaluates the temporary WAN pairing bridge probe policy (`pairing::decide_bridge_probe`).
    public static func bridgeProbeDecision(
        savedUUID: String?,
        actualUUID: String?,
        paired: Bool,
        failureKind: ApplePreparationFailureKind? = nil
    ) -> AppleBridgeProbeDecision {
        let failureCode: Int32 = failureKind?.rawValue ?? 0
        let raw: Int32 = withOptionalUTF8Bytes(savedUUID) { savedPtr, savedLen in
            withOptionalUTF8Bytes(actualUUID) { actualPtr, actualLen in
                fl_client_bridge_probe_decision(
                    savedPtr,
                    savedLen,
                    actualPtr,
                    actualLen,
                    paired ? 1 : 0,
                    failureCode
                )
            }
        }
        switch raw {
        case FL_CLIENT_BRIDGE_RESTORE:
            return .restore
        case FL_CLIENT_BRIDGE_AUTHORIZE:
            return .authorize
        case FL_CLIENT_BRIDGE_IDENTITY_ERROR:
            return .identityError
        case FL_CLIENT_BRIDGE_REVOKED:
            return .revoked
        default:
            return .failed
        }
    }

    /// Returns the bounded post-pairing coordinator registration retry delay in ms, or `nil` when finished.
    public static func registrationRetryDelayMs(
        justPaired: Bool,
        httpStatus: Int32,
        elapsedMs: Int64
    ) -> Int64? {
        let delay = fl_client_registration_retry_delay(justPaired ? 1 : 0, httpStatus, elapsedMs)
        return delay >= 0 ? delay : nil
    }

    /// Selects the host `Desktop` app from `/applist`, never displacing a different running application.
    public static func selectDesktop(
        runningAppId: Int32,
        apps: [AppleHostApp]
    ) -> AppleDesktopSelection {
        var slab: [UInt8] = []
        var ranges: [(offset: Int, length: Int)] = []
        ranges.reserveCapacity(apps.count)
        for app in apps {
            let offset = slab.count
            let utf8 = Array(app.name.utf8)
            slab.append(contentsOf: utf8)
            ranges.append((offset, utf8.count))
        }

        var desktopId: Int32 = 0
        let state: Int32 = slab.withUnsafeBufferPointer { slabBuf in
            var entries: [FlClientAppEntry] = []
            entries.reserveCapacity(apps.count)
            for (index, app) in apps.enumerated() {
                let range = ranges[index]
                let ptr: UnsafePointer<UInt8>?
                if range.length > 0, let base = slabBuf.baseAddress {
                    ptr = base.advanced(by: range.offset)
                } else {
                    ptr = nil
                }
                entries.append(FlClientAppEntry(id: app.id, name: ptr, name_len: range.length))
            }
            return entries.withUnsafeBufferPointer { entryBuf in
                fl_client_select_desktop(runningAppId, entryBuf.baseAddress, entryBuf.count, &desktopId)
            }
        }

        switch state {
        case FL_CLIENT_DESKTOP_LAUNCH:
            return .launch(appId: desktopId)
        case FL_CLIENT_DESKTOP_RESUME:
            return .resume(appId: desktopId)
        case FL_CLIENT_DESKTOP_BUSY:
            return .busy
        default:
            return .missing
        }
    }

    /// Unified known-address priority rank (lower values are probed first).
    public static func addressPriority(
        onLink: Bool,
        recent: Bool,
        manual: Bool,
        privateIPv4: Bool
    ) -> Int32 {
        fl_client_address_priority(
            onLink ? 1 : 0,
            recent ? 1 : 0,
            manual ? 1 : 0,
            privateIPv4 ? 1 : 0
        )
    }

    /// True when direct address probing is permitted for the given route preferences.
    public static func tryAddresses(bridgeOnly: Bool, relayOnly: Bool) -> Bool {
        fl_client_try_addresses(bridgeOnly ? 1 : 0, relayOnly ? 1 : 0) == 1
    }

    /// Backoff delay in ms for recovery `step` within `remainingMs`, or `nil` if no retry fits.
    public static func retryDelayMs(
        step: Int32,
        remainingMs: Int64,
        immediate: Bool = false
    ) -> Int64? {
        let delay = fl_client_retry_delay(step, remainingMs, immediate ? 1 : 0)
        return delay >= 0 ? delay : nil
    }

    // MARK: - Internal helpers

    private static func mapPeerStatus(_ code: Int32) -> ApplePeerStatus {
        switch code {
        case FL_CLIENT_PEER_OK:
            return .ok
        case FL_CLIENT_PEER_REVOKED:
            return .revoked
        default:
            return .identityError
        }
    }

    private static func parseIPv4Octets(_ address: String) -> (UInt8, UInt8, UInt8, UInt8)? {
        let parts = address.split(separator: ".", omittingEmptySubsequences: false)
        guard parts.count == 4,
              let a = UInt8(parts[0]),
              let b = UInt8(parts[1]),
              let c = UInt8(parts[2]),
              let d = UInt8(parts[3]) else {
            return nil
        }
        return (a, b, c, d)
    }
}

@inline(__always)
internal func withUTF8Bytes<R>(_ string: String, _ body: (UnsafePointer<UInt8>?, Int) -> R) -> R {
    var copy = string
    return copy.withUTF8 { buffer in
        body(buffer.baseAddress, buffer.count)
    }
}

@inline(__always)
internal func withOptionalUTF8Bytes<R>(_ string: String?, _ body: (UnsafePointer<UInt8>?, Int) -> R) -> R {
    guard let string else {
        return body(nil, 0)
    }
    return withUTF8Bytes(string, body)
}

@inline(__always)
internal func withDataBytes<R>(_ data: Data, _ body: (UnsafePointer<UInt8>?, Int) -> R) -> R {
    data.withUnsafeBytes { raw in
        body(raw.bindMemory(to: UInt8.self).baseAddress, raw.count)
    }
}
