import AppKit
import ScreenCaptureKit

enum MouseButton: String, Codable, Equatable, Sendable {
    case left, right, center

    var cgButton: CGMouseButton {
        switch self {
        case .left: return .left
        case .right: return .right
        case .center: return .center
        }
    }

    var downType: CGEventType {
        switch self {
        case .left: return .leftMouseDown
        case .right: return .rightMouseDown
        case .center: return .otherMouseDown
        }
    }

    var upType: CGEventType {
        switch self {
        case .left: return .leftMouseUp
        case .right: return .rightMouseUp
        case .center: return .otherMouseUp
        }
    }

    var dragType: CGEventType {
        switch self {
        case .left: return .leftMouseDragged
        case .right: return .rightMouseDragged
        case .center: return .otherMouseDragged
        }
    }
}

struct KeyModifiers: OptionSet, Hashable, Sendable {
    let rawValue: UInt8

    static let command = KeyModifiers(rawValue: 1 << 0)
    static let shift = KeyModifiers(rawValue: 1 << 1)
    static let option = KeyModifiers(rawValue: 1 << 2)
    static let control = KeyModifiers(rawValue: 1 << 3)

    var cgEventFlags: CGEventFlags {
        var flags: CGEventFlags = []
        if contains(.command) { flags.insert(.maskCommand) }
        if contains(.shift) { flags.insert(.maskShift) }
        if contains(.option) { flags.insert(.maskAlternate) }
        if contains(.control) { flags.insert(.maskControl) }
        return flags
    }
}

extension KeyShortcut {
    /// The modifier keys held while the key is pressed.
    var modifiers: KeyModifiers {
        var held: KeyModifiers = []
        if command { held.insert(.command) }
        if shift { held.insert(.shift) }
        if control { held.insert(.control) }
        return held
    }

    var input: DesktopInput { .key(name: key, modifiers: modifiers) }
}

enum DesktopKeyCode {
    private static let table: [String: CGKeyCode] = [
        "return": 36, "enter": 76, "tab": 48, "space": 49,
        "delete": 51, "backspace": 51, "forwarddelete": 117,
        "escape": 53, "esc": 53,
        "left": 123, "right": 124, "down": 125, "up": 126,
        "home": 115, "end": 119, "pageup": 116, "pagedown": 121,
        "f1": 122, "f2": 120, "f3": 99, "f4": 118, "f5": 96, "f6": 97,
        "f7": 98, "f8": 100, "f9": 101, "f10": 109, "f11": 103, "f12": 111,
        "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7,
        "c": 8, "v": 9, "b": 11, "q": 12, "w": 13, "e": 14, "r": 15,
        "y": 16, "t": 17, "1": 18, "2": 19, "3": 20, "4": 21, "6": 22,
        "5": 23, "equal": 24, "9": 25, "7": 26, "minus": 27, "8": 28,
        "0": 29, "rightbracket": 30, "o": 31, "u": 32, "leftbracket": 33,
        "i": 34, "p": 35, "l": 37, "j": 38, "quote": 39, "k": 40,
        "semicolon": 41, "backslash": 42, "comma": 43, "slash": 44,
        "n": 45, "m": 46, "period": 47, "grave": 50
    ]

    static func code(for name: String) -> CGKeyCode? {
        table[name.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()]
    }
}

enum DesktopInput: Equatable, Sendable {
    case move(to: CGPoint, steps: Int = 1)
    case click(at: CGPoint, button: MouseButton = .left, clicks: Int = 1, modifiers: KeyModifiers = [])
    case scroll(at: CGPoint, deltaY: Int, deltaX: Int = 0, steps: Int = 1)
    case drag(path: [CGPoint], button: MouseButton = .left, stepInterval: Duration = .milliseconds(8))
    case key(name: String, modifiers: KeyModifiers = [], repeatCount: Int = 1)
    case keyHold(name: String, modifiers: KeyModifiers = [], duration: Duration)
    case type(text: String)

    init(action step: Action) throws {
        let valid = try step.validated()
        guard valid.control == nil else {
            throw UserIssue("Choose a control from the current window.")
        }
        switch valid.action {
        case .click:
            guard let x = valid.x, let y = valid.y else {
                throw UserIssue("Invalid action from model. Try again.")
            }
            self = .click(at: CGPoint(x: x, y: y))
        case .scroll:
            guard let x = valid.x, let y = valid.y, let pixels = valid.pixels else {
                throw UserIssue("Invalid action from model. Try again.")
            }
            self = .scroll(at: CGPoint(x: x, y: y), deltaY: pixels)
        case .key:
            guard let name = valid.text else {
                throw UserIssue("Invalid action from model. Try again.")
            }
            self = KeyShortcut.named(name)?.input ?? .key(name: name)
        case .type:
            guard let text = valid.text else {
                throw UserIssue("Invalid action from model. Try again.")
            }
            self = .type(text: text)
        case .point:
            guard let x = valid.x, let y = valid.y else {
                throw UserIssue("Invalid action from model. Try again.")
            }
            self = .move(to: CGPoint(x: x, y: y))
        default:
            throw UserIssue("Action \(valid.action.rawValue) does not perform desktop input.")
        }
    }

    var isConsequential: Bool {
        if case .move = self { return false }
        return true
    }

    var focusPoint: CGPoint? {
        switch self {
        case .move(let point, _), .click(let point, _, _, _), .scroll(let point, _, _, _):
            return point
        case .drag(let path, _, _):
            return path.last
        case .key, .keyHold, .type:
            return nil
        }
    }

    func validated() throws -> DesktopInput {
        let malformed = UserIssue("Invalid desktop input. Check coordinates and parameters.")
        func validPoint(_ p: CGPoint) -> Bool {
            p.x.isFinite && p.y.isFinite && (0...1).contains(p.x) && (0...1).contains(p.y)
        }
        switch self {
        case .move(let point, let steps):
            guard validPoint(point), (1...64).contains(steps) else { throw malformed }
        case .click(let point, _, let clicks, _):
            guard validPoint(point), (1...3).contains(clicks) else { throw malformed }
        case .scroll(let point, let deltaY, let deltaX, let steps):
            guard validPoint(point), (1...32).contains(steps),
                  (-2400...2400).contains(deltaY), (-2400...2400).contains(deltaX),
                  deltaY != 0 || deltaX != 0 else { throw malformed }
        case .drag(let path, _, let interval):
            guard (2...64).contains(path.count), path.allSatisfy(validPoint),
                  interval >= .zero, interval <= .milliseconds(250) else { throw malformed }
        case .key(let name, _, let repeatCount):
            guard DesktopKeyCode.code(for: name) != nil, (1...20).contains(repeatCount) else { throw malformed }
        case .keyHold(let name, _, let duration):
            guard DesktopKeyCode.code(for: name) != nil,
                  duration >= .milliseconds(10), duration <= .seconds(2) else { throw malformed }
        case .type(let text):
            guard !text.isEmpty, text.utf16.count <= 240,
                  text.rangeOfCharacter(from: .controlCharacters) == nil else { throw malformed }
        }
        return self
    }
}

struct PixelDiff: Equatable, Sendable {
    let totalPixels: Int
    let changedPixels: Int
    let ratio: Double
    let regionChangedPixels: Int?
    let regionTotalPixels: Int?
    let regionRatio: Double?

    static let empty = PixelDiff(
        totalPixels: 0,
        changedPixels: 0,
        ratio: 0,
        regionChangedPixels: nil,
        regionTotalPixels: nil,
        regionRatio: nil
    )

    static func compute(
        before: [UInt8],
        after: [UInt8],
        width: Int = 128,
        height: Int = 80,
        threshold: Int = 12,
        region: CGRect? = nil
    ) -> PixelDiff {
        guard !before.isEmpty, before.count == after.count else { return .empty }
        var changed = 0
        for index in 0..<before.count {
            if abs(Int(before[index]) - Int(after[index])) > threshold {
                changed += 1
            }
        }
        let ratio = Double(changed) / Double(before.count)

        var regionChanged: Int?
        var regionTotal: Int?
        var regionRatio: Double?
        if let region, width > 0, height > 0, before.count == width * height {
            let clampedX0 = max(0, min(width - 1, Int(floor(region.minX * Double(width)))))
            let clampedY0 = max(0, min(height - 1, Int(floor(region.minY * Double(height)))))
            let clampedX1 = max(clampedX0 + 1, min(width, Int(ceil(region.maxX * Double(width)))))
            let clampedY1 = max(clampedY0 + 1, min(height, Int(ceil(region.maxY * Double(height)))))
            var rChanged = 0
            var rTotal = 0
            for y in clampedY0..<clampedY1 {
                let rowOffset = y * width
                for x in clampedX0..<clampedX1 {
                    let idx = rowOffset + x
                    rTotal += 1
                    if abs(Int(before[idx]) - Int(after[idx])) > threshold {
                        rChanged += 1
                    }
                }
            }
            if rTotal > 0 {
                regionChanged = rChanged
                regionTotal = rTotal
                regionRatio = Double(rChanged) / Double(rTotal)
            }
        }

        return PixelDiff(
            totalPixels: before.count,
            changedPixels: changed,
            ratio: ratio,
            regionChangedPixels: regionChanged,
            regionTotalPixels: regionTotal,
            regionRatio: regionRatio
        )
    }
}

enum ObservationOutcome: String, Equatable, Sendable {
    case changed
    case windowClosed
    case frontAppChanged
    case stalled
    case humanTakeover
}

struct ObservationPolicy: Equatable, Sendable {
    var timeout: Duration
    var pollInterval: Duration
    var pixelThreshold: Int
    var minChangedFraction: Double
    var focusRegion: CGRect?
    var minRegionChangedFraction: Double
    var expectWindowDisappearance: Bool
    var targetWindowID: CGWindowID?

    static let `default` = ObservationPolicy(
        timeout: .milliseconds(600),
        pollInterval: .milliseconds(40),
        pixelThreshold: 12,
        minChangedFraction: 0.005,
        focusRegion: nil,
        minRegionChangedFraction: 0.02,
        expectWindowDisappearance: false,
        targetWindowID: nil
    )

    static let fast = ObservationPolicy(
        timeout: .milliseconds(250),
        pollInterval: .milliseconds(25),
        pixelThreshold: 12,
        minChangedFraction: 0.004,
        focusRegion: nil,
        minRegionChangedFraction: 0.02,
        expectWindowDisappearance: false,
        targetWindowID: nil
    )

    static func windowClose(
        windowID: CGWindowID? = nil,
        timeout: Duration = .seconds(2),
        pollInterval: Duration = .milliseconds(40)
    ) -> ObservationPolicy {
        ObservationPolicy(
            timeout: timeout,
            pollInterval: pollInterval,
            pixelThreshold: 12,
            minChangedFraction: 0.005,
            focusRegion: nil,
            minRegionChangedFraction: 0.02,
            expectWindowDisappearance: true,
            targetWindowID: windowID
        )
    }

    /// Whether a difference counts as a change: enough of the whole screen, or enough of the region around the target.
    func counts(_ diff: PixelDiff) -> Bool {
        diff.ratio >= minChangedFraction || (diff.regionRatio ?? 0) >= minRegionChangedFraction
    }

    func focused(around normalizedPoint: CGPoint?, radius: Double = 0.08) -> ObservationPolicy {
        guard focusRegion == nil, let point = normalizedPoint else { return self }
        var copy = self
        let minX = max(0, point.x - radius)
        let minY = max(0, point.y - radius)
        let maxX = min(1, point.x + radius)
        let maxY = min(1, point.y + radius)
        copy.focusRegion = CGRect(x: minX, y: minY, width: max(0.01, maxX - minX), height: max(0.01, maxY - minY))
        return copy
    }
}

/// When a request may end right after the action its model marked as the last one, with that action's message and
/// no further look at the screen. Airglide's own check after the action has to confirm the action took effect.
/// Short of that, the model looks at the screen again, as it does after every other action.
enum LastStep {
    /// `--last-step`: offers the mark and honours it. Without it the sentence is never sent and a mark is ignored.
    static let offered = CommandLine.arguments.contains("--last-step")

    /// The sentence that offers the mark, in the instruction for a model that sees the screen and may act.
    /// A model working from the control list alone is not offered it: without a screenshot nothing can confirm it.
    static let instruction = #"Add "last":true to an action only when that one action completes the request and its message already tells the user the result."#

    /// What Airglide saw of a marked action.
    enum Check: Equatable {
        /// The screen held still until the action and then changed, in the same app, with no new window.
        case confirmed
        /// Nothing changed, or something changed that the action may not have done.
        case unconfirmed
    }

    /// Whether the mark can count, before the action runs: only on a click, typing or a key that carries a message
    /// for the user, never on a step asked for again, and never on the first action of a request that asks for more
    /// than one thing. A scroll never ends a request this way, because a page that moved says nothing about whether
    /// it moved far enough. Switching apps is a step of its own and never ends one.
    static func applies(to proposed: Action, request: String, actionsBefore: Int, retried: Bool,
                        enabled: Bool = offered) -> Bool {
        guard enabled, proposed.last?.isSet == true, !retried, [.click, .type, .key].contains(proposed.action),
              let message = proposed.message, !message.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        else { return false }
        return actionsBefore > 0 || !asksForSeveralThings(request)
    }

    /// True when the request has more than one part, split where "open Safari and search for weather" is split.
    static func asksForSeveralThings(_ request: String) -> Bool {
        AppPromptParser.stepMarkers.contains { request.range(of: $0, options: .caseInsensitive) != nil }
    }

    /// The check after a marked action ran.
    /// - Parameters:
    ///   - seen: the thumbnail of the screenshot the model chose the action from.
    ///   - before: the thumbnail taken just before the action.
    ///   - after: the last thumbnail the observation after the action took, with that observation's outcome.
    ///   - policy: the observation's own rule for what counts as a change.
    ///   - workspace: the front app and the windows just before the action and after the observation.
    static func check(seen: [UInt8], before: [UInt8], after: [UInt8], outcome: ObservationOutcome,
                      policy: ObservationPolicy, workspace: (before: Workspace, after: Workspace)) -> Check {
        guard outcome == .changed, !seen.isEmpty, seen.count == before.count, before.count == after.count else {
            return .unconfirmed
        }
        func changed(_ from: [UInt8], _ to: [UInt8]) -> Bool {
            policy.counts(PixelDiff.compute(before: from, after: to, threshold: policy.pixelThreshold, region: policy.focusRegion))
        }
        // A screen that moved by itself before the action could have made the change as well.
        guard !changed(seen, before), changed(before, after) else { return .unconfirmed }
        // Another app in front, or a new window such as a dialog asking to confirm, can mean the request is not done.
        let front = workspace.before.front
        func windows(_ state: Workspace) -> Set<CGWindowID> {
            Set(state.windows.filter { $0.pid == front }.map(\.id))
        }
        guard workspace.after.front == front, windows(workspace.after).isSubset(of: windows(workspace.before)) else {
            return .unconfirmed
        }
        return .confirmed
    }

    /// The reply that ends the request: the marked action's own message and style.
    static func reply(to step: Action) -> Action {
        Action(action: .done, message: step.message, style: step.style)
    }
}

struct DesktopObservation: Equatable, Sendable {
    let outcome: ObservationOutcome
    let changed: Bool
    let pixelDiff: PixelDiff
    let frontPID: pid_t
    let targetWindowPresent: Bool
    let elapsed: Duration
    let samples: Int
    let pixels: [UInt8]
    let jpeg: Data?
    let takeover: HumanTakeoverEvent?
}

enum HumanTakeoverKind: String, Equatable, Sendable {
    case explicitUserTakeover
    case pointerMoved
    case hardwareInput
    case frontAppSwitched
}

struct HumanTakeoverEvent: Equatable, Sendable {
    let kind: HumanTakeoverKind
    let detectedAt: ContinuousClock.Instant
    let detail: String
}

protocol HumanInputProbe: Sendable {
    @MainActor func currentPointerLocation() -> CGPoint?
    @MainActor func secondsSinceLastHardwareInput() -> Double?
    /// Whether Return or keypad Enter, the keys that send a typed request, is down now.
    @MainActor func submitKeyIsDown() -> Bool
}

extension HumanInputProbe {
    @MainActor func submitKeyIsDown() -> Bool { false }
}

struct LiveHumanInputProbe: HumanInputProbe {
    @MainActor
    func currentPointerLocation() -> CGPoint? {
        CGEvent(source: nil)?.location
    }

    @MainActor
    func secondsSinceLastHardwareInput() -> Double? {
        let types: [CGEventType] = [.leftMouseDown, .rightMouseDown, .otherMouseDown, .keyDown, .scrollWheel]
        var minimum: Double?
        for eventType in types {
            let seconds = CGEventSource.secondsSinceLastEventType(.hidSystemState, eventType: eventType)
            guard let age = HumanTakeoverMonitor.inputAge(seconds) else { continue }
            minimum = minimum.map { min($0, age) } ?? age
        }
        return minimum
    }

    @MainActor
    func submitKeyIsDown() -> Bool {
        CGEventSource.keyState(.hidSystemState, key: 36) || CGEventSource.keyState(.hidSystemState, key: 76)
    }
}

@MainActor
final class HumanTakeoverMonitor {
    private let probe: any HumanInputProbe
    private let now: () -> ContinuousClock.Instant
    let pointerTolerance: CGFloat
    let syntheticGraceWindow: Duration
    let yieldCooldown: Duration

    private(set) var explicitHumanControl = false
    private(set) var lastTakeover: HumanTakeoverEvent?
    private var expectedPointer: CGPoint?
    private var lastSyntheticInputAt: ContinuousClock.Instant?
    /// Where the current route's own work began. Hardware input from before it is not a person taking over.
    private(set) var armedAt: ContinuousClock.Instant?
    private var yieldUntil: ContinuousClock.Instant?

    init(
        probe: any HumanInputProbe = LiveHumanInputProbe(),
        pointerTolerance: CGFloat = 16,
        syntheticGraceWindow: Duration = .milliseconds(45),
        yieldCooldown: Duration = .milliseconds(800),
        now: @escaping () -> ContinuousClock.Instant = { ContinuousClock.now }
    ) {
        self.probe = probe
        self.pointerTolerance = pointerTolerance
        self.syntheticGraceWindow = syntheticGraceWindow
        self.yieldCooldown = yieldCooldown
        self.now = now
    }

    var isHumanInControl: Bool {
        if explicitHumanControl { return true }
        if let yieldUntil, now() < yieldUntil { return true }
        return false
    }

    func markHumanControl(reason: String = "User took control") {
        explicitHumanControl = true
        let event = HumanTakeoverEvent(kind: .explicitUserTakeover, detectedAt: now(), detail: reason)
        lastTakeover = event
    }

    func resumeAssistantControl() {
        explicitHumanControl = false
        yieldUntil = nil
        lastTakeover = nil
        expectedPointer = probe.currentPointerLocation().flatMap { $0.x.isFinite && $0.y.isFinite ? $0 : nil }
    }

    func recordSyntheticPointer(at point: CGPoint) {
        expectedPointer = point.x.isFinite && point.y.isFinite ? point : nil
        lastSyntheticInputAt = now()
    }

    func recordSyntheticInput() {
        lastSyntheticInputAt = now()
    }

    /// How long a route waits for the key that sent a typed request to come up before it begins.
    static let submitKeyWait: Duration = .milliseconds(300)

    /// Marks where a route's own work begins, once Return and keypad Enter are up, waiting no longer than
    /// `submitKeyWait`: the Return that sent a typed request, or the click on "Allow once", came before it and is
    /// no person taking over. Input after it still is. A spoken request has no such key, and does not wait.
    func arm() async {
        let deadline = ContinuousClock.now + Self.submitKeyWait
        while probe.submitKeyIsDown(), ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(10))
        }
        armedAt = now()
    }

    func checkTakeover(expectedFrontPID: pid_t? = nil, currentFrontPID: pid_t? = nil) -> HumanTakeoverEvent? {
        let current = now()
        if explicitHumanControl {
            let event = lastTakeover ?? HumanTakeoverEvent(
                kind: .explicitUserTakeover,
                detectedAt: current,
                detail: "User has control."
            )
            lastTakeover = event
            return event
        }
        if let yieldUntil, current < yieldUntil {
            return lastTakeover
        }
        if let expectedFrontPID, let currentFrontPID, expectedFrontPID != currentFrontPID {
            let event = HumanTakeoverEvent(
                kind: .frontAppSwitched,
                detectedAt: current,
                detail: "Active application changed from \(expectedFrontPID) to \(currentFrontPID)."
            )
            lastTakeover = event
            yieldUntil = current + yieldCooldown
            return event
        }
        if let expectedPointer, let actual = probe.currentPointerLocation(),
           let distance = Self.pointerDistance(from: expectedPointer, to: actual) {
            if distance > pointerTolerance {
                let event = HumanTakeoverEvent(
                    kind: .pointerMoved,
                    detectedAt: current,
                    detail: "Pointer moved \(Self.points(distance)) pt away from assistant target."
                )
                lastTakeover = event
                yieldUntil = current + yieldCooldown
                return event
            }
        }
        if let idleSeconds = probe.secondsSinceLastHardwareInput().flatMap(Self.inputAge) {
            // Airglide posts its keys where a keyboard's go, so they count as hardware input too. Input is a person's
            // only when it came after Airglide's own last input, not when it is that input.
            let ownInput: Bool
            if let lastSyntheticInputAt {
                let since = current - lastSyntheticInputAt
                ownInput = since <= syntheticGraceWindow || idleSeconds + Self.ownInputSlack >= since.inSeconds
            } else {
                ownInput = false
            }
            // Input from before the route began, as the key that sent the request, is the request, not a takeover.
            let beforeRoute = armedAt.map { idleSeconds + Self.ownInputSlack >= (current - $0).inSeconds } ?? false
            if !ownInput && !beforeRoute && idleSeconds <= Self.hardwareInputWindow {
                let event = HumanTakeoverEvent(
                    kind: .hardwareInput,
                    detectedAt: current,
                    detail: "Physical keyboard or mouse input detected."
                )
                lastTakeover = event
                yieldUntil = current + yieldCooldown
                return event
            }
        }
        return nil
    }

    /// Physical input younger than this, outside the synthetic grace window, means a person is acting.
    static let hardwareInputWindow = 0.12
    /// How much later than Airglide's own record of its last input the system may date that same input, in seconds.
    static let ownInputSlack = 0.025

    /// A usable age in seconds, or nil for a reading that cannot be an age. macOS reports
    /// event types it has never seen with very large values; scripted probes can say anything.
    nonisolated static func inputAge(_ seconds: Double) -> Double? {
        guard seconds.isFinite, seconds >= 0 else { return nil }
        return seconds
    }

    /// The distance between two pointer readings, or nil when either is not a real position.
    nonisolated static func pointerDistance(from expected: CGPoint, to actual: CGPoint) -> CGFloat? {
        guard expected.x.isFinite, expected.y.isFinite, actual.x.isFinite, actual.y.isFinite else { return nil }
        let distance = hypot(actual.x - expected.x, actual.y - expected.y)
        return distance.isFinite ? distance : nil
    }

    nonisolated static func points(_ distance: CGFloat) -> Int {
        guard distance.isFinite else { return 0 }
        return Int(min(distance, 1_000_000).rounded())
    }

    func ensureAssistantControl(expectedFrontPID: pid_t? = nil, currentFrontPID: pid_t? = nil) throws {
        if let event = checkTakeover(expectedFrontPID: expectedFrontPID, currentFrontPID: currentFrontPID) {
            throw UserIssue("Paused because you took control (\(event.detail)). Say “go ahead and take control” to resume.")
        }
    }
}

struct ActionLatencySnapshot: Equatable, Sendable {
    let requestToFirstFeedback: Duration?
    let requestToFirstVerifiedAction: Duration?
    let requestToCompletion: Duration?
    let firstFeedbackToFirstVerifiedAction: Duration?
    let dispatchedActionCount: Int
    let verifiedActionCount: Int
    let averageVerifiedActionLatency: Duration?

    var summary: String {
        func ms(_ duration: Duration?) -> String {
            guard let duration else { return "n/a" }
            let components = duration.components
            let milliseconds = Double(components.seconds) * 1000 + Double(components.attoseconds) / 1e15
            return String(format: "%.1f ms", milliseconds)
        }
        return "feedback=\(ms(requestToFirstFeedback)), first_verified=\(ms(requestToFirstVerifiedAction)), total=\(ms(requestToCompletion)), verified=\(verifiedActionCount)/\(dispatchedActionCount)"
    }
}

final class ActionLatencyTracker {
    private let now: () -> ContinuousClock.Instant
    let requestStart: ContinuousClock.Instant
    private(set) var firstFeedbackAt: ContinuousClock.Instant?
    private(set) var firstVerifiedActionAt: ContinuousClock.Instant?
    private(set) var completedAt: ContinuousClock.Instant?
    private(set) var dispatchedActionCount = 0
    private(set) var verifiedActionCount = 0
    private var activeActionStart: ContinuousClock.Instant?
    private var verifiedLatencies: [Duration] = []

    init(
        requestStart: ContinuousClock.Instant? = nil,
        now: @escaping () -> ContinuousClock.Instant = { ContinuousClock.now }
    ) {
        self.now = now
        self.requestStart = requestStart ?? now()
    }

    func markFirstFeedback(at instant: ContinuousClock.Instant? = nil) {
        if firstFeedbackAt == nil {
            firstFeedbackAt = instant ?? now()
        }
    }

    func markActionDispatched(at instant: ContinuousClock.Instant? = nil) {
        let time = instant ?? now()
        dispatchedActionCount += 1
        activeActionStart = time
    }

    func markVerifiedAction(at instant: ContinuousClock.Instant? = nil) {
        let time = instant ?? now()
        verifiedActionCount += 1
        if firstVerifiedActionAt == nil {
            firstVerifiedActionAt = time
        }
        if let start = activeActionStart {
            verifiedLatencies.append(time - start)
            activeActionStart = nil
        }
    }

    func markCompleted(at instant: ContinuousClock.Instant? = nil) {
        completedAt = instant ?? now()
    }

    func snapshot() -> ActionLatencySnapshot {
        let average: Duration?
        if verifiedLatencies.isEmpty {
            average = nil
        } else {
            let totalSeconds = verifiedLatencies.reduce(0.0) { partial, duration in
                let c = duration.components
                return partial + Double(c.seconds) + Double(c.attoseconds) / 1e18
            }
            average = .seconds(totalSeconds / Double(verifiedLatencies.count))
        }
        let feedbackToFirst: Duration?
        if let fb = firstFeedbackAt, let fv = firstVerifiedActionAt {
            feedbackToFirst = fv - fb
        } else {
            feedbackToFirst = nil
        }
        return ActionLatencySnapshot(
            requestToFirstFeedback: firstFeedbackAt.map { $0 - requestStart },
            requestToFirstVerifiedAction: firstVerifiedActionAt.map { $0 - requestStart },
            requestToCompletion: completedAt.map { $0 - requestStart },
            firstFeedbackToFirstVerifiedAction: feedbackToFirst,
            dispatchedActionCount: dispatchedActionCount,
            verifiedActionCount: verifiedActionCount,
            averageVerifiedActionLatency: average
        )
    }
}

struct TargetLaneMetrics: Equatable, Sendable {
    let name: String
    let hits: Int
    let elapsed: Duration
    let averageLatencyMs: Double?
    let hitsPerMinute: Double
    let maxStallDuration: Duration

    init(name: String, hits: Int, elapsed: Duration, hitLatenciesMs: [Double] = [], maxStallDuration: Duration = .zero) {
        self.name = name
        self.hits = hits
        self.elapsed = elapsed
        let c = elapsed.components
        let seconds = max(0.0001, Double(c.seconds) + Double(c.attoseconds) / 1e18)
        self.hitsPerMinute = Double(hits) / (seconds / 60.0)
        if !hitLatenciesMs.isEmpty {
            self.averageLatencyMs = hitLatenciesMs.reduce(0, +) / Double(hitLatenciesMs.count)
        } else if hits > 0 {
            self.averageLatencyMs = (seconds * 1000.0) / Double(hits)
        } else {
            self.averageLatencyMs = nil
        }
        self.maxStallDuration = maxStallDuration
    }

    var cardSummary: String {
        let avg = averageLatencyMs.map { String(format: "%.0f ms avg", $0) } ?? "n/a"
        return "\(name): \(hits) hits (\(String(format: "%.1f", hitsPerMinute))/min, \(avg))"
    }
}

struct StallDetector: Equatable, Sendable {
    let maxConsecutiveStalls: Int
    private(set) var consecutiveStalls = 0
    private(set) var lastDistanceToGoal: Double?

    init(maxConsecutiveStalls: Int = 2) {
        self.maxConsecutiveStalls = max(1, maxConsecutiveStalls)
    }

    var isStalled: Bool { consecutiveStalls >= maxConsecutiveStalls }

    mutating func record(observation: DesktopObservation) -> Bool {
        if observation.changed || observation.outcome == .windowClosed {
            consecutiveStalls = 0
        } else {
            consecutiveStalls += 1
        }
        return isStalled
    }

    mutating func recordProgress(current: CGPoint, destination: CGPoint, minImprovement: Double = 1.0) -> Bool {
        let distance = hypot(destination.x - current.x, destination.y - current.y)
        if let previous = lastDistanceToGoal, (previous - distance) < minImprovement {
            consecutiveStalls += 1
        } else {
            consecutiveStalls = 0
        }
        lastDistanceToGoal = distance
        return isStalled
    }

    mutating func reset() {
        consecutiveStalls = 0
        lastDistanceToGoal = nil
    }
}

struct ExecutionRetryPolicy: Equatable, Sendable {
    var maxAttempts: Int
    var allowRetryForConsequential: Bool
    var retryDelay: Duration

    static let none = ExecutionRetryPolicy(maxAttempts: 1, allowRetryForConsequential: false, retryDelay: .zero)

    static func safe(maxAttempts: Int = 2, retryDelay: Duration = .milliseconds(50)) -> ExecutionRetryPolicy {
        ExecutionRetryPolicy(maxAttempts: max(1, maxAttempts), allowRetryForConsequential: false, retryDelay: retryDelay)
    }
}

struct ActionExecutionResult: Equatable, Sendable {
    let input: DesktopInput
    let observation: DesktopObservation
    let metrics: ActionLatencySnapshot?
    let attempts: Int
}

/// Takes one observation sample: the screen's 128 by 80 grayscale thumbnail, with no picture encoded.
typealias ObservationSampler = @Sendable () async throws -> [UInt8]

protocol DesktopDriver: Sendable {
    @MainActor func isAccessibilityTrusted() -> Bool
    func isScreenCaptureAuthorized() -> Bool
    @MainActor func displayBounds(for id: CGDirectDisplayID) -> CGRect
    @MainActor func frontmostPID() -> pid_t?
    @MainActor func currentPointerLocation() -> CGPoint?
    @MainActor func hasVisibleWindow(pid: pid_t, windowID: CGWindowID?, in bounds: CGRect) -> Bool
    @MainActor func verifyHit(_ point: CGPoint, pid: pid_t) throws
    func captureScreen(displayID: CGDirectDisplayID, expectedBounds: CGRect) async throws -> (jpeg: Data, pixels: [UInt8])
    /// The samples of one observation, each a thumbnail made the way `captureScreen` makes its own, so the two compare.
    func observationSampler(displayID: CGDirectDisplayID, expectedBounds: CGRect) -> ObservationSampler
    /// The app that has the keyboard, where a posted key goes. It is not always the front app: a panel can hold the
    /// keyboard without making its app the front one. Nil when it cannot be told.
    @MainActor func keyboardFocusPID() -> pid_t?
    /// Asks the app to come to the front and take the keyboard.
    @MainActor func bringToFront(pid: pid_t)
    /// Makes Airglide's own window let go of the keyboard when it has it, or may still have it: a panel that took the
    /// keyboard without bringing Airglide to the front can keep it after it is hidden, until an app comes forward.
    /// Says which window had it, or nil when none did.
    @MainActor func releaseOwnKeyboard() -> String?
    /// Starts noticing a key Airglide posts with this code that comes back to Airglide itself instead of reaching the
    /// app. Such a key is dropped there, so it does nothing in Airglide.
    @MainActor func watchOwnKeys(code: CGKeyCode) -> KeyEcho
    /// The app's name, for what Airglide says.
    @MainActor func appName(pid: pid_t) -> String?
    /// The app's bundle identifier, which tells a password dialog or Spotlight holding the keyboard.
    @MainActor func appBundle(pid: pid_t) -> String?
    /// How many windows the app has, and its focused window's title and tabs, read over Accessibility.
    @MainActor func windowShape(pid: pid_t) -> WindowShape?
    /// Finds the page the keyboard scrolls in the app's focused window and returns a reading of where it is scrolled,
    /// which reads the same scroll bar and line each time. Nil when no page is found within the walk's bounds.
    @MainActor func pageReader(pid: pid_t) -> PageReader?
    @MainActor func postMouseMove(to point: CGPoint) throws
    @MainActor func postMouseClick(at point: CGPoint, button: MouseButton, clicks: Int, modifiers: KeyModifiers) throws
    @MainActor func postMouseDown(at point: CGPoint, button: MouseButton, modifiers: KeyModifiers) throws
    @MainActor func postMouseDrag(to point: CGPoint, button: MouseButton) throws
    @MainActor func postMouseUp(at point: CGPoint, button: MouseButton, modifiers: KeyModifiers) throws
    @MainActor func postScroll(at point: CGPoint, deltaY: Int, deltaX: Int) throws
    @MainActor func postKeyDown(code: CGKeyCode, modifiers: KeyModifiers, units: [UniChar]) throws
    @MainActor func postKeyUp(code: CGKeyCode, modifiers: KeyModifiers, units: [UniChar]) throws
    @MainActor func insertAXText(_ text: String, into pid: pid_t) throws -> Bool
}

extension DesktopDriver {
    @MainActor func keyboardFocusPID() -> pid_t? { frontmostPID() }
    @MainActor func bringToFront(pid: pid_t) {}
    @MainActor func releaseOwnKeyboard() -> String? { nil }
    @MainActor func watchOwnKeys(code: CGKeyCode) -> KeyEcho { KeyEcho() }
    @MainActor func appName(pid: pid_t) -> String? { nil }
    @MainActor func appBundle(pid: pid_t) -> String? { nil }
    @MainActor func windowShape(pid: pid_t) -> WindowShape? { nil }
    @MainActor func pageReader(pid: pid_t) -> PageReader? { nil }

    /// A driver without a cheaper way samples with whole captures.
    func observationSampler(displayID: CGDirectDisplayID, expectedBounds: CGRect) -> ObservationSampler {
        { try await self.captureScreen(displayID: displayID, expectedBounds: expectedBounds).pixels }
    }
}

/// A value looked up on first use and kept for the uses after it, as one observation keeps its capture filter.
/// A lookup that fails is not kept.
final class KeptLookup<Value>: @unchecked Sendable {
    private let lock = NSLock()
    private var kept: Value?

    func value(_ lookup: () async throws -> Value) async throws -> Value {
        if let kept = lock.withLock({ kept }) { return kept }
        let value = try await lookup()
        lock.withLock { kept = value }
        return value
    }
}

/// Notices that a key Airglide posted came back to Airglide itself, as it does while one of Airglide's own windows
/// still has the keyboard: then the key reached nothing else.
final class KeyEcho: @unchecked Sendable {
    private let lock = NSLock()
    private var came = false
    private var ending: (() -> Void)?

    var cameBack: Bool { lock.withLock { came } }

    func noticed() { lock.withLock { came = true } }

    /// What stops the watch; it runs once, at `stop()`.
    func onStop(_ body: @escaping () -> Void) { lock.withLock { ending = body } }

    func stop() {
        let body = lock.withLock { () -> (() -> Void)? in
            defer { ending = nil }
            return ending
        }
        body?()
    }
}

/// When one of Airglide's own windows last took the keyboard, and when another app last came to the front. A panel
/// takes the keyboard without bringing Airglide to the front, as when its mark, its field or "Allow once" is clicked,
/// and the keyboard can stay with Airglide after the panel is hidden, until an app comes forward.
@MainActor
final class OwnKeyboard {
    static let shared = OwnKeyboard()
    private(set) var tookAt: ContinuousClock.Instant?
    private(set) var tookBy = ""
    private(set) var appCameForwardAt: ContinuousClock.Instant?
    private var watching = false

    func start() {
        guard !watching else { return }
        watching = true
        NotificationCenter.default.addObserver(forName: NSWindow.didBecomeKeyNotification, object: nil, queue: .main) { note in
            guard let window = note.object as? NSWindow else { return }
            MainActor.assumeIsolated { OwnKeyboard.shared.took(by: KeyReport.describe(window)) }
        }
        NSWorkspace.shared.notificationCenter.addObserver(forName: NSWorkspace.didActivateApplicationNotification,
                                                          object: nil, queue: .main) { note in
            let app = note.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication
            guard let app, app.processIdentifier != getpid() else { return }
            MainActor.assumeIsolated { OwnKeyboard.shared.appCameForward() }
        }
    }

    func took(by window: String, at now: ContinuousClock.Instant = .now) {
        tookAt = now
        tookBy = window
    }

    /// An app came to the front, or was asked to take the keyboard back.
    func appCameForward(at now: ContinuousClock.Instant = .now) {
        appCameForwardAt = now
    }

    /// Whether an Airglide window took the keyboard after the last time an app came to the front.
    var mayHoldKeyboard: Bool {
        guard let tookAt else { return false }
        return appCameForwardAt.map { $0 < tookAt } ?? true
    }
}

/// How a key press is built: one key-down and one key-up from the keyboard's own event source, both carrying the
/// modifier flags and nothing else, 30 ms apart. Page down and the other navigation keys carry no flags.
/// Airglide does not mark its events in any other way.
enum KeyStroke {
    /// A source that reads the keyboard's state as it is now.
    static var source: CGEventSource? { CGEventSource(stateID: .hidSystemState) }
    /// How long a key stays down.
    static let hold: Duration = .milliseconds(30)

    static func flags(_ code: CGKeyCode, _ modifiers: KeyModifiers) -> CGEventFlags {
        modifiers.cgEventFlags
    }

    /// The key code with its modifiers, as "⌘ key 17".
    static func name(_ code: CGKeyCode, _ modifiers: KeyModifiers) -> String {
        let glyphs = (modifiers.contains(.control) ? "⌃" : "") + (modifiers.contains(.option) ? "⌥" : "")
            + (modifiers.contains(.shift) ? "⇧" : "") + (modifiers.contains(.command) ? "⌘" : "")
        return (glyphs.isEmpty ? "" : glyphs + " ") + "key \(code)"
    }
}

/// `--key-report`: lines on standard error around each key Airglide sends, saying which app is in front, which app
/// and window have the keyboard, and Airglide's own state: its key window, each of its panels, when one of its windows
/// last took the keyboard, and how long ago the previous request ended. Without the option nothing is read or written.
enum KeyReport {
    static let enabled = CommandLine.arguments.contains("--key-report")
    /// When the last request ended, with its reply or its error.
    @MainActor private(set) static var lastRequestEnd: ContinuousClock.Instant?

    @MainActor
    static func requestEnded(at now: ContinuousClock.Instant = .now) {
        lastRequestEnd = now
    }

    /// A line about a route that sends keys, as where the Calculator route started and how it ended.
    static func route(_ text: @autoclosure () -> String) {
        guard enabled else { return }
        FileHandle.standardError.write(Data(("key report: " + text() + "\n").utf8))
    }

    /// A window as the report names it: its class and its title.
    @MainActor
    static func describe(_ window: NSWindow) -> String {
        "\(type(of: window)) \"\(window.title)\""
    }

    /// How long ago something happened, as "312 ms ago", or what to say when it never did.
    static func ago(_ instant: ContinuousClock.Instant?, now: ContinuousClock.Instant = .now, never: String) -> String {
        guard let instant else { return never }
        let elapsed = (now - instant).components
        return "\(elapsed.seconds * 1000 + elapsed.attoseconds / 1_000_000_000_000_000) ms ago"
    }

    @MainActor
    static func write(_ moment: String, code: CGKeyCode, modifiers: KeyModifiers, pid: pid_t, tap: String = "hid",
                      note: String? = nil) {
        guard enabled else { return }
        func app(_ pid: pid_t?) -> String {
            guard let pid else { return "unknown" }
            return "\(NSRunningApplication(processIdentifier: pid)?.localizedName ?? "unknown") pid \(pid)"
        }
        let front = NSWorkspace.shared.frontmostApplication?.processIdentifier
        let keyboard = LiveDesktopDriver().keyboardFocusPID()
        let own = NSApp?.keyWindow
        var focusedWindow = "unknown"
        if keyboard == getpid() {
            // Airglide never asks Accessibility about itself from its main thread: that waits for itself.
            focusedWindow = own.map { describe($0) } ?? "none"
        } else if let keyboard {
            let element = AXUIElementCreateApplication(keyboard)
            AXUIElementSetMessagingTimeout(element, 0.2)
            var window: CFTypeRef?
            if AXUIElementCopyAttributeValue(element, kAXFocusedWindowAttribute as CFString, &window) == .success,
               let window, CFGetTypeID(window) == AXUIElementGetTypeID() {
                var title: CFTypeRef?
                AXUIElementCopyAttributeValue(window as! AXUIElement, kAXTitleAttribute as CFString, &title)
                focusedWindow = "\"" + ((title as? String) ?? "") + "\""
            } else {
                focusedWindow = "none"
            }
        }
        let ownName = own.map { describe($0) + ($0.isVisible ? " visible" : " hidden") } ?? "none"
        let panels = (NSApp?.windows ?? []).filter { $0 is NSPanel || $0.canBecomeKey }.map { window in
            describe(window) + " visible \(window.isVisible ? "yes" : "no") key \(window.isKeyWindow ? "yes" : "no")"
        }
        let keyboardMoments = OwnKeyboard.shared
        var line = "key report: \(moment) \(KeyStroke.name(code, modifiers)) flags \(KeyStroke.flags(code, modifiers).rawValue)"
        line += " tap \(tap) · target \(app(pid)) · front \(app(front)) · keyboard \(app(keyboard)) window \(focusedWindow)"
        line += " · Airglide active \(NSApp?.isActive == true ? "yes" : "no"), key window \(ownName)"
        line += " · panels \(panels.isEmpty ? "none" : panels.joined(separator: ", "))"
        line += " · an Airglide window last took the keyboard "
            + (keyboardMoments.tookAt == nil ? "never" : "\(ago(keyboardMoments.tookAt, never: "")) (\(keyboardMoments.tookBy))")
            + ", another app last came forward \(ago(keyboardMoments.appCameForwardAt, never: "never"))"
        line += " · previous request ended \(ago(lastRequestEnd, never: "never"))"
        if let note { line += " · \(note)" }
        FileHandle.standardError.write(Data((line + "\n").utf8))
    }
}

/// An app's windows as Accessibility tells them: how many, and the focused one's title and number of tabs.
/// A tab bar that is hidden, as Safari's is with one tab, counts as no tabs read.
struct WindowShape: Equatable, Sendable {
    var windows: Int
    var title: String?
    /// How many tabs the focused window's tab bar has, counted; nil when they were not counted.
    var tabs: Int?
    /// Whether the keyboard goes to a text field, or nil when Accessibility gives no focused element.
    var typing: Bool? = nil
    /// Which tab is in front, by its place in the tab bar from 0, when the tabs were counted and one shows as chosen.
    var selectedTab: Int? = nil
    /// The walk through the window's controls looked at all of them and found no tab bar, as in a Safari window with
    /// one tab.
    var noTabBar = false
    /// Why the tabs were not counted, for the key report.
    var tabsMissing: String? = nil

    /// The tabs as the key report gives them.
    var tabsText: String {
        if let tabs { return "\(tabs) counted" + (selectedTab.map { ", tab \($0 + 1) in front" } ?? "") }
        if noTabBar { return "no tab bar" }
        return "not counted: " + (tabsMissing ?? "not read")
    }

    /// The window as the key report gives it.
    var text: String { "\(windows) window(s), title “\(title ?? "")”, tabs \(tabsText)" }
}

/// Where a page is scrolled, as Accessibility tells it: its vertical scroll bar's value, from 0 at the top to 1 at the
/// bottom, and the top of its first line of text on the screen. Either can be unread.
struct PagePosition: Equatable, Sendable {
    var scrollBar: Double?
    var firstLineTop: CGFloat?

    /// Whether the page moved between `before` and this reading, and which reading says so; nil when neither the
    /// scroll bar nor the first line was read both times. One reading that moved is enough.
    func moved(since before: PagePosition) -> (moved: Bool, by: String)? {
        var stayed: [String] = []
        if let start = before.scrollBar, let end = scrollBar {
            let text = { (value: Double) in String(format: "%.3f", value) }
            if abs(end - start) > 0.0005 { return (true, "the scroll bar went from \(text(start)) to \(text(end))") }
            stayed.append("the scroll bar stayed at \(text(start))")
        }
        if let start = before.firstLineTop, let end = firstLineTop {
            if abs(end - start) >= 4 { return (true, "the first line went from y \(Int(start)) to y \(Int(end))") }
            stayed.append("the first line stayed at y \(Int(start))")
        }
        return stayed.isEmpty ? nil : (false, stayed.joined(separator: " and "))
    }
}

/// Reads where a page is scrolled now.
typealias PageReader = @MainActor () -> PagePosition

extension DesktopInput {
    /// Input that reaches the app as key presses, which go wherever the keyboard is.
    var postsKeys: Bool {
        switch self {
        case .key, .keyHold, .type: return true
        default: return false
        }
    }
}

struct LiveDesktopDriver: DesktopDriver {
    @MainActor func isAccessibilityTrusted() -> Bool {
        AXIsProcessTrusted()
    }

    func isScreenCaptureAuthorized() -> Bool {
        CGPreflightScreenCaptureAccess()
    }

    @MainActor func displayBounds(for id: CGDirectDisplayID) -> CGRect {
        CGDisplayBounds(id)
    }

    @MainActor func frontmostPID() -> pid_t? {
        NSWorkspace.shared.frontmostApplication?.processIdentifier
    }

    @MainActor func currentPointerLocation() -> CGPoint? {
        CGEvent(source: nil)?.location
    }

    @MainActor func hasVisibleWindow(pid: pid_t, windowID: CGWindowID?, in bounds: CGRect) -> Bool {
        let list = CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID) as? [[String: Any]] ?? []
        return list.contains { entry in
            guard entry[kCGWindowLayer as String] as? Int == 0,
                  let owner = entry[kCGWindowOwnerPID as String] as? pid_t, owner == pid,
                  let number = entry[kCGWindowNumber as String] as? CGWindowID,
                  let dict = entry[kCGWindowBounds as String] as? NSDictionary,
                  let frame = CGRect(dictionaryRepresentation: dict),
                  frame.intersects(bounds) else { return false }
            if let windowID, number != windowID { return false }
            return true
        }
    }

    @MainActor func verifyHit(_ point: CGPoint, pid: pid_t) throws {
        try NativeControl.verifyHit(point, pid: pid)
    }

    @MainActor func keyboardFocusPID() -> pid_t? {
        // One of Airglide's own windows with the keyboard, shown or hidden, told without asking Accessibility.
        if NSApp?.keyWindow != nil { return getpid() }
        let system = AXUIElementCreateSystemWide()
        var value: CFTypeRef?
        guard AXUIElementCopyAttributeValue(system, kAXFocusedApplicationAttribute as CFString, &value) == .success,
              let value, CFGetTypeID(value) == AXUIElementGetTypeID() else { return nil }
        var pid: pid_t = 0
        guard AXUIElementGetPid(value as! AXUIElement, &pid) == .success, pid > 0 else { return nil }
        return pid
    }

    @MainActor func bringToFront(pid: pid_t) {
        // An Airglide window that has the keyboard gives it up, then the app is asked to take it.
        if let airglide = NSApp, airglide.isActive { airglide.deactivate() }
        NSRunningApplication(processIdentifier: pid)?.activate(options: [])
        OwnKeyboard.shared.appCameForward()
    }

    @MainActor func releaseOwnKeyboard() -> String? {
        if let window = NSApp?.keyWindow {
            let name = KeyReport.describe(window)
            // The command field lets go of its focus, as when the bar folds, and a panel is hidden; the routes that
            // send keys show the bar again when they end.
            NotificationCenter.default.post(name: .releaseCommand, object: nil)
            window.makeFirstResponder(nil)
            if window.styleMask.contains(.nonactivatingPanel) { window.orderOut(nil) }
            return name + " had the keyboard"
        }
        let moments = OwnKeyboard.shared
        guard moments.mayHoldKeyboard else { return nil }
        return "\(moments.tookBy) took the keyboard \(KeyReport.ago(moments.tookAt, never: "")) and no app has come forward since"
    }

    @MainActor func watchOwnKeys(code: CGKeyCode) -> KeyEcho {
        let echo = KeyEcho()
        let own = Int64(getpid())
        let monitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .keyUp]) { event in
            guard event.keyCode == code, event.cgEvent?.getIntegerValueField(.eventSourceUnixProcessID) == own else {
                return event
            }
            echo.noticed()
            return nil
        }
        echo.onStop {
            if let monitor { NSEvent.removeMonitor(monitor) }
        }
        return echo
    }

    @MainActor func appName(pid: pid_t) -> String? {
        NSRunningApplication(processIdentifier: pid)?.localizedName
    }

    @MainActor func appBundle(pid: pid_t) -> String? {
        NSRunningApplication(processIdentifier: pid)?.bundleIdentifier
    }

    @MainActor func windowShape(pid: pid_t) -> WindowShape? {
        func read(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
            AXUIElementSetMessagingTimeout(element, 0.2)
            var value: CFTypeRef?
            return AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success ? value : nil
        }
        let app = AXUIElementCreateApplication(pid)
        guard let windows = read(app, kAXWindowsAttribute) as? [AXUIElement] else { return nil }
        let typing = read(app, kAXFocusedUIElementAttribute).map { element -> Bool in
            guard CFGetTypeID(element) == AXUIElementGetTypeID() else { return false }
            let role = read(element as! AXUIElement, kAXRoleAttribute) as? String ?? ""
            return [kAXTextFieldRole as String, kAXComboBoxRole as String].contains(role)
        }
        guard let focused = read(app, kAXFocusedWindowAttribute), CFGetTypeID(focused) == AXUIElementGetTypeID() else {
            return WindowShape(windows: windows.count, title: nil, tabs: nil, typing: typing,
                               tabsMissing: "Accessibility gave no focused window")
        }
        let window = focused as! AXUIElement
        var shape = WindowShape(windows: windows.count, title: read(window, kAXTitleAttribute) as? String, tabs: nil, typing: typing)
        // The tab bar sits in the window's own controls, never inside a page or a list, so those are not searched.
        // This runs on the main actor, so the search stops after 300 elements or 300 ms, whatever it has found.
        let deadline = ContinuousClock.now + .milliseconds(300)
        let skipped: Set<String> = ["AXWebArea", kAXTableRole as String, kAXOutlineRole as String, kAXListRole as String]
        var queue = [window]
        var visited = 0
        var cut = false
        var group: AXUIElement?
        while !queue.isEmpty {
            guard visited < 300 else { shape.tabsMissing = "the walk stopped at its 300-element limit"; break }
            guard ContinuousClock.now < deadline else { shape.tabsMissing = "the walk stopped at its 300 ms limit"; break }
            let node = queue.removeFirst()
            visited += 1
            let role = read(node, kAXRoleAttribute) as? String ?? ""
            if role == kAXTabGroupRole as String { group = node; break }
            guard !skipped.contains(role) else { continue }
            let children = read(node, kAXChildrenAttribute) as? [AXUIElement] ?? []
            cut = cut || children.count > 60
            queue.append(contentsOf: children.prefix(60))
        }
        if let group {
            let tabs = Self.tabs(in: group, read: read)
            shape.tabs = tabs.count
            shape.selectedTab = tabs.selected
            shape.tabsMissing = tabs.count == nil ? "the tab bar gave no tabs to count" : nil
        } else if shape.tabsMissing == nil {
            if cut {
                shape.tabsMissing = "no tab bar among the controls looked at, and some had more than 60 children"
            } else {
                shape.noTabBar = true
            }
        }
        return shape
    }

    /// The tabs in a tab bar: its own list of tabs where it gives one, otherwise the tab buttons under it, looking no
    /// more than four levels down and at no more than 200 elements. Which one is in front, where one shows as chosen.
    @MainActor
    static func tabs(in group: AXUIElement, read: @escaping (AXUIElement, String) -> CFTypeRef?) -> (count: Int?, selected: Int?) {
        func chosen(_ tabs: [AXUIElement]) -> Int? {
            tabs.firstIndex { tab in
                (read(tab, kAXValueAttribute) as? NSNumber)?.intValue == 1 || (read(tab, kAXSelectedAttribute) as? Bool) == true
            }
        }
        if let listed = read(group, kAXTabsAttribute) as? [AXUIElement], !listed.isEmpty {
            return (listed.count, chosen(listed))
        }
        var found: [AXUIElement] = []
        var stack = (read(group, kAXChildrenAttribute) as? [AXUIElement] ?? []).prefix(60).reversed().map { ($0, 1) }
        var visited = 0
        while let entry = stack.popLast(), visited < 200 {
            let (node, depth) = entry
            visited += 1
            if read(node, kAXRoleAttribute) as? String == kAXRadioButtonRole as String
                || read(node, kAXSubroleAttribute) as? String == "AXTabButton" {
                found.append(node)
            } else if depth < 4 {
                let children = (read(node, kAXChildrenAttribute) as? [AXUIElement] ?? []).prefix(60)
                stack.append(contentsOf: children.reversed().map { ($0, depth + 1) })
            }
        }
        return found.isEmpty ? (nil, nil) : (found.count, chosen(found))
    }

    @MainActor func pageReader(pid: pid_t) -> PageReader? {
        func read(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
            AXUIElementSetMessagingTimeout(element, 0.2)
            var value: CFTypeRef?
            return AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success ? value : nil
        }
        func element(_ value: CFTypeRef?) -> AXUIElement? {
            guard let value, CFGetTypeID(value) == AXUIElementGetTypeID() else { return nil }
            return (value as! AXUIElement)
        }
        func role(_ node: AXUIElement) -> String? { read(node, kAXRoleAttribute) as? String }
        func top(_ node: AXUIElement) -> CGFloat? {
            guard let value = read(node, kAXPositionAttribute), CFGetTypeID(value) == AXValueGetTypeID() else { return nil }
            var point = CGPoint.zero
            return AXValueGetValue(value as! AXValue, .cgPoint, &point) ? point.y : nil
        }
        func area(_ node: AXUIElement) -> CGFloat {
            guard let value = read(node, kAXSizeAttribute), CFGetTypeID(value) == AXValueGetTypeID() else { return 0 }
            var size = CGSize.zero
            return AXValueGetValue(value as! AXValue, .cgSize, &size) ? size.width * size.height : 0
        }
        // This runs on the main actor, so the whole walk stops after a quarter second whatever it has found.
        let deadline = ContinuousClock.now + .milliseconds(250)
        let app = AXUIElementCreateApplication(pid)
        guard let window = element(read(app, kAXFocusedWindowAttribute)) else { return nil }
        // The scroll area around what has the keyboard, where a page down goes; else the window's largest one.
        var scrollArea: AXUIElement?
        var node = element(read(app, kAXFocusedUIElementAttribute))
        for _ in 0..<12 {
            guard let current = node, ContinuousClock.now < deadline else { break }
            if role(current) == kAXScrollAreaRole as String { scrollArea = current; break }
            if role(current) == kAXWindowRole as String { break }
            node = element(read(current, kAXParentAttribute))
        }
        if scrollArea == nil {
            var queue = [window]
            var visited = 0
            var largest: CGFloat = 0
            while !queue.isEmpty, visited < 150, ContinuousClock.now < deadline {
                let next = queue.removeFirst()
                visited += 1
                let kind = role(next)
                if kind == kAXScrollAreaRole as String {
                    let size = area(next)
                    if size > largest { largest = size; scrollArea = next }
                } else if kind != "AXWebArea" {
                    queue.append(contentsOf: (read(next, kAXChildrenAttribute) as? [AXUIElement] ?? []).prefix(40))
                }
            }
        }
        guard let scrollArea else { return nil }
        let scrollBar = element(read(scrollArea, kAXVerticalScrollBarAttribute))
        // The first line of text in the page, depth first in the order the page gives it.
        var line: AXUIElement?
        var stack = [(scrollArea, 0)]
        var visited = 0
        while let entry = stack.popLast(), visited < 150, ContinuousClock.now < deadline {
            let (next, depth) = entry
            visited += 1
            if role(next) == kAXStaticTextRole as String, top(next) != nil { line = next; break }
            guard depth < 12 else { continue }
            let children = read(next, kAXChildrenAttribute) as? [AXUIElement] ?? []
            stack.append(contentsOf: children.prefix(40).reversed().map { ($0, depth + 1) })
        }
        guard scrollBar != nil || line != nil else { return nil }
        return {
            PagePosition(scrollBar: scrollBar.flatMap { (read($0, kAXValueAttribute) as? NSNumber)?.doubleValue },
                         firstLineTop: line.flatMap { top($0) })
        }
    }

    func captureScreen(displayID: CGDirectDisplayID, expectedBounds: CGRect) async throws -> (jpeg: Data, pixels: [UInt8]) {
        let filter = try await Self.filter(displayID: displayID, expectedBounds: expectedBounds)
        let image = try await SCScreenshotManager.captureImage(contentFilter: filter,
                                                               configuration: Self.configuration(for: expectedBounds))
        guard let data = NSBitmapImageRep(cgImage: image).representation(using: .jpeg, properties: [.compressionFactor: 0.82]) else {
            throw UserIssue("Unable to encode screen.")
        }
        return (data, Self.thumbnail(of: image))
    }

    /// Samples are captured at the screenshot's size and shrunk the same way, so a sample of an unchanged screen
    /// matches the screenshot's thumbnail. They encode no picture, and the display and Airglide's own windows are
    /// looked up for the first sample only.
    func observationSampler(displayID: CGDirectDisplayID, expectedBounds: CGRect) -> ObservationSampler {
        let lookup = KeptLookup<SCContentFilter>()
        return {
            let filter = try await lookup.value { try await Self.filter(displayID: displayID, expectedBounds: expectedBounds) }
            guard CGDisplayBounds(displayID) == expectedBounds else { throw UserIssue("Display changed. Reopen Airglide.") }
            let image = try await SCScreenshotManager.captureImage(contentFilter: filter,
                                                                   configuration: Self.configuration(for: expectedBounds))
            return Self.thumbnail(of: image)
        }
    }

    /// The display without Airglide's own windows.
    private static func filter(displayID: CGDirectDisplayID, expectedBounds: CGRect) async throws -> SCContentFilter {
        guard CGPreflightScreenCaptureAccess() else {
            throw UserIssue("Allow Screen Recording in System Settings, then reopen Airglide.")
        }
        let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
        guard let display = content.displays.first(where: { $0.displayID == displayID }),
              CGDisplayBounds(displayID) == expectedBounds else {
            throw UserIssue("Display changed. Reopen Airglide.")
        }
        guard let app = content.applications.first(where: { $0.processID == getpid() }) else {
            throw UserIssue("Could not exclude Airglide from capture. Reopen the overlay.")
        }
        return SCContentFilter(display: display, excludingApplications: [app], exceptingWindows: [])
    }

    /// A capture of the whole display with its long edge at most 1600, without the pointer.
    private static func configuration(for bounds: CGRect) -> SCStreamConfiguration {
        let config = SCStreamConfiguration()
        let scale = min(1, 1600 / max(bounds.width, bounds.height))
        config.width = Int((bounds.width * scale).rounded())
        config.height = Int((bounds.height * scale).rounded())
        config.showsCursor = false
        return config
    }

    /// The 128 by 80 grayscale thumbnail that observations compare.
    private static func thumbnail(of image: CGImage) -> [UInt8] {
        var pixels = [UInt8](repeating: 0, count: 128 * 80)
        pixels.withUnsafeMutableBytes { buffer in
            let context = CGContext(
                data: buffer.baseAddress,
                width: 128,
                height: 80,
                bitsPerComponent: 8,
                bytesPerRow: 128,
                space: CGColorSpaceCreateDeviceGray(),
                bitmapInfo: 0
            )
            context?.interpolationQuality = .medium
            context?.draw(image, in: CGRect(x: 0, y: 0, width: 128, height: 80))
        }
        return pixels
    }

    @MainActor func postMouseMove(to point: CGPoint) throws {
        guard let event = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: point, mouseButton: .left) else {
            throw UserIssue("macOS could not create the input event.")
        }
        event.flags = []
        event.post(tap: .cghidEventTap)
    }

    @MainActor func postMouseClick(at point: CGPoint, button: MouseButton, clicks: Int, modifiers: KeyModifiers) throws {
        let flags = modifiers.cgEventFlags
        for clickIndex in 1...clicks {
            guard let down = CGEvent(mouseEventSource: nil, mouseType: button.downType, mouseCursorPosition: point, mouseButton: button.cgButton),
                  let up = CGEvent(mouseEventSource: nil, mouseType: button.upType, mouseCursorPosition: point, mouseButton: button.cgButton) else {
                throw UserIssue("macOS could not create the input event.")
            }
            for event in [down, up] {
                event.flags = flags
                event.setIntegerValueField(.mouseEventClickState, value: Int64(clickIndex))
                event.post(tap: .cghidEventTap)
            }
        }
    }

    @MainActor func postMouseDown(at point: CGPoint, button: MouseButton, modifiers: KeyModifiers) throws {
        guard let down = CGEvent(mouseEventSource: nil, mouseType: button.downType, mouseCursorPosition: point, mouseButton: button.cgButton) else {
            throw UserIssue("macOS could not create the input event.")
        }
        down.flags = modifiers.cgEventFlags
        down.setIntegerValueField(.mouseEventClickState, value: 1)
        down.post(tap: .cghidEventTap)
    }

    @MainActor func postMouseDrag(to point: CGPoint, button: MouseButton) throws {
        guard let drag = CGEvent(mouseEventSource: nil, mouseType: button.dragType, mouseCursorPosition: point, mouseButton: button.cgButton) else {
            throw UserIssue("macOS could not create the input event.")
        }
        drag.flags = []
        drag.post(tap: .cghidEventTap)
    }

    @MainActor func postMouseUp(at point: CGPoint, button: MouseButton, modifiers: KeyModifiers) throws {
        guard let up = CGEvent(mouseEventSource: nil, mouseType: button.upType, mouseCursorPosition: point, mouseButton: button.cgButton) else {
            throw UserIssue("macOS could not create the input event.")
        }
        up.flags = modifiers.cgEventFlags
        up.setIntegerValueField(.mouseEventClickState, value: 1)
        up.post(tap: .cghidEventTap)
    }

    @MainActor func postScroll(at point: CGPoint, deltaY: Int, deltaX: Int) throws {
        guard let event = CGEvent(
            scrollWheelEvent2Source: nil,
            units: .pixel,
            wheelCount: deltaX == 0 ? 1 : 2,
            wheel1: Int32(deltaY),
            wheel2: Int32(deltaX),
            wheel3: 0
        ) else {
            throw UserIssue("macOS could not create the input event.")
        }
        event.location = point
        event.post(tap: .cghidEventTap)
    }

    @MainActor func postKeyDown(code: CGKeyCode, modifiers: KeyModifiers, units: [UniChar]) throws {
        guard let down = CGEvent(keyboardEventSource: KeyStroke.source, virtualKey: code, keyDown: true) else {
            throw UserIssue("Unable to create key event.")
        }
        down.flags = KeyStroke.flags(code, modifiers)
        if !units.isEmpty {
            units.withUnsafeBufferPointer {
                down.keyboardSetUnicodeString(stringLength: units.count, unicodeString: $0.baseAddress)
            }
        }
        down.post(tap: .cghidEventTap)
    }

    @MainActor func postKeyUp(code: CGKeyCode, modifiers: KeyModifiers, units: [UniChar]) throws {
        guard let up = CGEvent(keyboardEventSource: KeyStroke.source, virtualKey: code, keyDown: false) else {
            throw UserIssue("Unable to create key event.")
        }
        up.flags = KeyStroke.flags(code, modifiers)
        if !units.isEmpty {
            units.withUnsafeBufferPointer {
                up.keyboardSetUnicodeString(stringLength: units.count, unicodeString: $0.baseAddress)
            }
        }
        up.post(tap: .cghidEventTap)
    }

    @MainActor func insertAXText(_ text: String, into pid: pid_t) throws -> Bool {
        let app = AXUIElementCreateApplication(pid)
        var focused: CFTypeRef?
        let selection = kAXSelectedTextAttribute as CFString
        var writable = DarwinBoolean(false)
        if AXUIElementCopyAttributeValue(app, kAXFocusedUIElementAttribute as CFString, &focused) == .success,
           let focused, CFGetTypeID(focused) == AXUIElementGetTypeID() {
            let field = focused as! AXUIElement
            if AXUIElementIsAttributeSettable(field, selection, &writable) == .success, writable.boolValue {
                guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                      AXUIElementSetAttributeValue(field, selection, text as CFString) == .success else {
                    throw UserIssue("Couldn’t confirm insertion. Check the document before retrying.")
                }
                return true
            }
        }
        return false
    }
}
