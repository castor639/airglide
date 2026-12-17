import XCTest
@testable import Airglide

/// A model may mark an action as the last one, and the request then ends after it without another look,
/// only when Airglide's own check confirms the action took effect.
final class LastStepTests: XCTestCase {
    private let seeing = Settings(provider: .chat, endpoint: "https://fixture.invalid/v1/chat/completions", model: "vision-model",
                                  allowActions: true, screenContext: true)
    private let screenshot = Data([0xFF, 0xD8, 0xFF, 0xE0] + [UInt8](repeating: 0x2A, count: 600))

    override func tearDown() {
        ReplyFixture.reset()
        super.tearDown()
    }

    private func blank(_ value: UInt8 = 40) -> [UInt8] {
        [UInt8](repeating: value, count: 128 * 80)
    }

    private func painted(_ value: UInt8 = 200) -> [UInt8] {
        var frame = blank()
        for y in 30..<50 {
            for x in 54..<74 { frame[y * 128 + x] = value }
        }
        return frame
    }

    private func envelope(_ content: String) -> Data {
        let body: [String: Any] = ["choices": [["finish_reason": "stop", "message": ["role": "assistant", "content": content]]]]
        return (try? JSONSerialization.data(withJSONObject: body)) ?? Data()
    }

    // MARK: The contract

    func testTheMarkReadsOnlyAJSONTrueAndNeverCostsTheAction() throws {
        let client = try Client(seeing, key: "fixture-key")
        let marked = try client.decode(envelope(#"{"action":"click","control":2,"message":"Sent the email","last":true}"#))
        XCTAssertEqual(marked.last, LastMark(true))
        XCTAssertEqual(marked.control, 2)
        for odd in [#""yes""#, "null", "{}", "false"] {
            let step = try client.decode(envelope(#"{"action":"key","text":"return","message":"Sent","last":"# + odd + "}"))
            XCTAssertEqual(step.text, "return", odd)
            XCTAssertNotEqual(step.last?.isSet, true, odd)
        }
        let plain = try client.decode(envelope(#"{"action":"click","x":0.5,"y":0.5}"#))
        XCTAssertNil(plain.last)
        // Steps without the mark are sent back to the model exactly as before.
        let history = String(decoding: try JSONEncoder().encode([plain]), as: UTF8.self)
        XCTAssertFalse(history.contains("last"))
    }

    func testWithoutTheLaunchOptionTheSentenceIsNotSentAndTheMarkIsIgnored() throws {
        XCTAssertFalse(LastStep.offered)
        let acting = try Client.instruction(prompt: "send it", previous: [], history: [], control: true)
        XCTAssertFalse(acting.contains(#""last""#))
        XCTAssertTrue(acting.contains("Avoid repeating unsuccessful steps.\n"))
        XCTAssertEqual(acting, try Client.instruction(prompt: "send it", previous: [], history: [], control: true, lastStep: false))
        // A reply with the mark is still a valid action; the mark does nothing.
        let marked = try Client(seeing, key: "fixture-key")
            .decode(envelope(#"{"action":"click","control":2,"message":"Sent the email","last":true}"#))
        XCTAssertEqual(marked.control, 2)
        XCTAssertFalse(LastStep.applies(to: marked, request: "send the email", actionsBefore: 0, retried: false))
        XCTAssertTrue(LastStep.applies(to: marked, request: "send the email", actionsBefore: 0, retried: false, enabled: true))
    }

    func testTheMarkIsOfferedOnlyToAModelThatSeesTheScreenAndMayAct() throws {
        let acting = try Client.instruction(prompt: "send it", previous: [], history: [], control: true, lastStep: true)
        XCTAssertEqual(acting.components(separatedBy: LastStep.instruction).count, 2)
        // Without a screenshot nothing could confirm the mark, so a model working from the control list is not offered it.
        let blind = try Client.instruction(prompt: "send it", previous: [], history: [], control: true,
                                           hasImage: false, withoutSight: true, lastStep: true)
        let guide = try Client.instruction(prompt: "send it", previous: [], history: [], control: false, lastStep: true)
        let text = try Client.instruction(prompt: "send it", previous: [], history: [], control: false, hasImage: false,
                                          lastStep: true)
        for other in [blind, guide, text] {
            XCTAssertFalse(other.contains(#""last""#))
        }
        XCTAssertEqual(LastStep.instruction,
                       #"Add "last":true to an action only when that one action completes the request and its message already tells the user the result."#)
    }

    // MARK: When the mark can count

    func testTheMarkCountsOnlyForOneCheckableStepThatSaysWhatItDid() {
        let mark = LastMark(true)
        let click = Action(action: .click, message: "Sent the email", control: 2, last: mark)
        XCTAssertTrue(LastStep.applies(to: click, request: "send the email", actionsBefore: 0, retried: false, enabled: true))
        XCTAssertTrue(LastStep.applies(to: Action(action: .key, text: "return", message: "Sent", last: mark),
                                       request: "send it", actionsBefore: 0, retried: false, enabled: true))
        XCTAssertTrue(LastStep.applies(to: Action(action: .type, text: "Hello", message: "Typed Hello", last: mark),
                                       request: "type hello in the subject", actionsBefore: 0, retried: false, enabled: true))

        // Unmarked, without a message to show, or asked for again.
        XCTAssertFalse(LastStep.applies(to: Action(action: .click, message: "Sent the email", control: 2),
                                        request: "send the email", actionsBefore: 0, retried: false, enabled: true))
        XCTAssertFalse(LastStep.applies(to: Action(action: .click, control: 2, last: mark),
                                        request: "send the email", actionsBefore: 0, retried: false, enabled: true))
        XCTAssertFalse(LastStep.applies(to: Action(action: .click, message: "  ", control: 2, last: mark),
                                        request: "send the email", actionsBefore: 0, retried: false, enabled: true))
        XCTAssertFalse(LastStep.applies(to: Action(action: .click, message: "Sent", control: 2, last: LastMark(false)),
                                        request: "send the email", actionsBefore: 0, retried: false, enabled: true))
        XCTAssertFalse(LastStep.applies(to: click, request: "send the email", actionsBefore: 0, retried: true, enabled: true))

        // A scroll, an app switch, or anything that only shows or answers.
        for step in [Action(action: .scroll, x: 0.5, y: 0.5, pixels: -600, message: "Scrolled to the end", last: mark),
                     Action(action: .open, text: "Mail", message: "Opened Mail", last: mark),
                     Action(action: .point, x: 0.5, y: 0.5, message: "Here", last: mark),
                     Action(action: .done, message: "Done", last: mark)] {
            XCTAssertFalse(LastStep.applies(to: step, request: "send the email", actionsBefore: 0, retried: false, enabled: true),
                           step.action.rawValue)
        }

        // The first action of a request with several parts never ends it; a later one may.
        for request in ["open a new tab and search for weather", "Open a new tab, then search for weather",
                        "open a new tab and then search for weather"] {
            XCTAssertTrue(LastStep.asksForSeveralThings(request), request)
            XCTAssertFalse(LastStep.applies(to: click, request: request, actionsBefore: 0, retried: false, enabled: true), request)
            XCTAssertTrue(LastStep.applies(to: click, request: request, actionsBefore: 1, retried: false, enabled: true), request)
        }
        XCTAssertFalse(LastStep.asksForSeveralThings("send the email"))
    }

    // MARK: Airglide's own check

    func testOnlyAChangeTheActionMadeConfirmsIt() {
        let base = blank()
        let changed = painted()
        let window = WindowState(pid: 42, id: 7, bounds: CGRect(x: 0, y: 0, width: 800, height: 600), title: "Mail")
        let mail = Workspace(front: 42, frontName: "Mail", frontBundle: "com.apple.mail", windows: [window])
        let policy = ObservationPolicy.default.focused(around: CGPoint(x: 0.5, y: 0.5))
        func check(seen: [UInt8] = base, before: [UInt8] = base, after: [UInt8] = changed,
                   outcome: ObservationOutcome = .changed, then: Workspace = mail) -> LastStep.Check {
            LastStep.check(seen: seen, before: before, after: after, outcome: outcome, policy: policy,
                           workspace: (mail, then))
        }
        XCTAssertEqual(check(), .confirmed)
        // The window closed by the action is fine; so is the change being a different shade.
        XCTAssertEqual(check(then: Workspace(front: 42, frontName: "Mail", frontBundle: "com.apple.mail", windows: [])), .confirmed)
        XCTAssertEqual(check(after: painted(10)), .confirmed)

        XCTAssertEqual(check(after: base, outcome: .stalled), .unconfirmed)
        XCTAssertEqual(check(outcome: .stalled), .unconfirmed)
        XCTAssertEqual(check(outcome: .frontAppChanged), .unconfirmed)
        XCTAssertEqual(check(outcome: .humanTakeover), .unconfirmed)
        // The screen moved by itself between the screenshot and the action.
        XCTAssertEqual(check(seen: painted(120)), .unconfirmed)
        // An observation that claims a change the thumbnails do not show.
        XCTAssertEqual(check(after: base), .unconfirmed)
        // No screenshot to compare with, as when the model works from the control list.
        XCTAssertEqual(check(seen: []), .unconfirmed)
        XCTAssertEqual(check(before: []), .unconfirmed)
        // A new window, such as a dialog asking to confirm, or another app in front.
        let sheet = WindowState(pid: 42, id: 8, bounds: CGRect(x: 100, y: 100, width: 400, height: 200), title: "")
        XCTAssertEqual(check(then: Workspace(front: 42, frontName: "Mail", frontBundle: "com.apple.mail",
                                             windows: [window, sheet])), .unconfirmed)
        XCTAssertEqual(check(then: Workspace(front: 77, frontName: "Safari", frontBundle: "com.apple.Safari",
                                             windows: [window])), .unconfirmed)
        // Another app's new window says nothing about this one.
        let other = WindowState(pid: 77, id: 9, bounds: CGRect(x: 0, y: 0, width: 300, height: 300), title: "")
        XCTAssertEqual(check(then: Workspace(front: 42, frontName: "Mail", frontBundle: "com.apple.mail",
                                             windows: [window, other])), .confirmed)
    }

    func testTheReplyIsTheMarkedActionsOwnMessage() {
        let style = ReplyStyle(color: "#68F5C2", scale: 1.2, bold: true)
        let reply = LastStep.reply(to: Action(action: .click, message: "Sent the email", style: style, control: 2,
                                              last: LastMark(true)))
        XCTAssertEqual(reply, Action(action: .done, message: "Sent the email", style: style))
        XCTAssertFalse(reply.needsInput)
    }

    // MARK: Model calls for a whole request

    /// Plays the screenshot loop's decisions over stub model replies, the way the session makes them: an action with
    /// the mark that applies and a confirmed check ends the request, anything else asks the model again.
    /// Returns how many model calls the request made and the reply it ended with.
    private func run(_ request: String, replies: [String], check: LastStep.Check) async throws -> (calls: Int, reply: String?) {
        ReplyFixture.reset()
        ReplyFixture.replies = replies.map { (200, envelope($0)) }
        let client = try Client(seeing, key: "fixture-key", session: ReplyFixture.session())
        var history: [Action] = []
        for _ in 0..<10 {
            let proposed = try await client.nextOnce(prompt: request, jpeg: screenshot, previous: [], history: history,
                                                     strict: false)
            guard proposed.needsInput else { return (ReplyFixture.bodies.count, proposed.message) }
            let finishing = LastStep.applies(to: proposed, request: request,
                                             actionsBefore: history.filter(\.needsInput).count, retried: false, enabled: true)
            var executed = proposed
            executed.last = nil
            history.append(executed)
            if finishing && check == .confirmed { return (ReplyFixture.bodies.count, LastStep.reply(to: proposed).message) }
        }
        XCTFail("The request did not end")
        return (ReplyFixture.bodies.count, nil)
    }

    func testAMarkedAndConfirmedActionSavesTheLastCall() async throws {
        let marked = #"{"action":"click","control":2,"message":"Sent the email","last":true}"#
        let done = #"{"action":"done","message":"Sent the email"}"#
        // One step: one call instead of two.
        var result = try await run("send the email", replies: [marked, done], check: .confirmed)
        XCTAssertEqual(result.calls, 1)
        XCTAssertEqual(result.reply, "Sent the email")
        // Two steps: two calls instead of three.
        let typed = #"{"action":"type","text":"weather in Paris"}"#
        let entered = #"{"action":"key","text":"return","message":"Searched for weather in Paris","last":true}"#
        result = try await run("search for weather in Paris", replies: [typed, entered, done], check: .confirmed)
        XCTAssertEqual(result.calls, 2)
        XCTAssertEqual(result.reply, "Searched for weather in Paris")
    }

    func testAMarkedActionThatChangedNothingIsLookedAtAgain() async throws {
        let marked = #"{"action":"click","control":2,"message":"Sent the email","last":true}"#
        let done = #"{"action":"done","message":"The email is sent"}"#
        let result = try await run("send the email", replies: [marked, done], check: .unconfirmed)
        XCTAssertEqual(result.calls, 2)
        XCTAssertEqual(result.reply, "The email is sent")
        // The step goes back to the model as executed, without the mark.
        let executed = try XCTUnwrap(executedSteps(in: ReplyFixture.bodies.last ?? ""))
        let steps = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(executed.utf8)) as? [[String: Any]])
        XCTAssertEqual(steps.count, 1)
        XCTAssertEqual(Set(steps.first?.keys.map { $0 } ?? []), ["action", "control", "message"])
    }

    /// The executed steps listed in the instruction a request body carries.
    private func executedSteps(in body: String) -> String? {
        guard let root = try? JSONSerialization.jsonObject(with: Data(body.utf8)) as? [String: Any],
              let messages = root["messages"] as? [[String: Any]],
              let parts = messages.first?["content"] as? [[String: Any]],
              let text = parts.first?["text"] as? String,
              let line = text.components(separatedBy: "\n").first(where: { $0.hasPrefix("Already executed this turn: ") })
        else { return nil }
        return String(line.dropFirst("Already executed this turn: ".count))
    }

    func testTheMarkOnTheFirstStepOfARequestWithSeveralPartsIsIgnored() async throws {
        let tab = #"{"action":"key","text":"cmd+t","message":"Opened a new tab","last":true}"#
        let typed = #"{"action":"type","text":"weather"}"#
        let entered = #"{"action":"key","text":"return","message":"Searched for weather","last":true}"#
        let done = #"{"action":"done","message":"Searched for weather"}"#
        let result = try await run("open a new tab and search for weather", replies: [tab, typed, entered, done],
                                   check: .confirmed)
        XCTAssertEqual(result.calls, 3)
        XCTAssertEqual(result.reply, "Searched for weather")
    }

    func testUnmarkedActionsMakeTheSameCallsAsBefore() async throws {
        let click = #"{"action":"click","control":2}"#
        let done = #"{"action":"done","message":"Sent the email"}"#
        for check in [LastStep.Check.confirmed, .unconfirmed] {
            let result = try await run("send the email", replies: [click, done], check: check)
            XCTAssertEqual(result.calls, 2)
            XCTAssertEqual(result.reply, "Sent the email")
        }
    }

    func testATimedRequestEndedByTheMarkRecordsOneCallFewer() async throws {
        final class Lines: @unchecked Sendable {
            private let lock = NSLock()
            private var items: [String] = []
            var all: [String] { lock.withLock { items } }
            func add(_ line: String) { lock.withLock { items.append(line) } }
        }
        let lines = Lines()
        let recorder = TimingRecorder(launch: TimingLaunch(id: "laststep", macOS: "test", options: ["--last-step"]),
                                      output: { line, _ in lines.add(line) })
        let timing = recorder.start("send the email", spoken: false, rule: false, queued: false, route: "model")
        let marked = #"{"action":"click","control":2,"message":"Sent the email","last":true}"#
        let result = try await Timings.$current.withValue(timing) {
            try await run("send the email", replies: [marked], check: .confirmed)
        }
        timing.replied(result.reply)
        timing.ended()
        recorder.flush()
        let line = try XCTUnwrap(lines.all.first)
        let record = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any])
        XCTAssertEqual(record["model_calls"] as? Int, 1)
        XCTAssertEqual(record["outcome"] as? String, "done")
        XCTAssertEqual(record["reply_characters"] as? Int, "Sent the email".count)
        XCTAssertEqual(record["options"] as? [String], ["--last-step"])
        XCTAssertEqual(TimingLaunch.optionalFeatures, ["--warm-connection", "--last-step"])
        XCTAssertEqual(TimingLaunch.current().options, [])
    }
}
