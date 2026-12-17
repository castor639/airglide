import AppKit
import XCTest
@testable import Airglide

/// What one step the session decided would do on the desktop, read from the step it handed over.
struct BenchEffect {
    var label: String
    var neutral = false
    /// A step of a kind this benchmark does not know yet. It is shown by its description and never scored.
    var unknown = false
    var openedApp: String?
    var input: BenchRequest.Input?
    /// A click whose target a fixture chose, so any target counts.
    var anyClick = false
    var outputFile: String?
    var review: Bool?
    var drawing: BenchRequest.Drawing?
    var windowText: String?
    var pointsAt: String?
    var recipient: String?
    /// The question the app asks before this step, such as whether to close a window that has no tabs.
    var asks: String?
    /// The plain reason the app gives for not taking this step at all, decided from the front app.
    var refusal: String?
    var error: String?
    /// An editing request, replayed in a scratch editor to see what it draws or saves.
    var editingPrompt: String?

    init(_ label: String) {
        self.label = label
    }

    static func unknownStep(_ step: Any) -> BenchEffect {
        var effect = BenchEffect("unknown step \(String(describing: step).prefix(80))")
        effect.unknown = true
        return effect
    }
}

/// Collects each step the session hands to the desktop and answers it in its place.
@MainActor
final class BenchRecorder {
    var effects: [BenchEffect] = []
    var state: FixtureState?
    weak var session: Session?
    /// True for a request with no earlier step, so no chart exists for a chart change to use.
    var noEarlierChart = false
    /// Set when a step was let through to run as it is, so a review it meets may be approved.
    private(set) var ranAsIs = false

    /// The app the request sets up in front, which decides what a shortcut does.
    var front: String?

    func reset(noEarlierChart: Bool, front: String? = nil) {
        effects = []
        self.noEarlierChart = noEarlierChart
        self.front = front
        ranAsIs = false
    }

    func answer(_ step: PlannedStep) -> Action? {
        if case .calculatorKeys = step, !BenchText.same(front, "Calculator") {
            // Away from Calculator the app looks at the real front app, which in this test process is not Calculator.
            return nil
        }
        if case .calculation = step, !BenchText.same(front, "Calculator") { return nil }
        if case .tool(.visual(.startLiveDiagram(let title))) = step {
            // The stand-in draws nothing, so the diagram the start begins is begun here, without its window.
            _ = session?.selected?.visual.startLiveDiagram(title: title)
        }
        var effect = Self.effect(of: step, prompt: session?.selected?.title ?? "", front: front)
        if case .command(let command) = step, noEarlierChart, Self.chartKinds.contains(command.action.rawValue),
           command.labels == nil, command.values == nil {
            // A chart change with no chart behind it runs as it is: the app refuses it before anything is
            // drawn, and the refusal is what the request gets.
            effect.label += " (run as it is, no chart yet)"
            effect.neutral = true
            effect.openedApp = nil
            effect.outputFile = nil
            effects.append(effect)
            ranAsIs = true
            return nil
        }
        effects.append(effect)
        effects += Self.followingEffects(of: step, after: effect)
        if let opened = effect.openedApp {
            // What follows reaches the app that came forward.
            state?.markOpened()
            front = opened
        }
        // A model step that only answers or points changes nothing on the desktop, so it runs as it is.
        if case .action(let action) = step, !action.needsInput {
            return action.action == .done ? nil : Action(action: .done, message: action.message ?? "Here")
        }
        if case .command(let command) = step {
            switch command.action.rawValue {
            // An answer only shows text, so it runs as it is.
            case "answer": return nil
            case "calculate":
                let result = (try? Calculator.evaluate(MacTools.expression(command.text ?? ""))) ?? "Calculated"
                return Action(action: .done, message: result)
            default: break
            }
        }
        return Action(action: .done, message: "Done")
    }

    static let chartKinds: Set<String> = ["bar", "donut", "pie"]

    static func effect(of step: PlannedStep, prompt: String, front: String? = nil) -> BenchEffect {
        switch step {
        case .open(let target):
            var effect = BenchEffect("open \(target.name)")
            effect.openedApp = target.name
            return effect
        case .click(let click):
            var effect = BenchEffect("click “\(click.label)”" + (click.app.map { " in \($0)" } ?? ""))
            effect.input = .init(kind: "click", value: click.label, app: click.app)
            effect.windowText = NativeControl.digit(click.label)
            return effect
        case .type(let edit):
            var effect = BenchEffect("type “\(edit.text)”")
            effect.input = .init(kind: "type", value: edit.text, app: nil)
            effect.review = true
            effect.windowText = edit.text
            return effect
        case .locate(let request):
            var effect = BenchEffect("point at a control for “\(request)”")
            effect.pointsAt = request
            return effect
        case .movie(let edit):
            return BenchEffect("movie edit \(edit)")
        case .command(let command):
            return commandEffect(command)
        case .tool(let tool):
            return toolEffect(tool, prompt: prompt)
        case .action(let action):
            return actionEffect(action)
        default:
            // Kinds of step only some versions have are read in FirstTryBenchmarkSteps.swift.
            return laterEffect(of: step, front: front)
        }
    }

    /// The input a key or shortcut posts: a shortcut, a page key read as a scroll, or a plain key.
    static func input(forKey text: String, app: String?) -> BenchRequest.Input {
        let key = BenchText.shortcut(text)
        switch key {
        case "pagedown": return .init(kind: "scroll", value: "down", app: app)
        case "pageup": return .init(kind: "scroll", value: "up", app: app)
        case _ where key.contains("+"): return .init(kind: "shortcut", value: key, app: app)
        default: return .init(kind: "key", value: key, app: app)
        }
    }

    private static func commandEffect(_ command: MacCommand) -> BenchEffect {
        let kind = command.action.rawValue
        var effect = BenchEffect("Mac tools \(kind)" + (command.text.map { " “\($0.prefix(40))”" } ?? ""))
        switch kind {
        case "answer":
            effect.neutral = true
        case "document":
            effect.openedApp = "TextEdit"
            effect.outputFile = "Notes 0000.rtf"
        case "reveal":
            effect.openedApp = "Finder"
        case "calculate":
            effect.openedApp = "Calculator"
            let result = (try? Calculator.evaluate(MacTools.expression(command.text ?? ""))) ?? ""
            effect.windowText = result.components(separatedBy: "= ").last
        case "open":
            let name = command.text ?? ""
            effect.openedApp = AppTarget.resolve("open " + name)?.name ?? name
        case _ where chartKinds.contains(kind):
            // Charts open in Preview, named after their kind.
            effect.openedApp = "Preview"
            effect.outputFile = String(kind.prefix(1)).uppercased() + String(kind.dropFirst()) + " chart 0000.png"
        default:
            return BenchEffect.unknownStep(command)
        }
        return effect
    }

    private static func toolEffect(_ tool: ConversationTool, prompt: String) -> BenchEffect {
        var effect: BenchEffect
        switch tool {
        case .selection(let source):
            effect = BenchEffect("read the selection as \(source.rawValue)")
            if source == .chart {
                effect.openedApp = "Preview"
                effect.outputFile = "Bar chart 0000.png"
            }
        case .chartDraft(let address):
            effect = BenchEffect("save an unsent chart draft for “\(address)”")
            effect.recipient = address
            if SelectionImport.isEmail(address) {
                effect.openedApp = "Finder"
                effect.outputFile = "Draft-00000000.eml"
            } else if EmailAddress.looksMisheard(address) {
                effect.error = "Which address should get the draft? I heard “\(address)”."
            } else {
                effect.error = "Specify one recipient email address."
            }
        case .draftPreview:
            effect = BenchEffect("show the newest unsent draft in Finder")
            effect.openedApp = "Finder"
        case .visual(let intent):
            effect = BenchEffect("drawing \(intent)")
            switch intent {
            case .startLiveDiagram:
                effect.drawing = .init(kind: "live-diagram")
            case .addDiagramTopic(let label, let parent, _):
                effect.drawing = .init(kind: "diagram-topic", label: label, parent: parent)
            case .exportDiagram(let format):
                effect.outputFile = "Live-Diagram-000000." + (format == .png ? "png" : "excalidraw")
            default:
                break
            }
        case .editing:
            effect = BenchEffect("editing “\(prompt.prefix(40))”")
            effect.editingPrompt = prompt
        case .productivity(let descriptor):
            effect = BenchEffect("productivity: \(descriptor.summary.prefix(40))")
        case .playback:
            effect = BenchEffect("playback")
        case .translation:
            effect = BenchEffect("translation")
        case .recap:
            effect = BenchEffect("recap")
        case .history:
            effect = BenchEffect("task history")
        case .comments:
            effect = BenchEffect("read comments")
        default:
            effect = BenchEffect.unknownStep(tool)
        }
        effect.review = effect.review ?? (tool.review != nil)
        return effect
    }

    private static func actionEffect(_ action: Action) -> BenchEffect {
        var effect = BenchEffect("model \(action.action.rawValue)" + (action.text.map { " “\($0.prefix(40))”" } ?? ""))
        switch action.action {
        case .click:
            effect.input = .init(kind: "click", value: action.control.map { "control \($0)" } ?? "a point", app: nil)
            effect.anyClick = true
        case .scroll:
            effect.input = .init(kind: "scroll", value: (action.pixels ?? 0) < 0 ? "down" : "up", app: nil)
        case .type:
            effect.input = .init(kind: "type", value: action.text ?? "", app: nil)
            effect.windowText = BenchText.shown(typing: action.text ?? "")
        case .key:
            effect.input = input(forKey: action.text ?? "", app: nil)
        case .point, .highlight:
            effect.pointsAt = action.message ?? "a point"
        case .done:
            effect.neutral = true
        default:
            // Kinds added later are read by their names: a key combination, or an app to bring forward.
            switch action.action.rawValue {
            case "shortcut", "keys", "hotkey":
                effect.input = .init(kind: "shortcut", value: action.text ?? "", app: nil)
            case "open", "switch", "app", "activate":
                let name = action.text ?? ""
                effect.openedApp = AppTarget.resolve("open " + name)?.name ?? name
            default:
                return BenchEffect.unknownStep(action)
            }
        }
        return effect
    }
}

enum BenchOutcome: String {
    case right = "RIGHT", wrong = "WRONG", refused = "REFUSED", needsModel = "NEEDS MODEL"
    case notDone = "NOT DONE", unreachable = "NOT REACHABLE", skipped = "SKIPPED"
    /// Decided right, but the result also needs a window these tests cannot see.
    case decided = "RIGHT DECISION"
    /// Decided a step of a kind this benchmark does not know yet, so it cannot say whether it is right.
    case unknown = "UNKNOWN STEP"

    var letter: String {
        switch self {
        case .right: return "R"
        case .wrong: return "W"
        case .refused: return "X"
        case .needsModel: return "M"
        case .notDone: return "N"
        case .unreachable: return "U"
        case .skipped: return "."
        case .decided: return "r"
        case .unknown: return "?"
        }
    }
}

/// What one spoken form came to.
struct BenchRun {
    var form: String
    var effects: [BenchEffect] = []
    var reply: Reply?
    var hadReply = false
    var status = ""
    var error: String?
    var calls: [FixtureState.Call] = []
    var timedOut = false
    var reviewed: String?
    /// How the end of speech judged the words: complete, incomplete or filler.
    var heard = "complete"
}

/// One way of running the app: a provider, its settings, and the shape of the fixture replies.
struct BenchPath {
    enum Kind { case session, contract }
    let key: String
    let provider: Provider
    let screen: Bool
    var actions: Bool? = nil
    let shapes: [ReplyShape]
    let allForms: Bool
    var kind = Kind.session
}

@MainActor
final class FirstTryBenchmark: XCTestCase {
    /// Every provider a profile can use, Mac tools and Chat Completions first, each with a short column name.
    private static let providers: [(Provider, String)] = {
        let first: [Provider] = [.tools, .chat]
        let rest = Provider.allCases.filter { $0 != .demo && !first.contains($0) }
        return (first + rest).map { provider in
            switch provider {
            case .tools: return (provider, "tools")
            case .chat: return (provider, "chat")
            case .gemini: return (provider, "gem")
            case .custom: return (provider, "cust")
            default: return (provider, "msg")
            }
        }
    }()

    /// The ways the app is run, most telling first, so a run that hits the time budget drops the least.
    /// Mac tools has no screen path: it never reads the screen context or the actions switch. The screen path
    /// stops at the screenshot in this test process before any model call, so one provider shows it for all.
    /// The other text-only providers route every variant as Chat Completions does before the model and differ
    /// only in how a reply is read, so they say the line itself in the ideal and messy shapes.
    private static var paths: [BenchPath] {
        func fresh(_ p: (Provider, String), allForms: Bool = true) -> BenchPath {
            BenchPath(key: p.1 + ".f", provider: p.0, screen: false, shapes: [.ideal], allForms: allForms)
        }
        func screen(_ p: (Provider, String)) -> BenchPath {
            BenchPath(key: p.1 + ".s", provider: p.0, screen: true, shapes: [.ideal], allForms: true)
        }
        func blind(_ p: (Provider, String)) -> BenchPath {
            BenchPath(key: p.1 + ".n", provider: p.0, screen: false, actions: true, shapes: [.ideal], allForms: true)
        }
        func messy(_ p: (Provider, String)) -> BenchPath {
            BenchPath(key: p.1 + ".m", provider: p.0, screen: false, shapes: ReplyShape.messy, allForms: false)
        }
        func contract(_ p: (Provider, String)) -> BenchPath {
            BenchPath(key: p.1 + ".k", provider: p.0, screen: true, shapes: [.ideal] + ReplyShape.messy, allForms: false,
                      kind: .contract)
        }
        let tools = providers[0], chat = providers[1], others = Array(providers.dropFirst(2))
        var paths = [BenchPath(key: "off", provider: .demo, screen: false, shapes: [.ideal], allForms: true)]
        paths += [fresh(tools), fresh(chat), blind(chat), screen(chat), messy(tools), messy(chat), contract(chat)]
        paths += others.map(contract) + others.map(messy) + others.map { fresh($0, allForms: false) }
        return paths
    }

    /// The apps the benchmark resolves names against, the same on every Mac.
    static let apps: (installed: [AppEntry], running: [AppEntry]) = {
        let installed = [
            AppEntry(name: "Calculator", bundle: "com.apple.calculator"),
            AppEntry(name: "Safari", bundle: "com.apple.Safari"),
            AppEntry(name: "Google Chrome", bundle: "com.google.Chrome"),
            AppEntry(name: "TextEdit", bundle: "com.apple.TextEdit"),
            AppEntry(name: "Notes", bundle: "com.apple.Notes"),
            AppEntry(name: "Preview", bundle: "com.apple.Preview"),
            AppEntry(name: "Finder", bundle: "com.apple.finder"),
            AppEntry(name: "Mail", bundle: "com.apple.mail"),
            AppEntry(name: "Numbers", bundle: "com.apple.iWork.Numbers"),
            AppEntry(name: "Firefox", bundle: "org.mozilla.firefox"),
            AppEntry(name: "Xcode", bundle: "com.apple.dt.Xcode")
        ]
        let running = ["Finder", "Safari", "Google Chrome", "TextEdit", "Calculator"].compactMap { name in
            installed.first { $0.name == name }.map {
                AppEntry(name: $0.name, bundle: $0.bundle, isInstalled: true, isRunning: true, pid: 1000)
            }
        }
        return (installed, running)
    }()

    private static func settings(_ path: BenchPath, port: UInt16) -> Settings {
        guard path.provider != .demo else { return Settings() }
        let base = "http://127.0.0.1:\(port)"
        let endpoint: String
        switch path.provider {
        case .gemini: endpoint = base + "/v1beta/models/{model}:generateContent"
        case .custom: endpoint = base + "/step"
        case .chat, .tools: endpoint = base + "/v1/chat/completions"
        default: endpoint = base + "/v1/messages"
        }
        let scope = UUID(uuidString: "00000000-0000-0000-0000-0000000000" + String(format: "%02ld", Provider.allCases.firstIndex(of: path.provider) ?? 0))
        return Settings(provider: path.provider, endpoint: endpoint, model: "bench-model", allowActions: path.actions ?? path.screen,
                        screenContext: path.screen, keyScope: scope)
    }

    // MARK: Running one form

    /// Waits until the request has finished. A review is denied, unless the step behind it was let through
    /// to run as it is.
    private func settle(_ session: Session, _ run: inout BenchRun, timeout: Duration = .seconds(3),
                        approve: @autoclosure () -> Bool = false) async {
        let start = ContinuousClock.now
        let deadline = start + timeout
        await Task.yield()
        while ContinuousClock.now < deadline {
            if let pending = session.pending {
                if approve() {
                    session.approve()
                } else {
                    run.reviewed = pending.label
                    session.denyReview()
                }
            }
            if !session.running && session.pending == nil { return }
            // Short sleeps are coalesced into long ones, so the first moments only yield to the app's tasks.
            if ContinuousClock.now - start < .milliseconds(200) {
                await Task.yield()
            } else {
                try? await Task.sleep(for: .milliseconds(2))
            }
        }
        run.timedOut = true
        session.stop()
    }

    private func say(_ request: BenchRequest, form: String, path: BenchPath, shape: ReplyShape, session: Session,
                     recorder: BenchRecorder, server: FixtureModelServer, list: [String: BenchRequest]) async -> BenchRun {
        // A request that started no assistant leaves nothing to clear but the status line.
        if session.workers.isEmpty && session.reply == nil && session.pending == nil {
            session.status = ""
        } else {
            session.stop()
        }
        var run = BenchRun(form: form)
        // A follow-up runs after every request before it in turn, as a diagram topic after the topics and the live
        // diagram it builds on.
        var chain: [BenchRequest] = []
        var next = request.setup.after.flatMap { list[$0] }
        while let earlier = next, chain.count < 8 {
            chain.insert(earlier, at: 0)
            next = earlier.setup.after.flatMap { list[$0] }
        }
        for earlier in chain {
            recorder.reset(noEarlierChart: false)
            server.state.begin(earlier, provider: path.provider, shape: .ideal)
            session.submit(earlier.say, spoken: true)
            var ignored = BenchRun(form: earlier.say)
            await settle(session, &ignored)
            session.status = ""
        }
        recorder.reset(noEarlierChart: request.setup.after == nil, front: request.setup.front)
        server.state.begin(request, provider: path.provider, shape: shape)
        run.hadReply = session.reply != nil
        // The listener runs only words it judges a whole request; others wait as a draft.
        switch TaskCompleteness.judge(form, isCommand: { session.recognizesCommand($0) }) {
        case .complete: run.heard = "complete"
        case .incomplete: run.heard = "incomplete"
        case .filler: run.heard = "filler"
        default: run.heard = "complete"
        }
        session.submit(form, spoken: true)
        await settle(session, &run, approve: recorder.ranAsIs)
        run.effects = recorder.effects
        run.reply = session.reply
        run.status = session.status
        run.error = session.selected?.error
        run.calls = server.state.recorded
        for index in run.effects.indices {
            guard let prompt = run.effects[index].editingPrompt else { continue }
            var effect = run.effects[index]
            await replayEditing(prompt, request: request, into: &effect)
            run.effects[index] = effect
        }
        return run
    }

    /// Replays a clock request in a scratch editor, which writes only to a temporary folder.
    private func replayEditing(_ prompt: String, request: BenchRequest, into effect: inout BenchEffect) async {
        let clock = request.expect.drawing?.kind.hasPrefix("clock") == true || request.expect.outputFile?.lowercased().contains("svg") == true
        guard clock, let screen = NSScreen.main else { return }
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("bench-" + UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: folder) }
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let tools = EditingTools(outputDirectory: folder)
        let display = Desktop(screen: screen)
        defer { tools.close() }
        if request.expect.drawing?.kind != "clock" || request.expect.drawing?.time != nil {
            _ = try? await tools.perform("Draw a clock", display: display)
        }
        do {
            _ = try await tools.perform(prompt, display: display)
        } catch {
            effect.error = error.localizedDescription
            return
        }
        let inspection = tools.vector.inspectClock()
        if request.expect.drawing == nil {
            // Only the file counts for a save.
        } else if request.expect.drawing?.kind == "clock-ticks" {
            if inspection.fineTickCount > 0 { effect.drawing = BenchRequest.Drawing(kind: "clock-ticks") }
        } else if inspection.numeralCount > 0 {
            var drawing = BenchRequest.Drawing(kind: "clock")
            if let minuteAngle = inspection.minuteAngleDegrees, let hourAngle = inspection.hourAngleDegrees {
                let minute = Int((minuteAngle / 6).rounded()) % 60
                var hour = Int(((hourAngle - Double(minute) * 0.5) / 30).rounded()) % 12
                if hour == 0 { hour = 12 }
                drawing.time = "\(hour):" + String(format: "%02ld", minute)
            }
            effect.drawing = drawing
        }
        effect.outputFile = tools.savedFile?.lastPathComponent
    }

    // MARK: Scoring

    static func classify(_ message: String) -> BenchOutcome {
        if message.contains("Choose a model in Settings") { return .needsModel }
        // The screenshot leaves out Airglide's own overlay, which a test process does not have.
        if message.contains("Could not exclude Airglide from capture") { return .skipped }
        let refusals = ["Enable screen context", "Enable Accessibility", "Guide only", "Select a provider", "Try “write a note",
                        "answered in words instead of an action", "wasn’t an action Airglide can run", "declined to choose an action",
                        "cut off before it chose an action", "said it did something", "Allow desktop actions",
                        "needs Accessibility", "needs a place on the screen", "works in a web browser", "work in a web browser",
                        "isn’t open", "Bring the app you want to the front", "Click the text or item first", "There’s no ",
                        "Couldn’t identify a unique visible control", "requires foreground mode", "Connect a live player"]
        if refusals.contains(where: { message.contains($0) }) { return .refused }
        let misreadings = ["Couldn’t find an installed app named", "matches multiple apps", "Couldn’t find “",
                           "Use whole numbers", "Say which app to open", "Specify one recipient email address",
                           "Provide two to eight labeled"]
        if misreadings.contains(where: { message.contains($0) }) { return .wrong }
        return .notDone
    }

    private static func matches(_ got: BenchRequest.Input, _ want: BenchRequest.Input, anyClick: Bool, front: String?) -> Bool {
        guard got.kind == want.kind else { return false }
        let value: Bool
        switch want.kind {
        case "click":
            let digits = NativeControl.digit(got.value).map { $0 == NativeControl.digit(want.value) } ?? false
            value = anyClick || BenchText.same(got.value, want.value) || digits
        case "type": value = BenchText.sameTyped(got.value, want.value)
        case "shortcut": value = BenchText.shortcut(got.value) == BenchText.shortcut(want.value)
        default: value = BenchText.plain(got.value) == BenchText.plain(want.value)
        }
        guard value else { return false }
        guard let app = want.app else { return true }
        return BenchText.same(got.app ?? front, app) || (got.app.map { BenchText.plain($0).contains(BenchText.plain(app)) } ?? false)
    }

    /// The outcome of one spoken form: what the listener does with the words, then what the app decides.
    static func score(_ request: BenchRequest, _ run: BenchRun) -> (BenchOutcome, String) {
        var (outcome, detail) = routed(request, run)
        if outcome == .right, let window = request.expect.window {
            outcome = .decided
            detail = "the \(window) window cannot be seen here" + (detail.isEmpty ? "" : "; " + detail)
        }
        guard run.heard == "complete" else {
            let held = run.heard == "filler" ? "dropped as filler" : "kept as a draft"
            return (.notDone, "not submitted by voice (\(held)); once submitted: \(outcome.rawValue)" +
                    (detail.isEmpty ? "" : ", " + detail))
        }
        return (outcome, detail)
    }

    /// The outcome of one form once submitted, against the request's expectations, and what decided it.
    static func routed(_ request: BenchRequest, _ given: BenchRun) -> (BenchOutcome, String) {
        let expect = request.expect
        var run = given
        if let address = expect.recipient {
            for index in run.effects.indices {
                if let got = run.effects[index].recipient, got != address, run.effects[index].error == nil {
                    run.effects[index].error = "draft to “\(got)”, not “\(address)”"
                }
            }
        }
        var explained = Set<Int>()
        var missing: [String] = []
        let real = run.effects.enumerated().filter { !$0.element.neutral }
        let replyText = run.reply?.text ?? ""

        if let app = expect.frontApp {
            let opens = real.filter { $0.element.openedApp != nil }
            let hits = opens.filter { BenchText.same($0.element.openedApp, app) }
            if !hits.isEmpty {
                for hit in hits { explained.insert(hit.offset) }
            } else if !(opens.isEmpty && BenchText.same(app, request.setup.front)) {
                missing.append("\(app) not in front")
            }
        }
        if let inputs = expect.input {
            var cursor = 0
            var front = request.setup.front
            for want in inputs {
                var found = false
                while cursor < run.effects.count, !found {
                    let effect = run.effects[cursor]
                    if let opened = effect.openedApp { front = opened }
                    if let got = effect.input, effect.error == nil, matches(got, want, anyClick: effect.anyClick, front: front) {
                        explained.insert(cursor)
                        found = true
                    }
                    cursor += 1
                }
                if !found {
                    missing.append("no \(want.kind) \(want.value)")
                    break
                }
            }
        }
        if expect.review == true, !run.effects.contains(where: { $0.review == true }) { missing.append("no review") }
        if let pattern = expect.outputFile {
            let regex = try? NSRegularExpression(pattern: pattern)
            let hit = run.effects.indices.first { index in
                guard let name = run.effects[index].outputFile, run.effects[index].error == nil else { return false }
                return regex?.firstMatch(in: name, range: NSRange(name.startIndex..., in: name)) != nil
            }
            if let hit { explained.insert(hit) } else { missing.append("no file like \(pattern)") }
        }
        if let words = expect.replyContains, !words.allSatisfy({ replyText.lowercased().contains($0.lowercased()) }) {
            missing.append("reply lacks \(words.joined(separator: ", "))")
        }
        if expect.reply == "any", replyText.isEmpty || replyText == "Done" { missing.append("no answer") }
        if let style = expect.replyStyle {
            let held: Bool
            switch style {
            case "red": held = run.reply?.style.color?.lowercased() == "red"
            case "bigger": held = (run.reply?.style.size ?? 1) > 1
            case "dismissed": held = run.hadReply && run.reply == nil
            default: held = false
            }
            if !held { missing.append("reply not \(style)") }
        }
        // Asking first counts where the list wants a question or a review: by a question of its own, or before a step.
        if expect.ask == true {
            let asking = run.effects.indices.filter { run.effects[$0].asks != nil }
            if !asking.isEmpty {
                for index in asking { explained.insert(index) }
            } else if !(real.isEmpty && replyText.hasSuffix("?")) {
                missing.append("no question")
            }
        }
        let refusals = run.effects.compactMap(\.refusal)
        let said = ([run.status] + refusals).joined(separator: " ")
        if let phrases = expect.statusContains, !phrases.allSatisfy({ said.contains($0) }) {
            missing.append("status lacks \(phrases.joined(separator: ", "))")
        }
        if let apps = expect.notRunning {
            // ⌘Q pressed in the app quits it.
            for app in apps {
                let quit = run.effects.indices.first { index in
                    guard let input = run.effects[index].input else { return false }
                    return input.kind == "shortcut" && input.value == "cmd+q" && BenchText.same(input.app, app)
                }
                if let quit { explained.insert(quit) } else { missing.append("nothing quits \(app)") }
            }
        }
        if let place = expect.pointerAt { missing.append("pointer not moved to \(place)") }
        if let texts = expect.windowText {
            let shown = run.effects.compactMap(\.windowText).joined()
            let last = run.effects.last(where: { $0.windowText != nil })?.windowText ?? ""
            if texts.allSatisfy({ shown.lowercased() == $0 || last.lowercased() == $0 }) {
                for index in run.effects.indices where run.effects[index].windowText != nil { explained.insert(index) }
            } else {
                missing.append("window does not show \(texts.joined(separator: ", "))")
            }
        }
        if let drawing = expect.drawing {
            let hit = run.effects.indices.first { index in
                guard let got = run.effects[index].drawing, got.kind == drawing.kind else { return false }
                if let label = drawing.label, !BenchText.same(label, got.label) { return false }
                if let parent = drawing.parent, !BenchText.same(parent, got.parent) { return false }
                if let time = drawing.time, time != got.time { return false }
                return true
            }
            if let hit { explained.insert(hit) } else { missing.append("no \(drawing.kind) drawn as asked") }
        }
        // A window with the result needs a step that makes one; doing nothing shows nothing.
        if let window = expect.window, real.isEmpty { missing.append("nothing decided that could show the \(window)") }
        if let control = expect.pointsAt {
            let hit = run.effects.indices.first { index in
                guard let target = run.effects[index].pointsAt else { return false }
                return BenchText.plain(target).contains(BenchText.plain(control)) || target == "a point" ||
                    run.effects[index].label.hasPrefix("model")
            }
            if let hit { explained.insert(hit) } else { missing.append("does not point at \(control)") }
        }

        // A step that writes a file or draws something other than what was asked contradicts the request,
        // even when it also brought the right app forward.
        let pattern = expect.outputFile.flatMap { try? NSRegularExpression(pattern: $0) }
        for index in run.effects.indices {
            let effect = run.effects[index]
            if let name = effect.outputFile,
               pattern?.firstMatch(in: name, range: NSRange(name.startIndex..., in: name)) == nil {
                explained.remove(index)
            }
            if effect.drawing != nil, expect.drawing == nil { explained.remove(index) }
            if effect.error != nil { explained.remove(index) }
        }

        var callsNote = ""
        if let calls = expect.calls, calls != run.calls.count {
            callsNote = " (\(run.calls.count) model calls, expected \(calls))"
        }
        let unexplained = real.filter { !explained.contains($0.offset) }.map { $0.element }
        if run.timedOut { return (.notDone, "timed out") }
        if let unknown = unexplained.first(where: { $0.unknown }) { return (.unknown, unknown.label) }
        // A model that could only give the nearest reply did not do what was asked, whatever that reply says or does.
        if let blocked = run.calls.first(where: { !$0.reachable }) {
            return (.unreachable, "\(blocked.contract.name) contract" + (replyText.isEmpty ? "" : ": “\(replyText.prefix(60))”"))
        }
        if !missing.isEmpty || !unexplained.isEmpty, run.calls.contains(where: { !$0.finishes }) {
            return (.unreachable, "the request needs more steps than the first one these tests can follow")
        }
        if !unexplained.isEmpty {
            let what = unexplained.map { effect in effect.error.map { "\(effect.label): \($0)" } ?? effect.label }
                .joined(separator: "; ")
            return (.wrong, what + (run.reviewed.map { " · review: \($0)" } ?? ""))
        }
        if missing.isEmpty { return (.right, callsNote.trimmingCharacters(in: .whitespaces)) }
        let message = run.error ?? (run.status.isEmpty ? refusals.first : run.status)
        if let message { return (classify(message), message) }
        if run.reviewed != nil { return (.notDone, "stopped at a review: \(run.reviewed ?? "")") }
        if !replyText.isEmpty && replyText != "Done" {
            if replyText.hasPrefix("Guide only") { return (.refused, replyText) }
            if real.isEmpty && replyText.hasSuffix("?") { return (.notDone, "asked: \(replyText.prefix(80))") }
            return (.wrong, "replied instead: “\(replyText.prefix(80))”")
        }
        if !explained.isEmpty { return (.notDone, "partly: " + missing.joined(separator: "; ")) }
        return (.notDone, missing.joined(separator: "; "))
    }

    /// The decoded first action of a model, against the list's model expectation.
    static func scoreContract(_ request: BenchRequest, action: Action?, error: String?, reachable: Bool) -> (BenchOutcome, String) {
        guard let wants = request.modelExpect else { return (.skipped, "no model needed") }
        if !reachable { return (.unreachable, "not expressible") }
        guard let action else {
            let message = error ?? "no action"
            return (classify(message) == .refused ? .refused : .notDone, message)
        }
        let key = BenchText.shortcut(action.text ?? "")
        if action.action.rawValue == "open", let app = request.expect.frontApp, !BenchText.same(app, request.setup.front),
           BenchText.same(action.text, app) {
            return (.right, "opens \(app) first")
        }
        for want in wants {
            // Read by name, so kinds that only some versions have, such as open, still compare.
            switch (want.action, action.action.rawValue) {
            case ("click", "click"), ("point", "point"), ("point", "highlight"):
                return (.right, "")
            case ("key", "key") where key == BenchText.shortcut(want.value ?? ""):
                return (.right, "")
            case ("shortcut", "key") where key == BenchText.shortcut(want.value ?? ""):
                return (.right, "")
            case ("scroll", "key") where key == (want.value == "up" ? "pageup" : "pagedown"):
                return (.right, "")
            case ("open", "open") where BenchText.same(action.text, want.value):
                return (.right, "")
            case ("type", "type") where BenchText.sameTyped(action.text ?? "", want.value ?? ""):
                return (.right, "")
            case ("scroll", "scroll") where ((action.pixels ?? 0) < 0) == (want.value == "down"):
                return (.right, "")
            case ("done", "done") where (want.contains ?? []).allSatisfy({ (action.message ?? "").lowercased().contains($0) }):
                return (.right, "")
            default:
                continue
            }
        }
        return (.wrong, "decoded \(action.action.rawValue) \(action.text ?? action.message ?? "")")
    }

    // MARK: The benchmark

    private struct Cell {
        var outcomes: [BenchOutcome] = []
        var details: [String] = []
        var rightForms = 0
        var forms = 0
        var heardForms = 0
        var heard = ""
    }

    func testFirstTryBenchmark() async throws {
        let started = ContinuousClock.now
        let budget: Duration = .seconds(85)
        let list = try BenchList.load()
        let byID = Dictionary(uniqueKeysWithValues: list.requests.map { ($0.id, $0) })
        let screen = try XCTUnwrap(NSScreen.main)
        let server = try FixtureModelServer()
        let port = try await server.start()
        defer { server.stop() }
        AppCatalog.fixedApps = Self.apps
        defer { AppCatalog.fixedApps = nil }
        let frontAtStart = NSWorkspace.shared.frontmostApplication?.localizedName ?? "none"

        let defaults = try XCTUnwrap(UserDefaults(suiteName: "airglide.benchmark.\(UUID().uuidString)"))
        let session = Session(desktop: Desktop(screen: screen), ruleDefaults: defaults)
        defer { session.stop() }
        let recorder = BenchRecorder()
        recorder.session = session
        recorder.state = server.state
        session.standIn = { step in recorder.answer(step) }
        defer { session.standIn = nil }

        var table: [String: [String: Cell]] = [:]
        var contracts: [String: [String: Int]] = [:]
        var lists: [String: [BenchOutcome: [String]]] = [:]
        var skipped: [String] = []
        var truncated: [String] = []
        var reviews = 0
        var pathSeconds: [String: Double] = [:]
        /// The requests whose line reached a model on each fresh path; messy replies change nothing elsewhere.
        var reachedModel: [Provider: Set<String>] = [:]

        for path in Self.paths {
            guard ContinuousClock.now - started < budget else {
                skipped.append(path.key)
                continue
            }
            let config = Self.settings(path, port: port)
            session.launchSettings = config
            let pathStart = ContinuousClock.now
            defer { pathSeconds[path.key] = Double((ContinuousClock.now - pathStart).components.attoseconds) / 1e18 +
                Double((ContinuousClock.now - pathStart).components.seconds) }
            var timeouts = 0
            for request in list.requests {
                // A path that keeps timing out, or the whole run going long, stops here and says so.
                if timeouts >= 5 || ContinuousClock.now - started > budget + .seconds(20) {
                    truncated.append("\(path.key) before \(request.id)")
                    break
                }
                var cell = Cell()
                if path.shapes.count > 1, path.kind == .session,
                   (reachedModel[path.provider] ?? reachedModel[.chat])?.contains(request.id) != true {
                    cell.outcomes = path.shapes.map { _ in .skipped }
                    cell.details = path.shapes.map { _ in "no model call on the line" }
                    table[request.id, default: [:]][path.key] = cell
                    continue
                }
                let forms = path.allForms ? request.forms : [request.say]
                for (index, form) in forms.enumerated() {
                    for shape in path.shapes {
                        let result: (BenchOutcome, String)
                        switch path.kind {
                        case .session:
                            let run = await say(request, form: form, path: path, shape: shape, session: session,
                                                recorder: recorder, server: server, list: byID)
                            if run.reviewed != nil { reviews += 1 }
                            if run.timedOut { timeouts += 1 }
                            if index == 0, !path.screen, shape == .ideal, !run.calls.isEmpty {
                                reachedModel[path.provider, default: []].insert(request.id)
                            }
                            if path.key == "off" {
                                if index == 0 { cell.heard = run.heard == "complete" ? "S" : run.heard == "filler" ? "F" : "D" }
                                if run.heard == "complete" { cell.heardForms += 1 }
                            }
                            for call in run.calls { contracts[path.key, default: [:]][call.contract.name, default: 0] += 1 }
                            result = Self.score(request, run)
                        case .contract:
                            server.state.begin(request, provider: path.provider, shape: shape)
                            var action: Action?
                            var failure: String?
                            do {
                                let client = try Client(config, key: "", session: URLSession(configuration: .ephemeral))
                                action = try await client.next(prompt: request.say, jpeg: Data([0xFF, 0xD8, 0xFF, 0xD9]),
                                                               previous: [], history: [],
                                                               workspace: "Front app: \(request.setup.front ?? "Finder").")
                            } catch {
                                failure = error.localizedDescription
                            }
                            let call = server.state.recorded.first
                            if let call { contracts[path.key, default: [:]][call.contract.name, default: 0] += 1 }
                            result = Self.scoreContract(request, action: action, error: failure,
                                                        reachable: call?.reachable ?? true)
                        }
                        let (outcome, detail) = result
                        if index == 0 {
                            cell.outcomes.append(outcome)
                            cell.details.append(detail)
                        }
                        if path.allForms && outcome != .skipped {
                            cell.forms += 1
                            if outcome == .right { cell.rightForms += 1 }
                            if outcome == .wrong && index > 0 {
                                lists[path.key, default: [:]][.wrong, default: []].append("\(request.id) “\(form)” → \(detail)")
                            }
                        }
                    }
                }
                table[request.id, default: [:]][path.key] = cell
                if path.key == "off" {
                    var voice = Cell()
                    voice.outcomes = []
                    voice.details = [cell.heard + " \(cell.heardForms)/\(cell.forms)"]
                    table[request.id, default: [:]]["voice"] = voice
                }
                if let first = cell.outcomes.first, cell.outcomes.count == 1 {
                    let line = "\(request.id)" + (cell.details[0].isEmpty ? "" : " → \(cell.details[0].prefix(110))")
                    lists[path.key, default: [:]][first, default: []].append(line)
                }
            }
        }
        let seconds = Double((ContinuousClock.now - started).components.seconds)

        // MARK: The table
        var out: [String] = ["BENCHMARK-BEGIN"]
        let total = list.requests.reduce(0) { $0 + $1.forms.count }
        out.append("Airglide first-try benchmark · \(list.requests.count) requests, \(total) spoken forms · " +
                   "\(ProcessInfo.processInfo.operatingSystemVersionString) · Accessibility trusted: \(AXIsProcessTrusted()) · " +
                   "Screen Recording: \(CGPreflightScreenCaptureAccess()) · front app at start: \(frontAtStart) · \(Int(seconds)) s")
        out.append("Columns: off = Offline preview, no model. <p>.f = fresh profile (screen context and actions off), ideal fixtures.")
        out.append("<p>.s = screen context and actions on, with this runner's permissions, ideal fixtures. <p>.m = fresh profile, " +
                   "messy fixtures on the line itself (fence, think, sentence first, prose then right when asked again, prose twice). " +
                   "<p>.n = actions on and screen context off, so a model acts without sight where the app allows it. <p>.k = the app's model instructions " +
                   "and decoding only, as if Screen Recording and Accessibility were granted (ideal, then the five messy shapes).")
        out.append("Fixtures are made-up model replies, not captured output. Providers: " +
                   Self.providers.map { "\($0.1) = \($0.0.rawValue)" }.joined(separator: ", ") + ".")
        out.append("Cell: outcome of the line itself, then RIGHT forms/all forms. R right, r decided right but needs a window " +
                   "these tests cannot see, W wrong, X refused, M needs model, U not reachable by the model instructions, " +
                   "N not done, . not scored (messy: the line reached no model, so the reply shape changes nothing; " +
                   "screen: the screenshot needs the running app's overlay, which a test process lacks)")
        out.append("? unknown step: the app decided a step of a kind this benchmark does not know yet; it is listed by " +
                   "its description and needs a case in the benchmark before it can be scored.")
        out.append("voice: whether the listener submits the words at the end of speech (S) or keeps them as a draft (D) " +
                   "or drops them (F), then forms submitted/all forms. Words it does not submit score N in every column.")
        let keys = Self.paths.map(\.key).filter { !skipped.contains($0) }
        func pad(_ text: String, _ width: Int) -> String {
            text.count >= width ? text : text + String(repeating: " ", count: width - text.count)
        }
        out.append(pad("id", 24) + "| " + pad("voice", 8) + keys.map { "| " + pad($0, 8) }.joined())
        for request in list.requests {
            var row = pad(request.id, 24) + "| " + pad(table[request.id]?["voice"]?.details.first ?? "", 8)
            for key in keys {
                let cell = table[request.id]?[key] ?? Cell()
                var text = cell.outcomes.map(\.letter).joined()
                if cell.forms > 0 { text += " \(cell.rightForms)/\(cell.forms)" }
                row += "| " + pad(text, 8)
            }
            out.append(row)
        }
        let voiceCells = list.requests.compactMap { table[$0.id]?["off"] }
        var lines = pad("RIGHT lines", 24) + "| " + pad("\(voiceCells.filter { $0.heard == "S" }.count)/\(voiceCells.count)", 8)
        var formsRow = pad("RIGHT forms", 24) + "| " +
            pad("\(voiceCells.reduce(0) { $0 + $1.heardForms })/\(voiceCells.reduce(0) { $0 + $1.forms })", 8)
        for key in keys {
            let cells = list.requests.compactMap { table[$0.id]?[key] }
            let scored = cells.filter { !($0.outcomes.allSatisfy { $0 == .skipped }) }
            let right = scored.filter { $0.outcomes.first == .right }.count
            let decided = scored.filter { $0.outcomes.first == .decided }.count
            lines += "| " + pad("\(right)" + (decided > 0 ? "+\(decided)r" : "") + "/\(scored.count)", 8)
            let forms = cells.reduce(0) { $0 + $1.forms }
            let rightForms = cells.reduce(0) { $0 + $1.rightForms }
            formsRow += "| " + pad(forms > 0 ? "\(rightForms)/\(forms)" : "-", 8)
        }
        out.append(lines)
        out.append(formsRow)
        for key in keys where (pathFor(key)?.shapes.count ?? 1) > 1 {
            let cells = list.requests.compactMap { table[$0.id]?[key] }
            let shapes = pathFor(key)?.shapes ?? []
            let perShape = shapes.indices.map { index in
                "\(shapes[index].rawValue) \(cells.filter { $0.outcomes.indices.contains(index) && $0.outcomes[index] == .right }.count)"
            }
            out.append("\(key) RIGHT by shape: " + perShape.joined(separator: ", "))
        }
        for key in keys {
            let seen = (contracts[key] ?? [:]).sorted { $0.key < $1.key }.map { "\($0.key) ×\($0.value)" }
            out.append("\(key) \(Int(pathSeconds[key] ?? 0)) s, model instructions seen: " + (seen.isEmpty ? "none" : seen.joined(separator: ", ")))
        }
        if !skipped.isEmpty { out.append("SKIPPED (time budget): " + skipped.joined(separator: ", ")) }
        if !truncated.isEmpty { out.append("TRUNCATED: " + truncated.joined(separator: ", ")) }
        out.append("Runs that met a review prompt before any step was reported: \(reviews)")
        for key in keys where pathFor(key)?.shapes.count == 1 {
            for outcome in [BenchOutcome.wrong, .unknown, .refused, .unreachable, .needsModel, .notDone, .decided] {
                guard let items = lists[key]?[outcome], !items.isEmpty else { continue }
                out.append("-- \(key) \(outcome.rawValue) (\(items.count))")
                out += items.map { "   " + $0 }
            }
        }
        out.append("BENCHMARK-END")
        // One unbuffered write per line, so the table reaches the test log whole and in order.
        for line in out { FileHandle.standardError.write(Data((line + "\n").utf8)) }
    }

    private func pathFor(_ key: String) -> BenchPath? {
        Self.paths.first { $0.key == key }
    }

    // MARK: Checks of the harness itself

    func testBenchmarkHarnessSeesTheAppsDecisions() async throws {
        let list = try BenchList.load()
        let ids = list.requests.map(\.id)
        XCTAssertEqual(Set(ids).count, ids.count, "Request ids repeat")
        for request in list.requests {
            if let after = request.setup.after { XCTAssertTrue(ids.contains(after), "\(request.id) follows a missing \(after)") }
            XCTAssertFalse(request.say.isEmpty, request.id)
        }

        let server = try FixtureModelServer()
        let port = try await server.start()
        defer { server.stop() }
        AppCatalog.fixedApps = Self.apps
        defer { AppCatalog.fixedApps = nil }

        // A local decision reaches the stand-in and nothing else.
        let defaults = try XCTUnwrap(UserDefaults(suiteName: "airglide.benchmark.\(UUID().uuidString)"))
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)), ruleDefaults: defaults)
        defer { session.stop() }
        let recorder = BenchRecorder()
        recorder.session = session
        recorder.state = server.state
        session.standIn = { step in recorder.answer(step) }
        session.launchSettings = Settings()
        session.submit("Open Calculator", spoken: true)
        var run = BenchRun(form: "Open Calculator")
        await settle(session, &run)
        XCTAssertEqual(recorder.effects.first?.openedApp, "Calculator")
        XCTAssertFalse(run.timedOut)

        // The fixture endpoint answers the app's own client, and its key lookup returns quickly.
        let chat = try XCTUnwrap(list.requests.first { $0.id == "capital-of-australia" })
        server.state.begin(chat, provider: .chat, shape: .ideal)
        let keyStart = ContinuousClock.now
        let settings = Self.settings(BenchPath(key: "chat.f", provider: .chat, screen: false, shapes: [.ideal], allForms: true),
                                     port: port)
        let client = try await Client.load(settings)
        let keyTime = ContinuousClock.now - keyStart
        XCTAssertLessThan(keyTime, .seconds(2), "Reading the key store took \(keyTime)")
        let answer = try await client.next(prompt: chat.say, jpeg: Data(), previous: [], history: [])
        XCTAssertEqual(answer.action, .done)
        XCTAssertTrue(answer.message?.lowercased().contains("canberra") == true, answer.message ?? "")
        XCTAssertEqual(server.state.recorded.first?.contract, .text)

        // A session run through the endpoint counts its call and scores the reply.
        recorder.effects = []
        session.stop()
        session.launchSettings = settings
        server.state.begin(chat, provider: .chat, shape: .ideal)
        session.submit(chat.say, spoken: true)
        var asked = BenchRun(form: chat.say)
        await settle(session, &asked)
        asked.reply = session.reply
        asked.calls = server.state.recorded
        asked.status = session.status
        XCTAssertEqual(Self.score(chat, asked).0, .right, Self.score(chat, asked).1 + " · " + session.status)
    }
}
