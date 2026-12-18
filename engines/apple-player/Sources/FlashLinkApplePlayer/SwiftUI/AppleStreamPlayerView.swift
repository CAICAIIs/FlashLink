// SPDX-License-Identifier: GPL-3.0-only

import AVFoundation
import Foundation
import SwiftUI

#if canImport(UIKit)
import UIKit

/// UIKit host view whose sublayer hosts the presenter's `AVSampleBufferDisplayLayer`.
public final class DisplayLayerHostUIView: UIView {
    private let displayLayer: AVSampleBufferDisplayLayer

    public init(displayLayer: AVSampleBufferDisplayLayer) {
        self.displayLayer = displayLayer
        super.init(frame: .zero)
        backgroundColor = .black
        layer.addSublayer(displayLayer)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not supported")
    }

    public override func layoutSubviews() {
        super.layoutSubviews()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        displayLayer.frame = bounds
        CATransaction.commit()
    }
}

public struct AppleVideoDisplayView: UIViewRepresentable {
    public let presenter: AVSampleBufferDisplayLayerPresenter

    public init(presenter: AVSampleBufferDisplayLayerPresenter) {
        self.presenter = presenter
    }

    public func makeUIView(context: Context) -> DisplayLayerHostUIView {
        DisplayLayerHostUIView(displayLayer: presenter.displayLayer)
    }

    public func updateUIView(_ uiView: DisplayLayerHostUIView, context: Context) {
        uiView.setNeedsLayout()
    }
}

#elseif canImport(AppKit)
import AppKit

/// AppKit host view attaching the presenter's `AVSampleBufferDisplayLayer`.
public final class DisplayLayerHostNSView: NSView {
    private let displayLayer: AVSampleBufferDisplayLayer

    public init(displayLayer: AVSampleBufferDisplayLayer) {
        self.displayLayer = displayLayer
        super.init(frame: .zero)
        wantsLayer = true
        // Use AppKit's backing layer so the presenter can identify the owning view and window.
        layer?.backgroundColor = NSColor.black.cgColor
        layer?.addSublayer(displayLayer)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not supported")
    }

    public override func layout() {
        super.layout()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        displayLayer.frame = bounds
        CATransaction.commit()
    }
}

public struct AppleVideoDisplayView: NSViewRepresentable {
    public let presenter: AVSampleBufferDisplayLayerPresenter

    public init(presenter: AVSampleBufferDisplayLayerPresenter) {
        self.presenter = presenter
    }

    public func makeNSView(context: Context) -> DisplayLayerHostNSView {
        DisplayLayerHostNSView(displayLayer: presenter.displayLayer)
    }

    public func updateNSView(_ nsView: DisplayLayerHostNSView, context: Context) {
        nsView.needsLayout = true
    }
}
#endif

/// Observable state wrapper for the minimal PR 1 test harness on iPhone, iPad, and macOS.
@MainActor
public final class AppleStreamPlayerTestModel: ObservableObject {
    @Published public var address = ""
    @Published public var appVersion = AppleStreamLaunchParameters.defaultSunshineAppVersion
    @Published public var rtspSessionURL = ""
    @Published public var rikeyHex = ""
    @Published public var rikeyIdText = "1"
    @Published public var portOffsetText = "0"
    @Published public var widthText = "1920"
    @Published public var heightText = "1080"
    @Published public var fpsText = "60"
    @Published public var bitrateText = "20000"
    @Published public var codec: AppleVideoCodec = .h264

    @Published public private(set) var statusText = "空闲"
    @Published public private(set) var attemptId: UInt64 = 0
    @Published public private(set) var connectionElapsedMs: Double?
    @Published public private(set) var firstDecodeElapsedMs: Double?
    @Published public private(set) var firstEnqueueElapsedMs: Double?
    @Published public private(set) var firstPresentElapsedMs: Double?
    @Published public private(set) var hardwareAccelerated: Bool?
    @Published public private(set) var videoDimensionsText = "-"
    @Published public private(set) var lastErrorText: String?
    @Published public private(set) var isRunning = false

    public let presenter: AVSampleBufferDisplayLayerPresenter
    private let player: AppleStreamPlayer
    private var nextAttemptId: UInt64 = 1

    public init() {
        let presenter = AVSampleBufferDisplayLayerPresenter()
        self.presenter = presenter
        self.player = AppleStreamPlayer(presenter: presenter)
        self.player.setEventHandler { [weak self] event in
            Task { @MainActor [weak self] in
                self?.handle(event)
            }
        }
    }

    public func connect() {
        lastErrorText = nil
        connectionElapsedMs = nil
        firstDecodeElapsedMs = nil
        firstEnqueueElapsedMs = nil
        firstPresentElapsedMs = nil
        hardwareAccelerated = nil
        videoDimensionsText = "-"

        guard let aesKey = AppleStreamLaunchParameters.decodeHex16(rikeyHex) else {
            lastErrorText = "rikey 必须是 32 位十六进制字符串（16 字节 AES 密钥）。"
            return
        }
        guard let rikeyId = UInt32(rikeyIdText.trimmingCharacters(in: .whitespaces)) else {
            lastErrorText = "rikeyid 必须是无符号 32 位整数。"
            return
        }

        let currentAttempt = nextAttemptId
        nextAttemptId &+= 1
        attemptId = currentAttempt

        let resolvedAppVersion = appVersion.trimmingCharacters(in: .whitespacesAndNewlines)
        let params = AppleStreamLaunchParameters(
            attemptId: currentAttempt,
            address: address.trimmingCharacters(in: .whitespacesAndNewlines),
            appVersion: resolvedAppVersion.isEmpty
                ? AppleStreamLaunchParameters.defaultSunshineAppVersion
                : resolvedAppVersion,
            rtspSessionURL: rtspSessionURL.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                ? nil
                : rtspSessionURL.trimmingCharacters(in: .whitespacesAndNewlines),
            portOffset: Int32(portOffsetText) ?? 0,
            width: Int32(widthText) ?? 1920,
            height: Int32(heightText) ?? 1080,
            fps: Int32(fpsText) ?? 60,
            bitrateKbps: Int32(bitrateText) ?? 20_000,
            codec: codec,
            remoteInputAesKey: aesKey,
            remoteInputAesIv: AppleStreamLaunchParameters.makeAesIv(rikeyId: rikeyId)
        )

        do {
            try player.start(with: params)
            isRunning = true
            statusText = "正在建立串流（尝试 #\(currentAttempt)）..."
        } catch {
            lastErrorText = "\(error)"
            statusText = "启动参数无效或已有活动会话"
        }
    }

    public func disconnect() {
        statusText = "正在断开..."
        player.stop()
    }

    private func handle(_ event: PlayerEvent) {
        guard event.attemptId == attemptId else { return }

        switch event {
        case let .stageStarting(_, _, stageName, _, _):
            statusText = "建流阶段：\(stageName)"
        case let .connectionStarted(_, elapsedMs, _):
            connectionElapsedMs = elapsedMs
            statusText = "已建流，等待首帧..."
        case let .firstFrameDecoded(_, width, height, hw, elapsedMs, _):
            firstDecodeElapsedMs = elapsedMs
            hardwareAccelerated = hw
            videoDimensionsText = "\(width)x\(height)"
            statusText = "首帧已解码，等待入队与上屏..."
        case let .firstFrameEnqueued(_, width, height, elapsedMs, _):
            firstEnqueueElapsedMs = elapsedMs
            videoDimensionsText = "\(width)x\(height)"
            if firstPresentElapsedMs == nil {
                statusText = "首帧已入队，等待上屏呈现..."
            }
        case let .firstFramePresented(_, width, height, elapsedMs, _):
            firstPresentElapsedMs = elapsedMs
            videoDimensionsText = "\(width)x\(height)"
            statusText = "播放中"
        case let .videoSizeChanged(_, width, height, _):
            videoDimensionsText = "\(width)x\(height)"
        case let .failed(_, failure, _):
            let kindLabel: String
            switch failure.category {
            case .noVideoTraffic:
                kindLabel = "[无视频包]"
            case .noCompleteVideoFrame:
                kindLabel = "[无完整关键帧]"
            case .firstFrameDecodeFailed, .localDecodeFailed:
                kindLabel = "[本地解码失败]"
            case .connectionFailed:
                kindLabel = "[建流失败]"
            case .streamInterrupted:
                kindLabel = "[播放中断]"
            case .remoteGracefulTermination:
                kindLabel = "[远端结束]"
            }
            lastErrorText = "\(kindLabel) \(failure.message)"
        case let .stopped(_, reason, _, _):
            isRunning = false
            switch reason {
            case .userClosed:
                statusText = "已主动断开"
            case .cancelledDuringStartup:
                statusText = "启动中已取消"
            case .remoteClosed:
                statusText = "远端已关闭"
            case .failed:
                statusText = "已停止（失败）"
            }
        case .diagnosticLog:
            break
        }
    }
}

/// Minimal SwiftUI test view ready to drop into an iPhone, iPad, or macOS app target
/// for PR 1 first-frame verification with pre-authorized session parameters.
public struct AppleStreamPlayerTestView: View {
    @StateObject private var model = AppleStreamPlayerTestModel()

    public init() {}

    public var body: some View {
        VStack(spacing: 12) {
            ZStack(alignment: .topLeading) {
                AppleVideoDisplayView(presenter: model.presenter)
                    .frame(minHeight: 240)
                    .clipShape(RoundedRectangle(cornerRadius: 8))

                VStack(alignment: .leading, spacing: 4) {
                    Text(model.statusText)
                        .font(.caption.bold())
                    Text(metricsSummary)
                        .font(.caption2.monospaced())
                    if let err = model.lastErrorText {
                        Text(err)
                            .font(.caption2)
                            .foregroundStyle(.red)
                    }
                }
                .padding(8)
                .background(.black.opacity(0.65))
                .foregroundStyle(.white)
                .clipShape(RoundedRectangle(cornerRadius: 6))
                .padding(8)
            }

            if !model.isRunning {
                Form {
                    TextField("主机地址 (IPv4/Host)", text: $model.address)
                    TextField("appversion (默认 7.1.431.-1)", text: $model.appVersion)
                    TextField("RTSP Session URL (可选)", text: $model.rtspSessionURL)
                    TextField("rikey (32 位 Hex)", text: $model.rikeyHex)
                    HStack {
                        TextField("rikeyid", text: $model.rikeyIdText)
                        TextField("端口偏移", text: $model.portOffsetText)
                    }
                    HStack {
                        TextField("宽", text: $model.widthText)
                        TextField("高", text: $model.heightText)
                        TextField("FPS", text: $model.fpsText)
                        TextField("码率 kbps", text: $model.bitrateText)
                    }
                    Picker("编码", selection: $model.codec) {
                        Text("H.264").tag(AppleVideoCodec.h264)
                        Text("HEVC").tag(AppleVideoCodec.hevc)
                    }
                    .pickerStyle(.segmented)
                }
            }

            HStack {
                if model.isRunning {
                    Button("断开", role: .destructive) {
                        model.disconnect()
                    }
                    .buttonStyle(.borderedProminent)
                } else {
                    Button("连接并验证首帧") {
                        model.connect()
                    }
                    .buttonStyle(.borderedProminent)
                }
            }
        }
        .padding()
    }

    private var metricsSummary: String {
        let conn = model.connectionElapsedMs.map { String(format: "%.1fms", $0) } ?? "-"
        let dec = model.firstDecodeElapsedMs.map { String(format: "%.1fms", $0) } ?? "-"
        let enq = model.firstEnqueueElapsedMs.map { String(format: "%.1fms", $0) } ?? "-"
        let pres = model.firstPresentElapsedMs.map { String(format: "%.1fms", $0) } ?? "-"
        let hw: String
        switch model.hardwareAccelerated {
        case .some(true): hw = "HW"
        case .some(false): hw = "SW"
        case .none: hw = "unknown"
        }
        return "attempt=#\(model.attemptId) size=\(model.videoDimensionsText) dec=\(hw) | conn=\(conn) decode=\(dec) enqueue=\(enq) present=\(pres)"
    }
}
