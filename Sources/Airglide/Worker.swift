import Foundation

struct Assignment {
    let prompt: String
    let parallel: Bool
    let keepExistingRunning: Bool

    init(_ input: String) {
        let text = input.trimmingCharacters(in: .whitespacesAndNewlines)
        let keepPattern = #"(?i)^(?:(?:please|hey|okay|ok|and)[,.\s]+)*(?:keep\s+[a-z]+ing|don['’]t\s+stop(?:\s+[a-z]+ing)?|do\s+not\s+stop(?:\s+[a-z]+ing)?)(?:\s+(?:that|this|it))?(?:\s+though)?\b[,.\s:–—-]*(?:(?:and|but)\s+)?"#
        if let keepPrefix = text.range(of: keepPattern, options: .regularExpression) {
            let remainder = String(text[keepPrefix.upperBound...])
                .trimmingCharacters(in: .whitespacesAndNewlines)
            keepExistingRunning = true
            if remainder.isEmpty {
                prompt = text
                parallel = false
            } else {
                prompt = remainder
                parallel = true
            }
            return
        }

        let cue = #"(?i)^(?:(?:hey|okay|ok|and)[,.\s]+)*(?:while (?:you(?:['’]re| are) (?:doing|working on)|you do|you work on) (?:that|this)|in parallel|meanwhile|also|at the same time|another task|new task|second task|on the side|separately|in the background|/parallel)\b[,.\s:–—-]*(?:(?:can|could|would) (?:you|u) (?:also )?)?"#
        guard let prefix = text.range(of: cue, options: .regularExpression) else {
            prompt = text
            parallel = false
            keepExistingRunning = false
            return
        }
        let task = String(text[prefix.upperBound...])
            .replacingOccurrences(of: #"(?i)[, ]+too[?!.]*$"#, with: "", options: .regularExpression)
            .trimmingCharacters(in: .whitespacesAndNewlines)
        prompt = task.isEmpty ? text : task
        parallel = !task.isEmpty
        keepExistingRunning = !task.isEmpty
    }
}

enum HearingCheck {
    /// "Can you hear me?" in the words of a request, after any parallel cue.
    static func matches(_ prompt: String, parallel: Bool) -> Bool {
        let check = CommandPhrase.normalized(prompt)
        return ["can you hear me", "hey airglide, can you hear me", "hey airglide can you hear me"].contains(check)
            || (parallel && check == "hear me")
    }
}

/// A request that waits on a busy assistant until its current task ends.
struct QueuedRequest {
    let input: String
    let spoken: Bool
    var sourceRule: Rule?
    var queuedAt = Date()
    /// The rest of "open Calculator and add 2 and 2". It names a new app only when one matches outright.
    var afterOpen = false
    /// The request's timing record while it waits, when Airglide runs with --timings.
    var timing = Timings.queued()

    init(input: String, spoken: Bool, sourceRule: Rule? = nil) {
        self.input = input
        self.spoken = spoken
        self.sourceRule = sourceRule
    }

    /// The first words of the request, short enough that the line under the task fits one line.
    var preview: String {
        let words = input.split(whereSeparator: \.isWhitespace)
        var text = words.prefix(6).joined(separator: " ")
        if text.count > 32 {
            text = String(text.prefix(31)).trimmingCharacters(in: .whitespaces) + "…"
        } else if words.count > 6 {
            text += "…"
        }
        return text
    }
}

@MainActor
final class Worker: Identifiable, ObservableObject {
    let id = UUID()
    let phase = Double.random(in: 0..<2.5)
    @Published var draft = ""
    @Published var availableSize = CGSize(width: 1200, height: 800)
    var cursorHome = CGPoint(x: 0, y: 74)
    @Published private(set) var flight: Flight?
    private var expiry: Task<Void, Never>?
    @Published var title = ""
    @Published var progress = ""
    @Published var result: Reply?
    var localOnlyReply = false
    @Published var error: String?
    @Published var task: Task<Void, Never>?
    var running: Bool { task != nil }
    var previous: [String] = []
    var editing = false
    var followUps: [String] = []
    /// Requests that wait for the current task to end, oldest first.
    @Published private(set) var queue: [QueuedRequest] = []
    /// The words of the request in hand as submitted, with the rest of "open Calculator and …" while that runs.
    var inFlightInput = ""
    /// The pointer is over this assistant's panel.
    var hovered = false
    var tools = MacTools()
    var productivity = ProductivityTools()
    var visual = VisualTools()
    /// The media this assistant opens and plays. Tests may give it a player of their own.
    var media = PlaybackTools()
    let editor = EditingTools(drawings: .onScreen())
    var plan = PlanContext()
    var translation = LiveTranslationState()
    var recap = RecapDeck()
    var sourceRule: Rule?
    let allowance = UsageAllowanceTracker()
    var usageResume: AsyncStream<UsageRecoveryAction>.Continuation?
    var side: SideDesk?

    @Published private(set) var status: WorkerStatus = .idle
    @Published var correctionTarget: CorrectionTarget?
    @Published private(set) var pendingCorrections: [WorkerCorrection] = []
    @Published private(set) var history: [WorkerHistoryEntry] = []
    @Published private(set) var lastConfirmedChange: String?
    @Published private(set) var lastConfirmedAt: Date?
    @Published private(set) var startedAt: Date?
    @Published private(set) var updatedAt: Date?
    @Published private(set) var finishedAt: Date?
    @Published private(set) var retryCount: Int = 0
    @Published private(set) var activeTaskID: UUID?
    private(set) var generation: UInt64 = 0
    var focusMode: FocusMode = .automatic
    @Published private(set) var focusObservations: [FocusObservation] = []

    func isCurrent(generation: UInt64) -> Bool {
        self.generation == generation
    }

    @discardableResult
    func beginTask(prompt: String, target: CorrectionTarget? = nil, at now: Date = Date()) -> UInt64 {
        if let activeID = activeTaskID, let idx = history.firstIndex(where: { $0.id == activeID }) {
            if history[idx].kind != .historical {
                history[idx].kind = .historical
                if history[idx].status.isActive {
                    history[idx].status = .completed
                }
                history[idx].finishedAt = history[idx].finishedAt ?? now
            }
        }
        generation &+= 1
        title = prompt
        progress = "Working"
        error = nil
        result = nil
        status = .running
        startedAt = now
        updatedAt = now
        finishedAt = nil
        retryCount = 0
        if let target {
            correctionTarget = target
        } else if correctionTarget == nil {
            correctionTarget = CorrectionTarget(objective: prompt)
        } else {
            correctionTarget?.objective = prompt
        }
        let entry = WorkerHistoryEntry(
            workerID: id,
            prompt: prompt,
            status: .running,
            kind: .current,
            target: correctionTarget,
            lastConfirmedChange: nil,
            lastConfirmedAt: nil,
            startedAt: now
        )
        history.append(entry)
        activeTaskID = entry.id
        return generation
    }

    func setStatus(_ newStatus: WorkerStatus, progress: String? = nil, at now: Date = Date()) {
        status = newStatus
        if let progress { self.progress = progress }
        updatedAt = now
        if let activeID = activeTaskID, let idx = history.firstIndex(where: { $0.id == activeID }) {
            history[idx].status = newStatus
            history[idx].kind = newStatus.isPending ? .pending : (newStatus.isActive ? .current : .historical)
        }
    }

    func recordConfirmedChange(_ summary: String, target: CorrectionTarget? = nil, at now: Date = Date()) {
        let cleaned = summary.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleaned.isEmpty else { return }
        lastConfirmedChange = cleaned
        lastConfirmedAt = now
        updatedAt = now
        if let target {
            correctionTarget = target
        }
        if let activeID = activeTaskID, let idx = history.firstIndex(where: { $0.id == activeID }) {
            history[idx].lastConfirmedChange = cleaned
            history[idx].lastConfirmedAt = now
            history[idx].target = correctionTarget
        }
    }

    func markHostTaskActive(
        mode: String? = nil,
        objective: String? = nil,
        appName: String? = nil,
        bundleIdentifier: String? = nil,
        at now: Date = Date()
    ) {
        var target = correctionTarget ?? CorrectionTarget(objective: objective ?? title)
        if let mode { target.mode = mode }
        if let objective { target.objective = objective }
        if let appName { target.appName = appName }
        if let bundleIdentifier { target.bundleIdentifier = bundleIdentifier }
        target.hostTaskActive = true
        target.hostTaskStartedAt = target.hostTaskStartedAt ?? now
        correctionTarget = target
        updatedAt = now
        if let activeID = activeTaskID, let idx = history.firstIndex(where: { $0.id == activeID }) {
            history[idx].target = target
        }
    }

    @discardableResult
    func enqueueCorrection(
        _ text: String,
        source: CorrectionSource = .typed,
        targetWindow: String? = nil,
        at now: Date = Date()
    ) -> WorkerCorrection? {
        let cleaned = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleaned.isEmpty else { return nil }
        let correction = WorkerCorrection(
            text: cleaned,
            source: source,
            targetWindow: targetWindow ?? correctionTarget?.windowTitle ?? correctionTarget?.appName,
            createdAt: now
        )
        pendingCorrections.append(correction)
        updatedAt = now
        return correction
    }

    func consumeNextCorrection() -> WorkerCorrection? {
        guard !pendingCorrections.isEmpty else { return nil }
        return pendingCorrections.removeFirst()
    }

    /// At most this many requests wait on one assistant.
    static let queueLimit = 3

    /// Puts a request behind the current task. False when the queue is already full.
    func enqueue(_ request: QueuedRequest) -> Bool {
        guard queue.count < Self.queueLimit else { return false }
        queue.append(request)
        return true
    }

    /// Puts the rest of a split request ahead of the others, so it runs as soon as the current task ends.
    func enqueueNext(_ request: QueuedRequest) {
        queue.insert(request, at: 0)
    }

    func dequeue() -> QueuedRequest? {
        guard !queue.isEmpty else { return nil }
        return queue.removeFirst()
    }

    func clearQueue() {
        if !queue.isEmpty { queue.removeAll() }
    }

    func dropQueued(where shouldDrop: (QueuedRequest) -> Bool) {
        if queue.contains(where: shouldDrop) { queue.removeAll(where: shouldDrop) }
    }

    /// "Next: open Safari", with how many wait when there is more than one.
    var queueCaption: String? {
        guard let next = queue.first else { return nil }
        return queue.count > 1 ? "Next: \(next.preview) · \(queue.count) waiting" : "Next: \(next.preview)"
    }

    /// True while something this assistant opened or started still shows or plays outside its panel:
    /// a panel on the other screen, the movie editor, a clip playing in it or an export it runs, a diagram or
    /// clock window, media it plays, or live translation of what the person says. Closing the assistant would
    /// take these away, so it never closes by itself while one lasts, and it is never reused for another request.
    var hasLiveOutput: Bool {
        side?.isOpen == true || editor.studio.isLive || editor.drawings.isShowing || media.playing || translation.active
    }

    /// Readies a finished assistant for an unrelated request, as a new one forked from `source` would start:
    /// it closes what it had open and takes copies of the source's conversation and tools, or fresh ones
    /// without a source. Its history stays, so the task list still shows what it did. The next task sets
    /// its title and status. Only an assistant without live output is reused, so nothing it shows is cut off.
    func startOver(forking source: Worker?, focusMode: FocusMode) {
        clearCursor()
        editor.close()
        side?.close()
        side = nil
        self.focusMode = focusMode
        tools = source?.tools.fork() ?? MacTools()
        visual = source?.visual.fork() ?? VisualTools()
        media = PlaybackTools()
        productivity = source?.productivity.fork() ?? ProductivityTools()
        translation = source?.translation ?? LiveTranslationState()
        plan = source?.plan.forked() ?? PlanContext()
        previous = source?.previous ?? []
        recap = RecapDeck()
        draft = ""
        result = nil
        localOnlyReply = false
        correctionTarget = nil
        sourceRule = nil
        editing = false
        followUps.removeAll()
        pendingCorrections.removeAll()
        lastConfirmedChange = nil
        lastConfirmedAt = nil
        focusObservations.removeAll()
    }

    @discardableResult
    func redirect(prompt: String, target: CorrectionTarget? = nil, at now: Date = Date()) -> UInt64 {
        clearCursor()
        task?.cancel()
        task = nil
        if let activeID = activeTaskID, let idx = history.firstIndex(where: { $0.id == activeID }) {
            history[idx].kind = .historical
            history[idx].status = .cancelled
            history[idx].cancellationReason = "Redirected"
            history[idx].finishedAt = now
            if correctionTarget?.hostTaskActive == true {
                history[idx].hostTaskNote = "Host task in \(correctionTarget?.appName ?? "target app") may still be running."
            }
            activeTaskID = nil
        }
        return beginTask(prompt: prompt, target: target, at: now)
    }

    @discardableResult
    func recordFocusObservation(
        intendedTarget: String,
        activeWindowBefore: String?,
        activeWindowAfter: String?,
        charactersLandedIn: String?,
        at now: Date = Date()
    ) -> FocusObservation {
        let foregroundChanged = activeWindowBefore != activeWindowAfter
        let missedTarget = charactersLandedIn != nil && charactersLandedIn != intendedTarget
        let interfered = (focusMode == .keepFocusInAirglide && foregroundChanged) || missedTarget
        let observation = FocusObservation(
            timestamp: now,
            mode: focusMode,
            intendedTarget: intendedTarget,
            activeWindowBefore: activeWindowBefore,
            activeWindowAfter: activeWindowAfter,
            charactersLandedIn: charactersLandedIn,
            foregroundChanged: foregroundChanged,
            interfered: interfered
        )
        focusObservations.append(observation)
        updatedAt = now
        return observation
    }

    @discardableResult
    func complete(
        result: Reply?,
        confirmedChange: String? = nil,
        generation: UInt64,
        at now: Date = Date()
    ) -> Bool {
        guard self.generation == generation else { return false }
        Timings.replied(result?.text)
        KeyReport.requestEnded()
        task = nil
        self.result = result
        error = nil
        progress = ""
        status = .completed
        finishedAt = now
        updatedAt = now
        if let summary = confirmedChange ?? result?.text, !summary.isEmpty {
            recordConfirmedChange(summary, at: now)
        }
        if let activeID = activeTaskID, let idx = history.firstIndex(where: { $0.id == activeID }) {
            history[idx].kind = .historical
            history[idx].status = .completed
            history[idx].finishedAt = now
        }
        activeTaskID = nil
        return true
    }

    @discardableResult
    func fail(message: String, generation: UInt64, at now: Date = Date()) -> Bool {
        guard self.generation == generation else { return false }
        Timings.failed(message)
        KeyReport.requestEnded()
        clearCursor()
        followUps.removeAll()
        task = nil
        error = message
        status = .failed
        finishedAt = now
        updatedAt = now
        if let activeID = activeTaskID, let idx = history.firstIndex(where: { $0.id == activeID }) {
            history[idx].kind = .historical
            history[idx].status = .failed
            history[idx].finishedAt = now
        }
        activeTaskID = nil
        return true
    }

    func retry(generation: UInt64, at now: Date = Date()) -> UInt64? {
        guard self.generation == generation else { return nil }
        retryCount += 1
        self.generation &+= 1
        error = nil
        status = .running
        progress = "Retrying (\(retryCount))"
        updatedAt = now
        finishedAt = nil
        if let activeID = activeTaskID, let idx = history.firstIndex(where: { $0.id == activeID }) {
            history[idx].status = .running
            history[idx].kind = .current
            history[idx].finishedAt = nil
        } else if !history.isEmpty {
            let lastIdx = history.count - 1
            history[lastIdx].status = .running
            history[lastIdx].kind = .current
            history[lastIdx].finishedAt = nil
            activeTaskID = history[lastIdx].id
        }
        return self.generation
    }

    func elapsed(at now: Date = Date()) -> TimeInterval {
        guard let startedAt else { return 0 }
        let end = finishedAt ?? now
        return max(0, end.timeIntervalSince(startedAt))
    }

    func hostTaskElapsed(at now: Date = Date()) -> TimeInterval? {
        guard let target = correctionTarget, target.hostTaskActive, let start = target.hostTaskStartedAt else {
            return nil
        }
        return max(0, now.timeIntervalSince(start))
    }

    func fly(_ step: Action, in size: CGSize, duration: Double? = nil) {
        Timings.pointerShown()
        expiry?.cancel()
        let target = step.position(in: size)
        var move = Flight(origin: flight?.target ?? cursorHome, target: target, click: step.action == .click)
        if step.action == .point { move.callout = step.message }
        if step.action == .highlight, let width = step.width, let height = step.height {
            move.highlight = CGRect(origin: target, size: CGSize(width: width * size.width, height: height * size.height))
        }
        flight = move
        if let duration { expireCursor(after: duration) }
    }

    func expireCursor(after duration: Double) {
        expiry?.cancel()
        expiry = Task { [weak self] in
            do { try await Task.sleep(for: .seconds(duration)) } catch { return }
            self?.flight = nil
        }
    }

    func clearCursor() {
        expiry?.cancel()
        expiry = nil
        flight = nil
    }

    func cancel() {
        cancelInternal(reason: nil, at: Date())
    }

    func cancel(reason: String, at now: Date = Date()) {
        cancelInternal(reason: reason, at: now)
    }

    private func cancelInternal(reason: String?, at now: Date) {
        usageResume?.finish()
        usageResume = nil
        _ = allowance.recover(via: .continueWork)
        media.stopAssistantOnly()
        _ = editor.studio.cancelExport()
        generation &+= 1
        clearCursor()
        side?.close()
        let hadWork = task != nil || activeTaskID != nil || status.isActive
        task?.cancel()
        task = nil
        followUps.removeAll()
        pendingCorrections.removeAll()
        if let activeID = activeTaskID, let idx = history.firstIndex(where: { $0.id == activeID }) {
            history[idx].kind = .historical
            history[idx].status = .cancelled
            history[idx].cancellationReason = reason ?? "Cancelled"
            history[idx].finishedAt = now
            if correctionTarget?.hostTaskActive == true {
                let app = correctionTarget?.appName ?? "target app"
                history[idx].hostTaskNote = "Stopped Airglide worker; host task in \(app) may still be running."
            }
        }
        activeTaskID = nil
        if hadWork {
            progress = ""
            status = .cancelled
            finishedAt = now
            updatedAt = now
        }
    }
}

// Only the portion that changes the shared desktop is exclusive.
// Model inference, screen reading and independent answers never wait here.
@MainActor
final class WorkLane {
    private struct Waiter {
        let id: UUID
        let workerID: UUID?
        let continuation: CheckedContinuation<Void, Error>
    }

    private(set) var occupied = false
    private var waiters: [Waiter] = []
    private var pendingWaiters: Set<UUID> = []
    private var cancelledWaiters: Set<UUID> = []
    private(set) var revision = 0
    private(set) var activeWorkerID: UUID?
    private(set) var lastChangedByWorkerID: UUID?

    var waiterCount: Int { waiters.count }
    var waitingWorkerIDs: [UUID] { waiters.compactMap(\.workerID) }

    func run<T>(_ operation: () async throws -> T) async throws -> T {
        try await run(workerID: nil, operation)
    }

    func run<T>(workerID: UUID?, _ operation: () async throws -> T) async throws -> T {
        try Task.checkCancellation()
        if occupied {
            let id = UUID()
            pendingWaiters.insert(id)
            try await withTaskCancellationHandler {
                try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
                    if self.cancelledWaiters.remove(id) != nil || Task.isCancelled {
                        self.pendingWaiters.remove(id)
                        continuation.resume(throwing: CancellationError())
                    } else {
                        self.waiters.append(Waiter(id: id, workerID: workerID, continuation: continuation))
                    }
                }
            } onCancel: {
                Task { @MainActor in
                    if let index = self.waiters.firstIndex(where: { $0.id == id }) {
                        let waiter = self.waiters.remove(at: index)
                        self.pendingWaiters.remove(id)
                        waiter.continuation.resume(throwing: CancellationError())
                    } else if self.pendingWaiters.contains(id) {
                        self.cancelledWaiters.insert(id)
                    }
                }
            }
        }
        occupied = true
        activeWorkerID = workerID
        defer {
            if waiters.isEmpty {
                occupied = false
                activeWorkerID = nil
            } else {
                let next = waiters.removeFirst()
                pendingWaiters.remove(next.id)
                activeWorkerID = next.workerID
                next.continuation.resume()
            }
        }
        try Task.checkCancellation()
        return try await operation()
    }

    @discardableResult
    func cancelWaiters(for workerID: UUID) -> Int {
        var cancelled = 0
        var remaining: [Waiter] = []
        for waiter in waiters {
            if waiter.workerID == workerID {
                pendingWaiters.remove(waiter.id)
                cancelledWaiters.remove(waiter.id)
                waiter.continuation.resume(throwing: CancellationError())
                cancelled += 1
            } else {
                remaining.append(waiter)
            }
        }
        waiters = remaining
        return cancelled
    }

    func didChangeDesktop() {
        Timings.acted(.desktopChange)
        revision += 1
    }

    func didChangeDesktop(by workerID: UUID) {
        Timings.acted(.desktopChange)
        revision += 1
        lastChangedByWorkerID = workerID
    }

    func isCurrent(revision: Int) -> Bool {
        self.revision == revision
    }
}
