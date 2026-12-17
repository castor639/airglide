import AppKit
import ScreenCaptureKit

struct Desktop {
    let id: CGDirectDisplayID
    let bounds: CGRect
    let frame: CGRect
    private let driver: any DesktopDriver

    @MainActor
    init(screen: NSScreen) {
        // A screen can briefly lack its number while displays are being reconfigured.
        id = (screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber)?.uint32Value ?? kCGNullDirectDisplay
        bounds = CGDisplayBounds(id)
        frame = screen.frame
        driver = LiveDesktopDriver()
        // From the first screen on, Airglide notes when its own windows take the keyboard.
        OwnKeyboard.shared.start()
    }

    init(
        id: CGDirectDisplayID,
        bounds: CGRect,
        frame: CGRect? = nil,
        driver: any DesktopDriver = LiveDesktopDriver()
    ) {
        self.id = id
        self.bounds = bounds
        self.frame = frame ?? bounds
        self.driver = driver
    }

    func globalPoint(for normalized: CGPoint) -> CGPoint {
        let localX = min(max(0, bounds.width - 1), normalized.x * bounds.width)
        let localY = min(max(0, bounds.height - 1), normalized.y * bounds.height)
        return CGPoint(x: bounds.minX + localX, y: bounds.minY + localY)
    }

    static func pixelDiff(
        before: [UInt8],
        after: [UInt8],
        width: Int = 128,
        height: Int = 80,
        threshold: Int = 12,
        region: CGRect? = nil
    ) -> PixelDiff {
        PixelDiff.compute(before: before, after: after, width: width, height: height, threshold: threshold, region: region)
    }

    func screenshot() async throws -> (jpeg: Data, pixels: [UInt8]) {
        try Task.checkCancellation()
        guard driver.isScreenCaptureAuthorized() else {
            throw UserIssue("Allow Screen Recording in System Settings, then reopen Airglide.")
        }
        let started = ContinuousClock.now
        return try await Timings.captured(driver.captureScreen(displayID: id, expectedBounds: bounds), since: started)
    }

    @MainActor
    func perform(_ step: Action, for pid: pid_t) throws {
        try Task.checkCancellation()
        _ = try step.validated()
        guard step.control == nil else { throw UserIssue("Choose a control from the current window.") }
        try validateTarget(pid: pid, takeover: nil)

        let local = step.position(in: bounds.size)
        let point = CGPoint(x: bounds.minX + local.x, y: bounds.minY + local.y)
        let failed = UserIssue("macOS could not create the input event.")
        switch step.action {
        case .click:
            try driver.verifyHit(point, pid: pid)
            try driver.postMouseClick(at: point, button: .left, clicks: 1, modifiers: [])
        case .scroll:
            guard let pixels = step.pixels else { throw failed }
            try driver.postScroll(at: point, deltaY: pixels, deltaX: 0)
        case .key:
            guard let name = step.text, let shortcut = KeyShortcut.named(name),
                  let code = DesktopKeyCode.code(for: shortcut.key) else { throw failed }
            try sendKey(code, modifiers: shortcut.modifiers)
        case .type:
            guard let text = step.text else { throw failed }
            try insert(text, into: pid, takeover: nil)
        default: break
        }
    }

    @MainActor
    func perform(
        _ input: DesktopInput,
        for pid: pid_t,
        takeover: HumanTakeoverMonitor? = nil
    ) async throws {
        try Task.checkCancellation()
        let validated = try input.validated()
        try validateTarget(pid: pid, takeover: takeover)
        if validated.postsKeys { try await giveKeyboard(to: pid) }
        Timings.acted(.input)

        switch validated {
        case .move(let target, let steps):
            let end = globalPoint(for: target)
            if steps <= 1 {
                takeover?.recordSyntheticPointer(at: end)
                try driver.postMouseMove(to: end)
                return
            }
            let start = driver.currentPointerLocation() ?? globalPoint(for: CGPoint(x: 0.5, y: 0.5))
            for stepIndex in 1...steps {
                try Task.checkCancellation()
                try validateTarget(pid: pid, takeover: takeover)
                let t = CGFloat(stepIndex) / CGFloat(steps)
                let next = CGPoint(x: start.x + (end.x - start.x) * t, y: start.y + (end.y - start.y) * t)
                takeover?.recordSyntheticPointer(at: next)
                try driver.postMouseMove(to: next)
                if stepIndex < steps {
                    try await Task.sleep(for: .milliseconds(4))
                }
            }

        case .click(let target, let button, let clicks, let modifiers):
            let point = globalPoint(for: target)
            try driver.verifyHit(point, pid: pid)
            takeover?.recordSyntheticPointer(at: point)
            try driver.postMouseClick(at: point, button: button, clicks: clicks, modifiers: modifiers)

        case .scroll(let target, let deltaY, let deltaX, let steps):
            let point = globalPoint(for: target)
            let baseY = deltaY / steps
            let remY = deltaY % steps
            let baseX = deltaX / steps
            let remX = deltaX % steps
            for stepIndex in 0..<steps {
                try Task.checkCancellation()
                try validateTarget(pid: pid, takeover: takeover)
                let stepY = baseY + (stepIndex < abs(remY) ? remY.signum() : 0)
                let stepX = baseX + (stepIndex < abs(remX) ? remX.signum() : 0)
                guard stepY != 0 || stepX != 0 else { continue }
                takeover?.recordSyntheticInput()
                try driver.postScroll(at: point, deltaY: stepY, deltaX: stepX)
                if stepIndex + 1 < steps {
                    try await Task.sleep(for: .milliseconds(6))
                }
            }

        case .drag(let path, let button, let stepInterval):
            let points = path.map(globalPoint(for:))
            guard let start = points.first else { return }
            try driver.verifyHit(start, pid: pid)
            takeover?.recordSyntheticPointer(at: start)
            try driver.postMouseDown(at: start, button: button, modifiers: [])
            var lastPoint = start
            var released = false
            defer {
                if !released {
                    takeover?.recordSyntheticPointer(at: lastPoint)
                    try? driver.postMouseUp(at: lastPoint, button: button, modifiers: [])
                }
            }
            for waypoint in points.dropFirst() {
                if stepInterval > .zero {
                    try await Task.sleep(for: stepInterval)
                }
                try Task.checkCancellation()
                try validateTarget(pid: pid, takeover: takeover)
                takeover?.recordSyntheticPointer(at: waypoint)
                try driver.postMouseDrag(to: waypoint, button: button)
                lastPoint = waypoint
            }
            takeover?.recordSyntheticPointer(at: lastPoint)
            try driver.postMouseUp(at: lastPoint, button: button, modifiers: [])
            released = true

        case .key(let name, let modifiers, let repeatCount):
            guard let code = DesktopKeyCode.code(for: name) else {
                throw UserIssue("macOS could not create the input event.")
            }
            for count in 0..<repeatCount {
                try Task.checkCancellation()
                try validateTarget(pid: pid, takeover: takeover)
                takeover?.recordSyntheticInput()
                try await pressKey(code, modifiers: modifiers, for: pid, takeover: takeover)
                if count + 1 < repeatCount {
                    try await Task.sleep(for: .milliseconds(16))
                }
            }

        case .keyHold(let name, let modifiers, let duration):
            guard let code = DesktopKeyCode.code(for: name) else {
                throw UserIssue("macOS could not create the input event.")
            }
            takeover?.recordSyntheticInput()
            try driver.postKeyDown(code: code, modifiers: modifiers, units: [])
            var released = false
            defer {
                if !released {
                    takeover?.recordSyntheticInput()
                    try? driver.postKeyUp(code: code, modifiers: modifiers, units: [])
                }
            }
            let deadline = ContinuousClock.now + duration
            while ContinuousClock.now < deadline {
                let remaining = deadline - ContinuousClock.now
                let slice = remaining < .milliseconds(25) ? remaining : .milliseconds(25)
                if slice > .zero {
                    try await Task.sleep(for: slice)
                }
                try Task.checkCancellation()
                try validateTarget(pid: pid, takeover: takeover)
            }
            takeover?.recordSyntheticInput()
            try driver.postKeyUp(code: code, modifiers: modifiers, units: [])
            released = true

        case .type(let text):
            try await type(text, into: pid, takeover: takeover)
        }
    }

    func observeChange(
        from baseline: [UInt8],
        pid: pid_t,
        policy: ObservationPolicy = .default,
        takeover: HumanTakeoverMonitor? = nil
    ) async throws -> DesktopObservation {
        let start = ContinuousClock.now
        let deadline = start + policy.timeout
        // One sampler for the whole observation, so the display is looked up once.
        let sampler = driver.observationSampler(displayID: id, expectedBounds: bounds)
        var samples = 0
        var latestPixels = baseline
        var latestDiff = PixelDiff.empty
        var latestFront = pid
        var latestWindowPresent = true

        while true {
            try Task.checkCancellation()
            let currentFront = await MainActor.run { driver.frontmostPID() ?? -1 }
            let windowPresent = await MainActor.run {
                driver.hasVisibleWindow(pid: pid, windowID: policy.targetWindowID, in: bounds)
            }
            latestFront = currentFront
            latestWindowPresent = windowPresent

            if let event = await MainActor.run(body: {
                takeover?.checkTakeover(
                    expectedFrontPID: policy.expectWindowDisappearance ? nil : pid,
                    currentFrontPID: currentFront
                )
            }) {
                return DesktopObservation(
                    outcome: .humanTakeover,
                    changed: false,
                    pixelDiff: latestDiff,
                    frontPID: currentFront,
                    targetWindowPresent: windowPresent,
                    elapsed: ContinuousClock.now - start,
                    samples: samples,
                    pixels: latestPixels,
                    jpeg: nil,
                    takeover: event
                )
            }

            if policy.expectWindowDisappearance && !windowPresent {
                return DesktopObservation(
                    outcome: .windowClosed,
                    changed: true,
                    pixelDiff: latestDiff,
                    frontPID: currentFront,
                    targetWindowPresent: false,
                    elapsed: ContinuousClock.now - start,
                    samples: samples,
                    pixels: latestPixels,
                    jpeg: nil,
                    takeover: nil
                )
            }

            if !policy.expectWindowDisappearance && currentFront != pid {
                return DesktopObservation(
                    outcome: .frontAppChanged,
                    changed: true,
                    pixelDiff: latestDiff,
                    frontPID: currentFront,
                    targetWindowPresent: windowPresent,
                    elapsed: ContinuousClock.now - start,
                    samples: samples,
                    pixels: latestPixels,
                    jpeg: nil,
                    takeover: nil
                )
            }

            if !policy.expectWindowDisappearance && !baseline.isEmpty {
                let pixels = try await sample(sampler)
                samples += 1
                latestPixels = pixels
                latestDiff = PixelDiff.compute(
                    before: baseline,
                    after: pixels,
                    threshold: policy.pixelThreshold,
                    region: policy.focusRegion
                )
                if policy.counts(latestDiff) {
                    return DesktopObservation(
                        outcome: .changed,
                        changed: true,
                        pixelDiff: latestDiff,
                        frontPID: currentFront,
                        targetWindowPresent: windowPresent,
                        elapsed: ContinuousClock.now - start,
                        samples: samples,
                        pixels: latestPixels,
                        jpeg: nil,
                        takeover: nil
                    )
                }
            } else {
                samples += 1
            }

            let now = ContinuousClock.now
            if now >= deadline {
                return DesktopObservation(
                    outcome: .stalled,
                    changed: false,
                    pixelDiff: latestDiff,
                    frontPID: latestFront,
                    targetWindowPresent: latestWindowPresent,
                    elapsed: now - start,
                    samples: samples,
                    pixels: latestPixels,
                    jpeg: nil,
                    takeover: nil
                )
            }
            let remaining = deadline - now
            let wait = remaining < policy.pollInterval ? remaining : policy.pollInterval
            if wait > .zero {
                try await Task.sleep(for: wait)
            }
        }
    }

    /// The screen's thumbnail alone, taken the way observation samples are, so it compares with them and with a
    /// screenshot's. Nothing is encoded.
    func thumbnail() async throws -> [UInt8] {
        try await sample(driver.observationSampler(displayID: id, expectedBounds: bounds))
    }

    /// One observation sample: the screen's thumbnail alone, which is all a comparison reads. Nothing is encoded.
    private func sample(_ sampler: ObservationSampler) async throws -> [UInt8] {
        try Task.checkCancellation()
        guard driver.isScreenCaptureAuthorized() else {
            throw UserIssue("Allow Screen Recording in System Settings, then reopen Airglide.")
        }
        let started = ContinuousClock.now
        return try await Timings.captured((Data(), sampler()), since: started).pixels
    }

    func waitForWindowDisappearance(
        pid: pid_t,
        windowID: CGWindowID? = nil,
        timeout: Duration = .seconds(2),
        pollInterval: Duration = .milliseconds(40)
    ) async throws -> Bool {
        let policy = ObservationPolicy.windowClose(windowID: windowID, timeout: timeout, pollInterval: pollInterval)
        let observation = try await observeChange(from: [], pid: pid, policy: policy)
        return observation.outcome == .windowClosed
    }

    @MainActor
    func executeAndObserve(
        _ step: Action,
        for pid: pid_t,
        baseline: [UInt8]? = nil,
        policy: ObservationPolicy = .default,
        retry: ExecutionRetryPolicy = .none,
        takeover: HumanTakeoverMonitor? = nil,
        tracker: ActionLatencyTracker? = nil
    ) async throws -> ActionExecutionResult {
        let input = try DesktopInput(action: step)
        return try await executeAndObserve(
            input,
            for: pid,
            baseline: baseline,
            policy: policy,
            retry: retry,
            takeover: takeover,
            tracker: tracker
        )
    }

    @MainActor
    func executeAndObserve(
        _ input: DesktopInput,
        for pid: pid_t,
        baseline: [UInt8]? = nil,
        policy: ObservationPolicy = .default,
        retry: ExecutionRetryPolicy = .none,
        takeover: HumanTakeoverMonitor? = nil,
        tracker: ActionLatencyTracker? = nil
    ) async throws -> ActionExecutionResult {
        let validated = try input.validated()
        tracker?.markFirstFeedback()
        let effectivePolicy = policy.focused(around: validated.focusPoint)
        let allowedAttempts: Int
        if validated.isConsequential && !retry.allowRetryForConsequential {
            allowedAttempts = 1
        } else {
            allowedAttempts = max(1, retry.maxAttempts)
        }

        var currentBaseline: [UInt8]
        if let baseline {
            currentBaseline = baseline
        } else if effectivePolicy.expectWindowDisappearance {
            currentBaseline = []
        } else {
            currentBaseline = try await screenshot().pixels
        }

        var attempts = 0
        var lastObservation: DesktopObservation?

        while attempts < allowedAttempts {
            try Task.checkCancellation()
            attempts += 1
            tracker?.markActionDispatched()
            try await perform(validated, for: pid, takeover: takeover)
            let observation = try await observeChange(
                from: currentBaseline,
                pid: pid,
                policy: effectivePolicy,
                takeover: takeover
            )
            lastObservation = observation
            if observation.changed {
                tracker?.markVerifiedAction()
                tracker?.markCompleted()
                return ActionExecutionResult(
                    input: validated,
                    observation: observation,
                    metrics: tracker?.snapshot(),
                    attempts: attempts
                )
            }
            if observation.outcome == .humanTakeover || observation.outcome == .frontAppChanged {
                break
            }
            if attempts < allowedAttempts {
                currentBaseline = observation.pixels
                if retry.retryDelay > .zero {
                    try await Task.sleep(for: retry.retryDelay)
                }
            }
        }

        tracker?.markCompleted()
        let finalObservation = lastObservation ?? DesktopObservation(
            outcome: .stalled,
            changed: false,
            pixelDiff: .empty,
            frontPID: driver.frontmostPID() ?? -1,
            targetWindowPresent: driver.hasVisibleWindow(pid: pid, windowID: effectivePolicy.targetWindowID, in: bounds),
            elapsed: .zero,
            samples: 0,
            pixels: currentBaseline,
            jpeg: nil,
            takeover: nil
        )
        return ActionExecutionResult(
            input: validated,
            observation: finalObservation,
            metrics: tracker?.snapshot(),
            attempts: attempts
        )
    }

    /// How long an app has to take the keyboard after it is asked to.
    static let keyboardWait: Duration = .milliseconds(600)

    /// A posted key goes to the app that has the keyboard. With the app in front, keys are sent at once, except while
    /// one of Airglide's own windows holds the keyboard, or took it and may still have it, or another process holds
    /// it: then the app is asked once to take the keyboard back, and it gets a short while to do so. An app that is not
    /// in front is asked to come forward. The front app is not asked otherwise, since that can move the keyboard
    /// elsewhere. A password dialog or Spotlight holding the keyboard is left alone, and nothing is pressed. When the
    /// keyboard's owner cannot be told, nothing waits for it: the key is sent and the check after it decides what is
    /// said. Every wait ends within `keyboardWait`.
    @MainActor
    func giveKeyboard(to pid: pid_t) async throws {
        let started = ContinuousClock.now
        let deadline = started + Self.keyboardWait
        var asked = false
        var holder: pid_t?
        func waited() -> String { KeyReport.ago(started, never: "").replacingOccurrences(of: " ago", with: "") }
        if let released = driver.releaseOwnKeyboard() {
            KeyReport.write("\(released); asking the app to take the keyboard", code: 0, modifiers: [], pid: pid)
            driver.bringToFront(pid: pid)
            asked = true
        }
        while true {
            let owner = driver.keyboardFocusPID()
            if driver.frontmostPID() == pid {
                guard let owner else {
                    KeyReport.write("keyboard owner unknown, sending anyway; the check after the key decides", code: 0,
                                    modifiers: [], pid: pid,
                                    note: holder.map { "\(holderName($0)) held the keyboard until \(waited()) after asking" })
                    return
                }
                if owner == pid {
                    if let holder {
                        KeyReport.write("\(holderName(holder)) held the keyboard; asking the app to take it worked after \(waited())",
                                        code: 0, modifiers: [], pid: pid)
                    }
                    return
                }
                if owner != getpid() {
                    let bundle = driver.appBundle(pid: owner)
                    // An input method's own window can show as the owner while its keys still reach the app.
                    if Self.passesKeysOn(bundle) {
                        KeyReport.write("keyboard reported with input method \(bundle ?? "") while the app is in front, sending",
                                        code: 0, modifiers: [], pid: pid)
                        return
                    }
                    // A password dialog or Spotlight is in use: keys would go into it, and asking the app forward would
                    // close or fight it.
                    if Self.mustBeLeftAlone(bundle) {
                        KeyReport.write("\(holderName(owner)) holds the keyboard; left alone, nothing pressed", code: 0,
                                        modifiers: [], pid: pid)
                        throw UserIssue(Self.holding(holderName(owner), app: driver.appName(pid: pid)))
                    }
                    if holder == nil {
                        KeyReport.write("\(holderName(owner)) pid \(owner) holds the keyboard while the app is in front; "
                                        + "asking the app to take it", code: 0, modifiers: [], pid: pid)
                    }
                    holder = owner
                    if !asked {
                        driver.bringToFront(pid: pid)
                        asked = true
                    }
                } else if !asked {
                    // Airglide itself has the keyboard: only the app taking it back ends that.
                    KeyReport.write("Airglide has the keyboard; asking the app to take it", code: 0, modifiers: [], pid: pid)
                    _ = driver.releaseOwnKeyboard()
                    driver.bringToFront(pid: pid)
                    asked = true
                }
            } else if !asked {
                KeyReport.write("asking the app to come to the front", code: 0, modifiers: [], pid: pid)
                driver.bringToFront(pid: pid)
                asked = true
            }
            guard ContinuousClock.now < deadline else {
                if let holder, driver.frontmostPID() == pid, driver.keyboardFocusPID() == holder {
                    KeyReport.write("\(holderName(holder)) still held the keyboard after \(waited()); asking did not work, "
                                    + "nothing pressed", code: 0, modifiers: [], pid: pid)
                    throw UserIssue(Self.holding(holderName(holder), app: driver.appName(pid: pid)))
                }
                KeyReport.write("gave up", code: 0, modifiers: [], pid: pid, note: "the app never had the keyboard")
                throw UserIssue("Couldn’t bring \(driver.appName(pid: pid) ?? "the app") to the front, so nothing was pressed.")
            }
            try await Task.sleep(for: .milliseconds(25))
        }
    }

    /// What holds the keyboard, as the reply names it: the app's name, Screen Sharing for its menu agent, a password
    /// dialog for the system's password prompts, or nil when it has no name.
    @MainActor
    private func holderName(_ pid: pid_t) -> String {
        Self.holderName(name: driver.appName(pid: pid), bundle: driver.appBundle(pid: pid)) ?? "Another app"
    }

    nonisolated static func holderName(name: String?, bundle: String?) -> String? {
        switch bundle?.lowercased() ?? "" {
        case "com.apple.securityagent", "com.apple.localauthentication.uiagent", "com.apple.loginwindow":
            return "A password dialog"
        case "com.apple.spotlight": return "Spotlight"
        default: break
        }
        if name == "SSMenuAgent" || bundle?.lowercased().hasSuffix("ssmenuagent") == true { return "Screen Sharing" }
        guard let name, !name.isEmpty else { return nil }
        return name
    }

    /// Processes that hold the keyboard because a person is using them, where keys would go into them: password
    /// prompts and Spotlight. Assumed from their bundle identifiers.
    nonisolated static func mustBeLeftAlone(_ bundle: String?) -> Bool {
        ["com.apple.securityagent", "com.apple.localauthentication.uiagent", "com.apple.loginwindow", "com.apple.spotlight"]
            .contains(bundle?.lowercased() ?? "")
    }

    /// Input methods, whose candidate windows can show as the keyboard's owner while keys still reach the app.
    /// Assumed from their bundle identifiers.
    nonisolated static func passesKeysOn(_ bundle: String?) -> Bool {
        let id = bundle?.lowercased() ?? ""
        return id.hasPrefix("com.apple.inputmethod.") || id.contains(".inputmethod.") || id == "com.apple.textinputmenuagent"
    }

    /// The reply when another process keeps the keyboard, as "Screen Sharing is holding the keyboard, so nothing was
    /// pressed in Safari."
    nonisolated static func holding(_ holder: String, app: String?) -> String {
        "\(holder) is holding the keyboard, so nothing was pressed in \(app ?? "the app")."
    }

    /// Presses a shortcut in the app and checks, where a cheap check exists, that it did what it is for: a tab or
    /// window opened or closed, another tab came up, or the page moved. Each check says only what it saw, and
    /// `--key-report` says which reading gave the verdict, or why none did.
    @MainActor
    func press(_ shortcut: KeyShortcut, for pid: pid_t, takeover: HumanTakeoverMonitor? = nil) async throws -> KeyOutcome {
        let effect = shortcut.effect
        let shapeBefore = effect.map { $0 != .pageMoved } == true ? driver.windowShape(pid: pid) : nil
        var page = PageBefore()
        if effect == .pageMoved { page = await pageBefore(pid: pid) }
        try await perform(shortcut.input, for: pid, takeover: takeover)
        let verdict: (outcome: KeyOutcome, by: String)
        switch effect {
        case nil: verdict = (.unchecked, "none: nothing checks this shortcut")
        case .pageMoved?: verdict = try await pageMoved(since: page, pid: pid, takeover: takeover)
        case let effect?: verdict = try await shapeCheck(effect, before: shapeBefore, pid: pid)
        }
        if let code = DesktopKeyCode.code(for: shortcut.key) {
            KeyReport.write("checked", code: code, modifiers: shortcut.modifiers, pid: pid,
                            note: "check \(effect.map { "\($0)" } ?? "none") saw \(verdict.outcome), verdict \(verdict.by)")
        }
        return verdict.outcome
    }

    /// Whether the app's windows show the shortcut's effect within `keyboardWait`. It is said not to have happened only
    /// when the last reading could prove it, as `ShortcutEffect.judge` sets out; otherwise the check cannot tell.
    @MainActor
    private func shapeCheck(_ effect: ShortcutEffect, before: WindowShape?, pid: pid_t) async throws -> (outcome: KeyOutcome, by: String) {
        guard let before else { return (.unchecked, "none: Accessibility gave no window to compare") }
        guard effect.checkable(before) else { return (.unchecked, "none: Accessibility gave no focused element") }
        let deadline = ContinuousClock.now + Self.keyboardWait
        var last = EffectJudgment.cannotTell("Accessibility gave no windows after the key")
        var lastShape: WindowShape?
        while true {
            try await Task.sleep(for: .milliseconds(50))
            let after = driver.windowShape(pid: pid)
            let judgment = effect.judge(from: before, to: after)
            let readings = "before: \(before.text); after: \(after?.text ?? lastShape?.text ?? "unread")"
            if case .happened(let why) = judgment { return (.confirmed, "by the app's windows: \(why); \(readings)") }
            last = judgment
            lastShape = after ?? lastShape
            if ContinuousClock.now >= deadline {
                switch last {
                case .didNotHappen(let why): return (.unseen, "by the app's windows: \(why); \(readings)")
                case .cannotTell(let why), .happened(let why): return (.unchecked, "none: \(why); \(readings)")
                }
            }
        }
    }

    /// What a page-moved check compares against: the screen's thumbnail and the page's position from before the key,
    /// and why either is missing.
    struct PageBefore {
        var pixels: [UInt8] = []
        var screenMissing = "not read"
        var reader: PageReader?
        var position: PagePosition?
        var positionMissing = "not read"
    }

    /// Reads the screen and the page's position before a page key. The screen is read only where Screen Recording is
    /// already allowed: Airglide never asks for it here.
    @MainActor
    private func pageBefore(pid: pid_t) async -> PageBefore {
        var page = PageBefore()
        if !driver.isScreenCaptureAuthorized() {
            page.screenMissing = "no Screen Recording permission for this build"
        } else {
            do {
                page.pixels = try await thumbnail()
                page.screenMissing = ""
            } catch {
                page.screenMissing = "the screen thumbnail failed: \(error.localizedDescription)"
            }
        }
        if let reader = driver.pageReader(pid: pid) {
            let position = reader()
            page.reader = reader
            page.position = position
            page.positionMissing = position.scrollBar == nil && position.firstLineTop == nil
                ? "its scroll bar and first line gave no values" : ""
        } else {
            page.positionMissing = "Accessibility gave no page within its bounds"
        }
        return page
    }

    /// Whether the page moved after a page key, from two independent readings: the screen, compared the way every
    /// action's result is, and the page's position over Accessibility. A reading that moved is enough. A page that
    /// stayed is said to have stayed only when a reading saw it stay and none saw it move; the two disagreeing, a person
    /// acting during the check, or no reading at all cannot tell. Every wait ends within `keyboardWait`, after the
    /// screen's own watch.
    @MainActor
    private func pageMoved(since before: PageBefore, pid: pid_t,
                           takeover: HumanTakeoverMonitor?) async throws -> (outcome: KeyOutcome, by: String) {
        let start = before.reader == nil ? nil : before.position
        /// Reads the page's position until it moves or `wait` ends; nil when it was never read both times.
        func position(within wait: Duration) async throws -> (moved: Bool, by: String)? {
            guard let reader = before.reader, let start, start.scrollBar != nil || start.firstLineTop != nil else { return nil }
            let deadline = ContinuousClock.now + wait
            var last: (moved: Bool, by: String)?
            while true {
                if let seen = reader().moved(since: start) {
                    if seen.moved { return seen }
                    last = seen
                }
                if ContinuousClock.now >= deadline { return last }
                try await Task.sleep(for: .milliseconds(50))
            }
        }
        let positionMissing = before.positionMissing.isEmpty ? "it could not be read again after the key" : before.positionMissing
        guard !before.pixels.isEmpty else {
            guard let seen = try await position(within: Self.keyboardWait) else {
                return (.unchecked, "none: the screen: \(before.screenMissing); the page's position: \(positionMissing)")
            }
            return (seen.moved ? .confirmed : .unseen, "by the page's position: \(seen.by); the screen: \(before.screenMissing)")
        }
        let observation = try await observeChange(from: before.pixels, pid: pid, policy: .default, takeover: takeover)
        switch observation.outcome {
        case .changed:
            // The screen can change for other reasons; a page position that is read and stays says it did not move.
            guard let seen = try await position(within: .milliseconds(300)) else { return (.confirmed, "by the screen, which changed") }
            if seen.moved { return (.confirmed, "by the screen and the page's position: \(seen.by)") }
            return (.unchecked, "none: the screen changed but the page's position did not (\(seen.by))")
        case .stalled:
            guard let seen = try await position(within: .zero) else {
                return (.unseen, "by the screen, which stayed the same; the page's position: \(positionMissing)")
            }
            if seen.moved { return (.confirmed, "by the page's position: \(seen.by), though the screen looked the same") }
            return (.unseen, "by the screen, which stayed the same, and the page's position: \(seen.by)")
        case .humanTakeover:
            return (.unchecked, "none: a person used the mouse or keyboard during the check (\(observation.takeover?.detail ?? "input"))")
        case .frontAppChanged:
            return (.unchecked, "none: another app came to the front during the check")
        case .windowClosed:
            return (.unchecked, "none: the window closed during the check")
        }
    }

    /// Presses a key: one key-down with the modifier flags, a short hold, one key-up with the same flags.
    /// A key that went down always comes up, even when the press is stopped during the hold.
    /// A key that comes back to Airglide itself reached nothing else: the app is asked to take the keyboard and the key
    /// is pressed once more. When it comes back again, nothing was pressed, and the error says so.
    @MainActor
    func pressKey(_ code: CGKeyCode, modifiers: KeyModifiers, units: [UniChar] = [], for pid: pid_t,
                  note: String? = nil, takeover: HumanTakeoverMonitor? = nil) async throws {
        for attempt in 1...2 {
            let echo = driver.watchOwnKeys(code: code)
            defer { echo.stop() }
            KeyReport.write("before", code: code, modifiers: modifiers, pid: pid, note: note)
            try driver.postKeyDown(code: code, modifiers: modifiers, units: units)
            // The system counts these keys as hardware input; the takeover watch learns they are Airglide's own.
            takeover?.recordSyntheticInput()
            try? await Task.sleep(for: KeyStroke.hold)
            try driver.postKeyUp(code: code, modifiers: modifiers, units: units)
            takeover?.recordSyntheticInput()
            let cameBack = echo.cameBack
            KeyReport.write("after", code: code, modifiers: modifiers, pid: pid,
                            note: (note.map { $0 + ", " } ?? "") + "came back to Airglide \(cameBack ? "yes" : "no")")
            guard cameBack else { return }
            let name = driver.appName(pid: pid) ?? "the app"
            guard attempt == 1 else {
                throw UserIssue("The keyboard stayed with Airglide, so nothing was pressed in \(name). Click \(name), then try again.")
            }
            _ = driver.releaseOwnKeyboard()
            driver.bringToFront(pid: pid)
            let deadline = ContinuousClock.now + Self.keyboardWait
            while driver.frontmostPID() != pid || driver.keyboardFocusPID() == getpid() {
                guard ContinuousClock.now < deadline else {
                    throw UserIssue("Couldn’t bring \(name) to the front, so nothing was pressed.")
                }
                try await Task.sleep(for: .milliseconds(25))
            }
        }
    }

    /// Types text into the app: into its focused field over Accessibility, or else one character at a time as keys,
    /// each pressed the way `pressKey` presses a key.
    @MainActor
    private func type(_ text: String, into pid: pid_t, takeover: HumanTakeoverMonitor?) async throws {
        takeover?.recordSyntheticInput()
        if try driver.insertAXText(text, into: pid) {
            return
        }
        for character in text {
            try Task.checkCancellation()
            let currentFront = driver.frontmostPID()
            try takeover?.ensureAssistantControl(expectedFrontPID: pid, currentFrontPID: currentFront)
            guard currentFront == pid else {
                throw UserIssue("Stopped typing because the active app changed.")
            }
            takeover?.recordSyntheticInput()
            try await pressKey(0, modifiers: [], units: Array(character.utf16), for: pid, takeover: takeover)
        }
    }

    @MainActor
    private func validateTarget(pid: pid_t, takeover: HumanTakeoverMonitor?) throws {
        let currentFront = driver.frontmostPID()
        try takeover?.ensureAssistantControl(expectedFrontPID: pid, currentFrontPID: currentFront)
        guard driver.displayBounds(for: id) == bounds,
              currentFront == pid, pid != getpid() else {
            throw UserIssue("The active app or display changed. Send a new request.")
        }
        guard driver.isAccessibilityTrusted() else {
            throw UserIssue("Allow Accessibility in System Settings before approving an action.")
        }
    }

    @MainActor
    private func insert(_ text: String, into pid: pid_t, takeover: HumanTakeoverMonitor?) throws {
        takeover?.recordSyntheticInput()
        if try driver.insertAXText(text, into: pid) {
            return
        }
        for character in text {
            try Task.checkCancellation()
            let currentFront = driver.frontmostPID()
            try takeover?.ensureAssistantControl(expectedFrontPID: pid, currentFrontPID: currentFront)
            guard currentFront == pid else {
                throw UserIssue("Stopped typing because the active app changed.")
            }
            takeover?.recordSyntheticInput()
            try sendKey(0, units: Array(character.utf16))
        }
    }

    @MainActor
    private func sendKey(_ code: CGKeyCode, modifiers: KeyModifiers = [], units: [UniChar] = []) throws {
        try driver.postKeyDown(code: code, modifiers: modifiers, units: units)
        try driver.postKeyUp(code: code, modifiers: modifiers, units: units)
    }
}
