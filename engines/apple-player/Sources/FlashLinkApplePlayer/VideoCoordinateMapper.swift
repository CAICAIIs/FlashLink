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

/// Client-side pinch-zoom and pan transform applied on top of the base aspect-fit/fill video rect.
/// `translation` is in container top-left coordinates relative to the unzoomed base video origin.
public struct VideoViewportTransform: Sendable, Equatable {
    public static let defaultMaxScale: CGFloat = 4.0
    public static let identity = VideoViewportTransform(scale: 1.0, translation: .zero)

    public let scale: CGFloat
    public let translation: CGPoint

    public init(scale: CGFloat = 1.0, translation: CGPoint = .zero) {
        self.scale = scale
        self.translation = translation
    }

    public var isZoomed: Bool {
        scale > 1.001
    }

    /// Clamps scale and translation so the zoomed video stays centered when smaller than the
    /// container and flush with container edges when larger than the container.
    public func clamped(
        baseVideoRect: CGRect,
        containerSize: CGSize,
        maxScale: CGFloat = VideoViewportTransform.defaultMaxScale
    ) -> VideoViewportTransform {
        guard baseVideoRect.width > 0, baseVideoRect.height > 0,
              containerSize.width > 0, containerSize.height > 0,
              scale.isFinite, translation.x.isFinite, translation.y.isFinite else {
            return .identity
        }
        let clampedScale = min(max(1.0, maxScale), max(1.0, scale))
        guard clampedScale > 1.001 else {
            return .identity
        }
        let scaledWidth = baseVideoRect.width * clampedScale
        let scaledHeight = baseVideoRect.height * clampedScale
        let rawOriginX = baseVideoRect.origin.x + translation.x
        let rawOriginY = baseVideoRect.origin.y + translation.y
        let boundedX = Self.boundOrigin(rawOriginX, extent: scaledWidth, container: containerSize.width)
        let boundedY = Self.boundOrigin(rawOriginY, extent: scaledHeight, container: containerSize.height)
        return VideoViewportTransform(
            scale: clampedScale,
            translation: CGPoint(x: boundedX - baseVideoRect.origin.x, y: boundedY - baseVideoRect.origin.y)
        )
    }

    /// Applies an incremental pinch/pan step keeping the video point under `from` anchored beneath
    /// `to` until an edge of the zoomed video reaches the container boundary.
    public func applyingPinch(
        from: CGPoint,
        to: CGPoint,
        scaleFactor: CGFloat,
        baseVideoRect: CGRect,
        containerSize: CGSize,
        maxScale: CGFloat = VideoViewportTransform.defaultMaxScale
    ) -> VideoViewportTransform {
        guard baseVideoRect.width > 0, baseVideoRect.height > 0,
              containerSize.width > 0, containerSize.height > 0,
              scaleFactor.isFinite, scaleFactor > 0 else {
            return .identity
        }
        let current = clamped(baseVideoRect: baseVideoRect, containerSize: containerSize, maxScale: maxScale)
        let nextScale = min(max(1.0, maxScale), max(1.0, current.scale * scaleFactor))
        guard nextScale > 1.001 else {
            return .identity
        }
        let ratio = nextScale / current.scale
        let curOriginX = baseVideoRect.origin.x + current.translation.x
        let curOriginY = baseVideoRect.origin.y + current.translation.y
        let rawOriginX = to.x - (from.x - curOriginX) * ratio
        let rawOriginY = to.y - (from.y - curOriginY) * ratio
        let boundedX = Self.boundOrigin(rawOriginX, extent: baseVideoRect.width * nextScale, container: containerSize.width)
        let boundedY = Self.boundOrigin(rawOriginY, extent: baseVideoRect.height * nextScale, container: containerSize.height)
        return VideoViewportTransform(
            scale: nextScale,
            translation: CGPoint(x: boundedX - baseVideoRect.origin.x, y: boundedY - baseVideoRect.origin.y)
        )
    }

    private static func boundOrigin(_ origin: CGFloat, extent: CGFloat, container: CGFloat) -> CGFloat {
        if extent <= container {
            return (container - extent) * 0.5
        }
        return max(container - extent, min(0.0, origin))
    }
}

/// Geometry snapshot describing how the remote video is positioned inside a local view/window.
public struct VideoViewportLayout: Sendable, Equatable {
    public let containerSize: CGSize
    public let videoSize: CGSize
    public let viewportOffset: CGPoint
    public let scaleMode: VideoScaleMode
    public let originMode: CoordinateOriginMode
    public let zoomTransform: VideoViewportTransform

    public init(
        containerSize: CGSize,
        videoSize: CGSize,
        viewportOffset: CGPoint = .zero,
        scaleMode: VideoScaleMode = .aspectFit,
        originMode: CoordinateOriginMode = .topLeft,
        zoomTransform: VideoViewportTransform = .identity
    ) {
        self.containerSize = containerSize
        self.videoSize = videoSize
        self.viewportOffset = viewportOffset
        self.scaleMode = scaleMode
        self.originMode = originMode
        self.zoomTransform = zoomTransform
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
    private var cachedBaseVideoRect: CGRect
    private var cachedVideoRect: CGRect

    public init(layout: VideoViewportLayout = VideoViewportLayout(containerSize: .zero, videoSize: .zero)) {
        let baseRect = Self.computeVideoDisplayRect(for: layout)
        let clampedZoom = layout.zoomTransform.clamped(baseVideoRect: baseRect, containerSize: layout.containerSize)
        let normalizedLayout = VideoViewportLayout(
            containerSize: layout.containerSize,
            videoSize: layout.videoSize,
            viewportOffset: layout.viewportOffset,
            scaleMode: layout.scaleMode,
            originMode: layout.originMode,
            zoomTransform: clampedZoom
        )
        self.layout = normalizedLayout
        self.cachedBaseVideoRect = baseRect
        self.cachedVideoRect = Self.applyTransform(clampedZoom, to: baseRect)
    }

    public func updateLayout(_ newLayout: VideoViewportLayout) {
        let baseRect = Self.computeVideoDisplayRect(for: newLayout)
        let clampedZoom = newLayout.zoomTransform.clamped(baseVideoRect: baseRect, containerSize: newLayout.containerSize)
        let normalized = VideoViewportLayout(
            containerSize: newLayout.containerSize,
            videoSize: newLayout.videoSize,
            viewportOffset: newLayout.viewportOffset,
            scaleMode: newLayout.scaleMode,
            originMode: newLayout.originMode,
            zoomTransform: clampedZoom
        )
        let effectiveRect = Self.applyTransform(clampedZoom, to: baseRect)
        lock.lock()
        layout = normalized
        cachedBaseVideoRect = baseRect
        cachedVideoRect = effectiveRect
        lock.unlock()
    }

    public func updateContainerSize(
        _ containerSize: CGSize,
        viewportOffset: CGPoint? = nil,
        originMode: CoordinateOriginMode? = nil
    ) {
        lock.lock()
        let sizeChanged = containerSize != layout.containerSize
        let nextZoom: VideoViewportTransform = sizeChanged ? .identity : layout.zoomTransform
        let provisional = VideoViewportLayout(
            containerSize: containerSize,
            videoSize: layout.videoSize,
            viewportOffset: viewportOffset ?? layout.viewportOffset,
            scaleMode: layout.scaleMode,
            originMode: originMode ?? layout.originMode,
            zoomTransform: nextZoom
        )
        let baseRect = Self.computeVideoDisplayRect(for: provisional)
        let clampedZoom = nextZoom.clamped(baseVideoRect: baseRect, containerSize: containerSize)
        let updated = VideoViewportLayout(
            containerSize: containerSize,
            videoSize: provisional.videoSize,
            viewportOffset: provisional.viewportOffset,
            scaleMode: provisional.scaleMode,
            originMode: provisional.originMode,
            zoomTransform: clampedZoom
        )
        layout = updated
        cachedBaseVideoRect = baseRect
        cachedVideoRect = Self.applyTransform(clampedZoom, to: baseRect)
        lock.unlock()
    }

    public func updateVideoSize(_ videoSize: CGSize) {
        lock.lock()
        let provisional = VideoViewportLayout(
            containerSize: layout.containerSize,
            videoSize: videoSize,
            viewportOffset: layout.viewportOffset,
            scaleMode: layout.scaleMode,
            originMode: layout.originMode,
            zoomTransform: layout.zoomTransform
        )
        let baseRect = Self.computeVideoDisplayRect(for: provisional)
        let clampedZoom = layout.zoomTransform.clamped(baseVideoRect: baseRect, containerSize: layout.containerSize)
        let updated = VideoViewportLayout(
            containerSize: provisional.containerSize,
            videoSize: provisional.videoSize,
            viewportOffset: provisional.viewportOffset,
            scaleMode: provisional.scaleMode,
            originMode: provisional.originMode,
            zoomTransform: clampedZoom
        )
        layout = updated
        cachedBaseVideoRect = baseRect
        cachedVideoRect = Self.applyTransform(clampedZoom, to: baseRect)
        lock.unlock()
    }

    @discardableResult
    public func updateZoomTransform(
        _ transform: VideoViewportTransform,
        maxScale: CGFloat = VideoViewportTransform.defaultMaxScale
    ) -> VideoViewportTransform {
        lock.lock()
        defer { lock.unlock() }
        let clamped = transform.clamped(
            baseVideoRect: cachedBaseVideoRect,
            containerSize: layout.containerSize,
            maxScale: maxScale
        )
        layout = VideoViewportLayout(
            containerSize: layout.containerSize,
            videoSize: layout.videoSize,
            viewportOffset: layout.viewportOffset,
            scaleMode: layout.scaleMode,
            originMode: layout.originMode,
            zoomTransform: clamped
        )
        cachedVideoRect = Self.applyTransform(clamped, to: cachedBaseVideoRect)
        return clamped
    }

    @discardableResult
    public func applyPinch(
        from: CGPoint,
        to: CGPoint,
        scaleFactor: CGFloat,
        maxScale: CGFloat = VideoViewportTransform.defaultMaxScale
    ) -> VideoViewportTransform {
        lock.lock()
        defer { lock.unlock() }
        let next = layout.zoomTransform.applyingPinch(
            from: from,
            to: to,
            scaleFactor: scaleFactor,
            baseVideoRect: cachedBaseVideoRect,
            containerSize: layout.containerSize,
            maxScale: maxScale
        )
        layout = VideoViewportLayout(
            containerSize: layout.containerSize,
            videoSize: layout.videoSize,
            viewportOffset: layout.viewportOffset,
            scaleMode: layout.scaleMode,
            originMode: layout.originMode,
            zoomTransform: next
        )
        cachedVideoRect = Self.applyTransform(next, to: cachedBaseVideoRect)
        return next
    }

    @discardableResult
    public func resetZoom() -> VideoViewportTransform {
        updateZoomTransform(.identity)
    }

    public var currentLayout: VideoViewportLayout {
        lock.lock()
        defer { lock.unlock() }
        return layout
    }

    /// Unzoomed video rectangle inside the container (top-left coordinate space).
    public var baseVideoDisplayRect: CGRect {
        lock.lock()
        defer { lock.unlock() }
        return cachedBaseVideoRect
    }

    /// Effective rendered video rectangle inside the container (top-left coordinate space),
    /// including any active client-side pinch-zoom and pan transform.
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
        let withinContainer = !current.zoomTransform.isZoomed || (
            localX >= 0.0 && localX <= current.containerSize.width &&
            localY >= 0.0 && localY <= current.containerSize.height
        )
        let inside = withinContainer && rawNormX >= 0.0 && rawNormX <= 1.0 && rawNormY >= 0.0 && rawNormY <= 1.0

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

    private static func applyTransform(_ transform: VideoViewportTransform, to baseRect: CGRect) -> CGRect {
        guard baseRect.width > 0, baseRect.height > 0 else { return .zero }
        guard transform.isZoomed else { return baseRect }
        return CGRect(
            x: baseRect.origin.x + transform.translation.x,
            y: baseRect.origin.y + transform.translation.y,
            width: baseRect.width * transform.scale,
            height: baseRect.height * transform.scale
        )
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
