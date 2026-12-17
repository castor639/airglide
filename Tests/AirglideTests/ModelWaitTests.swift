import XCTest
@testable import Airglide

/// A request that always fails to connect.
private final class UnreachableFixture: URLProtocol {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() { client?.urlProtocol(self, didFailWithError: URLError(.cannotConnectToHost)) }
    override func stopLoading() {}
}

/// While a model call is out, the worker's progress line says what it waits for, counting the seconds,
/// and after a long wait how to stop it. The line goes once the answer comes back.
final class ModelWaitTests: XCTestCase {
    override func tearDown() {
        ReplyFixture.reset()
        super.tearDown()
    }

    func testTheLineNamesTheModelAndCountsTheSeconds() {
        XCTAssertNil(ModelWait.line(model: "gpt-6-luna", provider: .chat, elapsed: .zero))
        XCTAssertNil(ModelWait.line(model: "gpt-6-luna", provider: .chat, elapsed: .milliseconds(999)))
        XCTAssertEqual(ModelWait.line(model: "gpt-6-luna", provider: .chat, elapsed: .seconds(1)), "Waiting for gpt-6-luna · 1s")
        XCTAssertEqual(ModelWait.line(model: " gpt-6-luna ", provider: .chat, elapsed: .milliseconds(4700)),
                       "Waiting for gpt-6-luna · 4s")
        XCTAssertEqual(ModelWait.line(model: "", provider: .custom, elapsed: .seconds(2)), "Waiting for Custom JSON · 2s")
        XCTAssertEqual(ModelWait.line(model: "gpt-6-luna", provider: .chat, elapsed: .milliseconds(7999)),
                       "Waiting for gpt-6-luna · 7s")
        // A long wait says how to end it, still counting, on the same line.
        XCTAssertEqual(ModelWait.line(model: "gpt-6-luna", provider: .chat, elapsed: .seconds(8)),
                       "Waiting for gpt-6-luna · 8s · Press Stop to end it")
        XCTAssertEqual(ModelWait.line(model: "gpt-6-luna", provider: .chat, elapsed: .seconds(16), listening: true),
                       "Waiting for gpt-6-luna · 16s · Press Stop or say “stop” to end it")
    }

    @MainActor
    func testTheLineCountsWhileTheCallIsOutAndGoesWhenItEnds() async throws {
        let worker = Worker()
        worker.progress = "Working"
        let line = ModelWaitLine(worker: worker, model: "gpt-6-luna", provider: .chat)
        line.show(true)
        XCTAssertEqual(worker.progress, "Working")
        try await Task.sleep(for: .milliseconds(1300))
        XCTAssertEqual(worker.progress, "Waiting for gpt-6-luna · 1s")
        line.show(false)
        XCTAssertEqual(worker.progress, "Working")
        // Nothing keeps counting once the call is over.
        try await Task.sleep(for: .milliseconds(1200))
        XCTAssertEqual(worker.progress, "Working")

        // A quick answer never shows the line.
        line.show(true)
        try await Task.sleep(for: .milliseconds(200))
        line.show(false)
        try await Task.sleep(for: .milliseconds(1100))
        XCTAssertEqual(worker.progress, "Working")

        // Something else taking the line, such as a usage pause, keeps it.
        line.show(true)
        try await Task.sleep(for: .milliseconds(1200))
        worker.progress = "Paused"
        try await Task.sleep(for: .milliseconds(1100))
        XCTAssertEqual(worker.progress, "Paused")
        line.show(false)
        XCTAssertEqual(worker.progress, "Paused")
    }

    func testTheLineIsWhatTheMarkAndBarShow() {
        for folded in [true, false] {
            let presentation = StatusPresentation.resolve(
                workerTitle: "search for weather in Paris", workerProgress: "Waiting for gpt-6-luna · 4s",
                workerRunning: true, workerError: nil, sessionStatus: "", selected: true, team: false, folded: folded,
                pending: nil, listening: false, speaking: false, synthesizing: false, previewing: false)
            XCTAssertEqual(presentation.caption, "Waiting for gpt-6-luna · 4s · search for weather in Paris")
            XCTAssertTrue(presentation.showBadge)
            XCTAssertTrue(presentation.showStop)
            XCTAssertEqual(presentation.state, .working)
        }
    }

    @MainActor
    func testTheClientSaysWhenItsRequestLeavesAndWhenItEnds() async throws {
        final class Events {
            var all: [Bool] = []
        }
        let events = Events()
        let settings = Settings(provider: .chat, endpoint: "https://fixture.invalid/v1/chat/completions", model: "gpt-6-luna")
        let answer = try JSONSerialization.data(withJSONObject: ["choices": [["finish_reason": "stop",
            "message": ["content": #"{"action":"done","message":"ok"}"#]]]])
        ReplyFixture.reset()
        ReplyFixture.replies = [(200, answer), (500, Data())]
        var client = try Client(settings, key: "fixture-key", session: ReplyFixture.session())
        client.onWait = { events.all.append($0) }
        _ = try await client.nextOnce(prompt: "hello", jpeg: Data(), previous: [], history: [], strict: false)
        XCTAssertEqual(events.all, [true, false])
        do {
            _ = try await client.nextOnce(prompt: "hello", jpeg: Data(), previous: [], history: [], strict: false)
            XCTFail("An HTTP 500 answer was read as an action")
        } catch {}
        XCTAssertEqual(events.all, [true, false, true, false])

        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [UnreachableFixture.self]
        var unreachable = try Client(settings, key: "fixture-key", session: URLSession(configuration: config))
        unreachable.onWait = { events.all.append($0) }
        do {
            _ = try await unreachable.nextOnce(prompt: "hello", jpeg: Data(), previous: [], history: [], strict: false)
            XCTFail("An unreachable model answered")
        } catch {}
        XCTAssertEqual(events.all, [true, false, true, false, true, false])
    }
}
