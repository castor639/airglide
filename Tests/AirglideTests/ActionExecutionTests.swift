import XCTest
import os
@testable import Airglide

@MainActor
private final class MockHumanInputProbe: HumanInputProbe, @unchecked Sendable {
    var pointer: CGPoint? = CGPoint(x: 100, y: 100)
    var idleSeconds: Double? = 10.0
    /// Whether Return is down, one entry per read; up once they run out.
    var submitKeyDown: [Bool] = []

    func currentPointerLocation() -> CGPoint? { pointer }
    func secondsSinceLastHardwareInput() -> Double? { idleSeconds }
    func submitKeyIsDown() -> Bool { submitKeyDown.isEmpty ? false : submitKeyDown.removeFirst() }
}

@MainActor
private final class MockDesktopDriver: DesktopDriver, @unchecked Sendable {
    enum RecordedEvent: Equatable {
        case move(CGPoint)
        case click(CGPoint, MouseButton, Int, KeyModifiers)
        case mouseDown(CGPoint, MouseButton, KeyModifiers)
        case mouseDrag(CGPoint, MouseButton)
        case mouseUp(CGPoint, MouseButton, KeyModifiers)
        case scroll(CGPoint, Int, Int)
        case keyDown(CGKeyCode, KeyModifiers, [UniChar])
        case keyUp(CGKeyCode, KeyModifiers, [UniChar])
        case axInsert(String, pid_t)
    }

    var accessibilityTrusted = true
    private let screenCaptureLock = OSAllocatedUnfairLock(initialState: true)
    var screenCaptureAuthorized: Bool {
        get { screenCaptureLock.withLock { $0 } }
        set { screenCaptureLock.withLock { $0 = newValue } }
    }
    var bounds = CGRect(x: 0, y: 0, width: 1280, height: 800)
    var frontPID: pid_t? = 4242
    var pointer: CGPoint? = CGPoint(x: 640, y: 400)
    var visibleWindowPIDs: Set<pid_t> = [4242]
    var visibleWindowIDs: Set<CGWindowID> = [101]
    var allowHit = true
    var axWritable = true
    var frames: [[UInt8]] = [Array(repeating: 40, count: 128 * 80)]
    var frameIndex = 0
    /// Whole captures, each with a picture encoded, and thumbnail-only observation samples.
    var fullCaptures = 0
    var thumbnailSamples = 0
    private let samplerLock = OSAllocatedUnfairLock(initialState: 0)
    /// How many observations asked for a sampler.
    nonisolated var samplerRequests: Int { samplerLock.withLock { $0 } }
    var events: [RecordedEvent] = []
    var onEvent: ((RecordedEvent) -> Void)?
    /// The app with the keyboard, which a panel of another app can hold while the front app stays in front.
    var keyboardPID: pid_t? = 4242
    /// Whether the app takes the keyboard when asked to come to the front.
    var takesKeyboard = true
    var broughtToFront: [pid_t] = []
    /// What Accessibility tells of the app's windows, one entry per read; the last one stays.
    var shapes: [WindowShape?] = []
    var shapeReads = 0
    /// Airglide's own window that holds the keyboard, as the release names it; it lets go when asked.
    var ownKeyWindow: String?
    /// How many of the next keys come back to Airglide instead of reaching the app.
    var keysComingBack = 0
    /// Where the page is scrolled, one entry per read; the last one stays. No entries means no page is found.
    var pagePositions: [PagePosition] = []
    var pageReads = 0
    private var watch: KeyEcho?

    func keyboardFocusPID() -> pid_t? { keyboardPID }
    func bringToFront(pid: pid_t) {
        broughtToFront.append(pid)
        if takesKeyboard {
            keyboardPID = pid
            frontPID = pid
        }
    }
    func releaseOwnKeyboard() -> String? {
        defer { ownKeyWindow = nil }
        return ownKeyWindow
    }
    func pageReader(pid: pid_t) -> PageReader? {
        guard !pagePositions.isEmpty else { return nil }
        return { [self] in
            defer { pageReads += 1 }
            return pagePositions[min(pageReads, pagePositions.count - 1)]
        }
    }
    func watchOwnKeys(code: CGKeyCode) -> KeyEcho {
        let echo = KeyEcho()
        watch = echo
        return echo
    }
    /// Names and bundle identifiers of other processes; any other process is Safari.
    var names: [pid_t: String] = [:]
    var bundles: [pid_t: String] = [:]
    func appName(pid: pid_t) -> String? { names[pid] ?? "Safari" }
    func appBundle(pid: pid_t) -> String? { bundles[pid] }
    func windowShape(pid: pid_t) -> WindowShape? {
        defer { shapeReads += 1 }
        guard !shapes.isEmpty else { return nil }
        return shapes[min(shapeReads, shapes.count - 1)]
    }

    func isAccessibilityTrusted() -> Bool { accessibilityTrusted }
    nonisolated func isScreenCaptureAuthorized() -> Bool {
        screenCaptureLock.withLock { $0 }
    }
    func displayBounds(for id: CGDirectDisplayID) -> CGRect { bounds }
    func frontmostPID() -> pid_t? { frontPID }
    func currentPointerLocation() -> CGPoint? { pointer }

    func hasVisibleWindow(pid: pid_t, windowID: CGWindowID?, in bounds: CGRect) -> Bool {
        guard visibleWindowPIDs.contains(pid) else { return false }
        if let windowID { return visibleWindowIDs.contains(windowID) }
        return true
    }

    func verifyHit(_ point: CGPoint, pid: pid_t) throws {
        guard allowHit else {
            throw UserIssue("The pointer is outside the focused window. Bring the intended app forward.")
        }
    }

    nonisolated func captureScreen(displayID: CGDirectDisplayID, expectedBounds: CGRect) async throws -> (jpeg: Data, pixels: [UInt8]) {
        try await MainActor.run {
            guard screenCaptureAuthorized else {
                throw UserIssue("Allow Screen Recording in System Settings, then reopen Airglide.")
            }
            guard bounds == expectedBounds else {
                throw UserIssue("Display changed. Reopen Airglide.")
            }
            fullCaptures += 1
            return (Data([0xFF, 0xD8, 0xFF, 0xD9]), nextFrame())
        }
    }

    nonisolated func observationSampler(displayID: CGDirectDisplayID, expectedBounds: CGRect) -> ObservationSampler {
        samplerLock.withLock { $0 += 1 }
        return { [self] in
            try await MainActor.run {
                guard bounds == expectedBounds else {
                    throw UserIssue("Display changed. Reopen Airglide.")
                }
                thumbnailSamples += 1
                return nextFrame()
            }
        }
    }

    private func nextFrame() -> [UInt8] {
        let pixels = frames[min(frameIndex, frames.count - 1)]
        if frameIndex + 1 < frames.count {
            frameIndex += 1
        }
        return pixels
    }

    private func record(_ event: RecordedEvent) {
        events.append(event)
        onEvent?(event)
    }

    func postMouseMove(to point: CGPoint) throws {
        pointer = point
        record(.move(point))
    }

    func postMouseClick(at point: CGPoint, button: MouseButton, clicks: Int, modifiers: KeyModifiers) throws {
        pointer = point
        record(.click(point, button, clicks, modifiers))
    }

    func postMouseDown(at point: CGPoint, button: MouseButton, modifiers: KeyModifiers) throws {
        pointer = point
        record(.mouseDown(point, button, modifiers))
    }

    func postMouseDrag(to point: CGPoint, button: MouseButton) throws {
        pointer = point
        record(.mouseDrag(point, button))
    }

    func postMouseUp(at point: CGPoint, button: MouseButton, modifiers: KeyModifiers) throws {
        pointer = point
        record(.mouseUp(point, button, modifiers))
    }

    func postScroll(at point: CGPoint, deltaY: Int, deltaX: Int) throws {
        record(.scroll(point, deltaY, deltaX))
    }

    func postKeyDown(code: CGKeyCode, modifiers: KeyModifiers, units: [UniChar]) throws {
        record(.keyDown(code, modifiers, units))
        if keysComingBack > 0 {
            keysComingBack -= 1
            watch?.noticed()
        }
    }

    func postKeyUp(code: CGKeyCode, modifiers: KeyModifiers, units: [UniChar]) throws {
        record(.keyUp(code, modifiers, units))
    }

    func insertAXText(_ text: String, into pid: pid_t) throws -> Bool {
        if axWritable {
            record(.axInsert(text, pid))
            return true
        }
        return false
    }
}

final class ActionExecutionTests: XCTestCase {
    private let testBounds = CGRect(x: 0, y: 0, width: 1280, height: 800)

    private func blankFrame(_ value: UInt8 = 40) -> [UInt8] {
        [UInt8](repeating: value, count: 128 * 80)
    }

    private func paintRect(in frame: inout [UInt8], x: Int, y: Int, w: Int, h: Int, value: UInt8) {
        for py in max(0, y)..<min(80, y + h) {
            for px in max(0, x)..<min(128, x + w) {
                frame[py * 128 + px] = value
            }
        }
    }

    func testInputValidationAndKeyMapping() throws {
        XCTAssertEqual(DesktopKeyCode.code(for: "left"), 123)
        XCTAssertEqual(DesktopKeyCode.code(for: "W"), 13)
        XCTAssertEqual(DesktopKeyCode.code(for: " q "), 12)
        XCTAssertNil(DesktopKeyCode.code(for: "command"))

        _ = try DesktopInput.move(to: CGPoint(x: 0.5, y: 0.5), steps: 4).validated()
        _ = try DesktopInput.click(at: CGPoint(x: 0.25, y: 0.75), button: .right, clicks: 2, modifiers: [.command]).validated()
        _ = try DesktopInput.scroll(at: CGPoint(x: 0.5, y: 0.5), deltaY: -120, deltaX: 20, steps: 3).validated()
        _ = try DesktopInput.drag(path: [CGPoint(x: 0.1, y: 0.1), CGPoint(x: 0.8, y: 0.8)]).validated()
        _ = try DesktopInput.key(name: "w", modifiers: [.command]).validated()
        _ = try DesktopInput.keyHold(name: "w", duration: .milliseconds(50)).validated()
        _ = try DesktopInput.type(text: "hello").validated()

        let bridged = try DesktopInput(action: Action(action: .click, x: 0.3, y: 0.4))
        XCTAssertEqual(bridged, .click(at: CGPoint(x: 0.3, y: 0.4)))

        XCTAssertThrowsError(try DesktopInput.move(to: CGPoint(x: -0.1, y: 0.5)).validated())
        XCTAssertThrowsError(try DesktopInput.move(to: CGPoint(x: 0.5, y: 0.5), steps: 0).validated())
        XCTAssertThrowsError(try DesktopInput.click(at: CGPoint(x: 0.5, y: 0.5), clicks: 4).validated())
        XCTAssertThrowsError(try DesktopInput.scroll(at: CGPoint(x: 0.5, y: 0.5), deltaY: 0, deltaX: 0).validated())
        XCTAssertThrowsError(try DesktopInput.scroll(at: CGPoint(x: 0.5, y: 0.5), deltaY: 3000).validated())
        XCTAssertThrowsError(try DesktopInput.drag(path: [CGPoint(x: 0.2, y: 0.2)]).validated())
        XCTAssertThrowsError(try DesktopInput.key(name: "unknown_key").validated())
        XCTAssertThrowsError(try DesktopInput.keyHold(name: "w", duration: .milliseconds(5)).validated())
        XCTAssertThrowsError(try DesktopInput.keyHold(name: "w", duration: .seconds(5)).validated())
        XCTAssertThrowsError(try DesktopInput.type(text: "").validated())
        XCTAssertThrowsError(try DesktopInput.type(text: "line1\nline2").validated())
        XCTAssertThrowsError(try DesktopInput(action: Action(action: .click, control: 1)))
    }

    @MainActor
    func testDeniedAccessAccessibilityAndScreenCapture() async throws {
        let driver = MockDesktopDriver()
        driver.accessibilityTrusted = false
        let desktop = Desktop(id: 1, bounds: testBounds, driver: driver)

        XCTAssertThrowsError(try desktop.perform(Action(action: .key, text: "left"), for: 4242))
        do {
            try await desktop.perform(.click(at: CGPoint(x: 0.5, y: 0.5)), for: 4242)
            XCTFail("Expected Accessibility denial error")
        } catch {
            XCTAssertTrue(error.localizedDescription.contains("Accessibility"))
        }
        XCTAssertTrue(driver.events.isEmpty)

        driver.accessibilityTrusted = true
        driver.screenCaptureAuthorized = false
        do {
            _ = try await desktop.screenshot()
            XCTFail("Expected Screen Recording denial error")
        } catch {
            XCTAssertTrue(error.localizedDescription.contains("Screen Recording"))
        }
    }

    @MainActor
    func testChangedTargetDisplayAndFrontmostApp() async throws {
        let driver = MockDesktopDriver()
        let desktop = Desktop(id: 1, bounds: testBounds, driver: driver)

        driver.frontPID = 9999
        XCTAssertThrowsError(try desktop.perform(Action(action: .key, text: "return"), for: 4242))
        XCTAssertTrue(driver.events.isEmpty)

        driver.frontPID = 4242
        driver.bounds = CGRect(x: 0, y: 0, width: 1920, height: 1080)
        XCTAssertThrowsError(try desktop.perform(Action(action: .key, text: "return"), for: 4242))

        driver.bounds = testBounds
        driver.allowHit = false
        do {
            try await desktop.perform(.click(at: CGPoint(x: 0.5, y: 0.5)), for: 4242)
            XCTFail("Expected verifyHit failure")
        } catch {
            XCTAssertTrue(error.localizedDescription.contains("outside the focused window"))
        }

        // Frontmost PID switches mid-character typing fallback
        driver.allowHit = true
        driver.axWritable = false
        var keyCount = 0
        driver.onEvent = { event in
            if case .keyUp = event {
                keyCount += 1
                if keyCount == 2 {
                    driver.frontPID = 7777
                }
            }
        }
        do {
            try await desktop.perform(.type(text: "abcdef"), for: 4242)
            XCTFail("Expected typing to abort when active app changed")
        } catch {
            XCTAssertTrue(error.localizedDescription.contains("active app changed"))
            XCTAssertEqual(keyCount, 2)
        }
    }

    @MainActor
    func testPreciseMovementScrollDragAndKeyHold() async throws {
        let driver = MockDesktopDriver()
        driver.pointer = CGPoint(x: 0, y: 0)
        let desktop = Desktop(id: 1, bounds: testBounds, driver: driver)

        try await desktop.perform(.move(to: CGPoint(x: 0.5, y: 0.5), steps: 4), for: 4242)
        let movePoints = driver.events.compactMap { event -> CGPoint? in
            if case .move(let p) = event { return p }
            return nil
        }
        XCTAssertEqual(movePoints.count, 4)
        XCTAssertEqual(movePoints.last, CGPoint(x: 640, y: 400))

        driver.events.removeAll()
        try await desktop.perform(.scroll(at: CGPoint(x: 0.5, y: 0.5), deltaY: -103, deltaX: 11, steps: 3), for: 4242)
        let scrollEvents = driver.events.compactMap { event -> (Int, Int)? in
            if case .scroll(_, let dy, let dx) = event { return (dy, dx) }
            return nil
        }
        XCTAssertEqual(scrollEvents.count, 3)
        XCTAssertEqual(scrollEvents.reduce(0) { $0 + $1.0 }, -103)
        XCTAssertEqual(scrollEvents.reduce(0) { $0 + $1.1 }, 11)

        driver.events.removeAll()
        let path = [CGPoint(x: 0.1, y: 0.2), CGPoint(x: 0.4, y: 0.5), CGPoint(x: 0.7, y: 0.8)]
        try await desktop.perform(.drag(path: path, button: .left, stepInterval: .milliseconds(2)), for: 4242)
        XCTAssertEqual(driver.events.count, 4)
        if case .mouseDown(let p0, .left, []) = driver.events[0] {
            XCTAssertEqual(p0, desktop.globalPoint(for: path[0]))
        } else { XCTFail("Expected mouseDown") }
        if case .mouseDrag(let p1, .left) = driver.events[1] {
            XCTAssertEqual(p1, desktop.globalPoint(for: path[1]))
        } else { XCTFail("Expected mouseDrag 1") }
        if case .mouseDrag(let p2, .left) = driver.events[2] {
            XCTAssertEqual(p2, desktop.globalPoint(for: path[2]))
        } else { XCTFail("Expected mouseDrag 2") }
        if case .mouseUp(let pEnd, .left, []) = driver.events[3] {
            XCTAssertEqual(pEnd, desktop.globalPoint(for: path[2]))
        } else { XCTFail("Expected mouseUp") }

        driver.events.removeAll()
        try await desktop.perform(.keyHold(name: "w", modifiers: [.shift], duration: .milliseconds(35)), for: 4242)
        XCTAssertEqual(driver.events, [
            .keyDown(13, [.shift], []),
            .keyUp(13, [.shift], [])
        ])
    }

    @MainActor
    func testCancellationMidDragAndKeyHoldReleasesInput() async throws {
        let driver = MockDesktopDriver()
        let desktop = Desktop(id: 1, bounds: testBounds, driver: driver)

        let dragPath = (0..<10).map { CGPoint(x: 0.1 + Double($0) * 0.08, y: 0.5) }
        let dragTask = Task { @MainActor in
            try await desktop.perform(.drag(path: dragPath, stepInterval: .milliseconds(25)), for: 4242)
        }
        try await Task.sleep(for: .milliseconds(40))
        dragTask.cancel()
        do {
            try await dragTask.value
            XCTFail("Expected drag cancellation")
        } catch is CancellationError {}
        XCTAssertTrue(driver.events.contains(where: { if case .mouseDown = $0 { return true }; return false }))
        if case .mouseUp = driver.events.last {
            // Released cleanly
        } else {
            XCTFail("Expected mouseUp to be posted on drag cancellation")
        }

        driver.events.removeAll()
        let holdTask = Task { @MainActor in
            try await desktop.perform(.keyHold(name: "w", duration: .milliseconds(400)), for: 4242)
        }
        try await Task.sleep(for: .milliseconds(40))
        holdTask.cancel()
        do {
            try await holdTask.value
            XCTFail("Expected keyHold cancellation")
        } catch is CancellationError {}
        XCTAssertEqual(driver.events, [.keyDown(13, [], []), .keyUp(13, [], [])])
    }

    @MainActor
    func testRetriesAndConsequentialSafety() async throws {
        let driver = MockDesktopDriver()
        let base = blankFrame(40)
        var changed = base
        paintRect(in: &changed, x: 20, y: 20, w: 30, h: 30, value: 200)
        driver.frames = [base, base, changed]
        let desktop = Desktop(id: 1, bounds: testBounds, driver: driver)

        let fastPolicy = ObservationPolicy(
            timeout: .milliseconds(30),
            pollInterval: .milliseconds(15),
            pixelThreshold: 12,
            minChangedFraction: 0.01,
            focusRegion: nil,
            minRegionChangedFraction: 0.05,
            expectWindowDisappearance: false,
            targetWindowID: nil
        )

        // Consequential click must NOT retry by default even when maxAttempts = 3
        driver.frames = [base, base, base, base]
        driver.frameIndex = 0
        let clickResult = try await desktop.executeAndObserve(
            .click(at: CGPoint(x: 0.5, y: 0.5)),
            for: 4242,
            baseline: base,
            policy: fastPolicy,
            retry: .safe(maxAttempts: 3, retryDelay: .milliseconds(5))
        )
        XCTAssertEqual(clickResult.attempts, 1)
        XCTAssertEqual(clickResult.observation.outcome, .stalled)

        // Non-consequential move retries and succeeds when screen changes on attempt 2
        driver.events.removeAll()
        driver.frames = [base, base, base, changed]
        driver.frameIndex = 0
        var moveCount = 0
        driver.onEvent = { event in
            if case .move = event {
                moveCount += 1
                if moveCount == 2 {
                    driver.frames = [changed]
                    driver.frameIndex = 0
                }
            }
        }
        let moveResult = try await desktop.executeAndObserve(
            .move(to: CGPoint(x: 0.25, y: 0.3)),
            for: 4242,
            baseline: base,
            policy: fastPolicy,
            retry: .safe(maxAttempts: 3, retryDelay: .milliseconds(5))
        )
        XCTAssertEqual(moveResult.attempts, 2)
        XCTAssertEqual(moveResult.observation.outcome, .changed)
        XCTAssertTrue(moveResult.observation.changed)
    }

    func testPixelDiffWholeFrameAndLocalizedRegion() {
        let before = blankFrame(50)
        var after = before
        // Change a tiny 6x6 block (36 pixels out of 10,240 = 0.35% < 0.5% whole-frame threshold)
        paintRect(in: &after, x: 60, y: 36, w: 6, h: 6, value: 210)
        let region = CGRect(x: 0.45, y: 0.42, width: 0.10, height: 0.12)
        let diff = Desktop.pixelDiff(before: before, after: after, region: region)
        XCTAssertEqual(diff.changedPixels, 36)
        XCTAssertLessThan(diff.ratio, 0.005)
        XCTAssertGreaterThan(diff.regionRatio ?? 0, 0.20)
    }

    @MainActor
    func testHumanTakeoverAndHandoff() async throws {
        let probe = MockHumanInputProbe()
        var clock = ContinuousClock.now
        let monitor = HumanTakeoverMonitor(
            probe: probe,
            pointerTolerance: 16,
            syntheticGraceWindow: .milliseconds(45),
            yieldCooldown: .milliseconds(500),
            now: { clock }
        )

        // Synthetic pointer movement does not trigger takeover
        monitor.recordSyntheticPointer(at: CGPoint(x: 200, y: 200))
        probe.pointer = CGPoint(x: 205, y: 204)
        probe.idleSeconds = 0.01 // inside synthetic grace window
        XCTAssertNil(monitor.checkTakeover(expectedFrontPID: 4242, currentFrontPID: 4242))

        // Human moves pointer far away
        clock += .milliseconds(100)
        probe.idleSeconds = 5.0
        probe.pointer = CGPoint(x: 450, y: 200)
        let moveEvent = monitor.checkTakeover(expectedFrontPID: 4242, currentFrontPID: 4242)
        XCTAssertEqual(moveEvent?.kind, .pointerMoved)
        XCTAssertTrue(monitor.isHumanInControl)
        XCTAssertThrowsError(try monitor.ensureAssistantControl(expectedFrontPID: 4242, currentFrontPID: 4242))

        // After cooldown expires and pointer is re-synced, hardware input triggers takeover
        clock += .milliseconds(600)
        monitor.resumeAssistantControl()
        clock += .milliseconds(100)
        probe.idleSeconds = 0.02
        let hwEvent = monitor.checkTakeover(expectedFrontPID: 4242, currentFrontPID: 4242)
        XCTAssertEqual(hwEvent?.kind, .hardwareInput)

        // Explicit handoff ("I'm controlling it right now" -> "go ahead and take control")
        monitor.markHumanControl(reason: "I'm controlling it right now")
        XCTAssertTrue(monitor.isHumanInControl)
        clock += .seconds(10) // explicit control does not auto-expire
        XCTAssertTrue(monitor.isHumanInControl)
        monitor.resumeAssistantControl()
        XCTAssertFalse(monitor.isHumanInControl)
    }

    func testLatencyTrackerStages() {
        var clock = ContinuousClock.now
        let tracker = ActionLatencyTracker(requestStart: clock, now: { clock })

        clock += .milliseconds(120)
        tracker.markFirstFeedback()

        clock += .milliseconds(80)
        tracker.markActionDispatched()
        clock += .milliseconds(150)
        tracker.markVerifiedAction()

        clock += .milliseconds(50)
        tracker.markActionDispatched()
        clock += .milliseconds(110)
        tracker.markVerifiedAction()

        clock += .milliseconds(40)
        tracker.markCompleted()

        let snapshot = tracker.snapshot()
        XCTAssertEqual(snapshot.requestToFirstFeedback, .milliseconds(120))
        XCTAssertEqual(snapshot.requestToFirstVerifiedAction, .milliseconds(350))
        XCTAssertEqual(snapshot.firstFeedbackToFirstVerifiedAction, .milliseconds(230))
        XCTAssertEqual(snapshot.requestToCompletion, .milliseconds(550))
        XCTAssertEqual(snapshot.dispatchedActionCount, 2)
        XCTAssertEqual(snapshot.verifiedActionCount, 2)
        XCTAssertEqual(snapshot.averageVerifiedActionLatency, .milliseconds(130))
        XCTAssertTrue(snapshot.summary.contains("verified=2/2"))
    }

    // MARK: - SD-21 · Manual directions to delegated play + close window verification

    @MainActor
    func testSD21ManualDirectionsToDelegatedPlayAndWindowClose() async throws {
        // Benign 4x4 grid fixture simulating 2048 tile state rendered into 128x80 grayscale frames
        var board: [[Int]] = [
            [2, 0, 0, 0],
            [0, 2, 0, 0],
            [0, 0, 0, 0],
            [0, 0, 0, 0]
        ]
        var spawnStep = 0

        func renderBoard(_ grid: [[Int]]) -> [UInt8] {
            var frame = blankFrame(20)
            for r in 0..<4 {
                for c in 0..<4 where grid[r][c] > 0 {
                    let shade = UInt8(min(240, 80 + grid[r][c] * 12))
                    paintRect(in: &frame, x: 16 + c * 24, y: 8 + r * 16, w: 20, h: 12, value: shade)
                }
            }
            return frame
        }

        func slideLeft(_ line: [Int]) -> [Int] {
            let compact = line.filter { $0 != 0 }
            var merged: [Int] = []
            var i = 0
            while i < compact.count {
                if i + 1 < compact.count && compact[i] == compact[i + 1] {
                    merged.append(compact[i] * 2)
                    i += 2
                } else {
                    merged.append(compact[i])
                    i += 1
                }
            }
            while merged.count < 4 { merged.append(0) }
            return merged
        }

        func applyDirection(_ code: CGKeyCode) -> Bool {
            let before = board
            switch code {
            case 123: // left
                board = board.map(slideLeft)
            case 124: // right
                board = board.map { slideLeft($0.reversed()).reversed() }
            case 126: // up
                for c in 0..<4 {
                    let col = slideLeft((0..<4).map { board[$0][c] })
                    for r in 0..<4 { board[r][c] = col[r] }
                }
            case 125: // down
                for c in 0..<4 {
                    let col = Array(slideLeft((0..<4).reversed().map { board[$0][c] }).reversed())
                    for r in 0..<4 { board[r][c] = col[r] }
                }
            default:
                return false
            }
            guard board != before else { return false }
            // Deterministic spawn in first empty cell
            outer: for r in 0..<4 {
                for c in 0..<4 where board[r][c] == 0 {
                    board[r][c] = (spawnStep % 3 == 0) ? 2 : 4
                    spawnStep += 1
                    break outer
                }
            }
            return true
        }

        let driver = MockDesktopDriver()
        driver.frames = [renderBoard(board)]
        driver.onEvent = { event in
            if case .keyDown(let code, let mods, _) = event {
                if code == 13 && mods.contains(.command) {
                    // Cmd+W closes the game window
                    driver.visibleWindowPIDs.remove(4242)
                    driver.frontPID = 1000
                } else if mods.isEmpty {
                    _ = applyDirection(code)
                    driver.frames = [renderBoard(board)]
                    driver.frameIndex = 0
                }
            }
        }

        let desktop = Desktop(id: 1, bounds: testBounds, driver: driver)
        let policy = ObservationPolicy(
            timeout: .milliseconds(60),
            pollInterval: .milliseconds(10),
            pixelThreshold: 12,
            minChangedFraction: 0.005,
            focusRegion: nil,
            minRegionChangedFraction: 0.02,
            expectWindowDisappearance: false,
            targetWindowID: nil
        )
        let tracker = ActionLatencyTracker()

        // Manual directions: "left", "down", then an intentionally blocked "down" or "right"
        let manualMoves = ["left", "down", "right", "up"]
        var legalManualChanges = 0
        var baseline = try await desktop.screenshot().pixels
        for move in manualMoves {
            let result = try await desktop.executeAndObserve(
                .key(name: move),
                for: 4242,
                baseline: baseline,
                policy: policy,
                tracker: tracker
            )
            if result.observation.changed {
                legalManualChanges += 1
                baseline = result.observation.pixels
            }
        }
        XCTAssertGreaterThanOrEqual(legalManualChanges, 3)

        // Delegated autonomous play ("play the game yourself")
        let autonomousPlan = ["left", "down", "left", "right", "up"]
        var autonomousChanges = 0
        for move in autonomousPlan {
            let result = try await desktop.executeAndObserve(
                .key(name: move),
                for: 4242,
                baseline: baseline,
                policy: policy,
                tracker: tracker
            )
            if result.observation.changed {
                autonomousChanges += 1
                baseline = result.observation.pixels
            }
        }
        XCTAssertGreaterThanOrEqual(autonomousChanges, 3)

        // Close window ("close the window") and verify it disappears before further inputs
        let closeResult = try await desktop.executeAndObserve(
            .key(name: "w", modifiers: [.command]),
            for: 4242,
            baseline: [],
            policy: .windowClose(windowID: 101, timeout: .milliseconds(200), pollInterval: .milliseconds(10)),
            tracker: tracker
        )
        XCTAssertEqual(closeResult.observation.outcome, .windowClosed)
        XCTAssertFalse(closeResult.observation.targetWindowPresent)

        let disappeared = try await desktop.waitForWindowDisappearance(pid: 4242, windowID: 101, timeout: .milliseconds(100))
        XCTAssertTrue(disappeared)

        // Any further input to the closed game window must be rejected
        do {
            try await desktop.perform(.key(name: "left"), for: 4242)
            XCTFail("Expected closed window to reject further input")
        } catch {
            XCTAssertTrue(error.localizedDescription.contains("active app or display changed"))
        }
    }

    // MARK: - SD-38 · Target tracking and comparative speed (rate vs total + stall)

    @MainActor
    func testSD38TargetTrackingComparativeSpeedAndRateVsTotal() async throws {
        // Benign 4x4 target-tracking grid: clicking the active cell clears it and lights the next cell
        let targets: [CGPoint] = [
            CGPoint(x: 0.2, y: 0.2),
            CGPoint(x: 0.7, y: 0.2),
            CGPoint(x: 0.2, y: 0.7),
            CGPoint(x: 0.7, y: 0.7),
            CGPoint(x: 0.5, y: 0.5)
        ]

        func renderTarget(_ point: CGPoint) -> [UInt8] {
            var frame = blankFrame(30)
            let cx = Int(point.x * 128)
            let cy = Int(point.y * 80)
            paintRect(in: &frame, x: cx - 5, y: cy - 5, w: 10, h: 10, value: 230)
            return frame
        }

        let driver = MockDesktopDriver()
        var currentIndex = 0
        driver.frames = [renderTarget(targets[currentIndex])]
        driver.onEvent = { event in
            if case .click(let pt, .left, 1, []) = event {
                let expected = CGPoint(x: targets[currentIndex].x * 1280, y: targets[currentIndex].y * 800)
                if hypot(pt.x - expected.x, pt.y - expected.y) < 20 {
                    currentIndex = (currentIndex + 1) % targets.count
                    driver.frames = [renderTarget(targets[currentIndex])]
                    driver.frameIndex = 0
                }
            }
        }

        let desktop = Desktop(id: 1, bounds: testBounds, driver: driver)
        let fastPolicy = ObservationPolicy.fast
        var baseline = try await desktop.screenshot().pixels
        var verifiedHits = 0
        var latenciesMs: [Double] = []

        for _ in 0..<5 {
            let target = targets[currentIndex]
            let stepStart = ContinuousClock.now
            let result = try await desktop.executeAndObserve(
                .click(at: target),
                for: 4242,
                baseline: baseline,
                policy: fastPolicy
            )
            if result.observation.changed {
                verifiedHits += 1
                baseline = result.observation.pixels
                let c = (ContinuousClock.now - stepStart).components
                latenciesMs.append(Double(c.seconds) * 1000 + Double(c.attoseconds) / 1e15)
            }
        }
        XCTAssertEqual(verifiedHits, 5)

        // Compare full 60s window (G) vs truncated 8s window (S at 52s remaining)
        let gDefault = TargetLaneMetrics(name: "Default (60s)", hits: 210, elapsed: .seconds(60), maxStallDuration: .milliseconds(1370))
        let gFastest = TargetLaneMetrics(name: "Fastest (60s)", hits: 322, elapsed: .seconds(60))
        let sDefault = TargetLaneMetrics(name: "Default (8s excerpt)", hits: 30, elapsed: .seconds(8))
        let sFastest = TargetLaneMetrics(name: "Fastest (8s excerpt)", hits: 47, elapsed: .seconds(8))

        // Distinguish total hits in 8s from normalized hits/min rate
        XCTAssertEqual(sDefault.hits, 30)
        XCTAssertEqual(sDefault.hitsPerMinute, 225.0, accuracy: 0.1)
        XCTAssertEqual(sFastest.hits, 47)
        XCTAssertEqual(sFastest.hitsPerMinute, 352.5, accuracy: 0.1)
        XCTAssertGreaterThan(gFastest.hits, gDefault.hits)
        XCTAssertEqual(gDefault.maxStallDuration, .milliseconds(1370))
        XCTAssertEqual(TargetLaneMetrics(name: "Local fixture", hits: verifiedHits, elapsed: .seconds(1), hitLatenciesMs: latenciesMs).hits, 5)
    }

    // MARK: - SD-43 · Interruption, human takeover, stalled navigation, and verified quit

    @MainActor
    func testSD43InterruptionTakeoverStalledDestinationAndQuit() async throws {
        let driver = MockDesktopDriver()
        let probe = MockHumanInputProbe()
        let monitor = HumanTakeoverMonitor(probe: probe)
        let desktop = Desktop(id: 1, bounds: testBounds, driver: driver)

        let base = blankFrame(40)
        var moved = base
        paintRect(in: &moved, x: 40, y: 20, w: 40, h: 40, value: 180)
        driver.frames = [base]
        driver.onEvent = { event in
            if case .keyDown(let code, let mods, _) = event {
                if code == 12 && mods.contains(.command) {
                    // Cmd+Q quits the game
                    driver.visibleWindowPIDs.remove(4242)
                    driver.frontPID = 100
                } else if code == 13 {
                    // 'w' moves forward once
                    driver.frames = [moved]
                    driver.frameIndex = 0
                }
            }
        }

        // 1. Human says "I'm controlling it right now" -> assistant must pause immediately
        monitor.markHumanControl(reason: "I'm controlling it right now")
        do {
            _ = try await desktop.executeAndObserve(.keyHold(name: "w", duration: .milliseconds(30)), for: 4242, baseline: base, takeover: monitor)
            XCTFail("Expected assistant to yield while human has control")
        } catch {
            XCTAssertTrue(error.localizedDescription.contains("Paused because you took control"))
        }
        XCTAssertTrue(driver.events.isEmpty)

        // 2. Human says "go ahead and take control" -> assistant resumes and verifies movement
        monitor.resumeAssistantControl()
        let resumeResult = try await desktop.executeAndObserve(
            .keyHold(name: "w", duration: .milliseconds(25)),
            for: 4242,
            baseline: base,
            policy: .fast,
            takeover: monitor
        )
        XCTAssertEqual(resumeResult.observation.outcome, .changed)

        // 3. Driving stall check: actual position fails to progress toward requested destination
        var stall = StallDetector(maxConsecutiveStalls: 2)
        let destination = CGPoint(x: 500, y: 500)
        XCTAssertFalse(stall.recordProgress(current: CGPoint(x: 100, y: 100), destination: destination))
        XCTAssertFalse(stall.recordProgress(current: CGPoint(x: 99.5, y: 100), destination: destination))
        XCTAssertTrue(stall.recordProgress(current: CGPoint(x: 99.2, y: 100), destination: destination))
        XCTAssertTrue(stall.isStalled)

        // 4. User declares driving test failed and asks to quit -> verify Cmd+Q closes the app window
        let quitResult = try await desktop.executeAndObserve(
            .key(name: "q", modifiers: [.command]),
            for: 4242,
            baseline: [],
            policy: .windowClose(windowID: 101, timeout: .milliseconds(200), pollInterval: .milliseconds(10)),
            takeover: monitor
        )
        XCTAssertEqual(quitResult.observation.outcome, .windowClosed)
        XCTAssertFalse(quitResult.observation.targetWindowPresent)
    }

    @MainActor
    func testListedShortcutsPressTheirKeyWithTheModifiersHeld() async throws {
        let driver = MockDesktopDriver()
        let desktop = Desktop(id: 1, bounds: testBounds, driver: driver)
        XCTAssertEqual(try DesktopInput(action: Action(action: .key, text: "cmd+w")), .key(name: "w", modifiers: [.command]))
        XCTAssertEqual(try DesktopInput(action: Action(action: .key, text: "Command-Shift-Z")),
                       .key(name: "z", modifiers: [.command, .shift]))
        XCTAssertEqual(try DesktopInput(action: Action(action: .key, text: "return")), .key(name: "return", modifiers: []))
        XCTAssertThrowsError(try DesktopInput(action: Action(action: .key, text: "cmd+option+escape")))
        try await desktop.perform(try DesktopInput(action: Action(action: .key, text: "cmd+w")), for: 4242)
        XCTAssertEqual(driver.events, [.keyDown(13, [.command], []), .keyUp(13, [.command], [])])
        driver.events.removeAll()
        try desktop.perform(Action(action: .key, text: "cmd+["), for: 4242)
        XCTAssertEqual(driver.events, [.keyDown(33, [.command], []), .keyUp(33, [.command], [])])
        driver.accessibilityTrusted = false
        do {
            try await desktop.perform(KeyShortcut.named("cmd+q")!.input, for: 4242)
            XCTFail("A shortcut ran without Accessibility")
        } catch {}
    }

    // MARK: Observation samples take only the thumbnail

    @MainActor
    func testObservationSamplesTakeOnlyTheThumbnail() async throws {
        let driver = MockDesktopDriver()
        let base = blankFrame(40)
        var changed = base
        paintRect(in: &changed, x: 54, y: 30, w: 20, h: 20, value: 200)
        driver.frames = [base]
        let desktop = Desktop(id: 1, bounds: testBounds, driver: driver)
        let baseline = try await desktop.screenshot().pixels
        XCTAssertEqual(driver.fullCaptures, 1)
        let policy = ObservationPolicy(timeout: .milliseconds(400), pollInterval: .milliseconds(5), pixelThreshold: 12,
                                       minChangedFraction: 0.005, focusRegion: nil, minRegionChangedFraction: 0.02,
                                       expectWindowDisappearance: false, targetWindowID: nil)

        // The screen changes at the third sample, as it did when every sample was a whole capture.
        driver.frames = [base, base, changed]
        driver.frameIndex = 0
        let click = try await desktop.executeAndObserve(.click(at: CGPoint(x: 0.5, y: 0.5)), for: 4242,
                                                        baseline: baseline, policy: policy)
        XCTAssertEqual(click.observation.outcome, .changed)
        XCTAssertTrue(click.observation.changed)
        XCTAssertEqual(click.observation.samples, 3)
        XCTAssertEqual(click.observation.pixels, changed)
        XCTAssertNil(click.observation.jpeg)
        XCTAssertEqual(driver.thumbnailSamples, 3)
        XCTAssertEqual(driver.samplerRequests, 1)
        XCTAssertEqual(driver.fullCaptures, 1, "An observation sample encoded a picture")

        // Nothing changes before the timeout.
        driver.frames = [base]
        driver.frameIndex = 0
        let short = ObservationPolicy(timeout: .milliseconds(40), pollInterval: .milliseconds(5), pixelThreshold: 12,
                                      minChangedFraction: 0.005, focusRegion: nil, minRegionChangedFraction: 0.02,
                                      expectWindowDisappearance: false, targetWindowID: nil)
        let key = try await desktop.executeAndObserve(.key(name: "return"), for: 4242, baseline: baseline, policy: short)
        XCTAssertEqual(key.observation.outcome, .stalled)
        XCTAssertFalse(key.observation.changed)
        XCTAssertGreaterThan(key.observation.samples, 1)
        XCTAssertEqual(key.observation.pixels, base)
        XCTAssertEqual(driver.samplerRequests, 2)
        XCTAssertEqual(driver.fullCaptures, 1, "An observation sample encoded a picture")

        // The person takes control: no sample is taken.
        let monitor = HumanTakeoverMonitor(probe: MockHumanInputProbe())
        monitor.markHumanControl(reason: "I'm controlling it right now")
        let samplesBefore = driver.thumbnailSamples
        let taken = try await desktop.observeChange(from: baseline, pid: 4242, policy: short, takeover: monitor)
        XCTAssertEqual(taken.outcome, .humanTakeover)
        XCTAssertEqual(taken.samples, 0)

        // Another app comes to the front.
        driver.frontPID = 9999
        let switched = try await desktop.observeChange(from: baseline, pid: 4242, policy: short)
        XCTAssertEqual(switched.outcome, .frontAppChanged)
        XCTAssertTrue(switched.changed)
        XCTAssertEqual(driver.thumbnailSamples, samplesBefore)
        XCTAssertEqual(driver.fullCaptures, 1)
        driver.frontPID = 4242

        // Samples still stop at a changed display and at a missing Screen Recording permission.
        driver.bounds = CGRect(x: 0, y: 0, width: 1920, height: 1080)
        do {
            _ = try await desktop.observeChange(from: baseline, pid: 4242, policy: short)
            XCTFail("A sample of a changed display was compared")
        } catch {
            XCTAssertEqual(error.localizedDescription, "Display changed. Reopen Airglide.")
        }
        driver.bounds = testBounds
        driver.screenCaptureAuthorized = false
        do {
            _ = try await desktop.observeChange(from: baseline, pid: 4242, policy: short)
            XCTFail("A sample was taken without Screen Recording")
        } catch {
            XCTAssertEqual(error.localizedDescription, "Allow Screen Recording in System Settings, then reopen Airglide.")
        }
    }

    func testAnObservationLooksUpItsCaptureFilterOnce() async throws {
        final class Count: @unchecked Sendable {
            private let lock = NSLock()
            private var value = 0
            var current: Int { lock.withLock { value } }
            func add() -> Int { lock.withLock { value += 1; return value } }
        }
        let lookups = Count()
        let kept = KeptLookup<Int>()
        struct Unavailable: Error {}
        do {
            _ = try await kept.value { _ = lookups.add(); throw Unavailable() }
            XCTFail("A failed lookup returned a value")
        } catch is Unavailable {}
        for _ in 0..<3 {
            let value = try await kept.value { lookups.add() }
            XCTAssertEqual(value, 2)
        }
        XCTAssertEqual(lookups.current, 2)
    }

    // MARK: Keys reach only the app that has the keyboard

    @MainActor
    func testNoKeyIsPostedUntilTheAppHasTheKeyboard() async throws {
        let driver = MockDesktopDriver()
        let desktop = Desktop(id: 1, bounds: testBounds, driver: driver)
        let newTab = DesktopInput.key(name: "t", modifiers: [.command])

        // Airglide itself has the keyboard and the app never takes it back: nothing is pressed, and the reply says so.
        // Only the app taking the keyboard back ends that, so the app in front is asked once.
        driver.keyboardPID = getpid()
        driver.takesKeyboard = false
        let started = ContinuousClock.now
        do {
            try await desktop.perform(newTab, for: 4242)
            XCTFail("A key was posted while Airglide had the keyboard")
        } catch {
            XCTAssertEqual(error.localizedDescription, "Couldn’t bring Safari to the front, so nothing was pressed.")
        }
        XCTAssertTrue(driver.events.isEmpty)
        XCTAssertGreaterThanOrEqual(ContinuousClock.now - started, Desktop.keyboardWait)
        XCTAssertLessThan(ContinuousClock.now - started, Desktop.keyboardWait + .seconds(1))
        XCTAssertEqual(driver.broughtToFront, [4242])
        // Typing that falls back to keys waits the same way.
        driver.axWritable = false
        do {
            try await desktop.perform(.type(text: "hello"), for: 4242)
            XCTFail("Keys were typed while Airglide had the keyboard")
        } catch {}
        XCTAssertTrue(driver.events.isEmpty)

        // The keyboard comes back a moment later: the key follows.
        driver.keyboardPID = getpid()
        Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(100))
            driver.keyboardPID = 4242
        }
        try await desktop.perform(newTab, for: 4242)
        XCTAssertEqual(driver.events, [.keyDown(17, [.command], []), .keyUp(17, [.command], [])])

        // Accessibility cannot tell who has the keyboard while Safari is in front: the key goes at once and the check
        // after it decides what is said. The app in front is not asked to come forward: that can move the keyboard
        // elsewhere.
        driver.broughtToFront.removeAll()
        driver.takesKeyboard = true
        driver.events.removeAll()
        driver.keyboardPID = nil
        let sent = ContinuousClock.now
        try await desktop.perform(newTab, for: 4242)
        XCTAssertEqual(driver.events.count, 2)
        XCTAssertLessThan(ContinuousClock.now - sent, .milliseconds(300))
        XCTAssertTrue(driver.broughtToFront.isEmpty)

        // A click goes where the pointer is, so it needs no keyboard.
        driver.events.removeAll()
        driver.keyboardPID = getpid()
        try await desktop.perform(.click(at: CGPoint(x: 0.5, y: 0.5)), for: 4242)
        XCTAssertEqual(driver.events.count, 1)

        // An app that is not in front is asked to come forward, and then it gets the same short while.
        driver.frontPID = 9999
        driver.keyboardPID = 9999
        try await desktop.giveKeyboard(to: 4242)
        XCTAssertEqual(driver.broughtToFront, [4242])
        driver.frontPID = 9999
        driver.keyboardPID = 9999
        driver.takesKeyboard = false
        do {
            try await desktop.giveKeyboard(to: 4242)
            XCTFail("An app that never came forward was given keys")
        } catch {
            XCTAssertEqual(error.localizedDescription, "Couldn’t bring Safari to the front, so nothing was pressed.")
        }
    }

    @MainActor
    func testTheAddressBarCountsAsFocusedOnlyWhenATextFieldTookTheKeyboard() async throws {
        let driver = MockDesktopDriver()
        let desktop = Desktop(id: 1, bounds: testBounds, driver: driver)
        let address = try XCTUnwrap(KeyShortcut.named("cmd+l"))
        let page = WindowShape(windows: 1, title: "Apple", tabs: nil, typing: false)
        let field = WindowShape(windows: 1, title: "Apple", tabs: nil, typing: true)

        driver.shapes = [page, page, field]
        let focused = try await desktop.press(address, for: 4242)
        XCTAssertEqual(focused, .confirmed)
        XCTAssertEqual(try address.reply(in: "Safari", outcome: focused), "Pressed ⌘L in Safari")

        // The keys went out, but no text field took the keyboard.
        driver.shapes = [page]
        driver.shapeReads = 0
        let unseen = try await desktop.press(address, for: 4242)
        XCTAssertEqual(unseen, .unseen)
        XCTAssertThrowsError(try address.reply(in: "Safari", outcome: unseen)) { error in
            XCTAssertEqual(error.localizedDescription, "Sent ⌘L to Safari, but the address bar didn’t take the keyboard.")
        }

        // Accessibility gives no focused element: the reply claims only what was done.
        driver.shapes = [WindowShape(windows: 1, title: "Apple", tabs: nil)]
        driver.shapeReads = 0
        let unread = try await desktop.press(address, for: 4242)
        XCTAssertEqual(unread, .unchecked)
        XCTAssertEqual(try address.reply(in: "Safari", outcome: unread),
                       "Sent ⌘L to Safari. Couldn’t check whether the address bar took the keyboard.")
    }

    @MainActor
    func testAnotherProcessHoldingTheKeyboardIsAskedToLetGoOrNamedAndNothingIsPressed() async throws {
        let driver = MockDesktopDriver()
        let desktop = Desktop(id: 1, bounds: testBounds, driver: driver)
        let newTab = DesktopInput.key(name: "t", modifiers: [.command])
        driver.names = [777: "SSMenuAgent", 778: "", 779: "SecurityAgent", 780: "Spotlight", 781: "Japanese"]
        driver.bundles = [777: "com.apple.SSMenuAgent", 779: "com.apple.SecurityAgent", 780: "com.apple.Spotlight",
                          781: "com.apple.inputmethod.Kotoeri.RomajiTyping"]

        // Screen Sharing's menu agent holds the keyboard while Safari is in front. Asked, Safari takes it back and the
        // key goes.
        driver.keyboardPID = 777
        try await desktop.perform(newTab, for: 4242)
        XCTAssertEqual(driver.broughtToFront, [4242])
        XCTAssertEqual(driver.events, [.keyDown(17, [.command], []), .keyUp(17, [.command], [])])

        // It keeps the keyboard: nothing is pressed, and the reply names it.
        driver.events.removeAll()
        driver.broughtToFront.removeAll()
        driver.keyboardPID = 777
        driver.takesKeyboard = false
        let started = ContinuousClock.now
        do {
            try await desktop.perform(newTab, for: 4242)
            XCTFail("A key was pressed while Screen Sharing held the keyboard")
        } catch {
            XCTAssertEqual(error.localizedDescription, "Screen Sharing is holding the keyboard, so nothing was pressed in Safari.")
        }
        XCTAssertTrue(driver.events.isEmpty)
        XCTAssertEqual(driver.broughtToFront, [4242], "Safari was asked more than once")
        XCTAssertGreaterThanOrEqual(ContinuousClock.now - started, Desktop.keyboardWait)
        XCTAssertLessThan(ContinuousClock.now - started, Desktop.keyboardWait + .milliseconds(400))

        // A holder with no name.
        driver.keyboardPID = 778
        do {
            try await desktop.perform(newTab, for: 4242)
            XCTFail("A key was pressed while another app held the keyboard")
        } catch {
            XCTAssertEqual(error.localizedDescription, "Another app is holding the keyboard, so nothing was pressed in Safari.")
        }

        // A password dialog and Spotlight are in use: they are left alone, not asked to give the keyboard up, and
        // nothing is pressed, at once.
        for (owner, name) in [(pid_t(779), "A password dialog"), (pid_t(780), "Spotlight")] {
            driver.broughtToFront.removeAll()
            driver.keyboardPID = owner
            let at = ContinuousClock.now
            do {
                try await desktop.perform(newTab, for: 4242)
                XCTFail("A key was pressed into \(name)")
            } catch {
                XCTAssertEqual(error.localizedDescription, "\(name) is holding the keyboard, so nothing was pressed in Safari.")
            }
            XCTAssertTrue(driver.broughtToFront.isEmpty, name)
            XCTAssertLessThan(ContinuousClock.now - at, .milliseconds(200), name)
        }
        XCTAssertTrue(driver.events.isEmpty)

        // An input method's window passes its keys on to the app: the key goes at once.
        driver.keyboardPID = 781
        try await desktop.perform(newTab, for: 4242)
        XCTAssertEqual(driver.events.count, 2)
        XCTAssertTrue(driver.broughtToFront.isEmpty)

        // The holder lets go and nobody that can be named has the keyboard: the key goes, as with an unknown owner.
        driver.events.removeAll()
        driver.keyboardPID = 777
        Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(100))
            driver.keyboardPID = nil
        }
        try await desktop.perform(newTab, for: 4242)
        XCTAssertEqual(driver.events.count, 2)

        XCTAssertEqual(Desktop.holderName(name: "SSMenuAgent", bundle: nil), "Screen Sharing")
        XCTAssertEqual(Desktop.holderName(name: "Raycast", bundle: "com.raycast.macos"), "Raycast")
        XCTAssertNil(Desktop.holderName(name: nil, bundle: nil))
    }

    @MainActor
    func testAnAirglideWindowThatHasOrHadTheKeyboardLetsGoBeforeAnyKey() async throws {
        let driver = MockDesktopDriver()
        let desktop = Desktop(id: 1, bounds: testBounds, driver: driver)
        let newTab = DesktopInput.key(name: "t", modifiers: [.command])

        // Airglide's bar took the keyboard when it was clicked and is hidden now, so nothing else tells that it still
        // has it: it lets go, and Safari, in front all along, is asked to take the keyboard back before the key.
        driver.ownKeyWindow = "CommandPanel \"\" took the keyboard 40 ms ago and no app has come forward since"
        try await desktop.perform(newTab, for: 4242)
        XCTAssertEqual(driver.broughtToFront, [4242])
        XCTAssertEqual(driver.events, [.keyDown(17, [.command], []), .keyUp(17, [.command], [])])
        XCTAssertNil(driver.ownKeyWindow)

        // With no Airglide window holding the keyboard, the app in front is left as it is.
        driver.broughtToFront.removeAll()
        driver.events.removeAll()
        try await desktop.perform(newTab, for: 4242)
        XCTAssertTrue(driver.broughtToFront.isEmpty)
        XCTAssertEqual(driver.events.count, 2)

        // The panel moments are noted as they happen: a window that took the keyboard after the last app came
        // forward may still hold it; one that took it before does not.
        let moments = OwnKeyboard()
        XCTAssertFalse(moments.mayHoldKeyboard)
        let start = ContinuousClock.now
        moments.appCameForward(at: start)
        moments.took(by: "CommandPanel \"\"", at: start + .milliseconds(10))
        XCTAssertTrue(moments.mayHoldKeyboard)
        moments.appCameForward(at: start + .milliseconds(20))
        XCTAssertFalse(moments.mayHoldKeyboard)
        XCTAssertEqual(KeyReport.ago(start, now: start + .milliseconds(312), never: "never"), "312 ms ago")
        XCTAssertEqual(KeyReport.ago(nil, never: "never"), "never")
    }

    @MainActor
    func testWindowsThatCannotBeReadAfterTheKeyCannotSayNothingHappened() async throws {
        let driver = MockDesktopDriver()
        let desktop = Desktop(id: 1, bounds: testBounds, driver: driver)
        let newTab = try XCTUnwrap(KeyShortcut.named("cmd+t"))
        // Safari's windows read before the key and never after it: that is no sign that no tab opened.
        driver.shapes = [WindowShape(windows: 1, title: "Apple", tabs: nil), nil]
        let started = ContinuousClock.now
        let outcome = try await desktop.press(newTab, for: 4242)
        XCTAssertEqual(outcome, .unchecked)
        XCTAssertLessThan(ContinuousClock.now - started, Desktop.keyboardWait + .milliseconds(400))
        // A shortcut that nothing checks claims only what was done, as before.
        XCTAssertEqual(try XCTUnwrap(KeyShortcut.named("cmd+c")).reply(in: "Safari", outcome: .unchecked), "Sent ⌘C to Safari")
        let replies = try ["cmd+w", "cmd+n", "ctrl+tab", "cmd+l"].map {
            try XCTUnwrap(KeyShortcut.named($0)).reply(in: "Safari", outcome: .unchecked)
        }
        XCTAssertEqual(replies, ["Sent ⌘W to Safari. Couldn’t check whether anything closed.",
                                 "Sent ⌘N to Safari. Couldn’t check whether a new window opened.",
                                 "Sent ⌃⇥ to Safari. Couldn’t check whether the tab changed.",
                                 "Sent ⌘L to Safari. Couldn’t check whether the address bar took the keyboard."])
    }

    func testEachShortcutSaysItDidNotHappenOnlyWhereAReadingCanProveIt() {
        func judge(_ effect: ShortcutEffect, _ before: WindowShape, _ after: WindowShape?) -> String {
            switch effect.judge(from: before, to: after) {
            case .happened: return "happened"
            case .didNotHappen: return "did not happen"
            case .cannotTell: return "cannot tell"
            }
        }
        // Safari opened again on a restored Start Page, its tabs not counted.
        let start = WindowShape(windows: 2, title: "Start Page", tabs: nil, tabsMissing: "the tab bar gave no tabs to count")
        let two = WindowShape(windows: 2, title: "Start Page", tabs: 2, selectedTab: 1)
        let three = WindowShape(windows: 2, title: "Start Page", tabs: 3, selectedTab: 2)
        let lone = WindowShape(windows: 1, title: "Long page", tabs: nil, noTabBar: true)

        // A new tab. One opened from a Start Page is titled Start Page too: same title, same windows and the tabs
        // uncounted cannot tell.
        XCTAssertEqual(judge(.newTab, start, start), "cannot tell")
        XCTAssertEqual(judge(.newTab, two, three), "happened", "tabs 2 to 3 with the same title")
        XCTAssertEqual(judge(.newTab, two, two), "did not happen")
        XCTAssertEqual(judge(.newTab, two, start), "cannot tell")
        XCTAssertEqual(judge(.newTab, start, WindowShape(windows: 3, title: "Start Page", tabs: nil)), "happened")
        XCTAssertEqual(judge(.newTab, WindowShape(windows: 1, title: "Long page", tabs: nil),
                             WindowShape(windows: 1, title: "Start Page", tabs: nil)), "happened")
        XCTAssertEqual(judge(.newTab, lone, WindowShape(windows: 1, title: "Long page", tabs: 2)), "happened")
        XCTAssertEqual(judge(.newTab, lone, lone), "cannot tell", "no tab bar both times proves nothing")
        XCTAssertEqual(judge(.newTab, two, nil), "cannot tell")

        // A closed tab or window.
        XCTAssertEqual(judge(.closed, three, two), "happened")
        XCTAssertEqual(judge(.closed, two, WindowShape(windows: 2, title: "Start Page", tabs: nil, noTabBar: true)), "happened")
        XCTAssertEqual(judge(.closed, two, WindowShape(windows: 1, title: "Start Page", tabs: nil)), "happened")
        XCTAssertEqual(judge(.closed, two, two), "did not happen")
        XCTAssertEqual(judge(.closed, start, start), "cannot tell")
        XCTAssertEqual(judge(.closed, lone, lone), "cannot tell")
        XCTAssertEqual(judge(.closed, two, nil), "cannot tell")

        // The next or previous tab: another tab in front with the same title counts, by its place.
        XCTAssertEqual(judge(.otherTab, three, WindowShape(windows: 2, title: "Start Page", tabs: 3, selectedTab: 0)), "happened")
        XCTAssertEqual(judge(.otherTab, two, WindowShape(windows: 2, title: "Apple", tabs: 2)), "happened")
        XCTAssertEqual(judge(.otherTab, three, three), "did not happen")
        XCTAssertEqual(judge(.otherTab, WindowShape(windows: 1, title: "A", tabs: 1), WindowShape(windows: 1, title: "A", tabs: 1)),
                       "did not happen")
        XCTAssertEqual(judge(.otherTab, start, start), "cannot tell")
        XCTAssertEqual(judge(.otherTab, two, WindowShape(windows: 2, title: "Start Page", tabs: 2)), "cannot tell")

        // A new window: the window count is always read with the windows, so it can prove nothing opened.
        XCTAssertEqual(judge(.newWindow, start, WindowShape(windows: 3, title: "Start Page", tabs: nil)), "happened")
        XCTAssertEqual(judge(.newWindow, start, start), "did not happen")
        XCTAssertEqual(judge(.newWindow, start, nil), "cannot tell")

        // The address bar.
        let page = WindowShape(windows: 1, title: "Apple", tabs: nil, typing: false)
        XCTAssertEqual(judge(.addressBar, page, WindowShape(windows: 1, title: "Apple", tabs: nil, typing: true)), "happened")
        XCTAssertEqual(judge(.addressBar, page, page), "did not happen")
        XCTAssertEqual(judge(.addressBar, page, WindowShape(windows: 1, title: "Apple", tabs: nil)), "cannot tell")

        XCTAssertEqual(start.tabsText, "not counted: the tab bar gave no tabs to count")
        XCTAssertEqual(three.tabsText, "3 counted, tab 3 in front")
        XCTAssertEqual(lone.tabsText, "no tab bar")
        XCTAssertEqual(two.text, "2 window(s), title “Start Page”, tabs 2 counted, tab 2 in front")
    }

    @MainActor
    func testANewTabFromAStartPageIsSeenByTheTabCountAndCannotBeDeniedWithoutIt() async throws {
        let driver = MockDesktopDriver()
        let desktop = Desktop(id: 1, bounds: testBounds, driver: driver)
        let newTab = try XCTUnwrap(KeyShortcut.named("cmd+t"))
        // The tabs counted: two Start Pages, then three.
        driver.shapes = [WindowShape(windows: 2, title: "Start Page", tabs: 2), WindowShape(windows: 2, title: "Start Page", tabs: 3)]
        let opened = try await desktop.press(newTab, for: 4242)
        XCTAssertEqual(opened, .confirmed)
        // The tabs not counted, the title and windows the same: the reply says it could not check, never that no tab opened.
        driver.shapes = [WindowShape(windows: 2, title: "Start Page", tabs: nil, tabsMissing: "the tab bar gave no tabs to count")]
        driver.shapeReads = 0
        let unknown = try await desktop.press(newTab, for: 4242)
        XCTAssertEqual(unknown, .unchecked)
        XCTAssertEqual(try newTab.reply(in: "Safari", outcome: unknown), "Sent ⌘T to Safari. Couldn’t check whether a new tab opened.")
    }

    @MainActor
    func testTabsAreCountedFromTheTabBarsListOrItsTabButtonsUnderIt() {
        // Stand-in elements: each is told apart by its process number, and the reading answers from a table.
        func element(_ number: pid_t) -> AXUIElement { AXUIElementCreateApplication(number) }
        var table: [pid_t: [String: CFTypeRef]] = [:]
        let read: (AXUIElement, String) -> CFTypeRef? = { node, name in
            var number: pid_t = 0
            _ = AXUIElementGetPid(node, &number)
            return table[number]?[name]
        }
        // A tab bar that lists its tabs.
        table[90_001] = [kAXTabsAttribute: [element(90_002), element(90_003), element(90_004)] as CFArray]
        table[90_003] = [kAXValueAttribute: NSNumber(value: 1)]
        var tabs = LiveDesktopDriver.tabs(in: element(90_001), read: read)
        XCTAssertEqual(tabs.count, 3)
        XCTAssertEqual(tabs.selected, 1)

        // One that does not: its tab buttons sit a level down, each in a group of its own.
        table[90_010] = [kAXChildrenAttribute: [element(90_011), element(90_012)] as CFArray]
        table[90_011] = [kAXRoleAttribute: kAXGroupRole as CFString, kAXChildrenAttribute: [element(90_013)] as CFArray]
        table[90_012] = [kAXRoleAttribute: kAXGroupRole as CFString, kAXChildrenAttribute: [element(90_014)] as CFArray]
        table[90_013] = [kAXRoleAttribute: kAXRadioButtonRole as CFString, kAXValueAttribute: NSNumber(value: 0)]
        table[90_014] = [kAXRoleAttribute: kAXButtonRole as CFString, kAXSubroleAttribute: "AXTabButton" as CFString,
                         kAXSelectedAttribute: NSNumber(value: true)]
        tabs = LiveDesktopDriver.tabs(in: element(90_010), read: read)
        XCTAssertEqual(tabs.count, 2)
        XCTAssertEqual(tabs.selected, 1)

        // A tab bar with nothing that reads as a tab is no count: it is not taken for none.
        table[90_020] = [kAXChildrenAttribute: [element(90_021)] as CFArray]
        table[90_021] = [kAXRoleAttribute: kAXButtonRole as CFString]
        tabs = LiveDesktopDriver.tabs(in: element(90_020), read: read)
        XCTAssertNil(tabs.count)
    }

    func testAPagePositionSaysWhichReadingSawItMoveOrStay() {
        let top = PagePosition(scrollBar: 0, firstLineTop: 120)
        XCTAssertEqual(PagePosition(scrollBar: 0.067, firstLineTop: 120).moved(since: top)?.moved, true)
        XCTAssertEqual(PagePosition(scrollBar: 0.067, firstLineTop: 120).moved(since: top)?.by,
                       "the scroll bar went from 0.000 to 0.067")
        // Without a scroll bar, as on a page whose scroll bars are hidden, the first line tells.
        XCTAssertEqual(PagePosition(scrollBar: nil, firstLineTop: -480).moved(since: PagePosition(scrollBar: nil, firstLineTop: 120))?.by,
                       "the first line went from y 120 to y -480")
        XCTAssertEqual(top.moved(since: top)?.moved, false)
        XCTAssertEqual(top.moved(since: top)?.by, "the scroll bar stayed at 0.000 and the first line stayed at y 120")
        // One reading that moved is enough, whatever the other says.
        XCTAssertEqual(PagePosition(scrollBar: 0, firstLineTop: -480).moved(since: top)?.moved, true)
        // Nothing read both times cannot tell.
        XCTAssertNil(PagePosition(scrollBar: nil, firstLineTop: nil).moved(since: top))
        XCTAssertNil(top.moved(since: PagePosition()))
    }

    @MainActor
    func testThePageMovedCheckIsDefiniteWhereAReadingTellsAndSaysSoWhereNoneDoes() async throws {
        let driver = MockDesktopDriver()
        let desktop = Desktop(id: 1, bounds: testBounds, driver: driver)
        let pageDown = try XCTUnwrap(KeyShortcut.named("pagedown"))
        let base = blankFrame(40)
        var changed = base
        paintRect(in: &changed, x: 10, y: 10, w: 100, h: 50, value: 200)
        let top = PagePosition(scrollBar: 0, firstLineTop: 120)
        let down = PagePosition(scrollBar: 0.067, firstLineTop: -480)
        func press(screen frames: [[UInt8]]?, page positions: [PagePosition]) async throws -> KeyOutcome {
            driver.screenCaptureAuthorized = frames != nil
            driver.frames = frames ?? [base]
            driver.frameIndex = 0
            driver.pagePositions = positions
            driver.pageReads = 0
            return try await desktop.press(pageDown, for: 4242)
        }

        // The screen looks the same, as a page of like lines can after a page down, but the page's position moved.
        var outcome = try await press(screen: [base], page: [top, down])
        XCTAssertEqual(outcome, .confirmed)
        // Both readings saw it stay.
        outcome = try await press(screen: [base], page: [top])
        XCTAssertEqual(outcome, .unseen)
        // Both saw it move; the position is read once, right after the screen changed.
        outcome = try await press(screen: [base, changed], page: [top, down])
        XCTAssertEqual(outcome, .confirmed)
        // The screen changed but the page's position did not: the two disagree, so the reply cannot tell.
        outcome = try await press(screen: [base, changed], page: [top])
        XCTAssertEqual(outcome, .unchecked)

        // Without Screen Recording, which Airglide never asks for here, the page's position alone tells, both ways.
        let started = ContinuousClock.now
        outcome = try await press(screen: nil, page: [top, top, down])
        XCTAssertEqual(outcome, .confirmed)
        XCTAssertLessThan(ContinuousClock.now - started, .milliseconds(400), "A page that moved waited for the whole check")
        outcome = try await press(screen: nil, page: [top])
        XCTAssertEqual(outcome, .unseen)
        // No page found, or one whose position reads nothing: nothing can tell, and the reply says so.
        outcome = try await press(screen: nil, page: [])
        XCTAssertEqual(outcome, .unchecked)
        outcome = try await press(screen: nil, page: [PagePosition()])
        XCTAssertEqual(outcome, .unchecked)
        XCTAssertEqual(try pageDown.reply(in: "Safari", outcome: outcome),
                       "Sent page down to Safari. Couldn’t check whether the page moved.")
        // The page could be read before the key and not after it.
        outcome = try await press(screen: nil, page: [top, PagePosition()])
        XCTAssertEqual(outcome, .unchecked)

        // A person who takes control during the check leaves it unable to tell, whatever the screen shows.
        let monitor = HumanTakeoverMonitor(probe: MockHumanInputProbe())
        driver.onEvent = { event in
            if case .keyUp = event { MainActor.assumeIsolated { monitor.markHumanControl(reason: "a person took the mouse") } }
        }
        driver.screenCaptureAuthorized = true
        driver.frames = [base, changed]
        driver.frameIndex = 0
        driver.pagePositions = []
        outcome = try await desktop.press(pageDown, for: 4242, takeover: monitor)
        XCTAssertEqual(outcome, .unchecked)
    }

    @MainActor
    func testTheKeyThatSentATypedRequestIsNotTakenForAPersonTakingOver() async {
        let probe = MockHumanInputProbe()
        var clock = ContinuousClock.now
        let monitor = HumanTakeoverMonitor(probe: probe, pointerTolerance: 16, syntheticGraceWindow: .milliseconds(45),
                                           yieldCooldown: .milliseconds(500), now: { clock })
        // Return went up 10 ms before the route began, and the first check comes 70 ms after: the Return is 80 ms old,
        // inside the window for physical input, but older than the route, so it is the request, not a takeover.
        await monitor.arm()
        clock += .milliseconds(70)
        probe.idleSeconds = 0.08
        XCTAssertNil(monitor.checkTakeover(expectedFrontPID: 4242, currentFrontPID: 4242))
        // A person's click 20 ms ago, after the route began, still pauses it, as before.
        probe.idleSeconds = 0.02
        XCTAssertEqual(monitor.checkTakeover(expectedFrontPID: 4242, currentFrontPID: 4242)?.kind, .hardwareInput)

        // Return still down when the route begins: it waits for the key to come up.
        probe.submitKeyDown = [true, true, true, true, true]
        var started = ContinuousClock.now
        await monitor.arm()
        XCTAssertGreaterThanOrEqual(ContinuousClock.now - started, .milliseconds(40))
        XCTAssertTrue(probe.submitKeyDown.isEmpty)
        // A key held down past the bound does not hold the route up any longer.
        probe.submitKeyDown = Array(repeating: true, count: 1000)
        started = ContinuousClock.now
        await monitor.arm()
        XCTAssertGreaterThanOrEqual(ContinuousClock.now - started, HumanTakeoverMonitor.submitKeyWait)
        XCTAssertLessThan(ContinuousClock.now - started, HumanTakeoverMonitor.submitKeyWait + .milliseconds(200))
        // Nothing down, as for a spoken request: no wait at all.
        probe.submitKeyDown = []
        started = ContinuousClock.now
        await monitor.arm()
        XCTAssertLessThan(ContinuousClock.now - started, .milliseconds(20))
    }

    @MainActor
    func testATypedRequestsKeyGoesOutAndAPersonsInputAfterItStillPauses() async throws {
        let driver = MockDesktopDriver()
        let desktop = Desktop(id: 1, bounds: testBounds, driver: driver)
        let probe = MockHumanInputProbe()
        let monitor = HumanTakeoverMonitor(probe: probe)
        let newTab = DesktopInput.key(name: "t", modifiers: [.command])
        // The Return that sent "open a new tab" went up 50 ms ago, and the route begins at once.
        probe.idleSeconds = 0.05
        await monitor.arm()
        try await desktop.perform(newTab, for: 4242, takeover: monitor)
        XCTAssertEqual(driver.events.count, 2)

        // A person clicks after the route began: the task pauses, exactly as before.
        driver.events.removeAll()
        let other = HumanTakeoverMonitor(probe: probe)
        await other.arm()
        try await Task.sleep(for: .milliseconds(200))
        probe.idleSeconds = 0.01
        do {
            try await desktop.perform(newTab, for: 4242, takeover: other)
            XCTFail("A key was pressed while a person was using the mouse")
        } catch {
            XCTAssertEqual(error.localizedDescription,
                           "Paused because you took control (Physical keyboard or mouse input detected.). Say “go ahead and take control” to resume.")
        }
        XCTAssertTrue(driver.events.isEmpty)
    }

    @MainActor
    func testAirglidesOwnKeyIsNotTakenForAPersonsInput() {
        let probe = MockHumanInputProbe()
        var clock = ContinuousClock.now
        let monitor = HumanTakeoverMonitor(probe: probe, pointerTolerance: 16, syntheticGraceWindow: .milliseconds(45),
                                           yieldCooldown: .milliseconds(500), now: { clock })
        // Airglide's key goes up, and the check after it comes 80 ms later, past the grace window. The system dates its
        // last hardware input at that key, since Airglide posts keys where a keyboard's go: that is not a person.
        monitor.recordSyntheticInput()
        clock += .milliseconds(80)
        probe.idleSeconds = 0.079
        XCTAssertNil(monitor.checkTakeover(expectedFrontPID: 4242, currentFrontPID: 4242))
        // Input 70 ms after Airglide's own is a person's.
        probe.idleSeconds = 0.01
        XCTAssertEqual(monitor.checkTakeover(expectedFrontPID: 4242, currentFrontPID: 4242)?.kind, .hardwareInput)
    }

    @MainActor
    func testAKeyThatCameBackToAirglideIsPressedOnceMoreAfterTheAppTakesTheKeyboard() async throws {
        let driver = MockDesktopDriver()
        let desktop = Desktop(id: 1, bounds: testBounds, driver: driver)
        let newTab = DesktopInput.key(name: "t", modifiers: [.command])

        // The first key reached Airglide itself, so it reached nothing else: Safari is asked to take the keyboard and
        // the key goes once more.
        driver.keysComingBack = 1
        try await desktop.perform(newTab, for: 4242)
        XCTAssertEqual(driver.events, [.keyDown(17, [.command], []), .keyUp(17, [.command], []),
                                       .keyDown(17, [.command], []), .keyUp(17, [.command], [])])
        XCTAssertEqual(driver.broughtToFront, [4242])

        // It comes back again: nothing was pressed, and the error says so instead of claiming a press.
        driver.events.removeAll()
        driver.broughtToFront.removeAll()
        driver.keysComingBack = 5
        do {
            try await desktop.perform(newTab, for: 4242)
            XCTFail("A key that never left Airglide was taken as pressed")
        } catch {
            XCTAssertEqual(error.localizedDescription,
                           "The keyboard stayed with Airglide, so nothing was pressed in Safari. Click Safari, then try again.")
        }
        XCTAssertEqual(driver.events.count, 4, "The key was sent more than twice")
        XCTAssertEqual(driver.broughtToFront, [4242])
    }

    @MainActor
    func testAShortcutCountsAsPressedOnlyWhenItsEffectIsSeen() async throws {
        let driver = MockDesktopDriver()
        let desktop = Desktop(id: 1, bounds: testBounds, driver: driver)
        let newTab = try XCTUnwrap(KeyShortcut.named("cmd+t"))
        let apple = WindowShape(windows: 1, title: "Apple", tabs: 1)

        // A second tab shows two tabs.
        driver.shapes = [apple, apple, WindowShape(windows: 1, title: "Start Page", tabs: 2)]
        let opened = try await desktop.press(newTab, for: 4242)
        XCTAssertEqual(opened, .confirmed)
        XCTAssertEqual(try newTab.reply(in: "Safari", outcome: opened), "Pressed ⌘T in Safari")

        // The keys went out, but the window stayed as it was, its one tab counted both times.
        driver.shapes = [apple]
        driver.shapeReads = 0
        let started = ContinuousClock.now
        let unseen = try await desktop.press(newTab, for: 4242)
        XCTAssertEqual(unseen, .unseen)
        XCTAssertGreaterThanOrEqual(ContinuousClock.now - started, Desktop.keyboardWait)
        XCTAssertThrowsError(try newTab.reply(in: "Safari", outcome: unseen)) { error in
            XCTAssertEqual(error.localizedDescription, "Sent ⌘T to Safari, but no new tab opened.")
        }

        // Nothing can read Safari's windows: the reply says the check could not tell.
        driver.shapes = []
        driver.shapeReads = 0
        let unread = try await desktop.press(newTab, for: 4242)
        XCTAssertEqual(unread, .unchecked)
        XCTAssertEqual(try newTab.reply(in: "Safari", outcome: unread), "Sent ⌘T to Safari. Couldn’t check whether a new tab opened.")
        // Copy has no check at all.
        let copied = try await desktop.press(try XCTUnwrap(KeyShortcut.named("cmd+c")), for: 4242)
        XCTAssertEqual(copied, .unchecked)
        XCTAssertEqual(driver.shapeReads, 1, "Copy read the windows although nothing checks it")

        // Page down: the screen moves, or it does not, or it cannot be seen without Screen Recording.
        let pageDown = try XCTUnwrap(KeyShortcut.named("pagedown"))
        let base = blankFrame(40)
        var moved = base
        paintRect(in: &moved, x: 10, y: 10, w: 100, h: 50, value: 200)
        driver.frames = [base, moved]
        driver.frameIndex = 0
        let scrolled = try await desktop.press(pageDown, for: 4242)
        XCTAssertEqual(scrolled, .confirmed)
        driver.frames = [base]
        driver.frameIndex = 0
        let still = try await desktop.press(pageDown, for: 4242)
        XCTAssertEqual(still, .unseen)
        XCTAssertThrowsError(try pageDown.reply(in: "Safari", outcome: still)) { error in
            XCTAssertEqual(error.localizedDescription, "Sent page down to Safari, but the page didn’t move.")
        }
        driver.screenCaptureAuthorized = false
        let unseenScreen = try await desktop.press(pageDown, for: 4242)
        XCTAssertEqual(unseenScreen, .unchecked)
        XCTAssertEqual(try pageDown.reply(in: "Safari", outcome: .unchecked),
                       "Sent page down to Safari. Couldn’t check whether the page moved.")
        XCTAssertEqual(try pageDown.reply(in: "Safari", outcome: .confirmed), "Pressed page down in Safari")

        // No key is pressed at all while Airglide keeps the keyboard, even after Safari is asked to take it.
        driver.keyboardPID = getpid()
        driver.takesKeyboard = false
        driver.events.removeAll()
        do {
            _ = try await desktop.press(newTab, for: 4242)
            XCTFail("A shortcut was pressed while another app had the keyboard")
        } catch {
            XCTAssertEqual(error.localizedDescription, "Couldn’t bring Safari to the front, so nothing was pressed.")
        }
        XCTAssertTrue(driver.events.isEmpty)
    }

    func testWhatEachShortcutShouldVisiblyChange() throws {
        func effect(_ text: String) throws -> ShortcutEffect? { try XCTUnwrap(KeyShortcut.named(text)).effect }
        XCTAssertEqual(try effect("cmd+t"), .newTab)
        XCTAssertEqual(try effect("cmd+w"), .closed)
        XCTAssertEqual(try effect("cmd+shift+w"), .closed)
        XCTAssertEqual(try effect("cmd+n"), .newWindow)
        XCTAssertEqual(try effect("ctrl+tab"), .otherTab)
        XCTAssertEqual(try effect("pagedown"), .pageMoved)
        XCTAssertNil(try effect("cmd+c"))
        XCTAssertNil(try effect("cmd+z"))

        // A window whose controls were all looked at without finding a tab bar has one tab.
        let one = WindowShape(windows: 1, title: "Apple", tabs: nil, noTabBar: true)
        XCTAssertTrue(ShortcutEffect.newTab.seen(from: one, to: WindowShape(windows: 1, title: "Apple", tabs: 2)))
        XCTAssertTrue(ShortcutEffect.newTab.seen(from: one, to: WindowShape(windows: 2, title: "Apple", tabs: nil)))
        XCTAssertFalse(ShortcutEffect.newTab.seen(from: one, to: one))
        XCTAssertFalse(ShortcutEffect.newTab.seen(from: one, to: nil))
        let two = WindowShape(windows: 1, title: "News", tabs: 2)
        XCTAssertTrue(ShortcutEffect.closed.seen(from: two, to: WindowShape(windows: 1, title: "News", tabs: nil, noTabBar: true)))
        XCTAssertTrue(ShortcutEffect.closed.seen(from: two, to: WindowShape(windows: 1, title: "Apple", tabs: 2)))
        // Windows that cannot be read after the key are no sign that anything closed.
        XCTAssertFalse(ShortcutEffect.closed.seen(from: one, to: nil))
        XCTAssertFalse(ShortcutEffect.closed.seen(from: two, to: two))
        XCTAssertTrue(ShortcutEffect.otherTab.seen(from: two, to: WindowShape(windows: 1, title: "Apple", tabs: 2)))
        XCTAssertFalse(ShortcutEffect.otherTab.seen(from: two, to: two))

        let close = try XCTUnwrap(KeyShortcut.named("cmd+w"))
        XCTAssertEqual(try close.reply(in: "Safari", outcome: .confirmed), "Pressed ⌘W in Safari")
        XCTAssertThrowsError(try close.reply(in: "Safari", outcome: .unseen)) { error in
            XCTAssertEqual(error.localizedDescription, "Sent ⌘W to Safari, but nothing closed.")
        }
        XCTAssertEqual(try XCTUnwrap(KeyShortcut.named("cmd+c")).reply(in: "Safari", outcome: .unchecked), "Sent ⌘C to Safari")
    }

    // MARK: Keys as a keyboard presses them

    @MainActor
    func testEachKeyIsOneDownAndOneUpWithItsFlagsHeldThirtyMilliseconds() async throws {
        let driver = MockDesktopDriver()
        let desktop = Desktop(id: 1, bounds: testBounds, driver: driver)
        var times: [ContinuousClock.Instant] = []
        driver.onEvent = { _ in times.append(.now) }
        // One key-down and one key-up, both with the modifier flags, and no events for the modifier keys themselves.
        try await desktop.perform(try DesktopInput(action: Action(action: .key, text: "cmd+shift+z")), for: 4242)
        XCTAssertEqual(driver.events, [.keyDown(6, [.shift, .command], []), .keyUp(6, [.shift, .command], [])])
        XCTAssertEqual(times.count, 2)
        XCTAssertGreaterThanOrEqual(times[1] - times[0], KeyStroke.hold)
        XCTAssertEqual(KeyStroke.hold, .milliseconds(30))

        // Page down goes out with no flags at all.
        driver.events.removeAll()
        try await desktop.perform(try DesktopInput(action: Action(action: .key, text: "pagedown")), for: 4242)
        XCTAssertEqual(driver.events, [.keyDown(121, [], []), .keyUp(121, [], [])])
        XCTAssertEqual(KeyStroke.flags(121, []), [])
        XCTAssertEqual(KeyStroke.flags(125, []), [])
        XCTAssertEqual(KeyStroke.flags(17, [.command]), .maskCommand)

        // Typed characters sent as keys are held the same way.
        driver.events.removeAll()
        times.removeAll()
        driver.axWritable = false
        try await desktop.perform(.type(text: "hi"), for: 4242)
        XCTAssertEqual(driver.events, [.keyDown(0, [], [104]), .keyUp(0, [], [104]), .keyDown(0, [], [105]), .keyUp(0, [], [105])])
        XCTAssertGreaterThanOrEqual(times[1] - times[0], KeyStroke.hold)

        // A key that went down comes up even when the press is stopped during the hold.
        driver.events.removeAll()
        let stopped = Task { @MainActor in
            try await desktop.perform(.key(name: "t", modifiers: [.command]), for: 4242)
        }
        try await Task.sleep(for: .milliseconds(10))
        stopped.cancel()
        _ = try? await stopped.value
        XCTAssertEqual(driver.events.filter { if case .keyDown = $0 { return true }; return false }.count,
                       driver.events.filter { if case .keyUp = $0 { return true }; return false }.count)

        XCTAssertEqual(KeyStroke.name(17, [.command]), "⌘ key 17")
        XCTAssertEqual(KeyStroke.name(121, []), "key 121")
        // The report is off unless the app is launched with --key-report.
        XCTAssertFalse(KeyReport.enabled)
    }

    func testCalculatorsDisplaySaysWhetherItsKeysTook() {
        XCTAssertEqual(Calculator.outcome(after: "7", before: ["0"], now: ["7"]), .confirmed)
        XCTAssertEqual(Calculator.outcome(after: "7", before: ["12"], now: ["127"]), .confirmed)
        XCTAssertEqual(Calculator.outcome(after: "789", before: nil, now: ["789"]), .confirmed)
        XCTAssertEqual(Calculator.outcome(after: "7", before: ["0"], now: ["0"]), .unseen)
        XCTAssertEqual(Calculator.outcome(after: "7", before: ["0"], now: nil), .unchecked)
        // Pressing 0 on a 0 leaves the display as it was, so it cannot tell.
        XCTAssertEqual(Calculator.outcome(after: "0", before: ["0"], now: ["0"]), .unchecked)
        // A sum ends on its result, grouping and the minus sign read as Calculator writes them.
        XCTAssertEqual(Calculator.outcome(after: "C2+2=", before: ["12"], now: ["4"]), .confirmed)
        XCTAssertEqual(Calculator.outcome(after: "C999+1=", before: ["0"], now: ["1,000"]), .confirmed)
        XCTAssertEqual(Calculator.outcome(after: "C2-5=", before: ["0"], now: ["−3"]), .confirmed)
        XCTAssertEqual(Calculator.outcome(after: "C2+2=", before: ["12"], now: ["12"]), .unseen)
        XCTAssertEqual(Calculator.outcome(after: "C1/3=", before: ["0"], now: ["0.3333333333"]), .confirmed)
        // A display that changed some other way cannot tell, so it is never called a failure.
        XCTAssertEqual(Calculator.outcome(after: "C2+2=", before: ["0"], now: ["5"]), .unchecked)
        // Pressing 7 after a sum starts a new number.
        XCTAssertEqual(Calculator.outcome(after: "7", before: ["2+2", "4"], now: ["2+2", "7"]), .confirmed)
        // A reading with no number in it never reached the display, so it cannot say the display stayed.
        XCTAssertEqual(Calculator.outcome(after: "7", before: ["Basic"], now: ["Basic"]), .unchecked)
        XCTAssertEqual(Calculator.outcome(after: "C2+2=", before: [], now: ["Basic"]), .unchecked)
    }

    @MainActor
    func testTheCalculatorDisplayCheckEndsInBoundedTime() async {
        // A display that cannot be read ends the check at once: it says nothing either way.
        var started = ContinuousClock.now
        var seen = await Calculator.displayCheck(after: "7", before: nil) { nil }
        XCTAssertEqual(seen, .unchecked)
        XCTAssertLessThan(ContinuousClock.now - started, .milliseconds(200))

        // A display that reads but never shows the key ends at the wait, even when each read is slow.
        started = ContinuousClock.now
        seen = await Calculator.displayCheck(after: "7", before: ["0"], wait: .milliseconds(300)) {
            Thread.sleep(forTimeInterval: 0.1)
            return ["0"]
        }
        XCTAssertEqual(seen, .unseen)
        XCTAssertLessThan(ContinuousClock.now - started, .milliseconds(700))

        // A display that shows the key ends the check as soon as it is read.
        started = ContinuousClock.now
        seen = await Calculator.displayCheck(after: "7", before: ["0"]) { ["7"] }
        XCTAssertEqual(seen, .confirmed)
        XCTAssertLessThan(ContinuousClock.now - started, .milliseconds(200))
        XCTAssertEqual(Calculator.searchBudget, .milliseconds(250))
    }
}
