import AppKit
import XCTest
@testable import Airglide

@MainActor
private final class TestDictation: Dictation {
    var turns = 0
    var stops = 0
    var transcript: ((String, Bool) -> Void)?

    func start(onText: @escaping (String, Bool) -> Void, onLevel: @escaping (Double) -> Void,
               onError: @escaping (String) -> Void) async throws {
        turns += 1
        transcript = onText
    }

    func stop() {
        stops += 1
        transcript = nil
    }
}

final class VoiceEditing: XCTestCase {
    @MainActor
    func testTypedCorrectionSupersedesDelayedVoiceFinal() async throws {
        let mic = TestDictation()
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)), speech: mic)
        session.launchSettings = Settings()
        session.toggleMic()
        await Task.yield()
        let oldTurn = try XCTUnwrap(mic.transcript)
        oldTurn("While you're doing that, can you hear me?", false)
        session.submit("Can you hear me?")
        oldTurn("While you're doing that, can you hear me?", true)
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(session.workers.count, 1)
        XCTAssertEqual(session.reply?.text, "I can read your message")
        XCTAssertTrue(session.listening)
        session.stop()
    }

    func testSoundRulePhrasing() {
        for text in ["Remember that when I snap my fingers, exit full screen.",
                     "exit full screen on snap", "snapping = un full screen", "when I snap exit fullscreen"] {
            XCTAssertEqual(RuleCommand(text), .save(.sound(.snap), "Exit full screen"), text)
        }
        XCTAssertEqual(RuleCommand("When I clap, go full-screen"), .save(.sound(.clap), "Enter full screen"))
        XCTAssertEqual(RuleCommand("Forget the snap rule"), .forget("snap"))
        XCTAssertNil(RuleCommand("Explain how to exit full screen on snap"))
        XCTAssertEqual(RuleCommand("When I snap, open Calendar"), .save(.sound(.snap), "open Calendar"))
    }

    func testOpenEndedRules() {
        XCTAssertEqual(RuleCommand("When I say “start my day”, summarize my meetings and deadlines"),
                       .save(.phrase("start my day"), "summarize my meetings and deadlines"))
        XCTAssertEqual(RuleCommand("When I type lunch then write a note saying LUNCH at 2:30"),
                       .save(.phrase("lunch"), "write a note saying LUNCH at 2:30"))
        XCTAssertEqual(RuleCommand("Whenever I switch to TextEdit, make it bigger"),
                       .save(.application("TextEdit"), "make it bigger"))
        XCTAssertEqual(RuleCommand("Remember that I prefer examples in Swift"),
                       .save(.instruction, "I prefer examples in Swift"))
        XCTAssertEqual(RuleCommand("When I ask for a recipe, use grams"),
                       .save(.instruction, "When I ask for a recipe, use grams"))
        XCTAssertEqual(RuleCommand("Rule: When reviewing code, start with the most important bug"),
                       .save(.instruction, "When reviewing code, start with the most important bug"))
        XCTAssertEqual(RuleCommand("Rule: my shortcut = show it on the other screen"),
                       .save(.phrase("my shortcut"), "show it on the other screen"))
        XCTAssertNil(RuleCommand("What happens when I say hello, is it saved?"))
        XCTAssertNil(RuleCommand("2 + 2 = 4"))
    }

    @MainActor
    func testGeneralRulesAcrossWorkersAndRelaunch() throws {
        let suite = UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        defaults.set("Dismiss reply", forKey: SoundCue.snap.legacyKey)
        let display = Desktop(screen: try XCTUnwrap(NSScreen.main))
        let first = Session(desktop: display, speech: TestDictation(), ruleDefaults: defaults)
        first.submit("Remember that I prefer French")
        first.submit("Always use metric units")
        first.submit("When I say check in, open Calendar")
        first.submit("When I say CHECK IN, Can you hear me?")
        first.submit("When I open Notes, make it bigger")
        XCTAssertEqual(first.rules.count, 5)
        let next = Session(desktop: display, speech: TestDictation(), ruleDefaults: defaults)
        XCTAssertEqual(next.rules, first.rules)
        next.submit("Check in!", spoken: true)
        XCTAssertEqual(next.reply?.text, "Yes, I can hear you")
        next.activatedApp("Notes", bundle: nil)
        XCTAssertEqual(next.reply?.style.scale, 1.5)
        var paused = next.rules[1]
        paused.enabled = false
        next.saveRule(paused)
        let request = Rule.modelRequest("Plan a trip", rules: next.rules)
        XCTAssertTrue(request.contains("Always use metric units"))
        XCTAssertTrue(request.hasSuffix("Plan a trip"))
        XCTAssertFalse(request.contains("French"))
        XCTAssertFalse(request.contains("Can you hear me"))
        next.submit("Forget the check in rule")
        XCTAssertEqual(Rule.load(defaults).count, 4)
        XCTAssertEqual(Rule.load(defaults).first?.trigger, .sound(.snap))
        XCTAssertFalse(Rule.load(defaults)[1].enabled)
        next.submit("When I say loop, loop")
        next.launchSettings = Settings()
        next.submit("loop", spoken: true)
        XCTAssertTrue(next.status.contains("Choose a model"))
    }

    @MainActor
    func testSoundRulesAcrossSessions() async throws {
        let suite = UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let display = Desktop(screen: try XCTUnwrap(NSScreen.main))
        let first = Session(desktop: display, speech: TestDictation(), ruleDefaults: defaults)
        first.submit("When I snap, exit full screen")
        first.submit("Dismiss the reply when I clap", spoken: true)
        XCTAssertTrue(first.workers.isEmpty)
        let next = Session(desktop: display, speech: TestDictation(), ruleDefaults: defaults)
        XCTAssertEqual(next.rules.map(\.summary), ["Exit full screen on snap", "Dismiss reply on clap"])
        next.submit("Can you hear me?")
        next.heardSound(.clap)
        XCTAssertNotNil(next.reply)
        next.toggleMic()
        next.heardSound(.clap)
        XCTAssertNil(next.reply)
        next.submit("When I snap, stop listening")
        next.heardSound(.snap)
        XCTAssertFalse(next.listening)
        next.submit("Forget my snap rule")
        let last = Session(desktop: display, speech: TestDictation(), ruleDefaults: defaults)
        XCTAssertEqual(last.rules.map(\.summary), ["Dismiss reply on clap"])
    }

    func testSoundDebounce() {
        var gate = SoundGate()
        XCTAssertFalse(gate.accept(.snap, confidence: 0.49, at: 0.0))
        XCTAssertFalse(gate.accept(.snap, confidence: 0.99, at: 0.1))
        XCTAssertTrue(gate.accept(.snap, confidence: 0.99, at: 0.2))
        XCTAssertFalse(gate.accept(.snap, confidence: 0.98, at: 0.3))
        XCTAssertFalse(gate.accept(.snap, confidence: 0.98, at: 1.4))
        XCTAssertFalse(gate.accept(.snap, confidence: 0.999, at: 1.5))
        XCTAssertTrue(gate.accept(.snap, confidence: 0.999, at: 1.6))
        XCTAssertFalse(gate.accept(.clap, confidence: 0.96, at: 3.0))
        XCTAssertTrue(gate.accept(.clap, confidence: 0.97, at: 3.1))
    }

    @MainActor
    func testWaitingAcrossIdleAndParallelRequests() async throws {
        let mic = TestDictation()
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)), speech: mic)
        session.launchSettings = Settings()
        session.toggleMic()
        // A recognizer final starts a new task; each request runs once its words settle.
        for (text, requests) in [("", 0), ("Can you hear me?", 1), ("Meanwhile, can you hear me?", 2)] {
            let ready = ContinuousClock.now + .seconds(2)
            while mic.turns == 0 && ContinuousClock.now < ready {
                try await Task.sleep(for: .milliseconds(5))
            }
            let turns = mic.turns
            mic.transcript?(text, true)
            let deadline = ContinuousClock.now + .seconds(3)
            while (session.workers.count < requests || mic.turns <= turns) && ContinuousClock.now < deadline {
                try await Task.sleep(for: .milliseconds(5))
            }
            try await Task.sleep(for: .milliseconds(50))
            XCTAssertEqual(session.workers.count, requests)
            XCTAssertTrue(session.listening)
            XCTAssertEqual(mic.stops, 0)
        }
        mic.transcript?("stop listening", true)
        await Task.yield()
        XCTAssertFalse(session.listening)
        XCTAssertEqual(mic.stops, 1)
        XCTAssertEqual(session.workers.count, 2)
        XCTAssertTrue(session.workers.allSatisfy { $0.result?.text == "Yes, I can hear you" })
    }

    @MainActor
    func testStopCancelsIdleRenewal() async throws {
        let mic = TestDictation()
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)), speech: mic)
        session.toggleMic()
        await Task.yield()
        let transcript = try XCTUnwrap(mic.transcript)
        transcript("", true)
        session.toggleMic()
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(mic.turns, 1)
        XCTAssertFalse(session.listening)
    }

    func testRelativeEditsRespectContextAndBounds() throws {
        var state = MovieState()
        XCTAssertNil(MovieEdit.parse("Go ten more.", last: nil))
        for words in ["Zoom in a little.", "Go 10 more."] {
            let edit = try XCTUnwrap(MovieEdit.parse(words, last: state.last))
            _ = try state.apply(edit, duration: 11)
        }
        XCTAssertEqual(state.zoom, 125)
        XCTAssertThrowsError(try state.apply(.adjust(.zoom, 500, relative: true), duration: 11))
        XCTAssertEqual(state.zoom, 125)
        XCTAssertEqual(MovieEdit.parse("Actually, go back.", last: state.last), .undo)
        XCTAssertNil(MovieEdit.parse("Don't raise the volume by two.", last: state.last))
    }

    func testSeekAndTrim() throws {
        var state = MovieState()
        let edit = try XCTUnwrap(MovieEdit.parse("Put the playhead at 1 minute and 40 seconds.", last: nil))
        _ = try state.apply(edit, duration: 120)
        _ = try state.apply(.cut, duration: 120)
        XCTAssertEqual(state.start, 100)
        XCTAssertThrowsError(try state.apply(.seek(99), duration: 120))
        XCTAssertThrowsError(try state.apply(.seek(120), duration: 120))
    }

    func testUtteranceUsesSilenceAndResets() {
        var detector = Utterance()
        let chunk = [Float](repeating: 0.08, count: 1600)
        // Half a second of quiet inside a sentence does not end it.
        for level in [0.0, 0.8, 0.8, 0, 0, 0, 0, 0, 0.9, 0, 0, 0, 0, 0, 0] {
            XCTAssertNil(detector.append(chunk, rate: 16000, level: level))
        }
        let ended = (0..<3).compactMap { _ in detector.append(chunk, rate: 16000, level: 0) }
        XCTAssertEqual(ended.count, 1)
        XCTAssertNil(detector.append(chunk, rate: 16000, level: 0))
    }

    func testDirectRoutingIsConservative() {
        XCTAssertEqual(MacCommand.direct("Calculate 84*36")?.text, "84*36")
        XCTAssertEqual(MacCommand.direct("Show my files in Finder.")?.action, .reveal)
        XCTAssertEqual(MacCommand.direct("Make it a donut chart")?.action, .donut)
        XCTAssertNil(MacCommand.direct("Make it a donut chart with updated numbers"))
    }

    func testChartChangesAskForThePieOrDonutNamed() {
        // Speech writes pie as "pi" and donut as "doughnut", and a pie or donut is often named without the word chart.
        for spoken in ["Make it a pie chart", "make it a pie chart.", "Make it a pi chart.", "make it a pie", "Make it a pie-chart",
                       "Change it to a pie chart", "Turn it into a pie chart", "Make it a pie chart instead", "make it a pie graph"] {
            XCTAssertEqual(MacCommand.direct(spoken)?.action, .pie, spoken)
        }
        for spoken in ["Make it a donut chart", "Make it a donut.", "Make it a doughnut chart", "make it a doughnut",
                       "Change it to a donut chart", "Change it back to a donut chart"] {
            XCTAssertEqual(MacCommand.direct(spoken)?.action, .donut, spoken)
        }
        for spoken in ["Make it a bar chart", "Change it to a bar chart", "Change it back to a bar chart.", "Back to a bar chart",
                       "Make it a bar graph again"] {
            XCTAssertEqual(MacCommand.direct(spoken)?.action, .bar, spoken)
        }
        for other in ["Make it a pi", "Make it a bar", "Make it a pie chart with updated numbers", "Pie chart", "a pie",
                      "Make it a pie chart and a donut", "Make it a line chart"] {
            XCTAssertNil(MacCommand.direct(other), other)
        }
    }
}
