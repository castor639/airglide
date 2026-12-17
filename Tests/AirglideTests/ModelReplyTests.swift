import AppKit
import XCTest
@testable import Airglide

/// Fixture replies in the shapes chat, reasoning and local models return. None comes from a live model.
final class ModelReplyTests: XCTestCase {
    override func tearDown() {
        ReplyFixture.reset()
        super.tearDown()
    }

    /// The provider that speaks the Messages API, picked by its endpoint.
    private let messagesProvider = Provider.allCases.first { $0.endpoint.hasSuffix("/v1/messages") }!

    private func client(_ provider: Provider = .chat, endpoint: String? = nil, session: URLSession? = nil) throws -> Client {
        let settings = Settings(provider: provider, endpoint: endpoint ?? provider.endpoint, model: "fixture-model")
        if let session { return try Client(settings, key: "fixture-key", session: session) }
        return try Client(settings, key: "fixture-key")
    }

    private func chat(_ content: String, finish: String = "stop") -> Data {
        let body: [String: Any] = ["choices": [["finish_reason": finish, "message": ["content": content]]]]
        return try! JSONSerialization.data(withJSONObject: body)
    }

    private func kind(_ body: () throws -> Any) -> ModelReplyIssue.Kind? {
        do {
            _ = try body()
            return nil
        } catch let issue as ModelReplyIssue {
            return issue.kind
        } catch {
            return nil
        }
    }

    func testRecoversTheActionFromReasoningFencesAndSentences() throws {
        let close = Action(action: .key, text: "return")
        let wrapped = [
            #"{"action":"key","text":"return"}"#,
            "```json\n{\"action\":\"key\",\"text\":\"return\"}\n```",
            "Sure.\n```\n{\"action\":\"key\",\"text\":\"return\"}\n```\nDone.",
            "<think>The user wants Return. {not json} I will press it.</think>\n{\"action\":\"key\",\"text\":\"return\"}",
            "Pressing Return now: {\"action\":\"key\",\"text\":\"return\"} Hope that helps!"
        ]
        let adapter = try client()
        for reply in wrapped {
            XCTAssertEqual(try adapter.decode(chat(reply)), close, reply)
        }
        // Braces inside the message do not cut the object short.
        let braces = "Done: {\"action\":\"done\",\"message\":\"Closed {tab}\"}"
        XCTAssertEqual(try adapter.decode(chat(braces)).message, "Closed {tab}")
        XCTAssertEqual(ModelReply.object(in: "<thinking>plan</thinking> {\"action\":\"done\"}"), #"{"action":"done"}"#)
    }

    func testProseRefusalsAndBrokenRepliesAreNeverReadAsActions() throws {
        let adapter = try client()
        let cases: [(String, ModelReplyIssue.Kind)] = [
            ("To close a tab, press Command+W. You can also click the x on the tab.", .words),
            ("I can't control your computer, but you can press Command+W.", .words),
            ("{\"action\":\"key\",\"text\":\"cm", .invalid),
            ("{\"action\":\"close_tab\"}", .invalid),
            ("{\"action\":\"key\",\"text\":\"cmd+option+escape\"}", .invalid),
            ("{\"action\":\"click\",\"x\":44,\"y\":32}", .invalid),
            ("{\"action\":\"done\"} or {\"action\":\"key\",\"text\":\"return\"}", .invalid),
            ("<think>The user wants to close a tab and I am still", .invalid),
            ("", .invalid)
        ]
        for (reply, expected) in cases {
            XCTAssertEqual(kind { try adapter.decode(chat(reply)) }, expected, reply)
        }
        XCTAssertEqual(kind { try adapter.decode(chat(#"{"action":"key","text":"return"}"#, finish: "length")) }, .cutOff)
        let refusal: [String: Any] = ["choices": [["finish_reason": "stop",
                                                   "message": ["content": NSNull(), "refusal": "I can't help with that."]]]]
        XCTAssertEqual(kind { try adapter.decode(JSONSerialization.data(withJSONObject: refusal)) }, .declined)
        // A done that refuses or explains how counts as words only when the request asked Airglide to act.
        let howTo = chat(#"{"action":"done","message":"To close a tab, press Command+W."}"#)
        XCTAssertEqual(kind { try adapter.decode(howTo, expectsAction: true) }, .words)
        XCTAssertEqual(try adapter.decode(howTo).message, "To close a tab, press Command+W.")
        XCTAssertEqual(try adapter.decode(chat(#"{"action":"done","message":"Paris"}"#), expectsAction: true).message, "Paris")
    }

    func testProviderStopReasonsSayWhatHappened() throws {
        let messagesClient = try client(messagesProvider)
        func messages(_ reason: String) -> Data {
            try! JSONSerialization.data(withJSONObject: ["stop_reason": reason,
                                                         "content": [["type": "thinking", "thinking": "Let me"]]])
        }
        XCTAssertEqual(kind { try messagesClient.decode(messages("max_tokens")) }, .cutOff)
        XCTAssertEqual(kind { try messagesClient.decode(messages("refusal")) }, .declined)
        do {
            _ = try messagesClient.decode(messages("max_tokens"))
        } catch {
            XCTAssertEqual(error.localizedDescription,
                           "This model’s reply was cut off before it chose an action. " + ModelReplyIssue.advice)
            XCTAssertFalse(error.localizedDescription.contains("response path"))
        }
        do {
            _ = try messagesClient.decode(messages("refusal"))
        } catch {
            XCTAssertEqual(error.localizedDescription, "This model declined to choose an action. " + ModelReplyIssue.advice)
        }
        let gemini = try client(.gemini)
        func candidate(_ reason: String) -> Data {
            try! JSONSerialization.data(withJSONObject: ["candidates": [["finishReason": reason,
                                                                         "content": ["parts": [["text": "{"]]]]]])
        }
        XCTAssertEqual(kind { try gemini.decode(candidate("MAX_TOKENS")) }, .cutOff)
        XCTAssertEqual(kind { try gemini.decode(candidate("SAFETY")) }, .declined)
        let blocked = try JSONSerialization.data(withJSONObject: ["promptFeedback": ["blockReason": "SAFETY"]])
        XCTAssertEqual(kind { try gemini.decode(blocked) }, .declined)
        XCTAssertEqual(ModelReplyIssue(kind: .words).localizedDescription,
                       "This model answered in words instead of an action, so Airglide can’t act on it. "
                       + "Pick a model that passes Test request in Manage Models, or say a built-in command like “close this tab”.")
    }

    func testAsksOnceMoreStricterThenSaysItPlainly() async throws {
        let session = ReplyFixture.session()
        let adapter = try client(endpoint: "https://fixture.invalid/v1/chat/completions", session: session)

        ReplyFixture.replies = [(200, chat("To close a tab, press Command+W.")), (200, chat(#"{"action":"key","text":"return"}"#))]
        let action = try await adapter.next(prompt: "press return", jpeg: Data([1]), previous: [], history: [])
        XCTAssertEqual(action, Action(action: .key, text: "return"))
        XCTAssertEqual(ReplyFixture.bodies.count, 2)
        XCTAssertFalse(ReplyFixture.bodies[0].contains("Your last reply could not be used"))
        XCTAssertTrue(ReplyFixture.bodies[1].contains("Your last reply could not be used"))
        XCTAssertTrue(ReplyFixture.bodies[1].contains("Allowed actions: point, highlight, done"))

        ReplyFixture.reset()
        ReplyFixture.replies = [(200, chat("I can't control your computer.")), (200, chat("Sorry, I still can't."))]
        do {
            _ = try await adapter.next(prompt: "press return", jpeg: Data(), previous: [], history: [])
            XCTFail("Prose twice became an action")
        } catch let issue as ModelReplyIssue {
            XCTAssertEqual(issue.kind, .words)
        }
        XCTAssertEqual(ReplyFixture.bodies.count, 2)

        // A failed request is not asked again.
        ReplyFixture.reset()
        ReplyFixture.replies = [(500, Data("{}".utf8)), (200, chat(#"{"action":"done"}"#))]
        do {
            _ = try await adapter.next(prompt: "hello", jpeg: Data(), previous: [], history: [])
            XCTFail("Server error became an action")
        } catch is ModelReplyIssue {
            XCTFail("Server error was read as a model reply")
        } catch {}
        XCTAssertEqual(ReplyFixture.bodies.count, 1)

        // A first reply that already works asks nothing more.
        ReplyFixture.reset()
        ReplyFixture.replies = [(200, chat(#"{"action":"done","message":"Hi"}"#))]
        _ = try await adapter.next(prompt: "hello", jpeg: Data(), previous: [], history: [])
        XCTAssertEqual(ReplyFixture.bodies.count, 1)
    }

    func testMacToolsPlanAsksOnceMoreWhenItExplainsInsteadOfActing() async throws {
        let session = ReplyFixture.session()
        let planner = try client(.tools, endpoint: "http://127.0.0.1:8080/v1/chat/completions", session: session)
        let howTo = chat(#"{"action":"answer","text":"To close a tab in Chrome, press Command+W."}"#)
        ReplyFixture.replies = [(200, howTo), (200, howTo)]
        do {
            _ = try await planner.plan("close the chrome tab", context: "", expectsAction: true)
            XCTFail("A how-to answer counted as acting")
        } catch let issue as ModelReplyIssue {
            XCTAssertEqual(issue.kind, .words)
        }
        XCTAssertEqual(ReplyFixture.bodies.count, 2)
        XCTAssertTrue(ReplyFixture.bodies[1].contains("Your last reply could not be used"))

        // A question still gets its answer, and a prose reply is asked again before it fails.
        ReplyFixture.reset()
        ReplyFixture.replies = [(200, chat("<think>easy</think> The answer is 4.")),
                                (200, chat(#"{"action":"answer","text":"4"}"#))]
        guard case .command(let answer) = try await planner.plan("what is two plus two", context: "") else {
            return XCTFail("Expected the answer tool")
        }
        XCTAssertEqual(answer.text, "4")
        XCTAssertEqual(ReplyFixture.bodies.count, 2)
    }

    func testModelsMayPressOnlyShortcutsFromTheList() async throws {
        let acting = try Client.instruction(prompt: "close this tab", previous: [], history: [], control: true)
        XCTAssertTrue(acting.contains(#"{"action":"key","text":"cmd+w"}"#))
        XCTAssertTrue(acting.contains("cmd+t (new tab)"))
        XCTAssertTrue(acting.contains("press it instead of explaining how"))
        let guiding = try Client.instruction(prompt: "close this tab", previous: [], history: [], control: false)
        XCTAssertFalse(guiding.contains("cmd+t (new tab)"))
        XCTAssertTrue(MacCommand.instructions.contains(#"{"action":"key","text":"cmd+t"}"#))
        XCTAssertTrue(MacCommand.instructions.contains("cmd+w (close tab or window)"))

        guard case .shortcut(let shortcut) = try Client.macPlan(from: Data(#"{"action":"key","text":"Command-T"}"#.utf8)) else {
            return XCTFail("Expected a shortcut")
        }
        XCTAssertEqual(shortcut.text, "cmd+t")
        for refused in [#"{"action":"key","text":"cmd+shift+t"}"#, #"{"action":"key"}"#, #"{"action":"key","text":"cmd+option+escape"}"#] {
            XCTAssertThrowsError(try Client.macPlan(from: Data(refused.utf8)), refused) { error in
                XCTAssertEqual((error as? ModelReplyIssue)?.kind, .invalid)
            }
        }
        XCTAssertEqual(try client().decode(chat(#"{"action":"key","text":"Command+W"}"#)).text, "cmd+w")

        let session = ReplyFixture.session()
        let planner = try client(.tools, endpoint: "http://127.0.0.1:8080/v1/chat/completions", session: session)
        ReplyFixture.replies = [(200, chat(#"{"action":"key","text":"cmd+option+escape"}"#)),
                                (200, chat(#"{"action":"key","text":"cmd+w"}"#))]
        guard case .shortcut(let close) = try await planner.plan("close the chrome tab", context: "", expectsAction: true) else {
            return XCTFail("Expected a shortcut")
        }
        XCTAssertEqual(close.text, "cmd+w")
        XCTAssertEqual(ReplyFixture.bodies.count, 2)
    }

    func testOnlyRequestsToActCountAsActing() {
        for request in ["close the chrome tab", "can you click the blue button", "type hello world", "scroll down",
                        "move the mouse to the top left", "double click the icon", "open the file menu", "go back"] {
            XCTAssertTrue(DesktopRequest.asksToAct(request), request)
        }
        for request in ["what is the capital of france", "how do i close a tab", "tell me a joke", "open notes",
                        "where is the save button", "explain this error", "move on"] {
            XCTAssertFalse(DesktopRequest.asksToAct(request), request)
        }
    }

    func testRequestsToActNameTheMissingSwitchOrPermission() {
        func caps(actions: Bool, accessibility: Bool, screen: Bool = true, recording: Bool = true) -> PlannerCapabilities {
            PlannerCapabilities(usesScreen: screen, allowActions: actions, screenPermissionGranted: recording,
                                accessibilityGranted: accessibility)
        }
        XCTAssertNil(caps(actions: true, accessibility: true).actingBlocker)
        XCTAssertEqual(caps(actions: false, accessibility: true).actingBlocker,
                       "Turn on “Allow desktop actions” for this model in Manage Models so Airglide can act.")
        XCTAssertEqual(caps(actions: true, accessibility: false).actingBlocker,
                       "Airglide needs Accessibility to act. Enable it in Airglide → Permissions.")
        XCTAssertEqual(caps(actions: false, accessibility: false).actingBlocker,
                       "Turn on “Allow desktop actions” for this model in Manage Models and enable Accessibility in Airglide → Permissions so Airglide can act.")
        XCTAssertNil(caps(actions: true, accessibility: true).sightBlocker)
        XCTAssertTrue(caps(actions: true, accessibility: true, screen: false).sightBlocker?.contains("Use screen context") == true)
        XCTAssertTrue(caps(actions: true, accessibility: true, recording: false).sightBlocker?.contains("Screen Recording") == true)
    }

    @MainActor
    func testTextOnlyRequestToActNamesTheSwitchInsteadOfAskingTheModel() async throws {
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)))
        defer { session.stop() }
        session.launchSettings = Settings(provider: .chat, endpoint: "https://fixture.invalid/v1/chat/completions",
                                          model: "text-model", allowActions: false, screenContext: false, keyScope: UUID())
        session.submit("drag the file onto the desktop")
        await session.current.task?.value
        XCTAssertEqual(session.current.error?.contains("Allow desktop actions"), true, session.current.error ?? "")
    }
}

/// Serves queued fixture replies and keeps each request body.
final class ReplyFixture: URLProtocol {
    private static let lock = NSLock()
    private static var _replies: [(Int, Data)] = []
    private static var _bodies: [String] = []

    static var replies: [(Int, Data)] {
        get { lock.withLock { _replies } }
        set { lock.withLock { _replies = newValue } }
    }

    static var bodies: [String] { lock.withLock { _bodies } }

    static func reset() {
        lock.withLock {
            _replies = []
            _bodies = []
        }
    }

    static func session() -> URLSession {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [ReplyFixture.self]
        return URLSession(configuration: config)
    }

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        var body = request.httpBody ?? Data()
        if body.isEmpty, let stream = request.httpBodyStream {
            stream.open()
            var buffer = [UInt8](repeating: 0, count: 4096)
            while stream.hasBytesAvailable {
                let count = stream.read(&buffer, maxLength: buffer.count)
                guard count > 0 else { break }
                body.append(buffer, count: count)
            }
            stream.close()
        }
        let reply = Self.lock.withLock { () -> (Int, Data) in
            Self._bodies.append(String(decoding: body, as: UTF8.self))
            return Self._replies.isEmpty ? (500, Data()) : Self._replies.removeFirst()
        }
        let response = HTTPURLResponse(url: request.url!, statusCode: reply.0, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: reply.1)
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}
