// SPDX-License-Identifier: GPL-3.0-only

import CoreGraphics
import Foundation

public enum VideoScaleMode: String, Sendable, Equatable {
    /// Aspect-fit inside the container, preserving full picture with letterbox/pillarbox bars.
    case aspectFit
    /// Aspect-fill inside the container, cropping overflow edges equally.
    case aspectFill
}

public enum CoordinateOriginMode: Sendable, Equatable {
    /// Origin (0, 0) at top-left (UIKit, SwiftUI, Windows host).
    case topLeft
    /// Origin (0, 0) at bottom-left (AppKit NSView default coordinate system).
    case bottomLeft
}

/// Geometry snapshot describing how the remote video is positioned inside a local view/window.
public struct VideoViewportLayout: Sendable, Equatable {
    public let containerSize: CGSize
    public let videoSize: CGSize
    public let viewportOffset: CGPoint
    public let scaleMode: VideoScaleMode
    public let originMode: CoordinateOriginMode

    public init(
        containerSize: CGSize,
        videoSize: CGSize,
        viewportOffset: CGPoint = .zero,
        scaleMode: VideoScaleMode = .aspectFit,
        originMode: CoordinateOriginMode = .topLeft
    ) {
        self.containerSize = containerSize
        self.videoSize = videoSize
        self.viewportOffset = viewportOffset
        self.scaleMode = scaleMode
        self.originMode = originMode
    }
}

/// Mapped coordinate inside the active remote video plane.
public struct MappedVideoPoint: Sendable, Equatable {
    /// Normalized [0.0, 1.0] coordinates with top-left (0, 0) and bottom-right (1, 1).
    public let normalizedX: Float
    public let normalizedY: Float

    /// Reference coordinates for `LiSendMousePositionEvent(x, y, referenceWidth, referenceHeight)`.
    public let referenceX: Int16
    public let referenceY: Int16
    public let referenceWidth: Int16
    public let referenceHeight: Int16

    /// True if the original local point fell strictly inside the actual video display rectangle
    /// (i.e. not in letterbox/pillarbox black bars).
    public let isInsideVideoRect: Bool
}

/// Thread-safe coordinate mapper converting local view/window points and deltas into remote
/// video coordinates after deducting letterbox/pillarbox bars, scale, and window offsets.
///
/// Updates immediately on orientation change, window resize, or dynamic stream resolution change.
public final class VideoCoordinateMapper: @unchecked Sendable {
    private let lock = NSLock()
    private var layout: VideoViewportLayout
    private var cachedVideoRect: CGRect

    public init(layout: VideoViewportLayout = VideoViewportLayout(containerSize: .zero, videoSize: .zero)) {
        self.layout = layout
        self.cachedVideoRect = Self.computeVideoDisplayRect(for: layout)
    }

    public func updateLayout(_ newLayout: VideoViewportLayout) {
        let rect = Self.computeVideoDisplayRect(for: newLayout)
        lock.lock()
        layout = newLayout
        cachedVideoRect = rect
        lock.unlock()
    }

    public func updateContainerSize(
        _ containerSize: CGSize,
        viewportOffset: CGPoint? = nil,
        originMode: CoordinateOriginMode? = nil
    ) {
        lock.lock()
        let updated = VideoViewportLayout(
            containerSize: containerSize,
            videoSize: layout.videoSize,
            viewportOffset: viewportOffset ?? layout.viewportOffset,
            scaleMode: layout.scaleMode,
            originMode: originMode ?? layout.originMode
        )
        layout = updated
        cachedVideoRect = Self.computeVideoDisplayRect(for: updated)
        lock.unlock()
    }

    public func updateVideoSize(_ videoSize: CGSize) {
        lock.lock()
        let updated = VideoViewportLayout(
            containerSize: layout.containerSize,
            videoSize: videoSize,
            viewportOffset: layout.viewportOffset,
            scaleMode: layout.scaleMode,
            originMode: layout.originMode
        )
        layout = updated
        cachedVideoRect = Self.computeVideoDisplayRect(for: updated)
        lock.unlock()
    }

    public var currentLayout: VideoViewportLayout {
        lock.lock()
        defer { lock.unlock() }
        return layout
    }

    /// Actual rendered video rectangle inside the container (top-left coordinate space).
    public var videoDisplayRect: CGRect {
        lock.lock()
        defer { lock.unlock() }
        return cachedVideoRect
    }

    /// Maps a point in local view/window coordinates to normalized and host-reference coordinates.
    /// - Parameter clampToVideoBounds: when `false`, points falling in letterbox/pillarbox black bars
    ///   return `nil`; when `true` (e.g. during an active drag), out-of-bounds points clamp to `[0, 1]`.
    public func mapPoint(_ localPoint: CGPoint, clampToVideoBounds: Bool = true) -> MappedVideoPoint? {
        lock.lock()
        let current = layout
        let rect = cachedVideoRect
        lock.unlock()

        guard rect.width > 0, rect.height > 0,
              current.videoSize.width > 0, current.videoSize.height > 0 else {
            return nil
        }

        // Convert into top-left container coordinates after removing viewportOffset.
        let localX = localPoint.x - current.viewportOffset.x
        let localY: CGFloat
        switch current.originMode {
        case .topLeft:
            localY = localPoint.y - current.viewportOffset.y
        case .bottomLeft:
            localY = current.containerSize.height - (localPoint.y - current.viewportOffset.y)
        }

        let rawNormX = (localX - rect.origin.x) / rect.width
        let rawNormY = (localY - rect.origin.y) / rect.height
        let inside = rawNormX >= 0.0 && rawNormX <= 1.0 && rawNormY >= 0.0 && rawNormY <= 1.0

        if !inside && !clampToVideoBounds {
            return nil
        }

        let clampedX = min(1.0, max(0.0, rawNormX))
        let clampedY = min(1.0, max(0.0, rawNormY))

        let refWidth = Int16(clamping: Int(current.videoSize.width.rounded()))
        let refHeight = Int16(clamping: Int(current.videoSize.height.rounded()))
        guard refWidth > 0, refHeight > 0 else { return nil }

        let refX = Int16(clamping: Int((clampedX * CGFloat(refWidth - 1)).rounded()))
        let refY = Int16(clamping: Int((clampedY * CGFloat(refHeight - 1)).rounded()))

        return MappedVideoPoint(
            normalizedX: Float(clampedX),
            normalizedY: Float(clampedY),
            referenceX: refX,
            referenceY: refY,
            referenceWidth: refWidth,
            referenceHeight: refHeight,
            isInsideVideoRect: inside
        )
    }

    /// Maps a local view/window delta into remote video pixel delta, compensating for scale.
    public func mapRelativeDelta(_ viewDelta: CGVector) -> CGVector {
        lock.lock()
        let current = layout
        let rect = cachedVideoRect
        lock.unlock()

        guard rect.width > 0, rect.height > 0,
              current.videoSize.width > 0, current.videoSize.height > 0 else {
            return .zero
        }

        let scaleX = current.videoSize.width / rect.width
        let scaleY = current.videoSize.height / rect.height
        let dySign: CGFloat = (current.originMode == .bottomLeft) ? -1.0 : 1.0
        return CGVector(dx: viewDelta.dx * scaleX, dy: viewDelta.dy * scaleY * dySign)
    }

    public static func computeVideoDisplayRect(for layout: VideoViewportLayout) -> CGRect {
        let container = layout.containerSize
        let video = layout.videoSize
        guard container.width > 0, container.height > 0,
              video.width > 0, video.height > 0 else {
            return .zero
        }

        let videoAspect = video.width / video.height
        let containerAspect = container.width / container.height

        switch layout.scaleMode {
        case .aspectFit:
            if containerAspect > videoAspect {
                let height = container.height
                let width = height * videoAspect
                return CGRect(x: (container.width - width) * 0.5, y: 0, width: width, height: height)
            } else {
                let width = container.width
                let height = width / videoAspect
                return CGRect(x: 0, y: (container.height - height) * 0.5, width: width, height: height)
            }
        case .aspectFill:
            if containerAspect > videoAspect {
                let width = container.width
                let height = width / videoAspect
                return CGRect(x: 0, y: (container.height - height) * 0.5, width: width, height: height)
            } else {
                let height = container.height
                let width = height * videoAspect
                return CGRect(x: (container.width - width) * 0.5, y: 0, width: width, height: height)
            }
        }
    }
}
