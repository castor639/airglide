import SwiftUI
import Combine

@MainActor
final class VoiceMeter: ObservableObject {
    @Published var level = 0.0
}

@MainActor
final class Session: ObservableObject {
    private var team = WorkerCoordinator()
    private var standby: Worker { team.standby }
    var current: Worker { team.current }
    var assistants: [Worker] { team.assistants }
    var draft: String {
        get { current.draft }
        set { current.draft = newValue }
    }
    var reply: Reply? { selected?.result }
    @Published var status = ""
    /// The words of the last spoken request. They stay on screen with what follows them, a result,
    /// an error or a question, so the user can tell a mishearing from a mistake.
    @Published var lastHeard = ""
    var workers: [Worker] { team.workers }
    var selected: Worker? { team.selected }
    @Published private(set) var pendingWorker: Worker?
    @Published private(set) var previewing = false
    private let inputLane = WorkLane()
    let annotations = AnnotationStore()
    private let narration = SpeechOutput()
    private var outputChanges: AnyCancellable?
    var running: Bool { previewing || workers.contains(where: \.running) }
    @Published var listening = false {
        didSet { if listening && !oldValue { warmUpModel() } }
    }
    @Published private(set) var compact = true
    let meter = VoiceMeter()
    @Published var pending: Action?
    var output: VoiceSettings { narration.settings }
    var speaking: Bool { narration.speaking }
    var synthesizing: Bool { narration.synthesizing }
    var openVoice: () -> Void = {}
    @Published private(set) var models = ModelLibrary.load()
    @Published var launchSettings: Settings? {
        // Choosing any other model drops the launch key from memory.
        didSet { if launchSettings != launchModel?.settings { launchModel = nil } }
    }
    /// The model and key file chosen with launch options. The key stays in memory for this run only.
    private(set) var launchModel: LaunchModel?
    var settings: Settings { launchSettings ?? models.active?.settings ?? Settings() }
    var modelTitle: String {
        launchSettings.map { $0.model.isEmpty ? $0.provider.rawValue : $0.model } ?? models.active?.title ?? Provider.demo.rawValue
    }
    @Published var demoVoice = false
    var openSettings: () -> Void = {}
    var focusBar: () -> Void = {}
    var releaseBar: () -> Void = {}
    var setBarVisible: (Bool) -> Void = { _ in }
    var updatePanels: () -> Void = {}
    var desktop: Desktop
    private let speech: any Dictation
    private let sounds = SoundMonitor()
    private var audioTriggers: [UUID: EventTriggerEngine] = [:]
    let ruleStore: RuleStore
    private let takeover = HumanTakeoverMonitor()
    @Published private(set) var rules: [Rule]
    var openRules: () -> Void = {}
    private var nextAppTrigger = ContinuousClock.now
    private let localSpeech = LocalSpeech()
    private var endpoint = VoiceEndpoint(timing: .launch)
    /// The listening timings. Tests may shorten them.
    var listeningTiming: VoiceEndpoint.Timing {
        get { endpoint.timing }
        set { endpoint.timing = newValue }
    }
    /// The words a hold last moved into the command field. A later hold may replace them while the field still
    /// holds exactly them; it never replaces what the user typed.
    private var voiceDraft = ""
    private var room = SoundFloor()
    private var lastLevel: ContinuousClock.Instant?
    private var voiceTask: Task<Void, Never>?
    private var voiceTurn = UUID()
    private var silence: Task<Void, Never>?
    private var job: Task<Void, Never>?
    private let reviewGate = ReviewGate()
    /// Models that refused a picture this session, by provider, endpoint and model. They are sent none again.
    private var picturesRefused: Set<String> = []
    /// The clock behind extra assistants that close by themselves, and the wait until a time on it.
    /// Tests replace both.
    var closeClock: () -> ContinuousClock.Instant = { ContinuousClock.now }
    var closeWait: (ContinuousClock.Instant) async throws -> Void = { try await Task.sleep(until: $0, clock: .continuous) }
    /// Whether the pointer is over an assistant's panel, or nil when its panel is not on screen.
    /// The app reads the pointer; tests leave it unknown.
    var pointerOver: (Worker) -> Bool? = { _ in nil }
    /// Sees each step a request takes just before it reaches the desktop. A test answers a step here
    /// to keep it off the desktop; the app leaves this nil and runs every step.
    var standIn: ((PlannedStep) -> Action?)?
    /// Stands for the Launch Services launch of an app, so tests can hold one in flight or let it never report back.
    /// Returning means the launch reported back with the app in front.
    var appLaunch: (@MainActor (AppTarget) async throws -> Void)?
    /// Stands for the check that an app is in front with a window on this display, for tests with `appLaunch`.
    var appInFront: (@MainActor (AppTarget) -> Bool)?
    private var closeTimes: [UUID: ContinuousClock.Instant] = [:]
    private var closeTasks: [UUID: Task<Void, Never>] = [:]
    /// The assistant that shows the task list, updated in place for each new list.
    private var reportID: UUID?
    /// Coaching from the task before a queued request, kept on screen until that request has its own reply.
    private var keptCoaching: [UUID: [UUID]] = [:]

    init(desktop: Desktop, speech: (any Dictation)? = nil, ruleDefaults: UserDefaults = .standard) {
        self.desktop = desktop
        self.speech = speech ?? Speech(sounds: sounds)
        ruleStore = RuleStore(defaults: ruleDefaults)
        rules = ruleStore.rules
        outputChanges = narration.objectWillChange.sink { [weak self] in self?.objectWillChange.send() }
        narration.onError = { [weak self] in self?.status = "Voice · " + $0 }
        narration.onLevel = { [weak self] in self?.meter.level = $0 }
        narration.onListeningGateChange = { [weak self] in self?.gateMicrophone($0) }
        self.speech.setServerRecognition(narration.settings.serverRecognition)
    }

    func saveRule(_ rule: Rule) {
        let saved = ruleStore.save(rule)
        refreshRules("Saved · " + saved.summary)
    }

    func removeRule(_ rule: Rule) {
        ruleStore.remove(id: rule.id)
        refreshRules("Removed · " + rule.summary)
    }

    private func refreshRules(_ message: String) {
        rules = ruleStore.rules
        audioTriggers = audioTriggers.filter { id, _ in rules.contains { $0.id == id && $0.enabled } }
        for worker in workers {
            worker.dropQueued { request in request.sourceRule.map { !rules.contains($0) } ?? false }
        }
        for worker in workers where worker.running {
            if let source = worker.sourceRule, !rules.contains(source) {
                cancelTask(worker, keepingQueue: true)
                taskEnded(worker)
            }
        }
        status = message
        listenForSounds()
    }

    private func changeRule(_ directive: RuleDirective) {
        switch ruleStore.apply(directive) {
        case .saved(let rule), .replaced(let rule): refreshRules("Saved · " + rule.summary)
        case .savedSpeechMarker: refreshRules("Speech marker saved")
        case .repositionedMarker: refreshRules("Speech marker moved")
        case .paused(let items): refreshRules("Paused · " + items.map(\.summary).joined(separator: ", "))
        case .resumed(let items): refreshRules("Resumed · " + items.map(\.summary).joined(separator: ", "))
        case .deleted(let items): refreshRules("Removed · " + items.map(\.summary).joined(separator: ", "))
        case .stoppedMarkers: refreshRules("Speech markers stopped")
        case .clearedSessionRules: refreshRules("Session rules cleared")
        case .memoryUpdated(let message): status = message
        case .openRules, .notFound: openRules()
        }
    }

    private func listenForSounds() {
        let watched = Set(rules.compactMap { rule -> AudioCueKind? in
            guard rule.enabled, case .sound(let cue) = rule.trigger else { return nil }
            return AudioCueKind(cue)
        })
        guard listening, !speaking, !watched.isEmpty else { sounds.stop(); return }
        sounds.start(watching: watched) { [weak self] event in self?.heardEvent(event) } onFailure: { [weak self] in
            self?.status = "Sound recognition unavailable. Restart listening to retry."
        }
    }

    func heardSound(_ cue: SoundCue) {
        heardEvent(AudioTriggerEvent(cue: AudioCueKind(cue), confidence: 1, certainty: .high,
                                     timestamp: ProcessInfo.processInfo.systemUptime))
    }

    func heardEvent(_ event: AudioTriggerEvent) {
        guard listening, !speaking, !synthesizing, pending == nil, let cue = event.cue.soundCue else { return }
        let app = NSWorkspace.shared.frontmostApplication?.localizedName
        ruleStore.fireSimultaneousTriggers(for: .sound(cue), activeApp: app) { rule in
            let engine = audioTriggers[rule.id] ?? EventTriggerEngine()
            audioTriggers[rule.id] = engine
            engine.sync(rules: [rule])
            let now = ProcessInfo.processInfo.systemUptime
            guard case .fire(_, _, let needsReview, _) = engine.evaluate(.audio(event), now: now) else { return }
            if needsReview {
                // Never treat a noise as authorization to start a consequential workflow.
                engine.denyPending(signalID: event.id, at: now)
                if draft.isEmpty { draft = rule.task }
                status = "Review the sound shortcut and submit it to continue."
            } else if let action = NativeRuleAction(rule.task) {
                performRuleAction(action)
            } else {
                runRequest(rule.task, spoken: true, sourceRule: rule)
            }
        }
    }

    func activatedApp(_ name: String, bundle: String?) {
        // An app launched by an automation shouldn't start a chain of switches.
        guard compact, !previewing, !running, pending == nil,
              ContinuousClock.now >= nextAppTrigger else { return }
        if trigger(.application(name), spoken: true) { return }
        if let bundle { trigger(.application(bundle), spoken: true) }
    }

    @discardableResult
    private func trigger(_ event: RuleTrigger, spoken: Bool) -> Bool {
        let activeApp = NSWorkspace.shared.frontmostApplication?.localizedName
        let matches = ruleStore.fireSimultaneousTriggers(for: event, activeApp: activeApp) { rule in
            if case .application = event { nextAppTrigger = .now + .seconds(1) }
            if let action = NativeRuleAction(rule.task) {
                performRuleAction(action)
            } else {
                runRequest(rule.task, spoken: spoken, sourceRule: rule)
            }
        }
        return !matches.isEmpty
    }

    private func performRuleAction(_ action: NativeRuleAction) {
        switch action {
        case .stop: stopVoice()
        case .dismiss: dismissReply(current)
        case .enter, .exit:
            guard !inputLane.occupied, !takeover.explicitHumanControl else { status = "Desktop busy · try again"; return }
            do {
                if try NativeControl.setFullScreen(action == .enter) {
                    inputLane.didChangeDesktop()
                    status = ""
                } else {
                    status = action == .enter ? "Already in full screen" : "Already windowed"
                }
            } catch { status = error.localizedDescription }
        }
    }

    func switchModel(_ profile: ModelProfile?) {
        var updated = models
        updated.use(profile)
        do {
            try updated.save()
            applyModels(updated)
        } catch {
            status = error.localizedDescription
        }
    }

    func applyModels(_ updated: ModelLibrary) {
        let input = draft
        resetContext()
        draft = input
        launchSettings = nil
        models = updated
    }

    func useLaunchModel(_ model: LaunchModel) {
        launchModel = model
        launchSettings = model.settings
    }

    var active: Bool { running || listening || speaking || synthesizing }
    var voice: Bool { listening || demoVoice }

    func expand() {
        compact = false
        focusBar()
    }

    func fold() {
        compact = true
        releaseBar()
    }

    func stop() {
        RequestReport.line("stop with \(workers.filter(\.running).count) running, \(workers.reduce(0) { $0 + $1.queue.count }) waiting, from \(RequestReport.callers())")
        let waiting = workers.lazy.compactMap(\.queue.first).first
        stopVoice()
        endPreview()
        silenceReply()
        annotations.dismissAll()
        for worker in workers { worker.editor.close() }
        team.stopAll(inputLane: inputLane)
        team = WorkerCoordinator()
        for task in closeTasks.values { task.cancel() }
        closeTasks = [:]
        closeTimes = [:]
        reportID = nil
        keptCoaching = [:]
        updatePanels()
        resolveApproval(false)
        draft = ""
        status = waiting.map { Self.droppedLine($0, stopped: true) } ?? ""
        lastHeard = ""
        fold()
    }

    private func endPreview() {
        job?.cancel()
        job = nil
        standby.clearCursor()
        previewing = false
        demoVoice = false
        meter.level = 0
    }

    func approve() { resolveApproval(true) }

    func denyReview() {
        if let worker = pendingWorker { cancelTask(worker) }
    }

    // All requests hold inputLane until the decision and target recheck.
    private func confirm(_ step: Action, worker: Worker, control: NativeControl? = nil, required: Bool = false,
                         question: String? = nil) async throws {
        try Task.checkCancellation()
        guard !takeover.explicitHumanControl else {
            throw UserIssue("You have control. Say “go ahead and take control” to resume.")
        }
        let automatic = !required && UserDefaults.standard.bool(forKey: AccessSetup.automaticKey)
        let state = Workspace(desktop)
        func fingerprint(_ state: Workspace) -> TargetFingerprint {
            TargetFingerprint(pid: state.front, appBundle: state.frontBundle,
                              windowID: state.windows.first { $0.pid == state.front }?.id,
                              controlName: control?.name, controlFrame: control?.frame)
        }
        let request: ReviewRequest
        if step.needsInput {
            let context = ReviewContext(prompt: worker.title, provider: settings.provider,
                                        appName: state.frontName, bundleIdentifier: state.frontBundle,
                                        windowTitle: state.windows.first { $0.pid == state.front }?.title,
                                        targetFingerprint: fingerprint(state),
                                        automaticActionsEnabled: automatic, draftOnly: worker.plan.draftOnly,
                                        hasAccessibility: AXIsProcessTrusted())
            switch ReviewPolicy.evaluate(action: step, controlName: control?.name, context: context) {
            case .allow: return
            case .missingConsent(_, let message), .block(_, let message, _, _): throw UserIssue(message)
            case .requireReview(let review): request = review
            }
        } else {
            guard !automatic else { return }
            request = ReviewRequest(category: .systemOrExportEffect, title: "Review action",
                                    summary: step.label, actionLabel: step.label,
                                    targetFingerprint: fingerprint(state),
                                    dataBoundary: .actionableReview(provider: settings.provider))
        }
        worker.setStatus(.waitingForApproval, progress: "Needs approval")
        pendingWorker = worker
        pending = Action(action: .done, x: step.x, y: step.y, message: question ?? request.actionLabel)
        defer {
            pendingWorker = nil
            pending = nil
        }
        Timings.reviewStarted()
        let resolution = await reviewGate.requestApproval(request, workerID: worker.id)
        Timings.reviewEnded()
        try Task.checkCancellation()
        guard case .approved(let ticket) = resolution else { throw UserIssue("Review dismissed.") }
        try reviewGate.consume(ticket, currentTarget: fingerprint(Workspace(desktop)))
        worker.setStatus(.running, progress: "Approved once")
        takeover.resumeAssistantControl()
    }

    private func resolveApproval(_ accepted: Bool) {
        if let request = reviewGate.activeRequest {
            reviewGate.resolve(requestID: request.id, input: accepted ? .explicitApprove(source: .buttonClick) : .cancel)
        }
        pending = nil
        pendingWorker = nil
    }

    func toggleMic() {
        if listening {
            stopVoice()
            return
        }
        if previewing { endPreview() }
        silenceReply()
        status = ""
        listening = true
        // Read the installed apps off the main actor now, so no spoken app request waits on the disk.
        AppCatalog.refreshIfStale()
        listenForSounds()
        fold()
        if let model = CommandLine.value("--whisper") {
            status = "Preparing speech"
            voiceTask = Task {
                do {
                    // Resolve model access and first-launch checks before starting the audio clock.
                    _ = try await LocalSpeech.transcribe([Float](repeating: 0, count: 16000), rate: 16000, model: model)
                    try Task.checkCancellation()
                    status = ""
                    try await localSpeech.start(model: model, file: CommandLine.value("--voice-file"), sounds: sounds,
                        onText: { [weak self] in self?.heardLocal($0) },
                        onLevel: { [weak self] in self?.updateLevel($0) },
                        onError: { [weak self] in self?.voiceError($0) },
                        onEnd: { [weak self] in self?.stopVoice() })
                } catch {
                    if !Task.isCancelled { voiceError(error.localizedDescription) }
                }
            }
            return
        }
        startDictation()
    }

    private func startDictation(afterIdle: Bool = false) {
        voiceTask?.cancel()
        let turn = UUID()
        voiceTurn = turn
        endpoint.newTranscript()
        voiceTask = Task {
            do {
                if afterIdle { try await Task.sleep(for: .milliseconds(150)) }
                try Task.checkCancellation()
                guard listening && !speaking else { return }
                try await speech.start(onText: { [weak self] words, final in
                    guard self?.voiceTurn == turn else { return }
                    self?.heard(words, final: final)
                }, onLevel: { [weak self] level in
                    guard self?.voiceTurn == turn else { return }
                    self?.updateLevel(level)
                }, onError: { [weak self] message in
                    guard self?.voiceTurn == turn else { return }
                    self?.voiceError(message)
                })
                // Renew an idle recognition task without disturbing a live utterance.
                try await Task.sleep(for: .seconds(45))
                while endpoint.isOpen || endpoint.heardSound(within: .seconds(1), of: .now) {
                    try await Task.sleep(for: .seconds(1))
                }
                if listening && !speaking && !Task.isCancelled { startDictation() }
            } catch {
                if !Task.isCancelled { voiceError(error.localizedDescription) }
            }
        }
    }

    private func updateLevel(_ input: Double) {
        let now = ContinuousClock.now
        let elapsed = lastLevel.map { (now - $0).inSeconds } ?? 0
        lastLevel = now
        if room.hears(input, after: elapsed) { endpoint.heardSound(at: now) }
        let level = meter.level
        let next = level + (input - level) * (input > level ? 0.48 : 0.16)
        if abs(next - level) > 0.002 { meter.level = next }
    }

    private func heard(_ words: String, final: Bool) {
        guard listening, !speaking else { return }
        if words.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            // The recognizer ended its task. Listening goes on with a new one; open words are kept.
            if final { startDictation(afterIdle: true) }
            return
        }
        if !endpoint.isOpen { warmUpModel() }
        collect(words, at: .now, final: final)
        // A final ends the recognizer's task, not the request: keep collecting with a new task.
        if final && listening { startDictation() }
    }

    /// Whisper decodes an utterance after its own pause, so it joins the request already settled.
    private func heardLocal(_ words: String) {
        guard listening, !speaking else { return }
        collect(words, at: ContinuousClock.now - endpoint.timing.pause, final: true)
    }

    /// Adds words to the open request and judges them at the next pause.
    private func collect(_ words: String, at now: ContinuousClock.Instant, final: Bool) {
        let opening = !endpoint.isOpen
        if opening { AppCatalog.refreshIfStale() }
        guard endpoint.hear(words, at: now, final: final, endsAsSaid: { self.endsAsSaid($0) }) else { return }
        // "Stop listening" acts at once, also when said after words that wait for the rest.
        if let stop = [endpoint.text, endpoint.afterHeld].compactMap({ $0 }).first(where: Self.stopsListening) {
            _ = endpoint.finish()
            voiceCommand(stop)
            return
        }
        // The words show as they are spoken, even over a running task's caption or above a reply.
        if opening { lastHeard = "" }
        status = endpoint.text
        silence?.cancel()
        silence = Task { [weak self] in
            // A pause alone never cuts a request short: unfinished words keep listening.
            while let self, !Task.isCancelled {
                guard let due = self.endpoint.deadline else { return }
                if ContinuousClock.now < due {
                    do { try await Task.sleep(until: due, clock: .continuous) } catch { return }
                    continue
                }
                let spoken = self.endpoint.text
                guard let outcome = self.endpoint.settle(at: .now, isCommand: { self.recognizesCommand($0) }) else {
                    // Unfinished words wait the hold for the rest, and the caption says so.
                    if self.endpoint.waitsForTheRest { self.status = "Waiting for the rest · " + self.endpoint.text }
                    continue
                }
                self.settle(outcome, heard: spoken)
                return
            }
        }
    }

    /// Acts on judged words. `spoken` holds them as heard when the request to run leaves some out.
    private func settle(_ outcome: VoiceEndpoint.Outcome, heard spoken: String? = nil) {
        switch outcome {
        case .submit(let words):
            // Text in the command field, a draft or the user's typing, is never part of a spoken request.
            voiceCommand(words, heard: spoken)
            if listening && CommandLine.value("--whisper") == nil { startDictation() }
        case .drop:
            status = ""
        case .draft(let words):
            // The words show in the caption too, since the command field is hidden while the bar is folded.
            if draft.isEmpty || draft == voiceDraft {
                draft = words
                voiceDraft = words
                status = "Kept in the command field · " + words
            } else {
                status = "Not run · " + words
            }
        }
    }

    private static let stopListeningPhrases: Set<String> = ["stop listening", "停止监听", "停止聆听"]

    private static func stopsListening(_ words: String) -> Bool {
        stopListeningPhrases.contains(CommandPhrase.normalized(words))
    }

    /// True when the words run as a command on their own, checked with the same parsers as runRequest.
    func recognizesCommand(_ input: String) -> Bool {
        Timings.judgeStarted()
        defer { Timings.judgeEnded() }
        let text = CommandPhrase.normalized(input)
        let sessionCommands: Set<String> = [
            "stop", "disconnect", "emergency stop", "停止", "取消", "read that aloud", "read it aloud", "read last reply",
            "listen in mandarin", "listen in english", "用英语听", "用中文听", "go ahead and take control"
        ]
        if Self.stopsListening(text) || sessionCommands.contains(text) { return true }
        if TaskListQuery.parse(input) != nil || Interruption.parse(input) != nil || RuleDirective.parse(input) != nil {
            return true
        }
        let request = Assignment(input)
        let prompt = SpokenControlRequest.reading(DisplayRequest(request.prompt).prompt)
        guard !prompt.isEmpty else { return false }
        if HearingCheck.matches(prompt, parallel: request.parallel) { return true }
        if Reply.parseFollowUp(prompt) != nil { return true }
        if NamedClick(prompt) != nil || TargetQuery(prompt)?.intent == .locate || FocusedEdit(prompt) != nil { return true }
        // String matching only: "quit Safari" counts as said in full, and the app name is checked when it runs.
        if ShortcutRequest(prompt, isApp: { _ in true }) != nil || CalculatorKeys.request(prompt) != nil { return true }
        if MacCommand.direct(prompt) != nil || MovieEdit.parse(prompt, last: .zoom) != nil { return true }
        if ConversationTool(prompt, current: request.parallel ? standby : current, spoken: true) != nil { return true }
        // "Open Foo" is said in full once it names an app, even one that is not installed or matches several, so the
        // reply that says so comes at the pause.
        switch AppTarget.resolveResult(prompt) {
        case .resolved: return true
        case .missing(let query, _), .ambiguous(let query, _):
            // "Open Notes and" is still waiting for its rest, so a name that ends on an open word is no app yet.
            let last = TaskCompleteness.words(query).last ?? ""
            return query.lowercased() != "up" && !AppPromptParser.namesNoApp(query)
                && !TaskCompleteness.openEndings.contains(last)
        default: return false
        }
    }

    /// Whole commands that no longer request begins with, so the command pause cannot cut one in two.
    private static let wholeCommands: Set<String> = [
        "emergency stop", "listen in english", "listen in mandarin", "用英语听", "用中文听", "go ahead and take control"
    ]

    /// True for a built-in command that is complete as said and that nothing natural goes on from, so it runs after the
    /// shorter command pause: the hearing check, showing files, the setup check, a chart restyle that names its kind,
    /// the selected-data phrases such as "chart the selected table", a few whole session commands, and a shortcut
    /// phrase of two words or more that moves, views, copies, undoes or switches tabs. Everything else
    /// keeps the usual pause: an app to open or switch to ("open Calculator" goes on with "and …"), free text to
    /// type, write, click or find, any number, a single word ("copy" can take what to copy), and shortcuts that
    /// close, quit, save, paste, cut, delete, press return or tab, since "close the tab" can go on "in Chrome".
    func endsAsSaid(_ input: String) -> Bool {
        let prompt = DisplayRequest(Assignment(input).prompt).prompt
        // More numbers may follow any number: a chart of numbers, a sum, Calculator keys, a time.
        let words = TaskCompleteness.words(prompt)
        guard !words.isEmpty, !words.contains(where: SpokenNumbers.isNumberWord) else { return false }
        if HearingCheck.matches(prompt, parallel: false) || Self.wholeCommands.contains(CommandPhrase.normalized(prompt))
            || SelectionImport(phrase: prompt) != nil { return true }
        if let shortcut = ShortcutRequest(prompt), words.count >= 2 {
            switch shortcut.intent {
            case .keys(let key):
                return !key.changesFilesOrApps && !["v", "x", "return", "tab", "delete"].contains(key.key)
            case .reload, .back, .forward, .nextTab, .previousTab: return true
            case .closeTab, .closeWindow, .quit: return false
            }
        }
        if let command = MacCommand.direct(prompt) { return [.reveal, .bar, .donut, .pie].contains(command.action) }
        return SetupCheck.matches(prompt)
            && CommandPhrase.normalized(prompt).replacingOccurrences(of: "set up", with: "setup").contains("setup")
    }

    private func voiceCommand(_ words: String, heard spoken: String? = nil) {
        guard !narration.shouldIgnoreHeardInput(words) else {
            status = ""
            return
        }
        lastHeard = spoken ?? words
        let normalized = CommandPhrase.normalized(words)
        if Self.stopListeningPhrases.contains(normalized) {
            stopVoice()
            return
        }
        if ["stop", "disconnect", "停止", "取消"].contains(normalized) {
            stop()
            return
        }
        submit(words, spoken: true)
    }

    private func voiceError(_ message: String) {
        stopVoice()
        status = message
    }

    private func stopVoice() {
        voiceTurn = UUID()
        sounds.stop()
        endpoint.cancel()
        room.reset()
        lastLevel = nil
        voiceTask?.cancel()
        silence?.cancel()
        speech.stop()
        localSpeech.stop()
        if listening { status = "" }
        lastHeard = ""
        listening = false
        meter.level = 0
    }

    func submit(_ input: String, spoken: Bool = false) {
        guard !input.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        Timings.submitted(input, spoken: spoken) { [weak self] in self?.status ?? "" }
        if previewing { endPreview() }
        if !spoken {
            if listening {
                speech.notifyTypedInput(input)
                localSpeech.notifyTypedInput(input)
            }
            // A typed correction supersedes a recognition hypothesis still
            // waiting for silence. Its late final must never execute too.
            if listening && endpoint.isOpen {
                silence?.cancel()
                endpoint.cancel()
                startDictation()
            }
            draft = ""
            voiceDraft = ""
            lastHeard = ""
            fold()
        }
        status = ""
        if handleSessionCommand(input, spoken: spoken) { return }
        if let command = RuleDirective.parse(input) {
            changeRule(command)
            return
        }
        if spoken, !ruleStore.markers.rules.isEmpty {
            let hits = ruleStore.markers.evaluate(SpeechUtterance(text: input, speaker: "me", isFinal: true))
            if !hits.isEmpty {
                status = hits.map(\.badgeText).joined(separator: " · ")
                return
            }
        }
        if !rules.isEmpty && trigger(.phrase(input), spoken: spoken) { return }
        runRequest(input, spoken: spoken)
    }

    private func handleSessionCommand(_ input: String, spoken: Bool = false) -> Bool {
        let text = CommandPhrase.normalized(input)
        if ["read that aloud", "read it aloud", "read last reply"].contains(text) {
            guard let reply else { status = "Choose a reply first."; return true }
            if !narration.speakSelected(reply.text, owner: selected?.id) {
                // Something said never opens a window by itself: it could take the keyboard from the app in front.
                if spoken { status = "Enter your ElevenLabs API key in Voice settings." } else { openVoice() }
            }
            return true
        }
        if let query = TaskListQuery.parse(input), FocusedEdit(input) == nil {
            let snapshot = team.snapshot()
            if query == .fullHistory && !snapshot.historical.isEmpty {
                // One report assistant shows the history too, after its review.
                if let report = reportWorker {
                    runRequest("task history", spoken: false, history: snapshot, on: report)
                } else {
                    runRequest("In parallel, task history", spoken: false, history: snapshot)
                }
                return true
            }
            showTaskList(snapshot.formattedReport(includeHistory: query == .fullHistory))
            return true
        }
        if ["stop", "disconnect", "emergency stop"].contains(text) { stop(); return true }
        if ["listen in mandarin", "listen in english", "用英语听", "用中文听"].contains(text) {
            let chinese = text.contains("mandarin") || text.contains("中文")
            let locale = Locale(identifier: chinese ? "zh-CN" : "en-US")
            speech.setLocale(locale)
            localSpeech.setLocale(locale)
            status = chinese ? "普通话" : "English"
            return true
        }
        if text == "go ahead and take control" {
            takeover.resumeAssistantControl()
            status = "Ready for your next request"
            return true
        }
        if let index = ["first", "second", "third", "fourth"].firstIndex(where: {
            ["stop the " + $0, "stop the " + $0 + " task", "cancel the " + $0 + " task"].contains(text)
        }) {
            guard workers.indices.contains(index) else { status = "No such task."; return true }
            cancelTask(workers[index])
            return true
        }
        guard let interruption = Interruption.parse(input) else { return false }
        switch interruption {
        case .endVoice:
            stopVoice()
            silenceReply()
        case .emergencyStop: stop()
        case .pause, .handBack, .stopAll:
            if interruption == .handBack { takeover.markHumanControl() }
            silenceReply()
            for worker in workers where worker.running { cancelTask(worker) }
            status = "Stopped desktop work. Send a new request to continue."
        case .stopTask(let target):
            if let target {
                let matches = workers.filter { $0.running && $0.title.localizedCaseInsensitiveContains(target) }
                guard matches.count == 1, let match = matches.first else {
                    status = "Select the task you want to stop."
                    return true
                }
                cancelTask(match)
            } else if let selected {
                cancelTask(selected)
            }
        case .contextCheck:
            if let question = current.previous.dropLast().last { status = "Last request · " + question }
            else { status = "I don’t have a prior turn here. Please restate the task." }
        }
        return true
    }

    /// Stops the assistant's task. A stop also drops what waits on it, unless the caller keeps the queue.
    private func cancelTask(_ worker: Worker, keepingQueue: Bool = false, caller: String = #function) {
        RequestReport.line("task cancelled generation \(worker.generation) by \(caller) keepingQueue \(keepingQueue)")
        let waiting = keepingQueue ? nil : worker.queue.first
        keptCoaching[worker.id] = nil
        annotations.dismiss(workerID: worker.id)
        if pendingWorker === worker { resolveApproval(false) }
        if selected === worker { silenceReply() }
        team.cancelWorker(worker.id, reason: "Stopped by user", inputLane: inputLane)
        worker.progress = "Stopped"
        if !keepingQueue {
            worker.clearQueue()
            if let waiting {
                RequestReport.line("queue cleared by \(caller), first \(RequestReport.words(waiting.input))")
                status = Self.droppedLine(waiting, stopped: true)
            }
            scheduleClose(worker)
        }
        objectWillChange.send()
    }

    /// Runs a request on the selected assistant, or on the one given: a queued request
    /// on the assistant it waited for, or the task history on the report assistant.
    private func runRequest(_ input: String, spoken: Bool, sourceRule: Rule? = nil,
                            history: TaskOverviewSnapshot? = nil, on assistant: Worker? = nil, fromQueue: Bool = false,
                            afterOpen: Bool = false) {
        RequestReport.line("request \(RequestReport.words(input)) \(spoken ? "spoken" : "typed") fromQueue \(fromQueue) afterOpen \(afterOpen)")
        /// Notes a return before any task begins.
        func early(_ reason: String) { RequestReport.line("return before a task: " + reason) }
        let request = Assignment(input)
        var goal = request.prompt
        let owner = assistant ?? selected
        // An assistant whose task a correction stopped. When the correction starts no task on it,
        // as when it is empty or fails at once, what waits behind runs now, or the assistant may close.
        var corrected: Worker?
        defer {
            if let corrected, !corrected.running { taskEnded(corrected) }
        }
        if !request.parallel, let owner, owner.running,
           let prefix = goal.range(of: #"(?i)^(?:actually\b|no,|instead\b|wait,|correction\b|i meant\b|不要|改成)[,:\s]*"#,
                                   options: .regularExpression) {
            let previousGoal = owner.title
            // The correction replaces the task in hand; what waits behind it still runs after.
            cancelTask(owner, keepingQueue: true)
            corrected = owner
            owner.previous.append("Interrupted request: " + String(previousGoal.prefix(800)))
            goal.removeSubrange(prefix)
        }
        let placement = DisplayRequest(goal)
        let prompt = spoken ? SpokenControlRequest.reading(placement.prompt) : placement.prompt
        guard !prompt.isEmpty else {
            early("no words")
            if placement.secondary { status = "What should I open on the other screen?" }
            else if fromQueue { status = "Didn’t run “\(input.prefix(32))”." }
            return
        }
        // A queued request starting by itself leaves the status and the reply being read alone.
        if !fromQueue {
            if !running { silenceReply() }
            status = ""
        }
        if prompt.lowercased() == "/demo" { early("demo"); demo(); return }
        if !request.parallel, let editor = owner, editor.running,
           MovieEdit.parse(prompt, last: editor.editor.studio.state.last) == .cancelExport {
            status = editor.editor.studio.cancelExport() ?? "No export in progress."
            early("movie export cancel")
            return
        }

        if !placement.secondary, !request.parallel, let owner, let last = owner.result, let edit = last.edit(prompt) {
            early("reply change")
            _ = annotations.applyLocalEdit(prompt, workerID: owner.id)
            if edit.dismiss == true { dismissReply(owner) }
            else {
                owner.clearCursor()
                owner.result = last.styled(edit.style ?? ReplyStyle())
            }
            return
        }
        // "Make it way bigger" or "get rid of that" change the reply on screen. With none showing there is nothing to
        // change, and the words are no desktop action for a model to guess at.
        if !placement.secondary, !request.parallel, owner?.result == nil, Self.changesOnlyAReply(prompt) {
            early("reply change with no reply")
            status = "There’s no reply on screen to change."
            return
        }
        let check = CommandPhrase.normalized(prompt)
        let hearingCheck = HearingCheck.matches(prompt, parallel: request.parallel)
        let sideDisplay: Desktop?
        do {
            sideDisplay = placement.secondary
                ? try DisplayRequest.resolveSecondary(than: desktop, preference: placement.preference).display : nil
        } catch {
            status = error.localizedDescription
            early("other screen: " + status)
            return
        }
        let direct = MacCommand.direct(prompt)
        let local = settings.provider == .tools || settings.provider == .demo
        let nativeActions = local || (settings.usesScreen && settings.allowActions)
        let edit = placement.secondary ? nil : FocusedEdit(prompt)
        // A named local press can use Accessibility alone. A guide-only
        // profile must still review the exact control before any input.
        let click = placement.secondary ? nil : NamedClick(prompt)
        let controlQuery = placement.secondary ? nil : TargetQuery(prompt)
        let locate = controlQuery?.intent == .locate && AXIsProcessTrusted()
        let conversation = request.parallel ? standby : (owner ?? standby)
        var tool = placement.secondary || click != nil || edit != nil || hearingCheck ? nil
            : ConversationTool(prompt, current: conversation, spoken: spoken)
        if let history { tool = .history(history) }
        if case .editing = tool, conversation.editor.activeDomain == nil,
           MovieEdit.parseSequence(prompt, last: conversation.editor.studio.state.last).count == 1,
           MovieEdit.parse(prompt, last: conversation.editor.studio.state.last) != nil,
           !prompt.contains("/") { tool = nil }
        // "Close this tab", "copy that" or "scroll down" is one shortcut in the front app, decided here with no model.
        // An open movie keeps its own edits, such as "undo" and "zoom in".
        let movieOpen = conversation.editor.studio.isOpen || CommandLine.value("--movie") != nil
        let shortcut = placement.secondary || tool != nil || direct != nil || click != nil || edit != nil || hearingCheck
            || (movieOpen && MovieEdit.parse(prompt, last: .zoom) != nil)
            ? nil : ShortcutRequest(prompt, isApp: { AppTarget.isKnownOrRunning($0) })
        // "Press 7, 8, 9" presses Calculator's keys when Calculator is in front, as after "open Calculator and".
        let calculatorKeys = placement.secondary || tool != nil || direct != nil || click != nil || edit != nil
            || shortcut != nil || hearingCheck ? nil : CalculatorKeys.request(prompt)
        // "Add 2 and 2" goes into Calculator when it is in front, as after "open Calculator and", and is answered in words
        // anywhere else.
        let calculatorSum = placement.secondary || tool != nil || direct?.action != .answer ? nil : SpokenSum.command(prompt)
        // An explicit app name is a local Launch Services request. It needs neither
        // a screenshot nor a model's permission to synthesize keyboard input.
        // "Open Calculator and add 2 and 2" opens the app the same way and runs the rest after it.
        let opening: (target: AppTarget, open: String?, rest: String?)?
        do {
            if !placement.secondary && tool == nil && direct == nil && click == nil && edit == nil && shortcut == nil
                && calculatorKeys == nil {
                // After an app opens, "open a new tab" asks for something in it, not for an app called "new tab".
                if let app = afterOpen ? AppTarget.resolve(prompt) : try AppTarget.resolveOrFail(prompt) {
                    opening = (app, nil, nil)
                } else {
                    opening = AppTarget.leadingOpen(prompt).map { ($0.target, $0.open, $0.rest) }
                }
            } else {
                opening = nil
            }
        } catch {
            status = error.localizedDescription
            early("app: " + status)
            return
        }
        let target = opening?.target
        // An export goes to the movie editor only with a movie open or named, never a misheard diagram export.
        let movieMode = local && tool == nil && !placement.secondary && !hearingCheck &&
            target == nil && direct == nil && shortcut == nil &&
            (CommandLine.value("--movie") != nil ||
             (MovieEdit.parse(prompt, last: .zoom) != nil && !conversation.editor.exportsWithoutMovie(prompt)))
        guard settings.provider != .demo || hearingCheck || placement.secondary || movieMode || tool != nil ||
                locate || direct != nil || target != nil || click != nil || edit != nil || shortcut != nil
                || calculatorKeys != nil else {
            status = "Choose a model in Settings to continue."
            early("needs a model")
            if !spoken {
                draft = prompt
                openSettings()
            }
            return
        }

        if movieMode && !request.parallel, let editor = owner, editor.editing && editor.running {
            editor.followUps.append(prompt)
            early("movie follow-up")
            return
        }

        // Without a parallel cue a busy assistant answers a hearing check at once
        // and keeps anything else until its task ends.
        if !request.parallel, let owner, owner.running {
            if hearingCheck && !placement.secondary {
                answerHearingCheck(spoken: spoken, on: owner)
                early("hearing check while busy")
            } else if spoken, !fromQueue, Self.sameWords(input, owner.inFlightInput)
                        || owner.queue.contains(where: { Self.sameWords($0.input, input) }) {
                // The same words again, as when a recognizer writes "two" as "2" once the request ran: the task in hand
                // already does them, so nothing restarts and nothing waits twice.
                early("repeat of the request in hand")
                return
            } else if !owner.enqueue(QueuedRequest(input: input, spoken: spoken, sourceRule: sourceRule)) {
                status = WorkerCoordinator.queueFullMessage
                early("queue full")
            } else {
                RequestReport.line("queue enqueued \(RequestReport.words(input)) behind generation \(owner.generation)")
            }
            return
        }

        let worker: Worker
        if !request.parallel, let owner {
            worker = owner
        } else if let opened = parallelAssistant() {
            worker = opened.worker
            if opened.spawned { updatePanels() }
        } else {
            status = WorkerCoordinator.assistantsBusyMessage
            early("assistants busy")
            return
        }
        // A queued request that starts by itself keeps the reply before it on screen until it has its own,
        // so each answer can be read. A private reply stays private: it never becomes the next request's context.
        let shown = fromQueue ? worker.result : nil
        let shownPrivate = worker.localOnlyReply
        let last = worker.localOnlyReply ? nil : worker.result ?? (placement.secondary && !current.localOnlyReply ? reply : nil)
        worker.localOnlyReply = false
        if let sideDisplay {
            if worker.side?.display.id != sideDisplay.id {
                worker.side?.close()
                worker.side = SideDesk(sideDisplay)
                worker.side?.observeDisplayChanges(host: desktop) { [weak self, weak worker] event in
                    switch event {
                    case .unchanged, .repositioned: return
                    default:
                        worker?.cancel()
                        self?.status = "The other display changed. Reconnect and retry."
                        if let worker { self?.taskEnded(worker) }
                    }
                }
            }
            if !compact && !fromQueue { fold() }
        }
        if !fromQueue {
            if !compact && worker !== selected { fold() }
            team.select(worker)
        }
        // A new task keeps the assistant open, and only the task history keeps it the report assistant.
        cancelClose(worker)
        if history != nil { reportID = worker.id } else if reportID == worker.id { reportID = nil }
        // The pointer and coaching of the task before stay too, the coaching until this task has its own reply.
        if fromQueue {
            keptCoaching[worker.id] = annotations.annotations(for: worker.id).map(\.id)
        } else {
            keptCoaching[worker.id] = nil
            annotations.dismiss(workerID: worker.id)
            worker.clearCursor()
        }
        let generation = worker.beginTask(prompt: opening?.open ?? prompt)
        // The rest of a split request keeps the words of the whole, so a repeat of them is known while it runs.
        if !afterOpen { worker.inFlightInput = input }
        RequestReport.line("task begun generation \(generation) assistant \(worker.id.uuidString.prefix(4)) title \(RequestReport.words(worker.title))")
        if let shown {
            worker.result = shown
            worker.localOnlyReply = shownPrivate
        }
        worker.sourceRule = sourceRule
        worker.editing = movieMode
        if hearingCheck && !placement.secondary {
            let message = spoken ? "Yes, I can hear you" : "I can read your message"
            finish(worker, step: Action(action: .done, message: message), last: nil)
            return
        }

        let timing = Timings.start(input, spoken: spoken, rule: sourceRule != nil, queued: fromQueue, route: Timings.route(
            secondary: placement.secondary, tool: tool, edit: edit != nil, click: click != nil, open: target != nil, locate: locate,
            calculate: direct?.action == .calculate, direct: direct != nil, local: local, native: nativeActions, movie: movieMode))
        let followUpAt = opening?.rest.map { rest -> Date in
            var request = QueuedRequest(input: rest, spoken: spoken, sourceRule: sourceRule)
            request.afterOpen = true
            worker.enqueueNext(request)
            RequestReport.line("queue enqueued next \(RequestReport.words(rest)) after generation \(generation)")
            return request.queuedAt
        }
        let config = settings
        let display = desktop
        worker.task = Timings.task(timing) { [self] in
            // The rest of "open Calculator and …" runs only once the app is in front. Whatever else ends this task, the
            // rest goes, and an assistant still marked as running it says so rather than keep its caption.
            var handedOver = false
            defer {
                if !handedOver, let followUpAt, let rest = worker.queue.first(where: { $0.queuedAt == followUpAt }) {
                    worker.dropQueued { $0.queuedAt == followUpAt }
                    let stopped = !worker.isCurrent(generation: generation) || worker.status == .cancelled
                    RequestReport.line("queue dropped \(RequestReport.words(rest.input)) task ended without its reply")
                    status = Self.droppedLine(rest, stopped: stopped)
                }
                endUnfinished(worker, generation: generation)
            }
            do {
                let step: Action
                if placement.secondary, let side = worker.side {
                    worker.progress = "Working on other screen"
                    let message: String
                    if DisplayRequest.isTransferCommand(check) {
                        message = try worker.tools.showLast(on: side, fallback: last)
                    } else {
                        let command: MacCommand
                        if let direct = try DisplayRequest.note(prompt, previous: worker.tools.lastOutput) ?? MacCommand.direct(prompt) {
                            command = direct
                        } else if config.provider == .tools {
                            let request = ruleStore.modelRequest(prompt, taskID: worker.id.uuidString)
                            let planned = try await client(for: worker, config: config).plan(
                                request, context: worker.tools.context, expectsAction: DesktopRequest.asksToAct(prompt))
                            guard case .command(let chosen) = planned else {
                                throw UserIssue("Shortcuts work only on the main screen.")
                            }
                            command = chosen.roundChart(named: prompt)
                        } else {
                            throw UserIssue("Try “write a note saying Hello on the other screen” or select Mac tools.")
                        }
                        try Task.checkCancellation()
                        message = try await worker.tools.perform(command, display: side.display, side: side, point: { _ in })
                    }
                    step = Action(action: .done, message: message)
                } else if let tool {
                    switch tool {
                    case .translation, .setupCheck:
                        step = try await tool.perform(prompt, worker: worker, display: display, config: config,
                                                      launch: launchModel)
                    default:
                        step = try await performTool(tool, worker: worker, display: display, config: config)
                    }
                } else if let edit {
                    step = try await insertText(edit, worker: worker, display: display)
                } else if let click {
                    step = try await clickControl(click, worker: worker, display: display, review: !nativeActions)
                } else if let shortcut {
                    step = try await pressShortcut(shortcut, worker: worker, display: display, review: !nativeActions)
                } else if let calculatorKeys,
                          let pressed = try await enterCalculatorKeys(calculatorKeys, worker: worker, display: display,
                                                                      review: !nativeActions, offline: config.provider == .demo) {
                    step = pressed
                } else if let calculatorSum,
                          let entered = try await enterCalculatorSum(calculatorSum, worker: worker, display: display,
                                                                     review: !nativeActions) {
                    step = entered
                } else if let target {
                    step = try await openApp(target, worker: worker, display: display)
                } else if locate, let guidance = try await locateControl(worker, display: display) {
                    step = guidance
                } else if locate && config.provider == .demo {
                    throw UserIssue("Couldn’t identify a unique visible control. Try the exact label.")
                } else if !local, direct?.action == .calculate, let expression = direct?.text {
                    step = Action(action: .done, message: try Calculator.evaluate(expression))
                } else if local {
                    step = try await runTool(worker, config: config, display: display)
                } else if let direct {
                    // A built-in command only saves or opens local files, so it runs here under every model,
                    // after the same review as other actions.
                    let message = try await execute(direct, worker: worker, display: display, confirmNative: true)
                    step = Action(action: .done, message: message)
                } else {
                    step = try await runVision(worker, config: config, display: display, last: last)
                }
                try Task.checkCancellation()
                guard worker.isCurrent(generation: generation) else {
                    RequestReport.line("task ended generation \(generation): replaced by generation \(worker.generation)")
                    return
                }
                handedOver = true
                switch tool {
                case .history, .recap:
                    // Keep private history out of model context and synthesized speech.
                    worker.localOnlyReply = true
                    dropKeptCoaching(worker)
                    worker.complete(result: Reply(text: step.message ?? "").styled(step.style ?? ReplyStyle()),
                                    confirmedChange: "", generation: generation)
                    if step.dismiss == true { worker.result = nil }
                    objectWillChange.send()
                    taskEnded(worker)
                default:
                    finish(worker, step: step, last: last)
                }
            } catch {
                // The rest of "open Calculator and …" waits on the app, so it goes when the app does not open,
                // and the status line says so.
                let rest = followUpAt.flatMap { at in worker.queue.first { $0.queuedAt == at } }
                if let followUpAt { worker.dropQueued { $0.queuedAt == followUpAt } }
                if let rest { RequestReport.line("queue dropped \(RequestReport.words(rest.input)) after an error") }
                // A task the person stopped, or one a newer task replaced, has ended already. Any other ending, a
                // cancellation included, says why, so nothing is left showing as running.
                let message = Task.isCancelled || error is CancellationError ? Self.stoppedEarly : error.localizedDescription
                guard worker.fail(message: message, generation: generation) else {
                    RequestReport.line("task ended generation \(generation): stopped or replaced (generation now \(worker.generation))")
                    if let rest { status = Self.droppedLine(rest, stopped: true) }
                    return
                }
                RequestReport.line("task failed generation \(generation): \(message.prefix(60))")
                if selected === worker {
                    status = message
                    if worker.draft.isEmpty { worker.draft = prompt }
                }
                if let rest { status = message + " " + Self.droppedLine(rest, stopped: false) }
                objectWillChange.send()
                taskEnded(worker)
            }
        }
    }

    static let stoppedEarly = "Stopped before it finished. Try again."

    /// True for words that can only mean the reply on screen: a change of its size, colour or weight, or "get rid of
    /// that" and the other words that clear a reply. "Close it", "hide that" or "move it left" can mean a window too.
    static func changesOnlyAReply(_ words: String) -> Bool {
        guard let followUp = Reply.parseFollowUp(words) else { return false }
        let style = followUp.style
        if style.scale != nil || style.color != nil || style.background != nil || style.bold != nil || style.italic != nil {
            return true
        }
        let said = CommandPhrase.normalized(CommandPhrase.droppingClosers(words))
            .replacingOccurrences(of: #"[,.!?;:]"#, with: "", options: .regularExpression)
            .replacingOccurrences(of: #"^(?:(?:okay|ok|nice|um|uh|so|please|actually|just|can you|could you)\s+)+"#,
                                  with: "", options: .regularExpression)
        return followUp.dismiss && ["get rid of that", "get rid of it", "dismiss", "dismiss that", "dismiss it",
                                    "clear the reply", "clear reply"].contains(said)
    }

    /// What the status line says about a waiting request that will not run: the rest of "open Calculator and …"
    /// when the open did not finish, or anything waiting on an assistant that was stopped or closed.
    static func droppedLine(_ request: QueuedRequest, stopped: Bool) -> String {
        stopped ? "Stopped before “\(request.preview)”." : "Didn’t run “\(request.preview)”."
    }

    /// What an app launch has come to while the request watches the front app.
    @MainActor private final class LaunchProgress {
        var done = false
        var error: Error?
    }

    /// Ends a task that returned without its reply or its error, so its caption never stays on with nothing running.
    private func endUnfinished(_ worker: Worker, generation: UInt64) {
        guard worker.isCurrent(generation: generation), worker.running,
              worker.fail(message: Self.stoppedEarly, generation: generation) else { return }
        RequestReport.line("task failed generation \(generation): ended without its reply or an error")
        if selected === worker { status = Self.stoppedEarly }
        objectWillChange.send()
        taskEnded(worker)
    }

    /// True when two spoken requests say the same words, with numbers in words or digits: "add two and two" and
    /// "add 2 and 2".
    static func sameWords(_ first: String, _ second: String) -> Bool {
        func words(_ text: String) -> [String] {
            SpokenNumbers.tokens(text).compactMap { token in
                guard token != "," else { return nil }
                if let numbers = SpokenNumbers.numbers([token]), numbers.count == 1 { return SpokenNumbers.text(numbers[0]) }
                return token
            }
        }
        let a = words(first)
        return !a.isEmpty && a == words(second)
    }

    /// Answers "can you hear me" at once while the assistant works on something else.
    private func answerHearingCheck(spoken: Bool, on worker: Worker) {
        let message = spoken ? "Yes, I can hear you" : "I can read your message"
        status = message
        narration.speakReply(message, owner: worker.id)
    }

    /// Starts what waits on an assistant once its task has ended, or else lets it close by itself.
    private func taskEnded(_ worker: Worker) {
        // An assistant that was closed or stopped runs nothing more, and what waited on it is said to be dropped.
        if !workers.contains(where: { $0 === worker }), let waiting = worker.queue.first {
            RequestReport.line("queue cleared \(worker.queue.count) on a closed assistant, first \(RequestReport.words(waiting.input))")
            worker.clearQueue()
            status = Self.droppedLine(waiting, stopped: true)
        }
        while !worker.running, workers.contains(where: { $0 === worker }), let next = worker.dequeue() {
            RequestReport.line("queue dequeued \(RequestReport.words(next.input)) afterOpen \(next.afterOpen)")
            Timings.resume(next.timing)
            runRequest(next.input, spoken: next.spoken, sourceRule: next.sourceRule, on: worker, fromQueue: true,
                       afterOpen: next.afterOpen)
        }
        if !worker.running { scheduleClose(worker) }
    }

    /// A queued request has its own reply, so the coaching kept from the reply before it goes.
    private func dropKeptCoaching(_ worker: Worker) {
        for id in keptCoaching.removeValue(forKey: worker.id) ?? [] { annotations.dismiss(id: id) }
    }

    private func performTool(_ tool: ConversationTool, worker: Worker, display: Desktop, config: Settings) async throws -> Action {
        if let done = standIn?(.tool(tool)) { return done }
        return try await inputLane.run(workerID: worker.id) {
            guard !takeover.explicitHumanControl else { throw UserIssue("You have control.") }
            let targetPID = Workspace(display).front
            let selection = tool.readsSelection ? try FocusedEdit.Selection(pid: targetPID) : nil
            if let review = tool.review {
                try await confirm(Action(action: .done, message: review + " · " + worker.title),
                                  worker: worker, required: true)
            }
            guard CGDisplayBounds(display.id) == display.bounds else { throw UserIssue("Display changed. Try again.") }
            defer { inputLane.didChangeDesktop(by: worker.id) }
            var text = ""
            if let selection {
                try selection.verify(pid: targetPID)
                guard (1...200_000).contains(selection.range.length) else {
                    throw UserIssue("Select between 1 and 200,000 characters in an editable document.")
                }
                text = (selection.value as NSString).substring(with: selection.range)
            }
            return try await tool.perform(worker.title, worker: worker, display: display, config: config, selection: text)
        }
    }

    private func locateControl(_ worker: Worker, display: Desktop) async throws -> Action? {
        if let done = standIn?(.locate(worker.title)) { return done }
        let state = Workspace(display)
        let target = await NativeControl.resolve(worker.title, display: display, pid: state.front)
        try Task.checkCancellation()
        guard let control = target.control else { return nil }
        let click = control.click(in: display.bounds)
        guard state.matches(Workspace(display), step: click, display: display),
              let x = click.x, let y = click.y else { throw UserIssue("Target moved. Try again.") }
        let anchor = ControlAnchor(point: CGPoint(x: x, y: y), controlName: control.name,
                                   controlRole: control.role, appBundleID: state.frontBundle)
        annotations.showCoaching(text: control.name, title: state.frontName, anchor: anchor, workerID: worker.id)
        let point = Action(action: .point, x: x, y: y, message: "Located \(control.name)")
        worker.fly(point, in: display.bounds.size, duration: 5)
        return point
    }

    func select(_ worker: Worker) {
        guard workers.contains(where: { $0 === worker }), selected !== worker else { return }
        if !compact { fold() }
        team.select(worker)
        status = worker.error ?? ""
    }

    /// Closes an assistant and everything it opened, as its × does.
    func remove(_ worker: Worker) {
        remove(worker, byItself: false)
    }

    /// An assistant that closes by itself has nothing open elsewhere and nothing of its own being read,
    /// so it takes nothing else with it: another assistant's reply keeps being read, and the status stays
    /// unless it shows this assistant's own error. When it was selected, the first assistant that is not
    /// busy takes the selection, or else the first one.
    private func remove(_ worker: Worker, byItself: Bool) {
        RequestReport.line("assistant closed \(worker.id.uuidString.prefix(4)) byItself \(byItself) running \(worker.running) waiting \(worker.queue.count) from \(RequestReport.callers())")
        let waiting = worker.queue.first
        cancelClose(worker)
        if reportID == worker.id { reportID = nil }
        keptCoaching[worker.id] = nil
        annotations.dismiss(workerID: worker.id)
        worker.editor.close()
        let wasSelected = selected === worker
        if wasSelected {
            if !byItself {
                fold()
                silenceReply()
                status = ""
            } else if let error = worker.error, status == error {
                status = ""
            }
        }
        if pendingWorker === worker {
            resolveApproval(false)
        }
        team.removeWorker(worker.id, inputLane: inputLane)
        if let waiting { status = Self.droppedLine(waiting, stopped: true) }
        if byItself && wasSelected, let next = workers.first(where: { !WorkerCoordinator.isBusy($0) }) ?? workers.first {
            team.select(next)
        }
        updatePanels()
        objectWillChange.send()
    }

    /// An assistant for a parallel request or the task list: a new one below the limit of three,
    /// otherwise a free extra one, never one the user is still using or one that shows something elsewhere.
    private func parallelAssistant() -> (worker: Worker, spawned: Bool)? {
        team.parallelWorker(select: false, inUse: { self.inUse($0) })
    }

    /// The assistant showing the task list, while it has no other task.
    private var reportWorker: Worker? {
        guard let reportID, let worker = team.worker(id: reportID), !worker.running else { return nil }
        return worker
    }

    /// Shows the task list in one report assistant: the one already showing it, or another
    /// assistant opened under the same limit as parallel requests. With three assistants
    /// at work, the list shows in the status instead.
    private func showTaskList(_ text: String) {
        guard let report = reportWorker ?? parallelAssistant()?.worker else {
            status = text
            return
        }
        reportID = report.id
        keptCoaching[report.id] = nil
        annotations.dismiss(workerID: report.id)
        report.clearCursor()
        report.title = "Tasks"
        report.progress = ""
        report.error = nil
        // A finished report, whatever the assistant did before: it closes like a completed task.
        report.setStatus(.idle)
        report.correctionTarget = nil
        report.localOnlyReply = true
        report.result = Reply(text: text)
        updatePanels()
        select(report)
        scheduleClose(report)
    }

    // MARK: Extra assistants close by themselves

    /// How long a finished extra assistant stays open: longer for a longer reply,
    /// and at least 12 seconds after a failed or stopped task.
    static func closeDelay(characters: Int, failed: Bool) -> Duration {
        let seconds = min(30, max(8, 5 + 0.05 * Double(characters)))
        return .seconds(failed ? max(12, seconds) : seconds)
    }

    /// How long a panel stays after the pointer leaves it, or between checks while something keeps it open.
    static let closeGrace: Duration = .seconds(3)

    /// True for a finished assistant other than the first, with nothing waiting on it.
    /// The last one left is always the first, so it never closes by itself either.
    private func closesItself(_ worker: Worker) -> Bool {
        workers.first !== worker && workers.contains(where: { $0 === worker })
            && !worker.running && !worker.status.isActive && worker.queue.isEmpty
    }

    /// True while the assistant is still in use: under the pointer, waiting for a review, reading its reply
    /// aloud, selected with the command field open, or showing something outside its panel that closing it
    /// would take away. Asking changes nothing.
    private func inUse(_ worker: Worker) -> Bool {
        if worker.hovered || pointerOver(worker) == true || pendingWorker === worker { return true }
        if narration.reads(for: worker.id) || (selected === worker && !compact) { return true }
        return worker.hasLiveOutput || !annotations.annotations(for: worker.id).isEmpty
    }

    /// Whether a finished assistant has to stay open at its deadline.
    private func keepsOpen(_ worker: Worker) -> Bool {
        // The pointer itself decides while the panel is on screen: a panel that appears or moves
        // under a resting pointer gets no hover start, and one that hides or moves away gets no
        // hover end. When the pointer is no longer over it, it counts as just left.
        let over = pointerOver(worker)
        if worker.hovered || over == true {
            worker.hovered = over ?? true
            return true
        }
        return inUse(worker)
    }

    private func scheduleClose(_ worker: Worker) {
        guard closesItself(worker) else {
            cancelClose(worker)
            return
        }
        let failed = worker.error != nil || worker.status == .failed || worker.status == .cancelled
        let text = worker.error ?? worker.result?.text ?? ""
        closeTimes[worker.id] = closeClock() + Self.closeDelay(characters: text.count, failed: failed)
        armClose(worker)
    }

    private func armClose(_ worker: Worker) {
        closeTasks.removeValue(forKey: worker.id)?.cancel()
        guard let due = closeTimes[worker.id] else { return }
        let wait = closeWait
        closeTasks[worker.id] = Task { [weak self, weak worker] in
            do { try await wait(due) } catch { return }
            guard !Task.isCancelled, let self, let worker else { return }
            self.closeIfDue(worker)
        }
    }

    private func closeIfDue(_ worker: Worker) {
        closeTasks[worker.id] = nil
        guard let due = closeTimes[worker.id], closesItself(worker) else {
            cancelClose(worker)
            return
        }
        let now = closeClock()
        if now < due {
            armClose(worker)
        } else if keepsOpen(worker) {
            // Checked again a little later, so it closes soon after the last thing that keeps it open ends.
            closeTimes[worker.id] = now + Self.closeGrace
            armClose(worker)
        } else {
            remove(worker, byItself: true)
        }
    }

    private func cancelClose(_ worker: Worker) {
        closeTasks.removeValue(forKey: worker.id)?.cancel()
        closeTimes[worker.id] = nil
    }

    /// The pointer moved onto or off an assistant's panel. Once it leaves,
    /// a finished extra assistant stays at least a few more seconds.
    func hover(_ worker: Worker, _ hovering: Bool) {
        worker.hovered = hovering
        guard !hovering, let due = closeTimes[worker.id] else { return }
        closeTimes[worker.id] = max(due, closeClock() + Self.closeGrace)
        armClose(worker)
    }

    /// A click on an assistant's mark keeps it open until its next task ends.
    func keepOpen(_ worker: Worker) {
        cancelClose(worker)
    }

    private func finish(_ worker: Worker, step: Action, last: Reply?) {
        let text = step.message ?? step.label
        // The task's own result replaces any private reply kept on screen while it ran, and its coaching.
        worker.localOnlyReply = false
        dropKeptCoaching(worker)
        if step.dismiss == true {
            worker.result = nil
        } else if step.restyle == true, let last {
            worker.result = last.styled(step.style ?? ReplyStyle())
        } else {
            let answer = Reply(text: text.isEmpty ? "Done" : text)
            worker.result = answer.styled(step.style ?? ReplyStyle())
            if selected === worker && !step.needsInput {
                if CommentReadAloudRequest.parse(worker.title)?.speakAloud == true {
                    if !narration.speakSelected(answer.text, source: .commentSummary, owner: worker.id) { openVoice() }
                } else {
                    narration.speakReply(answer.text, owner: worker.id)
                }
            }
        }
        worker.complete(result: worker.result, confirmedChange: "", generation: worker.generation)
        RequestReport.line("task finished generation \(worker.generation)")
        let answer = worker.result?.text ?? ""
        worker.previous = Array((worker.previous + [String(worker.title.prefix(800)), String(answer.prefix(800))]).suffix(6))
        if selected === worker { status = "" }
        objectWillChange.send()
        taskEnded(worker)
    }

    private func openApp(_ target: AppTarget, worker: Worker, display: Desktop) async throws -> Action {
        if let done = standIn?(.open(target)) { return done }
        return try await inputLane.run(workerID: worker.id) {
            guard !takeover.explicitHumanControl else { throw UserIssue("You have control.") }
            @MainActor func visible(_ pid: pid_t) -> Bool {
                let state = Workspace(display)
                return state.front == pid && state.frontBundle == target.bundle &&
                    state.windows.contains { $0.pid == pid && !$0.bounds.intersection(display.bounds).isEmpty }
            }
            releaseBar()
            @MainActor func inFront() -> Bool {
                if let appInFront { return appInFront(target) }
                guard let front = NSWorkspace.shared.frontmostApplication else { return false }
                return visible(front.processIdentifier)
            }
            if inFront() {
                return Action(action: .done, message: "\(target.name) is already in front")
            }
            worker.progress = "Opening \(target.name)"
            try Task.checkCancellation()
            defer { inputLane.didChangeDesktop() }
            try await bringToFront(target, display: display, visible: visible, inFront: inFront)
            return Action(action: .done, message: "\(target.name) is in front")
        }
    }

    /// Opens the app and returns once it is in front with a window on this display. The app can come to the front
    /// before Launch Services reports the launch, so the front app is watched too. The launch is never waited on past
    /// a deadline: a launch that never reports back ends the request with a message instead of holding it.
    private func bringToFront(_ target: AppTarget, display: Desktop, visible: @escaping @MainActor (pid_t) -> Bool,
                              inFront: @escaping @MainActor () -> Bool) async throws {
        let launch = LaunchProgress()
        let standIn = appLaunch
        let opening = Task { @MainActor in
            do {
                if let standIn {
                    try await standIn(target)
                    launch.done = true
                    return
                }
                let app = try await target.open(display: display)
                for _ in 0..<60 {
                    try Task.checkCancellation()
                    guard CGDisplayBounds(display.id) == display.bounds else {
                        throw UserIssue("The display changed. Try again on the current screen.")
                    }
                    if app.isActive && visible(app.processIdentifier) { break }
                    try await Task.sleep(for: .milliseconds(50))
                }
                guard app.isActive && visible(app.processIdentifier) else {
                    throw UserIssue("Couldn’t verify a \(target.name) window on this display.")
                }
                launch.done = true
            } catch {
                launch.error = error
            }
        }
        defer { opening.cancel() }
        let deadline = ContinuousClock.now + .seconds(15)
        while true {
            try Task.checkCancellation()
            if launch.done { return }
            if let error = launch.error { throw error }
            if inFront() { return }
            guard ContinuousClock.now < deadline else { throw UserIssue("\(target.name) didn’t come to the front. Try again.") }
            try await Task.sleep(for: .milliseconds(50))
        }
    }

    private func insertText(_ edit: FocusedEdit, worker: Worker, display: Desktop) async throws -> Action {
        if let done = standIn?(.type(edit)) { return done }
        let state = Workspace(display)
        // Calculator has no text field, so typed digits and signs go to its keys.
        if state.frontBundle?.lowercased() == Calculator.bundle, let keys = CalculatorKeys.typed(edit.text) {
            return try await pressCalculatorKeys(keys, worker: worker, display: display, review: true)
        }
        let selection = try FocusedEdit.Selection(pid: state.front)
        let action = try Action(action: .type, text: edit.text).validated()
        return try await inputLane.run(workerID: worker.id) {
            let verb = selection.range.length == 0 ? "Insert" : "Replace selection with"
            let review = Action(action: .done, message: "\(verb) “\(edit.text)” in \(state.frontName)")
            try await confirm(review, worker: worker, required: true)
            guard CGDisplayBounds(display.id) == display.bounds, state.matches(Workspace(display), step: action, display: display)
            else { throw UserIssue("The target window changed. Try again.") }
            defer { inputLane.didChangeDesktop() }
            try await selection.insert(edit.text, pid: state.front)
            return Action(action: .done, message: "Edited \(state.frontName)")
        }
    }

    private func clickControl(_ request: NamedClick, worker: Worker, display: Desktop, review: Bool) async throws -> Action {
        if let done = standIn?(.click(request)) { return done }
        guard AXIsProcessTrusted() else { throw UserIssue("Enable Accessibility in Airglide → Permissions.") }
        let state = Workspace(display)
        if let app = request.app {
            guard let target = AppTarget.resolve("open " + app), state.frontBundle == target.bundle else {
                throw UserIssue("Bring \(app) to the front, then try again.")
            }
        }
        worker.progress = "Finding \(request.label)"
        let matches = await NativeControl.scan(pid: state.front, display: display.bounds, label: request.label)
        try Task.checkCancellation()
        guard matches.count == 1, let control = matches.first else {
            throw UserIssue("Couldn’t identify one visible “\(request.label)” control in \(state.frontName).")
        }
        let click = control.click(in: display.bounds)
        return try await inputLane.run(workerID: worker.id) {
            guard state.matches(Workspace(display), step: click, display: display) else {
                throw UserIssue("The target window changed. Try again.")
            }
            worker.fly(click, in: display.bounds.size)
            try await confirm(click, worker: worker, control: control, required: review)
            try await ActionPace.current.beforeInput()
            guard CGDisplayBounds(display.id) == display.bounds, state.matches(Workspace(display), step: click, display: display) else {
                throw UserIssue("The target window changed. Try again.")
            }
            let before = ControlObservation(control, workspace: state)
            defer { inputLane.didChangeDesktop() }
            try control.press(pid: state.front)
            worker.expireCursor(after: 1.2)
            worker.progress = "Checking \(control.name)"
            for _ in 0..<6 {
                try await Task.sleep(for: .milliseconds(110))
                let after = ControlObservation(control, workspace: Workspace(display))
                if before != after {
                    return Action(action: .done, message: "Pressed \(control.name) · \(state.frontName) changed")
                }
            }
            return Action(action: .done, message: "Pressed \(control.name) once. Check \(state.frontName) for the result.")
        }
    }

    /// Presses the keys "press 7, 8, 9" names when Calculator is in front. Nil when another app is, so the words go on
    /// to the model as before. With no model there is nothing else to try, so it says what to do.
    private func enterCalculatorKeys(_ keys: String, worker: Worker, display: Desktop, review: Bool,
                                     offline: Bool) async throws -> Action? {
        if let done = standIn?(.calculatorKeys(keys)) { return done }
        let front = Workspace(display).frontBundle ?? "none"
        KeyReport.route("Calculator route started for keys \(keys), front app \(front)")
        guard front.lowercased() == Calculator.bundle else {
            KeyReport.route("Calculator route ended: Calculator is not in front, nothing pressed"
                            + (offline ? ", the reply asks to bring it forward" : ", the request goes on to the model"))
            if offline { throw UserIssue("Bring Calculator to the front, then try again.") }
            return nil
        }
        do {
            let pressed = try await pressCalculatorKeys(keys, worker: worker, display: display, review: review)
            KeyReport.route("Calculator route ended with the reply “\(pressed.message ?? "")”")
            return pressed
        } catch {
            KeyReport.route("Calculator route ended without pressing all keys: \(error.localizedDescription)")
            throw error
        }
    }

    /// Enters "add 2 and 2" in Calculator when it is in front, after the same review as pressing its keys, and answers
    /// with the result. Nil when another app is in front or Calculator cannot take the sum, so it is answered in words.
    private func enterCalculatorSum(_ sum: SpokenSum.Calculation, worker: Worker, display: Desktop,
                                    review: Bool) async throws -> Action? {
        guard let expression = sum.expression else { return nil }
        if standIn?(.calculation(expression)) != nil { return Action(action: .done, message: sum.answer) }
        guard Workspace(display).frontBundle?.lowercased() == Calculator.bundle,
              AXIsProcessTrusted() && CGPreflightPostEventAccess() else { return nil }
        let said = sum.answer.components(separatedBy: " is ").first ?? expression
        return try await inputLane.run(workerID: worker.id) {
            guard !takeover.explicitHumanControl else { throw UserIssue("You have control.") }
            try await confirm(Action(action: .done, message: "Calculate \(said) in Calculator"), worker: worker, required: review)
            defer { inputLane.didChangeDesktop() }
            // The bar lets go of the keyboard and stays out of the way while the keys go, as for a shortcut.
            releaseBar()
            setBarVisible(false)
            defer { setBarVisible(true) }
            let seen = try await Calculator.enter(expression, display: display) { [weak worker] action in
                guard !Task.isCancelled else { return }
                worker?.fly(action, in: display.bounds.size, duration: 3)
            }
            // The answer is worked out here; it is said as entered only when Calculator's display did not stay as it was.
            if seen == .unseen { throw UserIssue("Sent \(said) to Calculator, but its display didn’t change.") }
            return Action(action: .done, message: sum.answer)
        }
    }

    /// Presses Calculator's keys after the same review as entering a calculation.
    private func pressCalculatorKeys(_ keys: String, worker: Worker, display: Desktop, review: Bool) async throws -> Action {
        guard AXIsProcessTrusted() && CGPreflightPostEventAccess() else {
            throw UserIssue("Enable Accessibility in Airglide → Permissions.")
        }
        return try await inputLane.run(workerID: worker.id) {
            guard !takeover.explicitHumanControl else { throw UserIssue("You have control.") }
            try await confirm(Action(action: .done, message: "Press \(keys) in Calculator"), worker: worker, required: review)
            defer { inputLane.didChangeDesktop() }
            releaseBar()
            setBarVisible(false)
            defer { setBarVisible(true) }
            let seen = try await Calculator.press(keys, display: display) { [weak worker] action in
                guard !Task.isCancelled else { return }
                worker?.fly(action, in: display.bounds.size, duration: 3)
            }
            switch seen {
            case .confirmed: return Action(action: .done, message: "Pressed \(keys) in Calculator")
            case .unchecked: return Action(action: .done, message: "Sent \(keys) to Calculator. Couldn’t tell from its display whether the keys took.")
            case .unseen: throw UserIssue("Sent \(keys) to Calculator, but its display didn’t change.")
            }
        }
    }

    /// Presses the shortcut a request like "close this tab" asks for, in the front app or the app it names, after
    /// the same review as other input. It asks first where the app may not do what was said, and presses nothing
    /// blind: not into Airglide itself, not without a window, and not a paste or cut with nothing focused.
    private func pressShortcut(_ request: ShortcutRequest, worker: Worker, display: Desktop, review: Bool,
                               asking: Bool = false) async throws -> Action {
        if let done = standIn?(.shortcut(request, asking: asking)) { return done }
        guard AXIsProcessTrusted() else { throw UserIssue(ShortcutRequest.needsAccessibility) }
        releaseBar()
        if let name = request.app {
            // Closing or quitting an app that is not running would first launch it, so nothing is pressed.
            try await bringForward(name, worker: worker, display: display, launching: false)
        }
        let state = Workspace(display)
        guard state.front > 0, state.front != getpid() else { throw UserIssue(ShortcutRequest.needsFrontApp) }
        let hasWindow = state.windows.contains { $0.pid == state.front }
        switch request.need {
        case .nothing: break
        case .window:
            guard hasWindow else { throw UserIssue(ShortcutRequest.needsWindow(state.frontName)) }
        case .focus:
            guard hasWindow else { throw UserIssue(ShortcutRequest.needsWindow(state.frontName)) }
            guard Self.hasFocus(pid: state.front) else { throw UserIssue(ShortcutRequest.needsFocus) }
        }
        let (shortcut, uncertain) = try request.plan(frontBundle: state.frontBundle, frontName: state.frontName)
        // Find's search field takes the words of "find invoice on this page" once it has focus, and not a field before it.
        let focusedBefore = request.typing == nil ? nil : Self.focusedElement(pid: state.front)
        let question = uncertain ?? (asking ? "\(shortcut.label) in \(state.frontName)?" : nil)
        let step = Action(action: .key, text: shortcut.text)
        worker.progress = shortcut.label
        return try await inputLane.run(workerID: worker.id) {
            guard !takeover.explicitHumanControl else { throw UserIssue("You have control.") }
            try await confirm(step, worker: worker, required: review || question != nil, question: question)
            try await ActionPace.current.beforeInput()
            // The Return that sent a typed request, or the click on "Allow once", is not a person taking over.
            await takeover.arm()
            // A click on "Allow once" gives the bar the keyboard; it lets go before the bar hides.
            releaseBar()
            setBarVisible(false)
            defer { setBarVisible(true) }
            await Task.yield()
            try Task.checkCancellation()
            let current = Workspace(display)
            guard CGDisplayBounds(display.id) == display.bounds, current.front == state.front,
                  current.frontBundle == state.frontBundle else {
                throw UserIssue("The target window changed. Try again.")
            }
            defer { inputLane.didChangeDesktop(by: worker.id) }
            // The keys go only to the app in front with the keyboard, and the reply says only what was seen.
            let outcome = try await display.press(shortcut, for: state.front, takeover: takeover)
            if let words = request.typing {
                guard try await Self.focusesNewTextField(pid: state.front, before: focusedBefore) else {
                    throw UserIssue("Find opened, but its search field didn’t take the words. Type them there.")
                }
                try await display.perform(.type(text: words), for: state.front, takeover: takeover)
                return Action(action: .done, message: "Finding “\(words)” in \(state.frontName)")
            }
            return Action(action: .done, message: try shortcut.reply(in: state.frontName, outcome: outcome))
        }
    }

    /// The element with keyboard focus in the app, if any.
    private static func focusedElement(pid: pid_t) -> AXUIElement? {
        let app = AXUIElementCreateApplication(pid)
        AXUIElementSetMessagingTimeout(app, 0.25)
        var focused: CFTypeRef?
        guard AXUIElementCopyAttributeValue(app, kAXFocusedUIElementAttribute as CFString, &focused) == .success,
              let focused, CFGetTypeID(focused) == AXUIElementGetTypeID() else { return nil }
        return (focused as! AXUIElement)
    }

    /// Waits up to a second for a text field other than the one focused before to take focus, as Find's search field does.
    private static func focusesNewTextField(pid: pid_t, before: AXUIElement?) async throws -> Bool {
        for _ in 0..<20 {
            if let field = focusedElement(pid: pid), before.map({ !CFEqual($0, field) }) ?? true {
                var role: CFTypeRef?
                AXUIElementCopyAttributeValue(field, kAXRoleAttribute as CFString, &role)
                if [kAXTextFieldRole, kAXComboBoxRole].contains(role as? String ?? "") { return true }
            }
            try await Task.sleep(for: .milliseconds(50))
        }
        return false
    }

    /// Brings the app a request names to the front the way "open" does, with no review. An unclear or missing name gets
    /// the plain not-found line instead. Without `launching`, an app that is not running is reported rather than opened.
    private func bringForward(_ name: String, worker: Worker, display: Desktop, launching: Bool) async throws {
        if standIn?(.bringForward(name)) != nil { return }
        let resolution = AppTarget.resolveResult("open " + name)
        guard let target = resolution.target else {
            throw resolution.failureIssue ?? UserIssue("Bring \(name) to the front, then try again.")
        }
        if !launching, NSRunningApplication.runningApplications(withBundleIdentifier: target.bundle).isEmpty {
            throw UserIssue("\(target.name) isn’t open.")
        }
        if Workspace(display).frontBundle != target.bundle {
            _ = try await openApp(target, worker: worker, display: display)
        }
    }

    /// True when the app reports a focused field or item, the place a paste or cut acts on.
    private static func hasFocus(pid: pid_t) -> Bool {
        let app = AXUIElementCreateApplication(pid)
        AXUIElementSetMessagingTimeout(app, 0.25)
        var focused: CFTypeRef?
        return AXUIElementCopyAttributeValue(app, kAXFocusedUIElementAttribute as CFString, &focused) == .success
            && focused != nil
    }

    /// Opens the connection to the model's host when listening starts and at a request's first words,
    /// so the request that follows can reuse it. It sends nothing of the request.
    private func warmUpModel() {
        Client.warmUps.warm(settings)
    }

    private func client(for worker: Worker, config: Settings) async throws -> Client {
        let generation = worker.generation
        let launchKey = launchModel?.key(for: config)
        var client = try await launchKey == nil ? Client.load(config) : Client(config, key: launchKey)
        client.effort = launchModel?.effort(for: config)
        // A slow answer shows what it waits for in the worker's progress line, counting the seconds.
        let wait = ModelWaitLine(worker: worker, model: config.model, provider: config.provider) { [weak self] in
            self?.listening ?? false
        }
        client.onWait = { waiting in wait.show(waiting) }
        client.onUsage = { [weak self, weak worker] metadata in
            guard let self, let worker, worker.isCurrent(generation: generation) else { throw CancellationError() }
            try await self.handleUsage(metadata, worker: worker)
        }
        return client
    }

    func handleUsage(_ metadata: ProviderLimitMetadata, worker: Worker) async throws {
        try Task.checkCancellation()
        let tracker = worker.allowance
        if let usage = metadata.highestReportedUsage, usage.percent < 50,
           let previous = tracker.snapshots[usage.bucket], previous.usagePercent >= 50 {
            tracker.recordReset(for: usage.bucket)
        }
        // Failed requests surface the provider's retry or billing instructions through Client.
        guard (200...299).contains(metadata.statusCode) else {
            if metadata.statusCode == 402 || metadata.isQuotaExhaustedCode { stopVoice() }
            return
        }
        let result = tracker.ingest(metadata: metadata, currentDraft: worker.draft, isListening: listening)
        guard result?.kind == .thresholdPaused, let pause = tracker.activePause else {
            if let notice = tracker.activeNotice {
                worker.progress = notice.message
                tracker.clearNotice()
            }
            return
        }
        stopVoice()
        let generation = worker.generation
        let (stream, resume) = AsyncStream<UsageRecoveryAction>.makeStream()
        worker.usageResume = resume
        worker.setStatus(.paused, progress: "\(pause.bucket.rawValue) at \(pause.usagePercent)% · Paused")
        defer {
            resume.finish()
            if worker.isCurrent(generation: generation) {
                worker.usageResume = nil
                _ = tracker.recover(via: .continueWork)
            }
        }
        // Suspend before interpreting the response. Continuing must never replay a request.
        var iterator = stream.makeAsyncIterator()
        guard let action = await iterator.next(), worker.isCurrent(generation: generation),
              case .resumed(let draft, let voice) = tracker.recover(via: action) else { throw CancellationError() }
        try Task.checkCancellation()
        if worker.draft.isEmpty { worker.draft = draft }
        worker.setStatus(.running, progress: "Working")
        if voice && !listening { toggleMic() }
    }

    private func runVision(_ worker: Worker, config: Settings, display: Desktop, last: Reply?) async throws -> Action {
        let capabilities = PlannerCapabilities.from(settings: config, screenPermissionGranted: CGPreflightScreenCaptureAccess(),
                                                     accessibilityGranted: AXIsProcessTrusted())
        let decision = IntentPlanner.plan(worker.title, context: &worker.plan, capabilities: capabilities,
                                          lastReply: last?.text)
        var prompt = worker.title
        switch decision {
        case .clarify(let clarification): return Action(action: .done, message: clarification.question)
        case .guide: prompt = "Explain or point only. " + prompt
        case .recoverMishearing(let recovery): prompt = recovery.acknowledgement + " " + recovery.query
        case .holdForReview(let reason, _, _): prompt += "\nKeep as an unsent draft. " + reason
        case .revise(let revision): prompt = revision.plan.prompt
        case .redirectAroundWait(let redirect): prompt = redirect.alternateGoal
        case .deferCancellation: throw UserIssue("Stopped.")
        case .execute, .denyAccess: break
        }
        // A request to act hears which switch or permission is missing, never a model's guess that it cannot act.
        let asksToAct = DesktopRequest.asksToAct(worker.title)
        if asksToAct, let blocker = capabilities.actingBlocker {
            throw UserIssue(blocker)
        }
        // A request to act that names its app, as in "scroll down in Chrome", starts with that app in front.
        if asksToAct, let name = DesktopRequest.namedApp(in: worker.title, isApp: { AppTarget.isKnownOrRunning($0) }) {
            try await bringForward(name, worker: worker, display: display, launching: true)
        }
        var request = ruleStore.modelRequest(prompt, activeApp: NSWorkspace.shared.frontmostApplication?.localizedName,
                                             taskID: worker.id.uuidString)
        // Without a picture the model can still act through Accessibility: the front app, its windows and its
        // listed controls, keys and typing. With neither it only answers.
        let pictureKey = [config.provider.rawValue, config.endpoint, config.model].joined(separator: " ")
        var seeing = config.usesScreen && CGPreflightScreenCaptureAccess() && !picturesRefused.contains(pictureKey)
        guard seeing || capabilities.canExecuteDesktopActions else {
            let client = try await client(for: worker, config: config)
            let answer = try await client.next(prompt: request, jpeg: Data(), previous: worker.previous,
                                               history: [], reply: last)
            guard answer.action == .done else {
                throw UserIssue(capabilities.actingBlocker
                                ?? "Enable screen context in Manage Models and Screen Recording in Permissions.")
            }
            return answer
        }
        var effective = config
        effective.allowActions = config.allowActions && AXIsProcessTrusted()
        let client = try await client(for: worker, config: effective)
        var history: [Action] = []
        var guardrail = PlanLoopGuard()
        let allowInput = effective.allowActions
        let expectsAction = allowInput && asksToAct
        var strict = false
        // A step asked for again: after a reply with no usable action, a refused picture, a guard's hint, or a screen
        // that changed before the step could run. Its mark as the last step is not trusted.
        var retried = false
        // Said once, with the step's reply, when this model refuses pictures.
        var notice: String?
        func told(_ step: Action) -> Action {
            guard let notice else { return step }
            var step = step
            step.message = [step.message, notice].compactMap { $0 }.joined(separator: " ")
            return step
        }
        for _ in 0..<10 {
            try Task.checkCancellation()
            let revision = inputLane.revision
            let state = Workspace(display)
            async let scan = allowInput ? NativeControl.scan(pid: state.front, display: display.bounds) : []
            let image: (jpeg: Data, pixels: [UInt8])
            if seeing { image = try await display.screenshot() } else { image = (Data(), []) }
            let controls = await scan
            try Task.checkCancellation()
            guard revision == inputLane.revision else { continue }
            let context = state.summary + NativeControl.context(controls, display: display.bounds)
            let proposed: Action
            do {
                proposed = try await client.nextOnce(prompt: request, jpeg: image.jpeg, previous: worker.previous,
                                                     history: history, reply: last, workspace: context,
                                                     expectsAction: expectsAction, withoutSight: !seeing, strict: strict)
            } catch is ModelReplyIssue where !strict {
                // Nothing ran for this step. It is asked once more, stricter, as the next of the ten steps.
                strict = true
                continue
            } catch is PicturesRefused where seeing {
                // Asked again without a picture, never with one again this session: from the control list, or as an answer.
                picturesRefused.insert(pictureKey)
                seeing = false
                guard capabilities.canExecuteDesktopActions else {
                    notice = Self.picturesRefusedAnswer
                    let answer = try await client.next(prompt: request, jpeg: Data(), previous: worker.previous,
                                                       history: [], reply: last)
                    guard answer.action == .done else { throw UserIssue(Self.picturesRefusedAnswer) }
                    return told(answer)
                }
                notice = Self.picturesRefusedControls
                worker.progress = Self.picturesRefusedControls
                retried = true
                continue
            }
            let askedAgain = retried || strict
            strict = false
            retried = false
            // Without a picture a place on the screen would be a guess.
            if !seeing { _ = try capabilities.blindStep(proposed) }
            if proposed.action == .open {
                // The app comes forward the way "open Calculator" does, with no review, and the next step looks again.
                _ = try await openApp(try MacTools.app(proposed.text ?? ""), worker: worker, display: display)
                history.append(proposed)
                continue
            }
            try Task.checkCancellation()
            guard revision == inputLane.revision else {
                retried = true
                continue
            }
            let control = try NativeControl.target(for: proposed, in: controls, display: display.bounds)
            let snapshot = WorkspaceSnapshot(frontPID: state.front, frontApp: state.frontName,
                                             frontBundle: state.frontBundle, pixels: image.pixels)
            let step: Action
            switch guardrail.evaluate(control?.click(in: display.bounds) ?? proposed, snapshot: snapshot,
                                      context: worker.plan, capabilities: capabilities) {
            case .allow(let action), .downgradeToGuidance(let action, _): step = action
            case .retry(_, let hint):
                request += "\n" + hint
                retried = true
                continue
            case .blockUnrelatedEdit(let reason), .pause(let reason): throw UserIssue(reason)
            }
            if let done = standIn?(.action(step)) { return done }
            guard step.needsInput else {
                if step.action == .point || step.action == .highlight {
                    worker.fly(step, in: display.bounds.size, duration: 5)
                }
                return told(step)
            }
            // ⌘L reaches the address bar only in a web browser; anywhere else it does something unrelated.
            if step.action == .key, KeyShortcut.named(step.text ?? "")?.browsersOnly == true,
               !ShortcutRequest.isBrowser(state.frontBundle) {
                throw UserIssue(ShortcutRequest.needsBrowser)
            }
            guard effective.allowActions && AXIsProcessTrusted() else {
                if step.x != nil { worker.fly(step, in: display.bounds.size, duration: 5) }
                var guidance = step
                guidance.message = "Guide only · \(step.label)"
                return told(guidance)
            }
            // The model's mark that this action ends the request counts only where Airglide can check that it took effect.
            let finishing = seeing && LastStep.applies(to: proposed, request: worker.title,
                                                       actionsBefore: history.filter(\.needsInput).count, retried: askedAgain)
            worker.progress = "Waiting for desktop"
            let check: LastStep.Check? = try await inputLane.run(workerID: worker.id) { () async throws -> LastStep.Check? in
                // Another worker changed the display after capture. Re-plan on a fresh image.
                guard inputLane.revision == revision else {
                    worker.progress = "Reading updated screen"
                    return nil
                }
                guard state.matches(Workspace(display), step: step, display: display) else {
                    throw UserIssue("Couldn’t verify the target in \(state.frontName). Bring the intended window forward.")
                }
                if step.x != nil { worker.fly(step, in: display.bounds.size) }
                try await confirm(step, worker: worker, control: control, required: control == nil && step.action != .scroll)
                let pace = ActionPace.current
                try await pace.beforeInput()
                await takeover.arm()
                setBarVisible(false)
                defer { setBarVisible(true) }
                await Task.yield()
                try Task.checkCancellation()
                guard CGDisplayBounds(display.id) == display.bounds, state.matches(Workspace(display), step: step, display: display) else {
                    worker.clearCursor()
                    throw UserIssue("The target window changed. Try again.")
                }
                // A marked action is judged against the screen and the app's windows just before it.
                let before = finishing ? (try? await display.thumbnail()) ?? [] : []
                let ready = finishing ? Workspace(display) : state
                let watch = ObservationPolicy.default.focused(around: step.x.flatMap { x in step.y.map { CGPoint(x: x, y: $0) } })
                var verdict = LastStep.Check.unconfirmed
                if let control {
                    try control.press(pid: state.front)
                } else {
                    defer { inputLane.didChangeDesktop(by: worker.id) }
                    let result = try await display.executeAndObserve(step, for: state.front, baseline: image.pixels,
                                                                     policy: seeing ? .default : .fast, takeover: takeover)
                    if result.observation.outcome == .humanTakeover { throw UserIssue("You have control.") }
                    // Copy or save can leave the screen as it was, so only other input counts a still screen as stalled.
                    if seeing, result.observation.outcome == .stalled, KeyShortcut.named(step.text ?? "")?.command != true {
                        throw UserIssue("Input attempted once. Check the window before retrying.")
                    }
                    if finishing {
                        verdict = LastStep.check(seen: image.pixels, before: before, after: result.observation.pixels,
                                                 outcome: result.observation.outcome, policy: watch,
                                                 workspace: (ready, Workspace(display)))
                    }
                }
                if control != nil { inputLane.didChangeDesktop(by: worker.id) }
                var executed = step
                executed.last = nil
                history.append(executed)
                if step.x != nil { worker.expireCursor(after: 0.8) }
                worker.progress = "Checking result"
                if control != nil {
                    let delay = pace.observationDelay(for: step)
                    if finishing && !before.isEmpty {
                        // A marked press is watched rather than waited out, for no longer than the same delay.
                        let started = ContinuousClock.now
                        var limit = watch
                        limit.timeout = delay
                        if let observation = try? await display.observeChange(from: before, pid: state.front, policy: limit) {
                            verdict = LastStep.check(seen: image.pixels, before: before, after: observation.pixels,
                                                     outcome: observation.outcome, policy: limit,
                                                     workspace: (ready, Workspace(display)))
                        }
                        let left = delay - (ContinuousClock.now - started)
                        if verdict != .confirmed && left > .zero { try await Task.sleep(for: left) }
                    } else {
                        try await Task.sleep(for: delay)
                    }
                }
                return verdict
            }
            if finishing && check == .confirmed { return told(LastStep.reply(to: proposed)) }
            if check == nil { retried = true }
        }
        throw UserIssue("Paused after ten actions. Send a new request to continue.")
    }

    static let picturesRefusedControls = "This model can’t read pictures, so Airglide is working from the list of controls instead. You can turn off “Use screen context” for it in Manage Models."
    static let picturesRefusedAnswer = "This model can’t read pictures, so it answered without one. You can turn off “Use screen context” for it in Manage Models."

    func dismissReply(_ worker: Worker) {
        annotations.dismiss(workerID: worker.id)
        if worker === selected { silenceReply() }
        worker.clearCursor()
        withAnimation(.easeOut(duration: 0.16)) { worker.result = nil }
    }

    func toggleOutput() {
        do { _ = try narration.toggleOutput(openVoice: openVoice) }
        catch { status = error.localizedDescription }
    }

    func setOutput(_ settings: VoiceSettings) throws {
        narration.stop()
        try narration.setSettings(settings)
        speech.setServerRecognition(settings.serverRecognition)
    }

    private func silenceReply() { narration.stop() }

    private func gateMicrophone(_ gated: Bool) {
        guard listening else { return }
        if gated {
            sounds.stop()
            silence?.cancel()
            // Words waiting for the rest move to the command field rather than vanish under the assistant's voice.
            if endpoint.waitsForTheRest { settle(.draft(endpoint.finish())) }
            endpoint.cancel()
            if CommandLine.value("--whisper") == nil {
                voiceTurn = UUID()
                voiceTask?.cancel()
                speech.stop()
            } else {
                localSpeech.muteMicrophone(true)
            }
        } else {
            listenForSounds()
            if CommandLine.value("--whisper") == nil { startDictation() }
            else { localSpeech.muteMicrophone(false) }
        }
    }

    func resetContext() {
        stop()
    }

    private func execute(_ command: MacCommand, worker: Worker, display: Desktop, confirmNative: Bool) async throws -> String {
        if let done = standIn?(.command(command)) { return done.message ?? "" }
        try worker.tools.check(command)
        worker.progress = command.action.progress
        let point: (Action) -> Void = { [weak worker] action in
            guard !Task.isCancelled else { return }
            worker?.fly(action, in: display.bounds.size, duration: 3)
        }
        if command.action == .answer {
            return try await worker.tools.perform(command, display: display, point: point)
        }
        return try await inputLane.run(workerID: worker.id) {
            guard !takeover.explicitHumanControl else { throw UserIssue("You have control.") }
            if confirmNative {
                try await confirm(Action(action: .done, message: command.action.progress), worker: worker)
            }
            defer { inputLane.didChangeDesktop() }
            return try await worker.tools.perform(command, display: display, point: point)
        }
    }

    private func runTool(_ worker: Worker, config: Settings, display: Desktop) async throws -> Action {
        let studio = worker.editor.studio
        while true {
            try Task.checkCancellation()
            let prompt = worker.title
            let message: String
            if (MovieEdit.parse(prompt, last: studio.state.last) != nil && !worker.editor.exportsWithoutMovie(prompt))
                || worker.editing {
                worker.progress = "Editing movie"
                message = try await inputLane.run(workerID: worker.id) {
                    guard let edit = MovieEdit.parse(prompt, last: studio.state.last) else {
                        throw UserIssue("The current edit changed. Try again.")
                    }
                    if let done = standIn?(.movie(edit)) { return done.message ?? "" }
                    if case .export = edit {
                        try await confirm(Action(action: .done, message: prompt), worker: worker, required: true)
                    }
                    return try await studio.perform(edit, display: display) { [weak worker] action in
                        guard !Task.isCancelled else { return }
                        worker?.fly(action, in: display.bounds.size, duration: 3)
                    }
                }
            } else {
                let planned: MacPlan
                if let native = MacCommand.direct(prompt) {
                    planned = .command(native)
                } else {
                    let request = ruleStore.modelRequest(prompt, taskID: worker.id.uuidString)
                    let answer = try await client(for: worker, config: config).plan(
                        request, context: worker.tools.context, expectsAction: DesktopRequest.asksToAct(prompt))
                    // A pie or donut the model chose follows the kind the user's own words name.
                    if case .command(let chosen) = answer {
                        planned = .command(chosen.roundChart(named: prompt))
                    } else {
                        planned = answer
                    }
                }
                try Task.checkCancellation()
                switch planned {
                case .command(let command):
                    message = try await execute(command, worker: worker, display: display, confirmNative: false)
                case .shortcut(let shortcut):
                    // A shortcut the model chose is always reviewed, naming the app it will reach.
                    let pressed = try await pressShortcut(ShortcutRequest(shortcut), worker: worker, display: display,
                                                          review: true, asking: true)
                    message = pressed.message ?? shortcut.label
                }
            }
            try Task.checkCancellation()
            guard !worker.followUps.isEmpty else { return Action(action: .done, message: message) }
            worker.title = worker.followUps.removeFirst()
        }
    }

    func demo() {
        stop()
        previewing = true
        job = Task {
            do {
                try await Task.sleep(for: .seconds(0.85))
                status = "Finding the Dock"
                standby.fly(Action(action: .highlight, x: 0.34, y: 0.91, width: 0.32, height: 0.08), in: desktop.bounds.size)
                try await Task.sleep(for: .seconds(1.7))
                standby.clearCursor()
                demoVoice = true
                status = "Listening"
                for i in 0..<35 {
                    meter.level = abs(sin(Double(i) / 4)) * 0.8
                    try await Task.sleep(for: .milliseconds(50))
                }
                meter.level = 0
                status = "Pointing to the menu bar"
                standby.fly(Action(action: .point, x: 0.15, y: 0.015, message: "The active app’s menus live here."), in: desktop.bounds.size)
                try await Task.sleep(for: .seconds(1.7))
                stop()
                status = "Preview complete"
            } catch {}
        }
    }
}

/// The progress line while a model call is out, so a slow answer shows what Airglide waits for and how to end it.
enum ModelWait {
    /// A call that answers sooner shows no line, so a quick answer never flashes one.
    static let shownAfter: Duration = .seconds(1)
    /// From here on the line also says how to stop.
    static let stopHintAfter: Duration = .seconds(8)

    /// "Waiting for gpt-6-luna · 4s": the model by its ID, or the provider by its name when no model is set.
    /// A long wait adds the Stop control, and saying stop while Airglide listens.
    static func line(model: String, provider: Provider, elapsed: Duration, listening: Bool = false) -> String? {
        guard elapsed >= shownAfter else { return nil }
        let id = model.trimmingCharacters(in: .whitespacesAndNewlines)
        let line = "Waiting for \(id.isEmpty ? provider.rawValue : id) · \(elapsed.components.seconds)s"
        guard elapsed >= stopHintAfter else { return line }
        return line + (listening ? " · Press Stop or say “stop” to end it" : " · Press Stop to end it")
    }
}

/// Shows a model call's wait in a worker's progress line, updated each second while the call is out.
/// When the answer comes back the line before it returns, unless something else has replaced the wait line since,
/// such as a usage pause. Nothing keeps running once the call is over.
@MainActor
final class ModelWaitLine {
    private weak var worker: Worker?
    private let model: String
    private let provider: Provider
    private let listening: @MainActor () -> Bool
    private var ticker: Task<Void, Never>?
    private var before = ""
    private var shown: String?

    init(worker: Worker, model: String, provider: Provider, listening: @escaping @MainActor () -> Bool = { false }) {
        self.worker = worker
        self.model = model
        self.provider = provider
        self.listening = listening
    }

    func show(_ waiting: Bool) {
        ticker?.cancel()
        ticker = nil
        if let shown, let worker, worker.progress == shown { worker.progress = before }
        shown = nil
        guard waiting, let worker else { return }
        before = worker.progress
        let started = ContinuousClock.now
        ticker = Task { [weak self] in
            var second = 1
            while !Task.isCancelled {
                try? await Task.sleep(until: started + .seconds(second), clock: .continuous)
                guard !Task.isCancelled, let self, self.tick(elapsed: ContinuousClock.now - started) else { return }
                second += 1
            }
        }
    }

    /// Writes the line, or returns false once something else has taken the progress line.
    private func tick(elapsed: Duration) -> Bool {
        guard let worker, worker.progress == before || worker.progress == shown else { return false }
        guard let line = ModelWait.line(model: model, provider: provider, elapsed: elapsed, listening: listening()) else {
            return true
        }
        worker.progress = line
        shown = line
        return true
    }
}

/// A step a request is about to take, as the session hands it to the desktop.
enum PlannedStep {
    case tool(ConversationTool)
    case type(FocusedEdit)
    case click(NamedClick)
    case open(AppTarget)
    case locate(String)
    case command(MacCommand)
    case movie(MovieEdit)
    case action(Action)
    /// A shortcut request, before the front app it reaches is known. `asking` means the press is asked about first.
    case shortcut(ShortcutRequest, asking: Bool)
    /// The app a request names, brought to the front before it acts.
    case bringForward(String)
    /// Keys to press in Calculator, as "press 7, 8, 9" asks, before the front app is known.
    case calculatorKeys(String)
    /// A sum entered in Calculator, as "add 2 and 2" asks, before the front app is known.
    case calculation(String)
}
