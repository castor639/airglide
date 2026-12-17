import AppKit
import CoreGraphics
import Foundation

enum MarkState: Equatable, Sendable {
    case idle
    case listening
    case working
    case review
    case retrying
    case speaking
    case error

    var angularVelocity: Double {
        switch self {
        case .idle: return 1.85
        case .listening: return 2.40
        case .working: return 5.20
        case .review: return 1.15
        case .retrying: return 3.35
        case .speaking: return 2.85
        case .error: return 0.0
        }
    }

    var targetActivity: Double {
        switch self {
        case .idle: return 0.0
        case .listening: return 0.22
        case .working: return 1.0
        case .review: return 0.42
        case .retrying: return 0.68
        case .speaking: return 0.35
        case .error: return 0.0
        }
    }

    var reduceMotionActivity: Double {
        switch self {
        case .idle, .error: return 0.0
        case .listening, .speaking: return 0.18
        case .review: return 0.35
        case .working, .retrying: return 0.65
        }
    }
}

struct FramePacingMetrics: Equatable, Sendable {
    private(set) var frames: Int = 0
    private(set) var droppedFrames: Int = 0
    private(set) var maxDelta: Double = 0
    private(set) var totalDelta: Double = 0

    // Threshold slightly above 45 fps (22.2 ms) to detect perceptible stalls.
    static let dropThreshold: Double = 1.0 / 45.0

    var averageDelta: Double {
        frames > 0 ? totalDelta / Double(frames) : 0
    }

    mutating func record(delta: Double) {
        guard delta > 0 else { return }
        frames += 1
        totalDelta += delta
        if delta > maxDelta { maxDelta = delta }
        if delta > Self.dropThreshold { droppedFrames += 1 }
    }
}

struct MarkClock: Equatable, Sendable {
    static let maxStep: Double = 0.05

    private(set) var phase: Double = 0
    private(set) var smoothedLevel: Double = 0
    private(set) var smoothedActivity: Double = 0
    private(set) var lastTimestamp: Date?
    private(set) var metrics = FramePacingMetrics()

    init(initialPhase: Double = 0) {
        self.phase = initialPhase
    }

    mutating func advance(to date: Date, state: MarkState, rawLevel: Double, reduceMotion: Bool) {
        let clampedLevel = min(1, max(0, rawLevel))
        guard !reduceMotion else {
            lastTimestamp = date
            smoothedLevel = 0
            smoothedActivity = state.reduceMotionActivity
            return
        }
        guard let previous = lastTimestamp else {
            lastTimestamp = date
            smoothedLevel = clampedLevel
            smoothedActivity = state.targetActivity
            return
        }
        let rawDelta = max(0, date.timeIntervalSince(previous))
        lastTimestamp = date
        guard rawDelta > 0 else { return }

        metrics.record(delta: rawDelta)
        let dt = min(rawDelta, Self.maxStep)
        phase += dt * state.angularVelocity

        let levelAlpha = 1 - exp(-dt / 0.08)
        let activityAlpha = 1 - exp(-dt / 0.18)
        smoothedLevel += (clampedLevel - smoothedLevel) * levelAlpha
        smoothedActivity += (state.targetActivity - smoothedActivity) * activityAlpha
    }
}

struct StatusPresentation: Equatable, Sendable {
    let state: MarkState
    let caption: String
    let showBadge: Bool
    let showStop: Bool
    let showDismiss: Bool
    let showReview: Bool
    let reviewHeading: String?
    let reviewTarget: String?
    /// What waits on a running assistant. It shows on a line of its own under the caption,
    /// so a caption that wraps never hides it.
    let queue: String?
    /// The words of the last spoken request, on a line of their own under the caption while the caption
    /// does not show them, so the user can tell a mishearing from a mistake.
    let heard: String?

    /// The queue line's font size: smaller than the caption's, so the line fits the widest badge.
    static let queueFontSize: CGFloat = 12

    static func resolve(
        workerTitle: String,
        workerProgress: String,
        workerRunning: Bool,
        workerCancelled: Bool = false,
        workerError: String?,
        workerQueue: String? = nil,
        sessionStatus: String,
        selected: Bool,
        team: Bool,
        folded: Bool,
        pending: Action?,
        listening: Bool,
        speaking: Bool,
        synthesizing: Bool,
        previewing: Bool,
        heard: String = ""
    ) -> StatusPresentation {
        let busy = workerRunning || (selected && (previewing || synthesizing))
        let active = busy || (selected && (listening || speaking))
        let trimmedStatus = sessionStatus.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedProgress = workerProgress.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedTitle = workerTitle.trimmingCharacters(in: .whitespacesAndNewlines)

        if let pending {
            let heading = pending.action == .click ? (pending.message ?? pending.label) : pending.label
            let target: String?
            if let x = pending.x, let y = pending.y {
                target = "Target \(Int(x * 100))% across · \(Int(y * 100))% down"
            } else {
                target = nil
            }
            return StatusPresentation(
                state: .review,
                caption: heading,
                showBadge: true,
                showStop: true,
                showDismiss: false,
                showReview: true,
                reviewHeading: heading,
                reviewTarget: target,
                queue: nil,
                heard: nil
            )
        }

        if let workerError, !workerError.isEmpty {
            return StatusPresentation(
                state: .error,
                caption: workerError,
                showBadge: true,
                showStop: false,
                showDismiss: true,
                showReview: false,
                reviewHeading: nil,
                reviewTarget: nil,
                queue: nil,
                heard: selected ? Self.heardLine(heard, caption: workerError) : nil
            )
        }

        let taskCaption = formatTaskCaption(progress: trimmedProgress, title: trimmedTitle)
        let showCancellation = workerCancelled && !active && !trimmedProgress.isEmpty

        let caption: String
        let state: MarkState
        // What waits shows while the assistant runs, under its task or under a status such as a hearing check.
        let queue = workerRunning ? workerQueue : nil
        if selected && !trimmedStatus.isEmpty {
            caption = trimmedStatus
            state = inferState(from: trimmedStatus, busy: busy, listening: listening, speaking: speaking)
        } else if workerRunning {
            caption = taskCaption ?? "Working"
            state = .working
        } else if showCancellation {
            caption = taskCaption ?? trimmedProgress
            state = .idle
        } else if selected && speaking {
            caption = "Speaking"
            state = .speaking
        } else if selected && synthesizing {
            caption = "Working"
            state = .working
        } else if busy {
            caption = taskCaption ?? "Working"
            state = .working
        } else if selected && listening {
            caption = "Listening"
            state = .listening
        } else {
            caption = "Listening"
            state = .idle
        }

        let hasTaskProgress = workerRunning && taskCaption != nil
        let heardWords = selected ? Self.heardLine(heard, caption: caption) : nil
        let showBadge = (selected && !trimmedStatus.isEmpty)
            || showCancellation
            || (folded && active)
            || (!folded && hasTaskProgress)
            || heardWords != nil
        let showStop = active && (folded || workerRunning)
        let showDismiss = !active && showBadge

        return StatusPresentation(
            state: state,
            caption: caption,
            showBadge: showBadge,
            showStop: showStop,
            showDismiss: showDismiss,
            showReview: false,
            reviewHeading: nil,
            reviewTarget: nil,
            queue: queue,
            heard: heardWords
        )
    }

    /// "Heard · <words>" for the last spoken request, or nil when there is none or the caption shows its words.
    static func heardLine(_ heard: String, caption: String) -> String? {
        let words = TaskCompleteness.words(heard)
        guard !words.isEmpty else { return nil }
        let shown = " " + TaskCompleteness.words(caption).joined(separator: " ") + " "
        guard !shown.contains(" " + words.joined(separator: " ") + " ") else { return nil }
        return "Heard · " + heard.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    static func formatTaskCaption(progress: String, title: String) -> String? {
        switch (progress.isEmpty, title.isEmpty) {
        case (true, true): return nil
        case (false, true): return progress
        case (true, false): return title
        case (false, false):
            if progress.caseInsensitiveCompare(title) == .orderedSame { return title }
            return "\(progress) · \(title)"
        }
    }

    private static func inferState(from status: String, busy: Bool, listening: Bool, speaking: Bool) -> MarkState {
        let lower = status.lowercased()
        if lower.contains("reconnect") || lower.contains("slow connection") || lower.contains("retry") {
            return .retrying
        }
        if busy { return .working }
        if speaking { return .speaking }
        if listening { return .listening }
        return .idle
    }
}

enum PanelDock: Equatable, Codable, Sendable {
    case topCenter
    case topLeft
    case topRight
    case custom(xRatio: Double, yRatio: Double)
}

enum PanelPlacement {
    static func anchor(
        for dock: PanelDock,
        in visibleFrame: CGRect,
        panelWidth: CGFloat = 90,
        margin: CGFloat = 14,
        topInset: CGFloat = 2
    ) -> CGPoint {
        let halfWidth = min(panelWidth / 2, visibleFrame.width / 2)
        let minX = visibleFrame.minX + halfWidth + margin
        let maxX = visibleFrame.maxX - halfWidth - margin
        let topY = visibleFrame.maxY - topInset

        let clampedMinX = min(minX, visibleFrame.midX)
        let clampedMaxX = max(maxX, visibleFrame.midX)

        switch dock {
        case .topCenter:
            return CGPoint(x: visibleFrame.midX.rounded(), y: topY.rounded())
        case .topLeft:
            return CGPoint(x: clampedMinX.rounded(), y: topY.rounded())
        case .topRight:
            return CGPoint(x: clampedMaxX.rounded(), y: topY.rounded())
        case .custom(let xRatio, let yRatio):
            let rx = min(1, max(0, xRatio))
            let ry = min(1, max(0, yRatio))
            let x = clampedMinX + (clampedMaxX - clampedMinX) * rx
            let minY = visibleFrame.minY + min(90, visibleFrame.height)
            let y = minY + (topY - minY) * ry
            return CGPoint(x: x.rounded(), y: y.rounded())
        }
    }

    /// Converts a SwiftUI drag translation (+x right, +y down) from `startAnchor`
    /// into a clamped AppKit top-center anchor (+x right, +y up) and snapped `PanelDock`.
    static func dragged(
        from startAnchor: CGPoint,
        translation: CGSize,
        in visibleFrame: CGRect,
        panelWidth: CGFloat = 90,
        panelHeight: CGFloat = 90,
        margin: CGFloat = 14,
        topInset: CGFloat = 2,
        snapThreshold: CGFloat = 44
    ) -> (anchor: CGPoint, dock: PanelDock) {
        let halfWidth = min(panelWidth / 2, visibleFrame.width / 2)
        let minX = min(visibleFrame.minX + halfWidth + margin, visibleFrame.midX)
        let maxX = max(visibleFrame.maxX - halfWidth - margin, visibleFrame.midX)
        let topY = visibleFrame.maxY - topInset
        let minY = min(visibleFrame.minY + max(panelHeight, 62), topY)

        // SwiftUI translation.height is downward (+y down); AppKit window coordinates are +y up.
        let rawX = startAnchor.x + translation.width
        let rawY = startAnchor.y - translation.height

        let clampedX = min(maxX, max(minX, rawX))
        let clampedY = min(topY, max(minY, rawY))

        if abs(topY - clampedY) <= snapThreshold {
            if abs(clampedX - minX) <= snapThreshold {
                return (CGPoint(x: minX.rounded(), y: topY.rounded()), .topLeft)
            }
            if abs(clampedX - maxX) <= snapThreshold {
                return (CGPoint(x: maxX.rounded(), y: topY.rounded()), .topRight)
            }
            if abs(clampedX - visibleFrame.midX) <= snapThreshold {
                return (CGPoint(x: visibleFrame.midX.rounded(), y: topY.rounded()), .topCenter)
            }
        }

        let xSpan = max(1, maxX - minX)
        let ySpan = max(1, topY - minY)
        let xRatio = Double((clampedX - minX) / xSpan)
        let yRatio = Double((clampedY - minY) / ySpan)
        return (CGPoint(x: clampedX.rounded(), y: clampedY.rounded()), .custom(xRatio: xRatio, yRatio: yRatio))
    }

    /// A drag between two AppKit screen points (+y up) as a SwiftUI translation (+y down).
    static func screenTranslation(from start: CGPoint, to end: CGPoint) -> CGSize {
        let width = end.x - start.x
        let height = start.y - end.y
        return CGSize(width: width.isFinite ? width : 0, height: height.isFinite ? height : 0)
    }

    /// The panel frame hanging from its top-center anchor, whole on the pixel grid.
    static func panelFrame(anchor: CGPoint, size: CGSize, scale: CGFloat) -> CGRect {
        let pixel = scale.isFinite && scale >= 1 ? scale : 1
        func align(_ value: CGFloat) -> CGFloat { value.isFinite ? (value * pixel).rounded() / pixel : 0 }
        let width = align(max(1, size.width))
        let height = align(max(1, size.height))
        return CGRect(x: align(anchor.x - width / 2), y: align(anchor.y - height), width: width, height: height)
    }

    static func cursorHome(for anchor: CGPoint, in screenFrame: CGRect) -> CGPoint {
        CGPoint(x: anchor.x - screenFrame.minX + 31, y: screenFrame.maxY - anchor.y + 49)
    }
}

struct ControlActions {
    /// Called with SwiftUI drag translation (+x right, +y down) and whether the gesture ended.
    var onDrag: ((CGSize, Bool) -> Void)?
    /// Resets the panel anchor back to top-center.
    var onResetPosition: (() -> Void)?
    /// Minimizes or hides the floating mark without altering active mic or task state.
    var onMinimize: (() -> Void)?
    /// Conditional feedback hook (SD-04). When nil, Send Feedback is omitted from the menu.
    var onSendFeedback: (() -> Void)?
    /// Quits the application. Defaults to `NSApp.terminate(nil)` when invoked if nil.
    var onQuit: (() -> Void)?
    /// Optional review denial hook. Falls back to stopping the active worker/session when nil.
    var onDenyReview: (() -> Void)?
    /// Current panel dock position, used to show Reset Position when moved off top-center.
    var dock: PanelDock = .topCenter

    init(
        onDrag: ((CGSize, Bool) -> Void)? = nil,
        onResetPosition: (() -> Void)? = nil,
        onMinimize: (() -> Void)? = nil,
        onSendFeedback: (() -> Void)? = nil,
        onQuit: (() -> Void)? = nil,
        onDenyReview: (() -> Void)? = nil,
        dock: PanelDock = .topCenter
    ) {
        self.onDrag = onDrag
        self.onResetPosition = onResetPosition
        self.onMinimize = onMinimize
        self.onSendFeedback = onSendFeedback
        self.onQuit = onQuit
        self.onDenyReview = onDenyReview
        self.dock = dock
    }
}

struct CalloutLayout: Equatable, Sendable {
    let noteCenter: CGPoint
    let arrowStart: CGPoint
    let arrowTip: CGPoint
    let arrowControl: CGPoint
}

enum FlightGeometry {
    static func calloutLayout(
        for point: CGPoint,
        in bounds: CGSize,
        noteSize: CGSize = CGSize(width: 268, height: 84),
        edgePadding: CGFloat = 16
    ) -> CalloutLayout {
        let width = max(1, bounds.width)
        let height = max(1, bounds.height)
        let dx: CGFloat = point.x < width / 2 ? 1 : -1
        let dy: CGFloat = point.y < height / 2 ? 1 : -1
        let offsetY: CGFloat = point.y < 140 ? 188 : 110

        let halfW = noteSize.width / 2 + edgePadding
        let halfH = noteSize.height / 2 + edgePadding
        let clampedX = min(max(halfW, width - halfW), max(halfW, point.x + dx * 190))
        let clampedY = min(max(halfH, height - halfH), max(halfH, point.y + dy * offsetY))

        let tip = CGPoint(
            x: min(width - 8, max(8, point.x + dx * 23)),
            y: min(height - 8, max(8, point.y + dy * 22))
        )
        let start = CGPoint(
            x: min(width - 12, max(12, point.x + dx * 85)),
            y: clampedY
        )
        let control = CGPoint(
            x: min(width - 8, max(8, tip.x + dx * 34)),
            y: min(height - 8, max(8, tip.y + dy * 34))
        )
        return CalloutLayout(noteCenter: CGPoint(x: clampedX, y: clampedY),
                             arrowStart: start,
                             arrowTip: tip,
                             arrowControl: control)
    }
}
