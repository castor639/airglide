import AppKit
import Combine
import XCTest
@testable import Airglide

/// A microphone that plays a script: partial transcripts and input levels, in real time.
@MainActor
private final class ScriptedMic: Dictation {
    var turns = 0
    private var text: ((String, Bool) -> Void)?
    private var level: ((Double) -> Void)?

    func start(onText: @escaping (String, Bool) -> Void, onLevel: @escaping (Double) -> Void,
               onError: @escaping (String) -> Void) async throws {
        turns += 1
        text = onText
        level = onLevel
    }

    func stop() {
        text = nil
        level = nil
    }

    func partial(_ words: String) {
        text?(words, false)
    }

    func final(_ words: String) {
        text?(words, true)
    }

    /// Feeds the input level every 20 ms, as the audio tap does.
    func sound(_ value: Double, for duration: Duration) async throws {
        let end = ContinuousClock.now + duration
        while ContinuousClock.now < end {
            level?(value)
            try await Task.sleep(for: .milliseconds(20))
        }
    }
}

/// Counts reads of app folders that hold no apps.
private final class FolderReads: @unchecked Sendable {
    private let lock = NSLock()
    private var scanned = 0
    private var stamped = 0

    var scans: Int {
        lock.lock()
        defer { lock.unlock() }
        return scanned
    }

    var stamps: Int {
        lock.lock()
        defer { lock.unlock() }
        return stamped
    }

    var folders: AppFolders {
        AppFolders(scan: { [self] in
            lock.lock()
            defer { lock.unlock() }
            scanned += 1
            return AppFolders.Scan(apps: [], stamp: [:])
        }, stamp: { [self] _ in
            lock.lock()
            defer { lock.unlock() }
            stamped += 1
            return [:]
        })
    }
}

@MainActor
final class ListeningTests: XCTestCase {
    private var statuses: [String] = []
    private var watching: AnyCancellable?

    private func listen() async throws -> (Session, ScriptedMic) {
        let mic = ScriptedMic()
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)), speech: mic)
        session.launchSettings = Settings()
        statuses = []
        watching = session.$status.sink { [weak self] in self?.statuses.append($0) }
        session.toggleMic()
        let deadline = ContinuousClock.now + .seconds(2)
        while mic.turns == 0 && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        XCTAssertEqual(mic.turns, 1)
        return (session, mic)
    }

    /// A fragment sent as a command has no answer in the offline preview and asks for a model.
    private var fragments: [String] { statuses.filter { $0.hasPrefix("Choose a model") } }

    private func waitFor(_ seconds: Double, until done: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(seconds)
        while !done() && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(10))
        }
    }

    func testQuietMicrophoneHearsTheWholeSentence() async throws {
        let (session, mic) = try await listen()
        // The level never reaches 0.08: a quiet microphone or low input gain.
        try await mic.sound(0.004, for: .milliseconds(300))
        for words in ["Can", "Can you", "Can you hear", "Can you hear me?"] {
            mic.partial(words)
            try await mic.sound(0.03, for: .milliseconds(300))
        }
        try await mic.sound(0.004, for: .seconds(2))

        XCTAssertEqual(fragments, [])
        XCTAssertEqual(mic.turns, 2, "One sentence is one command and one new turn.")
        XCTAssertEqual(session.workers.count, 1)
        XCTAssertEqual(session.reply?.text, "Yes, I can hear you")
        XCTAssertTrue(session.listening)
        session.stop()
    }

    func testShortPauseDoesNotSplitTheSentence() async throws {
        let (session, mic) = try await listen()
        try await mic.sound(0.01, for: .milliseconds(200))
        mic.partial("Can you")
        try await mic.sound(0.4, for: .milliseconds(300))
        // A breath in the middle of the sentence.
        try await mic.sound(0.01, for: .milliseconds(500))
        mic.partial("Can you hear me?")
        try await mic.sound(0.4, for: .milliseconds(300))
        try await mic.sound(0.01, for: .seconds(2))

        XCTAssertEqual(fragments, [])
        XCTAssertEqual(mic.turns, 2, "One sentence is one command and one new turn.")
        XCTAssertEqual(session.workers.count, 1)
        XCTAssertEqual(session.reply?.text, "Yes, I can hear you")
        session.stop()
    }

    func testLongPauseSeparatesTwoCommands() async throws {
        let (session, mic) = try await listen()
        try await mic.sound(0.01, for: .milliseconds(200))
        mic.partial("Can you hear")
        try await mic.sound(0.4, for: .milliseconds(300))
        mic.partial("Can you hear me?")
        try await mic.sound(0.4, for: .milliseconds(200))
        try await mic.sound(0.01, for: .milliseconds(1800))
        mic.partial("Meanwhile, can you")
        try await mic.sound(0.4, for: .milliseconds(300))
        mic.partial("Meanwhile, can you hear me?")
        try await mic.sound(0.4, for: .milliseconds(200))
        try await mic.sound(0.01, for: .seconds(2))

        XCTAssertEqual(fragments, [])
        XCTAssertEqual(mic.turns, 3, "Two sentences are two commands.")
        XCTAssertEqual(session.workers.count, 2)
        XCTAssertTrue(session.workers.allSatisfy { $0.result?.text == "Yes, I can hear you" })
        session.stop()
    }

    func testTypedCorrectionWinsOverPendingSentence() async throws {
        let (session, mic) = try await listen()
        mic.partial("While you're doing that, can you")
        try await mic.sound(0.4, for: .milliseconds(100))
        session.submit("Can you hear me?")
        try await mic.sound(0.01, for: .seconds(2))

        XCTAssertEqual(fragments, [])
        XCTAssertEqual(session.workers.count, 1)
        XCTAssertEqual(session.reply?.text, "I can read your message")
        XCTAssertTrue(session.listening)
        session.stop()
    }

    func testRecognizerFinalDoesNotEndTheRequest() async throws {
        let (session, mic) = try await listen()
        mic.final("Can you")
        try await mic.sound(0.004, for: .seconds(2))
        XCTAssertEqual(session.workers.count, 0, "Unfinished words never run on their own.")
        XCTAssertEqual(mic.turns, 2, "A final starts a new recognition task and listening goes on.")
        mic.partial("hear me?")
        try await mic.sound(0.004, for: .seconds(2))

        XCTAssertEqual(fragments, [])
        XCTAssertEqual(session.workers.count, 1)
        XCTAssertEqual(session.reply?.text, "Yes, I can hear you")
        session.stop()
    }

    func testFillerIsDroppedSilently() async throws {
        let (session, mic) = try await listen()
        mic.partial("Um")
        try await mic.sound(0.004, for: .seconds(2))

        XCTAssertEqual(fragments, [])
        XCTAssertEqual(session.workers.count, 0)
        XCTAssertEqual(session.status, "")
        XCTAssertEqual(session.draft, "")
        XCTAssertTrue(session.listening)
        session.stop()
    }

    func testUnfinishedRequestMovesToTheDraftAndTheNextRequestRunsOnItsOwn() async throws {
        let (session, mic) = try await listen()
        session.listeningTiming.hold = .seconds(2)
        mic.partial("Can you")
        try await mic.sound(0.004, for: .milliseconds(1200))
        XCTAssertEqual(session.draft, "", "The hold has not passed yet.")
        XCTAssertEqual(session.status, "Waiting for the rest · Can you", "Words held for the rest say so.")
        try await waitFor(4) { !session.draft.isEmpty }

        XCTAssertEqual(session.draft, "Can you")
        // The kept words show in the caption, since the command field is hidden while the bar is folded.
        XCTAssertEqual(session.status, "Kept in the command field · Can you")
        XCTAssertEqual(session.workers.count, 0)
        XCTAssertTrue(session.listening)

        // The same recognition task goes on, its transcript still starting with the drafted words: only the new
        // words run, and the draft stays in the field as it was.
        mic.partial("Can you can you hear me?")
        try await waitFor(2) { session.reply != nil }
        XCTAssertEqual(fragments, [])
        XCTAssertEqual(session.reply?.text, "Yes, I can hear you")
        XCTAssertEqual(session.lastHeard, "can you hear me?")
        XCTAssertEqual(session.draft, "Can you")
        session.stop()
    }

    func testDraftIsNeverJoinedToTheNextSpokenCommand() async throws {
        let (session, mic) = try await listen()
        session.listeningTiming.hold = .seconds(2)
        mic.partial("Open notes and")
        try await waitFor(4) { !session.draft.isEmpty }
        XCTAssertEqual(session.status, "Kept in the command field · Open notes and")
        // A new recognition task hears the next request from its first word.
        mic.final("")
        try await mic.sound(0.004, for: .milliseconds(300))
        mic.partial("Can you hear me?")
        try await waitFor(2) { session.reply != nil }
        XCTAssertEqual(session.reply?.text, "Yes, I can hear you")
        XCTAssertEqual(session.lastHeard, "Can you hear me?", "What was heard is what ran.")
        XCTAssertEqual(session.draft, "Open notes and", "The draft stays in the field untouched.")
        XCTAssertEqual(fragments, [])
        session.stop()
    }

    func testTypedTextIsNeverJoinedToASpokenCommandOrReplacedByADraft() async throws {
        let (session, mic) = try await listen()
        session.listeningTiming.hold = .seconds(2)
        session.draft = "remind me about the"
        mic.partial("Can you hear me?")
        try await waitFor(2) { session.reply != nil }
        XCTAssertEqual(session.reply?.text, "Yes, I can hear you")
        XCTAssertEqual(session.lastHeard, "Can you hear me?")
        XCTAssertEqual(session.draft, "remind me about the")

        // Unfinished words do not take the place of the typing either; the caption keeps them.
        try await mic.sound(0.004, for: .milliseconds(1500))
        mic.partial("Open notes and")
        try await waitFor(4) { session.status.hasPrefix("Not run") }
        XCTAssertEqual(session.status, "Not run · Open notes and")
        XCTAssertEqual(session.draft, "remind me about the")
        XCTAssertEqual(session.workers.count, 1)
        session.stop()
    }

    func testHeldWordsJoinTheRestSaidWithinTheHold() async throws {
        let (session, mic) = try await listen()
        mic.partial("Can you")
        try await mic.sound(0.004, for: .milliseconds(1500))
        XCTAssertEqual(session.status, "Waiting for the rest · Can you")
        mic.partial("Can you hear me?")
        try await waitFor(2) { session.reply != nil }
        XCTAssertEqual(session.reply?.text, "Yes, I can hear you")
        XCTAssertEqual(session.lastHeard, "Can you hear me?")
        XCTAssertEqual(session.draft, "")
        session.stop()
    }

    func testStopListeningActsAtOnce() async throws {
        let (session, mic) = try await listen()
        mic.partial("Stop listening")
        XCTAssertFalse(session.listening)
        XCTAssertEqual(session.workers.count, 0)
        session.stop()
    }

    func testCompleteCommandRunsAfterThePause() async throws {
        let (session, mic) = try await listen()
        // With the command pause off, as with --command-pause-ms at the pause, every request waits the pause.
        session.listeningTiming.commandPause = nil
        mic.partial("Can you hear me?")
        try await mic.sound(0.004, for: .milliseconds(500))
        XCTAssertEqual(session.workers.count, 0, "The words are judged only after the pause.")
        try await waitFor(2) { session.reply != nil }
        XCTAssertEqual(session.workers.count, 1)
        XCTAssertEqual(session.reply?.text, "Yes, I can hear you")
        session.stop()
    }

    func testPleaseAfterACommandRunsTheCommandAfterThePause() async throws {
        let (session, mic) = try await listen()
        mic.partial("Can you hear me, please?")
        try await mic.sound(0.004, for: .milliseconds(500))
        XCTAssertEqual(session.workers.count, 0, "The words are judged only after the pause.")
        try await waitFor(2) { session.reply != nil }

        XCTAssertEqual(fragments, [])
        XCTAssertEqual(session.reply?.text, "Yes, I can hear you")
        XCTAssertEqual(session.draft, "")
        XCTAssertFalse(statuses.contains { $0.hasPrefix("Waiting for the rest") || $0.hasPrefix("Kept in the command field") })
        session.stop()
    }

    func testPleaseAfterALeadInStillWaitsForTheRest() async throws {
        let (session, mic) = try await listen()
        mic.partial("Can you please")
        try await mic.sound(0.004, for: .seconds(2))
        XCTAssertEqual(session.workers.count, 0, "A lead-in never runs, however polite.")
        XCTAssertEqual(session.status, "Waiting for the rest · Can you please")
        XCTAssertEqual(session.draft, "")

        mic.partial("Can you hear me, please?")
        try await waitFor(2) { session.reply != nil }
        XCTAssertEqual(fragments, [])
        XCTAssertEqual(session.workers.count, 1)
        XCTAssertEqual(session.reply?.text, "Yes, I can hear you")
        session.stop()
    }

    /// The badge the selected assistant shows now.
    private func badge(_ session: Session) -> StatusPresentation {
        StatusPresentation.resolve(workerTitle: session.current.title, workerProgress: session.current.progress,
                                   workerRunning: session.current.running, workerError: session.current.error,
                                   sessionStatus: session.status, selected: true, team: false, folded: session.compact,
                                   pending: nil, listening: session.listening, speaking: false, synthesizing: false,
                                   previewing: false, heard: session.lastHeard)
    }

    func testWordsShowWhileAReplyIsOnScreenAndTheHeardWordsStayWithIt() async throws {
        let (session, mic) = try await listen()
        mic.partial("Can you hear me?")
        XCTAssertEqual(session.status, "Can you hear me?")
        try await waitFor(2) { session.reply != nil }
        XCTAssertEqual(session.reply?.text, "Yes, I can hear you")
        try await mic.sound(0.004, for: .milliseconds(1500))
        XCTAssertEqual(session.lastHeard, "Can you hear me?", "What was heard stays with the reply.")
        XCTAssertEqual(badge(session).caption, "Listening")
        XCTAssertEqual(badge(session).heard, "Heard · Can you hear me?")
        XCTAssertTrue(badge(session).showBadge)

        // The next words show at once, above the reply that is still on screen.
        mic.partial("Meanwhile, can you")
        XCTAssertEqual(session.status, "Meanwhile, can you")
        XCTAssertEqual(session.reply?.text, "Yes, I can hear you")
        XCTAssertEqual(session.lastHeard, "", "New words take the place of the last request's.")
        XCTAssertNil(badge(session).heard)
        session.stop()
        XCTAssertEqual(session.lastHeard, "")
    }

    func testHeardWordsAreShownAsSpokenWhenTheCommandLeavesSomeOut() async throws {
        let (session, mic) = try await listen()
        mic.partial("Can you hear me, please?")
        try await waitFor(2) { session.reply != nil }
        XCTAssertEqual(session.reply?.text, "Yes, I can hear you")
        XCTAssertEqual(session.lastHeard, "Can you hear me, please?")
        XCTAssertEqual(badge(session).heard, "Heard · Can you hear me, please?")
        session.stop()
    }

    func testHeardWordsStayWithTheAnswerThatAsksForSomething() async throws {
        let (session, mic) = try await listen()
        mic.partial("What is the tallest mountain in Europe?")
        try await waitFor(3) { !fragments.isEmpty }
        XCTAssertEqual(session.status, "Choose a model in Settings to continue.")
        XCTAssertEqual(session.lastHeard, "What is the tallest mountain in Europe?")
        XCTAssertEqual(badge(session).caption, "Choose a model in Settings to continue.")
        XCTAssertEqual(badge(session).heard, "Heard · What is the tallest mountain in Europe?")
        // A typed request is shown as typed, so the spoken words go.
        session.submit("Can you hear me?")
        XCTAssertEqual(session.lastHeard, "")
        session.stop()
    }

    func testDroppedFillerClearsItsWords() async throws {
        let (session, mic) = try await listen()
        mic.partial("Um")
        XCTAssertEqual(session.status, "Um")
        try await mic.sound(0.004, for: .seconds(2))
        XCTAssertEqual(session.status, "")
        XCTAssertEqual(session.lastHeard, "")
        session.stop()
    }

    func testSpokenRequestThatNamesNoAppReadsNoAppFolders() async throws {
        let reads = FolderReads()
        AppCatalog.invalidateCache()
        AppCatalog.folders = reads.folders
        defer {
            AppCatalog.folders = .disk
            AppCatalog.invalidateCache()
        }
        let (session, mic) = try await listen()
        // Listening started one read of the installed apps, off the main actor.
        await AppCatalog.refreshed()
        XCTAssertEqual(reads.scans, 1)
        mic.partial("What is the tallest mountain in Europe?")
        try await waitFor(3) { !fragments.isEmpty }
        XCTAssertEqual(fragments, ["Choose a model in Settings to continue."])
        XCTAssertEqual(reads.scans, 1, "Neither the judgement nor the request reads the app folders.")
        XCTAssertEqual(reads.stamps, 0)
        session.stop()
    }

    func testShortRequestRunsAtThePause() async throws {
        let (session, mic) = try await listen()
        mic.partial("Format see.")
        try await mic.sound(0.004, for: .milliseconds(500))
        XCTAssertEqual(fragments, [], "The words are judged only after the pause.")
        try await waitFor(2) { !fragments.isEmpty }
        XCTAssertEqual(fragments, ["Choose a model in Settings to continue."])
        XCTAssertEqual(session.lastHeard, "Format see.")
        XCTAssertEqual(session.draft, "")
        XCTAssertFalse(statuses.contains { $0.hasPrefix("Waiting for the rest") })
        session.stop()
    }

    func testSmallTalkAloneWaitsAndRunsNothing() async throws {
        let (session, mic) = try await listen()
        mic.partial("Thank you.")
        try await mic.sound(0.004, for: .seconds(2))
        XCTAssertEqual(fragments, [])
        XCTAssertEqual(session.workers.count, 0)
        XCTAssertEqual(session.status, "Waiting for the rest · Thank you.")
        session.stop()
    }

    func testHeldSmallTalkDoesNotSpoilTheHearingCheck() async throws {
        let (session, mic) = try await listen()
        mic.partial("Yes.")
        try await mic.sound(0.004, for: .milliseconds(1500))
        XCTAssertEqual(session.status, "Waiting for the rest · Yes.")
        // The recognizer's transcript goes on with the waiting words.
        mic.partial("Yes. Can you hear me?")
        try await waitFor(2) { session.reply != nil }
        XCTAssertEqual(session.reply?.text, "Yes, I can hear you")
        XCTAssertEqual(fragments, [])
        XCTAssertEqual(session.draft, "")
        XCTAssertEqual(session.lastHeard, "Yes. Can you hear me?")
        session.stop()
    }

    func testTypingAndClickingWaitForTheRestAfterAConnective() async throws {
        let (session, mic) = try await listen()
        mic.partial("Type hello and")
        try await mic.sound(0.004, for: .milliseconds(1500))
        XCTAssertEqual(session.status, "Waiting for the rest · Type hello and")
        XCTAssertEqual(session.workers.count, 0)
        XCTAssertNil(session.pending)
        session.stop()

        let (other, voice) = try await listen()
        voice.partial("Click Save then")
        try await voice.sound(0.004, for: .milliseconds(1500))
        XCTAssertEqual(other.status, "Waiting for the rest · Click Save then")
        XCTAssertEqual(other.workers.count, 0)
        other.stop()
    }

    func testNegationBeforeAPauseKeepsTheCommandAfterItFromRunning() async throws {
        for (first, whole) in [("No, not", "No, not the next tab")] {
            let (session, mic) = try await listen()
            mic.partial(first)
            try await mic.sound(0.004, for: .milliseconds(1200))
            XCTAssertEqual(session.status, "Waiting for the rest · " + first)
            mic.partial(whole)
            try await waitFor(2) { !fragments.isEmpty }
            // With no model chosen the whole phrase gets the plain answer, and no key is pressed or asked about.
            XCTAssertEqual(fragments, ["Choose a model in Settings to continue."], whole)
            XCTAssertEqual(session.lastHeard, whole)
            XCTAssertNil(session.pending, whole)
            session.stop()
        }
    }

    /// "Wait" on its own is a stop word: it halts desktop work at once and is never held to be joined to later words.
    func testWaitAloneStopsAtOnce() async throws {
        let (session, mic) = try await listen()
        mic.partial("Wait.")
        try await mic.sound(0.004, for: .milliseconds(1200))
        XCTAssertEqual(session.status, "Stopped desktop work. Send a new request to continue.")
        XCTAssertNil(session.pending)
        session.stop()
    }

    func testStopListeningAfterWordsThatWaitActsAtOnce() async throws {
        let (session, mic) = try await listen()
        mic.partial("Open notes and")
        try await mic.sound(0.004, for: .milliseconds(1200))
        XCTAssertEqual(session.status, "Waiting for the rest · Open notes and")
        mic.partial("Open notes and stop listening")
        XCTAssertFalse(session.listening)
        XCTAssertEqual(session.workers.count, 0)
        session.stop()
    }

    func testHearingCheckRunsAtTheCommandPause() async throws {
        let (session, mic) = try await listen()
        mic.partial("Can you hear me?")
        try await mic.sound(0.004, for: .milliseconds(250))
        XCTAssertNil(session.reply, "Not before the command pause.")
        try await mic.sound(0.004, for: .milliseconds(400))
        XCTAssertEqual(session.reply?.text, "Yes, I can hear you", "Within 0.65 s: the command pause, not the pause.")
        session.stop()
    }

    func testWhatRunsAfterTheCommandPause() throws {
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)))
        defer { session.stop() }
        for words in ["Scroll down.", "scroll up", "page down", "new tab", "open a new tab", "next tab", "go back",
                      "zoom in", "select all", "copy that", "undo that", "reload the page", "press escape",
                      "Can you hear me?", "show my files", "make it a pie chart", "Make it a bar chart.", "check my setup",
                      "scroll down please", "chart the selected table", "Chart selected table.", "use selected contacts",
                      "emergency stop", "Listen in English.", "go ahead and take control"] {
            XCTAssertTrue(session.endsAsSaid(words), words)
        }
        // A longer request can begin with each of these, so they keep the pause: "open calculator and add 2 and 2",
        // "switch to Safari and open a new tab", "press seven eight nine", "close this tab in Chrome",
        // "draw a clock with fine ticks", "set the clock to 10 10", "stop all tasks", "hang up and end the call",
        // "read that aloud" with the comments, "pause for a second", and task questions said many ways.
        for words in ["Open calculator.", "Switch to Safari.", "Press seven.", "Close this tab.", "draw a clock",
                      "set the clock to ten", "stop all", "hang up", "read that aloud", "pause", "what are you working on"] {
            XCTAssertFalse(session.endsAsSaid(words), words)
        }
        for words in ["copy", "undo", "paste it here", "cut that", "close this tab", "close the window", "quit the app",
                      "save the file", "press return", "press enter", "press tab", "press delete", "open calculator",
                      "switch to Safari", "type hello", "click Save", "press 7 8 9", "what is 2 plus 2", "go back one page",
                      "make a bar chart of 4 8 and 15", "stop", "what's missing", "write a note saying hello",
                      "make it bigger", "scroll down and"] {
            XCTAssertFalse(session.endsAsSaid(words), words)
        }
    }

    func testFinalWithTheSameWordsDoesNotRestartThePause() async throws {
        let (session, mic) = try await listen()
        session.listeningTiming.commandPause = nil
        mic.partial("Can you hear me?")
        try await mic.sound(0.004, for: .milliseconds(500))
        mic.final("Can you hear me?")
        try await mic.sound(0.004, for: .milliseconds(600))
        // Due 0.8 s after the words, not 0.8 s after the final.
        XCTAssertEqual(session.reply?.text, "Yes, I can hear you")
        XCTAssertEqual(fragments, [])
        session.stop()
    }
}

/// Plays levels and partial transcripts on a simulated clock, 20 ms at a time.
private struct Timeline {
    var endpoint = VoiceEndpoint()
    var room = SoundFloor()
    var commands: [String] = []
    var drafts: [String] = []
    var drops = 0
    /// When each command was submitted, measured from the start.
    var submittedAt: [Duration] = []
    var loudest = 0.0
    let start = ContinuousClock.now
    var now: ContinuousClock.Instant
    /// Short commands the session recognizes on their own.
    var known: Set<String> = ["open notes", "make it bigger", "write hello", "stop listening"]
    /// Built-in commands complete as said, which run after the command pause.
    var quick: Set<String> = []

    init() {
        now = start
    }

    var elapsed: Duration { now - start }

    mutating func partial(_ words: String, final: Bool = false) {
        let quick = self.quick
        endpoint.hear(words, at: now, final: final,
                      endsAsSaid: { quick.contains(TaskCompleteness.words($0).joined(separator: " ")) })
    }

    mutating func sound(_ level: Double, for milliseconds: Int) {
        loudest = max(loudest, level)
        let names = self.known
        for _ in 0..<(milliseconds / 20) {
            now += .milliseconds(20)
            if room.hears(level, after: 0.02) { endpoint.heardSound(at: now) }
            let outcome = endpoint.settle(at: now) { names.contains(TaskCompleteness.words($0).joined(separator: " ")) }
            switch outcome {
            case .submit(let words)?:
                commands.append(words)
                submittedAt.append(elapsed)
            case .drop?: drops += 1
            case .draft(let words)?: drafts.append(words)
            case nil: break
            }
        }
    }

    mutating func silence(for milliseconds: Int) {
        sound(0.004, for: milliseconds)
    }
}

final class VoiceEndpointTests: XCTestCase {
    private let sentence = ["open", "open the", "open the notes app", "open the notes app and write hello"]

    func testQuietMicrophoneGivesOneWholeCommand() {
        var line = Timeline()
        line.silence(for: 300)
        for words in sentence {
            line.partial(words)
            line.sound(0.03, for: 300)
        }
        line.silence(for: 2000)
        XCTAssertLessThan(line.loudest, 0.08)
        XCTAssertEqual(line.commands, ["open the notes app and write hello"])
    }

    func testQuietMicrophoneWaitsForASlowRecognizer() {
        var line = Timeline()
        line.silence(for: 300)
        for words in sentence {
            line.partial(words)
            // The speaker keeps talking while the next partial is 1.2 seconds away.
            line.sound(0.03, for: 1200)
        }
        line.silence(for: 2000)
        XCTAssertLessThan(line.loudest, 0.08)
        XCTAssertEqual(line.commands, ["open the notes app and write hello"])
    }

    func testShortPauseKeepsOneCommand() {
        var line = Timeline()
        line.sound(0.01, for: 200)
        line.partial("open the notes app")
        line.sound(0.4, for: 300)
        line.sound(0.01, for: 500)
        line.partial("open the notes app and write hello")
        line.sound(0.4, for: 300)
        line.sound(0.01, for: 2000)
        XCTAssertEqual(line.commands, ["open the notes app and write hello"])
    }

    func testLongPauseAfterACompleteRequestGivesTwoCommands() {
        var line = Timeline()
        line.sound(0.01, for: 200)
        line.partial("open the notes app")
        line.sound(0.4, for: 400)
        line.sound(0.01, for: 1500)
        line.partial("write hello")
        line.sound(0.4, for: 400)
        line.sound(0.01, for: 2000)
        XCTAssertEqual(line.commands, ["open the notes app", "write hello"])
    }

    func testLeadInWaitsThroughALongSilence() {
        var line = Timeline()
        line.partial("can you")
        line.silence(for: 3000)
        XCTAssertEqual(line.commands, [])
        XCTAssertEqual(line.drafts, [])
        line.partial("open notes")
        line.silence(for: 2000)
        XCTAssertEqual(line.commands, ["can you open notes"])
    }

    func testLeadInWaitsForAGrowingTranscript() {
        var line = Timeline()
        line.partial("can you")
        line.silence(for: 3000)
        line.partial("can you open notes")
        line.silence(for: 2000)
        XCTAssertEqual(line.commands, ["can you open notes"])
    }

    func testOpenEndingWaitsForTheRest() {
        var line = Timeline()
        line.partial("open notes and")
        line.silence(for: 2000)
        XCTAssertEqual(line.commands, [])
        line.partial("write hello")
        line.silence(for: 2000)
        XCTAssertEqual(line.commands, ["open notes and write hello"])
    }

    func testPolitenessAtTheEndRunsAfterThePause() {
        for words in ["reply to this email please", "Summarize this page for me, please.",
                      "turn the volume down now please", "send it to them please"] {
            var line = Timeline()
            line.partial(words)
            line.silence(for: 2000)
            XCTAssertEqual(line.commands, [words], words)
            XCTAssertEqual(line.submittedAt, [.milliseconds(800)], words)
            XCTAssertEqual(line.drafts, [], words)
        }
    }

    func testCloserAfterARecognizedCommandRunsTheCommand() {
        for (words, command) in [("scroll down please", "scroll down"), ("Stop, please.", "Stop"),
                                 ("stop now", "stop"), ("open notes thank you", "open notes")] {
            var line = Timeline()
            line.known.formUnion(["scroll down", "stop"])
            line.partial(words)
            line.silence(for: 2000)
            XCTAssertEqual(line.commands, [command], words)
            XCTAssertEqual(line.submittedAt, [.milliseconds(800)], words)
        }
    }

    func testPolitenessNeverFinishesOpenWords() {
        // "this" can begin a longer object, as in "copy this paragraph", so it stays open before a closer too.
        // A verb without its object stays open before a closer as well.
        for words in ["could you please", "can you please", "open notes and please", "send it to please",
                      "I want you to please", "please", "thank you", "um okay please", "yes please",
                      "copy this please", "open please"] {
            var line = Timeline()
            line.partial(words)
            line.silence(for: 7900)
            XCTAssertEqual(line.commands, [], words)
            XCTAssertEqual(line.drafts, [], words)
            line.silence(for: 300)
            XCTAssertEqual(line.commands, [], words)
            XCTAssertEqual(line.drafts, [words], "Unfinished words move to the draft after the hold: \(words)")
        }
    }

    func testShortRequestsRunAfterThePause() {
        for words in ["mute", "Minimize.", "full screen", "next page", "print", "what time", "bold", "Press eight."] {
            var line = Timeline()
            line.partial(words)
            line.silence(for: 2000)
            XCTAssertEqual(line.commands, [words], words)
            XCTAssertEqual(line.submittedAt, [.milliseconds(800)], words)
        }
    }

    func testWordsThatAreNoRequestAreNotSubmitted() {
        // Hesitation, the wake word and what Whisper writes for silence are dropped.
        for words in ["um", "uh", "hmm", "er", "okay", "Hey Airglide", "Thanks for watching!"] {
            var line = Timeline()
            line.partial(words)
            line.silence(for: 10_000)
            XCTAssertEqual(line.commands, [], words)
            XCTAssertEqual(line.drafts, [], words)
            XCTAssertEqual(line.drops, 1, words)
        }
        // Small talk, function words, fragments, verbs without their object, open endings and lead-ins wait the
        // hold, then move to the draft.
        for words in ["yes", "no", "thanks", "thank you", "hello", "bye", "you", "it", "that", "yes please",
                      "the window", "in Safari", "open", "can you open", "show me", "turn off", "open notes and", "can you"] {
            var line = Timeline()
            line.partial(words)
            line.silence(for: 7900)
            XCTAssertEqual(line.commands, [], words)
            XCTAssertEqual(line.drafts, [], words)
            line.silence(for: 300)
            XCTAssertEqual(line.commands, [], words)
            XCTAssertEqual(line.drafts, [words], words)
        }
    }

    func testBreathInsideASentenceDoesNotCutOffAShortRequest() {
        for (start, whole) in [("next page", "next page of the quarterly report"), ("mute", "mute the tab on the left"),
                               ("what time", "what time is it in Tokyo"), ("open", "open the notes app")] {
            var line = Timeline()
            line.sound(0.01, for: 200)
            line.partial(start)
            line.sound(0.4, for: 300)
            // A breath in the middle of the sentence.
            line.sound(0.01, for: 500)
            line.partial(whole)
            line.sound(0.4, for: 300)
            line.sound(0.01, for: 2000)
            XCTAssertEqual(line.commands, [whole], whole)
        }
    }

    func testCommandAfterSmallTalkRunsOnItsOwn() {
        var line = Timeline()
        line.known.insert("can you hear me")
        line.partial("thanks")
        line.silence(for: 1000)
        XCTAssertEqual(line.commands, [])
        line.partial("thanks can you hear me")
        line.silence(for: 2000)
        XCTAssertEqual(line.commands, ["can you hear me"])

        // Once the small talk became a draft, the recognizer's transcript still starts with it and only the new
        // words run.
        var later = Timeline()
        later.known.insert("switch to safari")
        later.partial("yes")
        later.silence(for: 9000)
        XCTAssertEqual(later.drafts, ["yes"])
        later.partial("yes switch to Safari")
        later.silence(for: 2000)
        XCTAssertEqual(later.commands, ["switch to Safari"])
    }

    func testNegationOrHoldOffBeforeAPauseIsNeverDropped() {
        func say(_ first: String, _ whole: String, known: Set<String>) -> [String] {
            var line = Timeline()
            line.known.formUnion(known)
            line.partial(first)
            line.silence(for: 1000)
            XCTAssertEqual(line.commands, [], first)
            line.partial(whole)
            line.silence(for: 2000)
            return line.commands
        }
        // The whole phrase goes on as one request, never the command after the negation alone.
        XCTAssertEqual(say("no not", "no not the next tab", known: ["the next tab"]), ["no not the next tab"])
        XCTAssertEqual(say("wait", "wait close this tab", known: ["close this tab"]), ["wait close this tab"])
        XCTAssertEqual(say("don't", "don't close it", known: ["close it"]), ["don't close it"])
        XCTAssertEqual(say("never mind", "never mind close this tab", known: ["close this tab"]),
                       ["never mind close this tab"])
        // "Actually" corrects what came before, so it stays with the words after it: a task in hand is replaced.
        XCTAssertEqual(say("actually", "actually open Safari", known: ["open safari"]), ["actually open Safari"])
        // Small talk still falls away.
        XCTAssertEqual(say("thank you", "thank you can you hear me", known: ["can you hear me"]), ["can you hear me"])
    }

    func testFillerBeforeAShortcutStillRunsIt() {
        var line = Timeline()
        line.known.insert("scroll down")
        line.partial("um")
        line.silence(for: 1000)
        XCTAssertEqual(line.drops, 1)
        line.partial("um scroll down")
        line.silence(for: 2000)
        XCTAssertEqual(line.commands, ["scroll down"])
    }

    func testCommandAfterWordsThatWaitForTheirRestJoinsThem() {
        // "Open Safari and" … "new tab" opens Safari first; a new tab alone would go to the app in front.
        var line = Timeline()
        line.known.insert("new tab")
        line.partial("open Safari and")
        line.silence(for: 1000)
        line.partial("open Safari and new tab")
        line.silence(for: 2000)
        XCTAssertEqual(line.commands, ["open Safari and new tab"])

        // Once the words became a draft after the hold, nothing joins them: the next request runs on its own.
        var later = Timeline()
        later.known.insert("new tab")
        later.partial("open Safari and")
        later.silence(for: 9000)
        XCTAssertEqual(later.drafts, ["open Safari and"])
        later.partial("open Safari and new tab")
        later.silence(for: 2000)
        XCTAssertEqual(later.commands, ["new tab"])
    }

    func testFillerAloneGivesNoCommand() {
        var line = Timeline()
        line.partial("um")
        line.silence(for: 10_000)
        XCTAssertEqual(line.commands, [])
        XCTAssertEqual(line.drafts, [])
        XCTAssertEqual(line.drops, 1)
        // The recognizer's transcript still starts with the dropped filler.
        line.partial("um open notes")
        line.silence(for: 2000)
        XCTAssertEqual(line.commands, ["open notes"])
    }

    func testUnfinishedRequestMovesToTheDraftAfterTheHold() {
        var line = Timeline()
        line.partial("can you")
        line.silence(for: 7900)
        XCTAssertEqual(line.drafts, [])
        line.silence(for: 300)
        XCTAssertEqual(line.drafts, ["can you"])
        XCTAssertEqual(line.commands, [])
        line.silence(for: 10_000)
        XCTAssertEqual(line.drafts, ["can you"], "A draft is made once.")

        // The next request runs on its own: a new recognition task hears it whole.
        line.endpoint.newTranscript()
        line.partial("can you hear me")
        line.silence(for: 2000)
        XCTAssertEqual(line.commands, ["can you hear me"])
    }

    func testRecognizerFinalDoesNotSubmit() {
        var line = Timeline()
        line.partial("open")
        line.partial("open the", final: true)
        line.silence(for: 2000)
        XCTAssertEqual(line.commands, [])
        XCTAssertTrue(line.endpoint.isOpen)
        line.partial("notes app")
        line.silence(for: 2000)
        XCTAssertEqual(line.commands, ["open the notes app"])
    }

    func testFinalThatAddsNoWordsKeepsThePauseRunning() {
        for final in ["open notes", "Open notes."] {
            var line = Timeline()
            line.partial("open notes")
            line.silence(for: 500)
            line.partial(final, final: true)
            line.silence(for: 2000)
            XCTAssertEqual(line.commands, [final])
            XCTAssertEqual(line.submittedAt, [.milliseconds(800)], "Due from the words, not from the final at 500 ms.")
        }
    }

    func testFinalWithNewWordsMovesThePause() {
        var line = Timeline()
        line.partial("open")
        line.silence(for: 500)
        line.partial("open notes", final: true)
        line.silence(for: 2000)
        XCTAssertEqual(line.commands, ["open notes"])
        XCTAssertEqual(line.submittedAt, [.milliseconds(1300)])
    }

    func testDeadlineAroundAFinal() {
        let start = ContinuousClock.now
        let pause = VoiceEndpoint.Timing().pause
        var endpoint = VoiceEndpoint()
        XCTAssertTrue(endpoint.hear("open notes", at: start))
        XCTAssertFalse(endpoint.hear("open notes", at: start + .milliseconds(500), final: true))
        XCTAssertEqual(endpoint.text, "open notes")
        XCTAssertEqual(endpoint.deadline, start + pause)
        // The recognizer's next transcript starts empty. New words extend the request and the pause.
        XCTAssertTrue(endpoint.hear("and write hello", at: start + .milliseconds(900)))
        XCTAssertEqual(endpoint.text, "open notes and write hello")
        XCTAssertEqual(endpoint.deadline, start + .milliseconds(900) + pause)
        XCTAssertTrue(endpoint.hear("and write hello world", at: start + .milliseconds(1200), final: true))
        XCTAssertEqual(endpoint.deadline, start + .milliseconds(1200) + pause)
        // New sound still holds the request open.
        endpoint.heardSound(at: start + .milliseconds(1500))
        XCTAssertEqual(endpoint.deadline, start + .milliseconds(1500) + pause)
    }

    func testWhisperUtterancesAreDueAtOnce() {
        // Whisper hands over each utterance after its own pause, dated back by that pause.
        let now = ContinuousClock.now
        let pause = VoiceEndpoint.Timing().pause
        var endpoint = VoiceEndpoint()
        XCTAssertTrue(endpoint.hear("open the notes app", at: now - pause, final: true))
        XCTAssertEqual(endpoint.deadline, now)
        XCTAssertTrue(endpoint.hear("and write hello", at: now + .seconds(2) - pause, final: true))
        XCTAssertEqual(endpoint.text, "open the notes app and write hello")
        XCTAssertEqual(endpoint.deadline, now + .seconds(2))
    }

    func testCompleteShortCommandRunsAfterThePause() {
        for words in ["open notes", "make it bigger"] {
            var line = Timeline()
            line.partial(words)
            line.silence(for: 2000)
            XCTAssertEqual(line.commands, [words])
            XCTAssertEqual(line.submittedAt, [.milliseconds(800)])
        }
    }

    func testPauseIsMeasuredFromTheLastWordAndTheLastSound() {
        let timing = VoiceEndpoint.Timing()
        let start = ContinuousClock.now
        var endpoint = VoiceEndpoint()
        XCTAssertNil(endpoint.deadline)
        endpoint.hear("open", at: start)
        XCTAssertEqual(endpoint.deadline, start + timing.pause)
        endpoint.heardSound(at: start + .milliseconds(500))
        XCTAssertEqual(endpoint.deadline, start + .milliseconds(500) + timing.pause)
        endpoint.hear("open the", at: start + .milliseconds(900))
        XCTAssertEqual(endpoint.deadline, start + .milliseconds(900) + timing.pause)
        // The same words again do not hold the request open.
        XCTAssertFalse(endpoint.hear("open the", at: start + .milliseconds(1500)))
        XCTAssertEqual(endpoint.deadline, start + .milliseconds(900) + timing.pause)
        // Unfinished words wait the hold after the pause.
        XCTAssertNil(endpoint.settle(at: start + .milliseconds(1700)) { _ in false })
        XCTAssertEqual(endpoint.deadline, start + .milliseconds(900) + timing.hold)
        XCTAssertEqual(endpoint.finish(), "open the")
        XCTAssertFalse(endpoint.isOpen)
        XCTAssertNil(endpoint.deadline)
    }

    func testListeningConstants() {
        let timing = VoiceEndpoint.Timing()
        XCTAssertEqual(timing.pause, .milliseconds(800))
        XCTAssertEqual(timing.stall, .seconds(2))
        XCTAssertEqual(timing.hold, .seconds(8))
        XCTAssertEqual(timing.ceiling, .seconds(60))
        XCTAssertEqual(timing.commandPause, .milliseconds(400))
    }

    /// A timeline where these words are built-in commands complete as said.
    private func timeline(quick: Set<String>, known: Set<String> = []) -> Timeline {
        var line = Timeline()
        line.quick = quick
        line.known.formUnion(quick.union(known))
        return line
    }

    func testCompleteBuiltInRunsAtTheCommandPause() {
        for words in ["scroll down", "make it a pie chart", "Scroll down."] {
            var line = timeline(quick: ["scroll down", "make it a pie chart"])
            line.partial(words)
            line.silence(for: 2000)
            XCTAssertEqual(line.commands, [words], words)
            XCTAssertEqual(line.submittedAt, [.milliseconds(400)], words)
        }
    }

    func testOpeningAnAppKeepsThePauseSoTheRestJoinsIt() {
        // "Open calculator" is no command complete as said: "and add 2 and 2" 500 ms later is the same request.
        var line = timeline(quick: [], known: ["open calculator"])
        line.partial("open calculator")
        line.silence(for: 500)
        line.partial("open calculator and add 2 and 2")
        line.silence(for: 2000)
        XCTAssertEqual(line.commands, ["open calculator and add 2 and 2"])
    }

    func testWhatTheRestDoesAfterACommandPause() {
        // Closing keeps the pause, so "and the next one" 600 ms later joins it, as before.
        var close = timeline(quick: [], known: ["close this tab"])
        close.partial("close this tab")
        close.silence(for: 600)
        close.partial("close this tab and the next one")
        close.silence(for: 2000)
        XCTAssertEqual(close.commands, ["close this tab and the next one"])
        // A command complete as said runs at the command pause, and words 600 ms later are a request of their own.
        var scroll = timeline(quick: ["scroll down"])
        scroll.partial("scroll down")
        scroll.silence(for: 600)
        XCTAssertEqual(scroll.commands, ["scroll down"])
        scroll.endpoint.newTranscript()
        scroll.partial("and the next one")
        scroll.silence(for: 2000)
        XCTAssertEqual(scroll.commands, ["scroll down", "and the next one"])
    }

    func testCommandsLeftOnThePauseStayOneRequestWithWhatFollows() {
        for (first, whole) in [("open calculator", "open calculator and add 2 and 2"),
                               ("switch to Safari", "switch to Safari and open a new tab"),
                               ("press seven", "press seven eight nine"),
                               ("close this tab", "close this tab in Chrome")] {
            var line = timeline(quick: [], known: [TaskCompleteness.words(first).joined(separator: " ")])
            line.partial(first)
            line.silence(for: 500)
            XCTAssertEqual(line.commands, [], first)
            line.partial(whole)
            line.silence(for: 2000)
            XCTAssertEqual(line.commands, [whole], whole)
            XCTAssertEqual(line.submittedAt, [.milliseconds(1300)], whole)
        }
    }

    func testMovedCommandsRunAtTheCommandPause() {
        for words in ["chart the selected table", "use selected contacts", "emergency stop", "listen in english",
                      "go ahead and take control"] {
            var line = timeline(quick: [words])
            line.partial(words)
            line.silence(for: 2000)
            XCTAssertEqual(line.commands, [words], words)
            XCTAssertEqual(line.submittedAt, [.milliseconds(400)], words)
        }
    }

    func testTypingKeepsThePause() {
        var line = timeline(quick: [], known: ["type hello"])
        line.partial("type hello")
        line.silence(for: 2000)
        XCTAssertEqual(line.submittedAt, [.milliseconds(800)])
    }

    func testBreathInsideACommandDoesNotSplitIt() {
        var line = timeline(quick: ["scroll down", "scroll down a page"])
        line.sound(0.01, for: 200)
        line.partial("scroll")
        line.sound(0.4, for: 300)
        line.sound(0.01, for: 350)
        line.partial("scroll down")
        line.sound(0.4, for: 300)
        // A breath of 350 ms is shorter than the command pause.
        line.sound(0.01, for: 350)
        line.partial("scroll down a page")
        line.sound(0.4, for: 300)
        line.sound(0.01, for: 2000)
        XCTAssertEqual(line.commands, ["scroll down a page"])
    }

    func testCommandPauseOnlyRunsACompleteCommand() {
        // Words taken for a built-in whose parser does not take them wait for the usual pause.
        var line = Timeline()
        line.quick = ["full screen"]
        line.partial("full screen")
        line.silence(for: 2000)
        XCTAssertEqual(line.commands, ["full screen"])
        XCTAssertEqual(line.submittedAt, [.milliseconds(800)])
        // Words after a held fragment wait the usual pause too.
        var held = timeline(quick: ["can you scroll down"])
        held.partial("can you")
        held.silence(for: 1000)
        held.partial("can you scroll down")
        held.silence(for: 2000)
        XCTAssertEqual(held.submittedAt, [.milliseconds(1800)])
    }

    func testCommandPauseCanBeSetOrTurnedOffForOneLaunch() {
        let usual = VoiceEndpoint.Timing()
        XCTAssertEqual(usual.withCommandPause(nil), usual)
        XCTAssertEqual(usual.withCommandPause("450").commandPause, .milliseconds(450))
        XCTAssertEqual(usual.withCommandPause("100").commandPause, .milliseconds(300), "Never under 300 ms.")
        XCTAssertNil(usual.withCommandPause("800").commandPause, "At the pause it is off.")
        XCTAssertNil(usual.withCommandPause("1500").commandPause)
        XCTAssertEqual(usual.withCommandPause("soon"), usual)
        XCTAssertEqual(VoiceEndpoint.Timing.withPause("500").withCommandPause("450").commandPause, .milliseconds(450))
        XCTAssertNil(VoiceEndpoint.Timing.withPause("400").withCommandPause("450").commandPause)

        // Off, the same words run exactly as before: after the pause.
        var off = timeline(quick: ["scroll down"])
        off.endpoint = VoiceEndpoint(timing: usual.withCommandPause("800"))
        off.partial("scroll down")
        off.silence(for: 2000)
        XCTAssertEqual(off.submittedAt, [.milliseconds(800)])
    }

    func testHoldCanBeSetForOneLaunch() {
        let usual = VoiceEndpoint.Timing()
        XCTAssertEqual(usual.withHold(nil), usual)
        XCTAssertEqual(usual.withHold("3000").hold, .seconds(3))
        XCTAssertEqual(usual.withHold("200").hold, .seconds(1))
        XCTAssertEqual(usual.withHold("99999").hold, .seconds(30))
        XCTAssertEqual(usual.withHold("soon"), usual)
        let both = VoiceEndpoint.Timing.withPause("500").withHold("4000")
        XCTAssertEqual(both.pause, .milliseconds(500))
        XCTAssertEqual(both.hold, .seconds(4))
        XCTAssertEqual(both.stall, usual.stall)

        var line = Timeline()
        line.endpoint = VoiceEndpoint(timing: usual.withHold("3000"))
        line.partial("open notes and")
        line.silence(for: 2900)
        XCTAssertEqual(line.drafts, [])
        line.silence(for: 200)
        XCTAssertEqual(line.drafts, ["open notes and"], "Unfinished words move to the draft after the hold set at launch.")
    }

    func testPauseCanBeSetForOneLaunch() {
        XCTAssertEqual(VoiceEndpoint.Timing.launch, VoiceEndpoint.Timing(), "Without the option the timings stay as they are.")
        XCTAssertEqual(VoiceEndpoint.Timing.withPause("500").pause, .milliseconds(500))
        XCTAssertEqual(VoiceEndpoint.Timing.withPause(" 650 ").pause, .milliseconds(650))
        XCTAssertEqual(VoiceEndpoint.Timing.withPause("50").pause, .milliseconds(200))
        XCTAssertEqual(VoiceEndpoint.Timing.withPause("90000").pause, .milliseconds(2000))
        for value in [nil, "", "fast", "0.5", "-"] {
            XCTAssertEqual(VoiceEndpoint.Timing.withPause(value), VoiceEndpoint.Timing(), String(describing: value))
        }
        var expected = VoiceEndpoint.Timing()
        expected.pause = .milliseconds(400)
        XCTAssertEqual(VoiceEndpoint.Timing.withPause("400"), expected, "Only the pause changes.")
    }

    func testPauseSetForALaunchMovesEveryDeadline() {
        var line = Timeline()
        line.endpoint = VoiceEndpoint(timing: .withPause("400"))
        line.partial("open notes")
        line.silence(for: 2000)
        XCTAssertEqual(line.submittedAt, [.milliseconds(400)])

        var open = Timeline()
        open.endpoint = VoiceEndpoint(timing: .withPause("400"))
        open.partial("open notes and")
        open.silence(for: 7900)
        XCTAssertEqual(open.drafts, [], "Unfinished words still wait the whole hold.")
        open.silence(for: 200)
        XCTAssertEqual(open.drafts, ["open notes and"])
    }

    func testLoudRoomStillEndsTheCommand() {
        var line = Timeline()
        line.partial("play some music")
        line.sound(0.5, for: 1900)
        XCTAssertEqual(line.commands, [])
        line.sound(0.5, for: 200)
        XCTAssertEqual(line.commands, ["play some music"])
    }

    func testVeryLongSpeechIsCutAtTheCeiling() {
        var line = Timeline()
        // Every hypothesis ends on a connective, so only the ceiling ends it.
        var words = "and"
        for _ in 0..<198 {
            line.partial(words)
            line.sound(0.4, for: 300)
            words += " and"
        }
        XCTAssertEqual(line.commands, [])
        for _ in 0..<4 {
            line.partial(words)
            line.sound(0.4, for: 300)
            words += " and"
        }
        XCTAssertEqual(line.commands.count, 1)
        XCTAssertEqual(line.drafts, [])
    }

    func testTranscriptThatStartsOverKeepsEarlierWords() {
        let start = ContinuousClock.now
        var endpoint = VoiceEndpoint()
        endpoint.hear("open the nodes", at: start)
        endpoint.hear("open the notes app", at: start)
        XCTAssertEqual(endpoint.text, "open the notes app")
        endpoint.hear("and", at: start)
        endpoint.hear("and write hello", at: start)
        XCTAssertEqual(endpoint.finish(), "open the notes app and write hello")

        XCTAssertFalse(VoiceEndpoint.startsOver(from: "I scream for", to: "ice cream"))
        XCTAssertFalse(VoiceEndpoint.startsOver(from: "open the notes app", to: "open"))
        XCTAssertFalse(VoiceEndpoint.startsOver(from: "open the", to: "and"))
    }

    func testNoiseFloorFollowsTheRoom() {
        var quiet = SoundFloor()
        for _ in 0..<50 { XCTAssertFalse(quiet.hears(0.004, after: 0.02)) }
        XCTAssertTrue(quiet.hears(0.03, after: 0.02))
        // A muted input says nothing about the room.
        for _ in 0..<50 { XCTAssertFalse(quiet.hears(0, after: 0.02)) }
        XCTAssertTrue(quiet.hears(0.03, after: 0.02))
        XCTAssertFalse(quiet.hears(0.004, after: 0.02))

        var fan = SoundFloor()
        for _ in 0..<50 { _ = fan.hears(0.01, after: 0.02) }
        XCTAssertTrue(fan.hears(0.2, after: 0.02))
        for _ in 0..<1500 { _ = fan.hears(0.2, after: 0.02) }
        XCTAssertFalse(fan.hears(0.2, after: 0.02))
        XCTAssertTrue(fan.hears(0.8, after: 0.02))
    }
}

final class TaskCompletenessTests: XCTestCase {
    private func judge(_ text: String, known: Set<String> = []) -> TaskCompleteness {
        TaskCompleteness.judge(text) { known.contains(TaskCompleteness.words($0).joined(separator: " ")) }
    }

    func testFillersGreetingsAndTheWakeWordAreFiller() {
        for text in ["um", "Uh.", "hmm", "okay", "OK", "so", "well", "like", "yeah", "Hey, Airglide!", "hi", "um okay", ""] {
            XCTAssertEqual(judge(text), .filler, text)
        }
    }

    func testRecognizedCommandsAreCompleteBeforeOtherRules() {
        let known: Set<String> = ["get rid of that", "write that in red", "open notes", "stop listening", "stop"]
        for text in ["Get rid of that.", "write that in red", "Open Notes", "stop listening", "Stop!"] {
            XCTAssertEqual(judge(text, known: known), .complete, text)
        }
        // A command parser never completes words that end on an article.
        XCTAssertEqual(judge("open the", known: ["open the"]), .incomplete)
    }

    func testRecognizedCommandsNeverEndOnAConnective() {
        // Parsers such as "type …", "click …" or "write a note saying …" take any words, and an unknown app is
        // answered too, so the words must not stop on a connective.
        let known: Set<String> = ["type hello and", "click save then", "write a note saying hi to", "open notes and",
                                  "click save or", "type it um", "copy this", "zoom in", "turn it on", "stop thank you"]
        for text in ["Type hello and", "Click Save then", "write a note saying hi to", "Open notes and", "click save or",
                     "type it um", "type hello and please"] {
            XCTAssertEqual(judge(text, known: known), .incomplete, text)
        }
        for text in ["copy this", "Zoom in.", "turn it on"] {
            XCTAssertEqual(judge(text, known: known), .complete, text)
        }
    }

    func testOpenEndingsAndLeadInsAreIncomplete() {
        // Politeness after an open word or a lead-in leaves it open.
        for text in ["open the notes app and", "Write it in the", "send it to", "send it to please",
                     "Could you", "could you please", "Can you please?", "I want you to please", "open the notes app and please",
                     "and then", "I'd like to", "I\u{2019}d like", "ok go ahead and", "let's", "I need to"] {
            XCTAssertEqual(judge(text), .incomplete, text)
        }
    }

    func testPolitenessAndClosersAtTheEndFinishARequest() {
        for text in ["reply to this email please", "Summarize this page for me, please.", "send it to them please",
                     "turn the volume down now please", "close this window, thank you",
                     "make the text bigger thanks", "Please reply to this email, thanks."] {
            XCTAssertEqual(judge(text), .complete, text)
        }
        // Closers carry no request of their own.
        for text in ["please", "thanks", "thank you", "now", "for me", "yes please", "um okay please",
                     "Hey Airglide, please", "uh okay", "open please"] {
            XCTAssertNotEqual(judge(text), .complete, text)
        }
        XCTAssertEqual(judge("mute please"), .complete)
    }

    func testClosersNeverHoldBackFinishedWords() {
        for text in ["do it for now", "send a thank you", "what about now", "write it for me", "okay thank you",
                     "what is the weather now"] {
            XCTAssertEqual(judge(text), .complete, text)
        }
    }

    func testCloserAfterARecognizedCommandRunsTheCommandAlone() {
        let known: Set<String> = ["stop", "scroll down", "open notes please", "open the"]
        func verdict(_ text: String) -> (completeness: TaskCompleteness, request: String) {
            TaskCompleteness.verdict(text) { known.contains(TaskCompleteness.words($0).joined(separator: " ")) }
        }
        XCTAssertEqual(verdict("Stop, please.").completeness, .complete)
        XCTAssertEqual(verdict("Stop, please.").request, "Stop")
        XCTAssertEqual(verdict("scroll down now please").request, "scroll down")
        XCTAssertEqual(verdict("stop thank you").request, "stop")
        // A command recognized with its closer runs as spoken.
        XCTAssertEqual(verdict("open notes please").request, "open notes please")
        XCTAssertEqual(verdict("reply to this email please").request, "reply to this email please")
        // A command never ends on an article, however polite.
        XCTAssertEqual(verdict("open the please").completeness, .incomplete)
    }

    func testShortWordsAreARequestUnlessTheyAreNoRequest() {
        // However few, words that no parser knows are a request: a built-in, the model or a plain answer takes them.
        for text in ["open notes", "write hello", "Mute", "Minimize.", "full screen", "next page", "print", "what time",
                     "bold", "Press 8", "Press eight.", "format see", "copy now", "new tab", "scroll left", "help",
                     "截图", "打开备忘录", "open the notes app and write hello", "Open the notes app.", "can you open notes"] {
            XCTAssertEqual(judge(text), .complete, text)
        }
    }

    func testSmallTalkAndFunctionWordsAloneAreNoRequest() {
        for text in ["yes", "No.", "yeah right", "sure", "right", "thanks", "Thank you.", "hello", "bye", "bye bye",
                     "you", "the", "this", "that", "it", "but", "or", "and", "then", "yes please", "okay thanks",
                     "oh no", "got it", "never mind", "I see", "hold on", "you know", "sounds good", "no worries",
                     "好的", "谢谢"] {
            XCTAssertEqual(judge(text), .incomplete, text)
        }
        // Three words or more stay a request, as before, unless they end open.
        XCTAssertEqual(judge("okay thank you"), .complete)
    }

    func testFragmentsAndVerbsWithoutAnObjectAreNoRequest() {
        for text in ["the window", "and Safari", "in Notes", "my files", "this page", "to Anna",
                     "open", "Open.", "please open", "can you open", "could you please show", "I want to open",
                     "show me", "tell me", "turn off", "go", "scroll", "zoom", "Scroll down", "don't", "do not",
                     "please don't", "打开", "别"] {
            XCTAssertEqual(judge(text), .incomplete, text)
        }
        // A shortcut parser takes "scroll down" and "zoom in" whole, so they run.
        XCTAssertEqual(judge("scroll down", known: ["scroll down"]), .complete)
        XCTAssertEqual(judge("Zoom in.", known: ["zoom in"]), .complete)
        // With what it acts on, the same verb is a request.
        for text in ["open Safari", "show the desktop", "turn off the lights", "can you open the downloads folder"] {
            XCTAssertEqual(judge(text), .complete, text)
        }
    }

    func testASumThatEndsOnAnOperatorWaits() {
        let keys: (String) -> Bool = { CalculatorKeys.request($0) != nil }
        for text in ["press 12 times", "press 7 +", "press 7+", "what is 84 times", "add 2 and", "press 12 multiplied by",
                     "press 9 minus", "press 8 divided by", "press 3 x", "Press seven plus."] {
            XCTAssertEqual(TaskCompleteness.judge(text, isCommand: keys), .incomplete, text)
        }
        for text in ["press 12 times 4 equals", "press 7, 8, 9", "press 7 plus 8"] {
            XCTAssertEqual(TaskCompleteness.judge(text, isCommand: keys), .complete, text)
        }
        XCTAssertNil(CalculatorKeys.request("press 12 times"))
        XCTAssertNil(CalculatorKeys.request("press 7 plus"))
        XCTAssertEqual(CalculatorKeys.request("press 12 times 4 equals"), "12*4=")
        XCTAssertEqual(CalculatorKeys.request("press 7, 8, 9"), "789")
        // After a key name an operator names the key: "press command plus" zooms in, "press command x" cuts.
        let known: Set<String> = ["press command plus", "press command minus", "press command x", "zoom in", "turn it on"]
        for text in ["press command plus", "press command minus", "Press command X.", "zoom in", "turn it on"] {
            XCTAssertEqual(judge(text, known: known), .complete, text)
        }
    }

    func testWhatWhisperWritesForSilenceIsDropped() {
        for text in ["Thanks for watching!", "Thank you for watching."] {
            XCTAssertEqual(judge(text), .filler, text)
        }
        // Its short phrases wait like other small talk.
        XCTAssertEqual(judge("you"), .incomplete)
        XCTAssertEqual(judge("Thank you."), .incomplete)
    }
}

final class HeardWordsTests: XCTestCase {
    private func badge(status: String = "", progress: String = "", title: String = "", running: Bool = false,
                       error: String? = nil, selected: Bool = true, pending: Action? = nil,
                       heard: String) -> StatusPresentation {
        StatusPresentation.resolve(workerTitle: title, workerProgress: progress, workerRunning: running,
                                   workerError: error, sessionStatus: status, selected: selected, team: !selected,
                                   folded: true, pending: pending, listening: true, speaking: false,
                                   synthesizing: false, previewing: false, heard: heard)
    }

    func testHeardWordsStayWithTheResult() {
        let done = badge(heard: "Can you hear me?")
        XCTAssertEqual(done.caption, "Listening")
        XCTAssertEqual(done.heard, "Heard · Can you hear me?")
        XCTAssertTrue(done.showBadge)
    }

    func testWorkingCaptionThatShowsTheWordsNeedsNoSecondLine() {
        let working = badge(progress: "Working", title: "open the notes app", running: true, heard: "Open the notes app.")
        XCTAssertEqual(working.caption, "Working · open the notes app")
        XCTAssertEqual(working.state, .working)
        XCTAssertNil(working.heard)
        // A caption that shows only part of the words keeps all of them under it.
        let opening = badge(progress: "Opening Google Chrome", title: "Open Chrome", running: true,
                            heard: "open Chrome and search for cats")
        XCTAssertEqual(opening.caption, "Opening Google Chrome · Open Chrome")
        XCTAssertEqual(opening.heard, "Heard · open Chrome and search for cats")
    }

    func testHeardWordsStayWithAnErrorOrAQuestion() {
        let failed = badge(error: "Couldn’t find an installed app named “balatro”.", heard: "open balatro")
        XCTAssertEqual(failed.state, .error)
        XCTAssertEqual(failed.caption, "Couldn’t find an installed app named “balatro”.")
        XCTAssertEqual(failed.heard, "Heard · open balatro")
        let asked = badge(status: "What should I open on the other screen?", heard: "open it on the other screen")
        XCTAssertEqual(asked.caption, "What should I open on the other screen?")
        XCTAssertEqual(asked.heard, "Heard · open it on the other screen")
    }

    func testNoHeardLineWithoutWordsForAnotherAssistantOrDuringAReview() {
        XCTAssertNil(badge(heard: "").heard)
        XCTAssertNil(badge(heard: " ").heard)
        XCTAssertNil(badge(selected: false, heard: "Can you hear me?").heard)
        let review = badge(pending: Action(action: .click, x: 0.5, y: 0.5, message: "Click Save"), heard: "click save")
        XCTAssertTrue(review.showReview)
        XCTAssertNil(review.heard)
    }
}
