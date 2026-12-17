import AppKit
import XCTest
@testable import Airglide

/// What the fake test request and the chosen model share with the test.
@MainActor
private final class CheckFixture {
    var settings = Settings(provider: .chat, endpoint: Provider.chat.endpoint, model: "gpt-4.1", keyScope: UUID())
    var tests = 0
    var stopped = false
}

final class SetupCheckSessionTests: XCTestCase {
    private func result(_ status: ProbeStatus, for settings: Settings) -> ProbeResult {
        ProbeResult(status: status, provider: settings.provider, endpoint: settings.endpoint, model: settings.model,
                    httpStatus: status == .verified ? 200 : 401, latencyMs: 25, message: "Fixture",
                    verifiedStructuredAction: status == .verified, provenance: .verifiedProbe)
    }

    private let granted = PermissionSnapshot(screenRecording: true, accessibility: true, microphone: .granted,
                                             speechRecognition: .granted, requestedScreen: true, requestedControl: true)

    @MainActor
    func testCheckIsABuiltInCommand() {
        let worker = Worker()
        for phrase in ["Check my setup.", "what’s missing?", "Why can't you do anything?", "Why isn't it working"] {
            guard case .setupCheck? = ConversationTool(phrase, current: worker, spoken: true) else {
                return XCTFail("Expected the setup check for \(phrase)")
            }
        }
        for phrase in ["what's missing in this list", "check my email", "why can't you open Safari"] {
            if case .setupCheck? = ConversationTool(phrase, current: worker, spoken: true) {
                XCTFail("\(phrase) is an ordinary request")
            }
        }
    }

    @MainActor
    func testTypedAndSpokenCheckAnswersInTheReplyWithoutAModel() async throws {
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)))
        defer { session.stop() }
        session.launchSettings = Settings()
        let expected = SetupCheck.summary(SetupCheck.findings(await SetupFacts.current(settings: Settings())))
        XCTAssertTrue(expected.hasPrefix("No model is chosen. Only the built-in commands work, like opening an app."))

        session.submit("Check my setup")
        await session.current.task?.value
        XCTAssertNil(session.current.error)
        XCTAssertEqual(session.reply?.text, expected)
        XCTAssertEqual(session.status, "")
        XCTAssertEqual(session.workers.count, 1)

        session.submit("What’s missing?", spoken: true)
        await session.current.task?.value
        XCTAssertEqual(session.reply?.text, expected)
        XCTAssertEqual(session.workers.count, 1)
    }

    @MainActor
    func testSetupViewTestsTheModelOnlyWhenAsked() async throws {
        let fixture = CheckFixture()
        let model = SetupCheckModel(settings: { fixture.settings }, keyLookup: { _ in true }, testAction: { settings in
            fixture.tests += 1
            return self.result(.accessDenied, for: settings)
        }, appleSpeech: true)

        // Opening the view reads the settings and the key, and sends nothing.
        XCTAssertEqual(fixture.tests, 0)
        XCTAssertEqual(model.test, .idle)
        XCTAssertEqual(model.note, "Sends a text-only check without screenshots or desktop actions.")
        var facts = model.facts(permissions: granted)
        XCTAssertTrue(SetupCheck.canTest(facts))
        XCTAssertEqual(SetupCheck.findings(facts).map(\.kind), [.screenContext, .actions])

        model.startTest()
        XCTAssertEqual(model.test, .testing)
        XCTAssertEqual(model.note, "Testing your model…")
        try await waitUntil { model.test != .testing }
        XCTAssertEqual(fixture.tests, 1)
        XCTAssertEqual(model.test, .finished(result(.accessDenied, for: fixture.settings)))
        XCTAssertEqual(model.note, "")
        facts = model.facts(permissions: granted)
        XCTAssertEqual(SetupCheck.findings(facts).map(\.kind), [.keyRefused, .screenContext, .actions])

        // Coming back with the same model keeps the result. Another model needs its own test.
        model.refresh()
        XCTAssertNotNil(model.probe)
        fixture.settings.model = "gpt-4.1-mini"
        model.refresh()
        XCTAssertEqual(model.test, .idle)
        XCTAssertNil(model.facts(permissions: granted).probe)
        XCTAssertEqual(fixture.tests, 1)
    }

    @MainActor
    func testSetupViewTestCanBeCancelledAndReportsWhatHappened() async throws {
        let fixture = CheckFixture()
        let slow = SetupCheckModel(settings: { fixture.settings }, keyLookup: { _ in true }, testAction: { _ in
            do {
                try await Task.sleep(for: .seconds(10))
            } catch {
                fixture.stopped = true
                throw error
            }
            return nil
        }, appleSpeech: true)
        slow.startTest()
        XCTAssertEqual(slow.test, .testing)
        slow.cancelTest()
        XCTAssertEqual(slow.test, .cancelled)
        XCTAssertEqual(slow.note, "Test cancelled.")
        try await waitUntil { fixture.stopped }

        let unavailable = SetupCheckModel(settings: { fixture.settings }, keyLookup: { _ in true },
                                          testAction: { _ in nil }, appleSpeech: true)
        unavailable.startTest()
        try await waitUntil { unavailable.test != .testing }
        XCTAssertEqual(unavailable.test, .couldNotStart)
        XCTAssertEqual(unavailable.note, "The test couldn’t start. Check the model in Manage Models.")

        let working = SetupCheckModel(settings: { fixture.settings }, keyLookup: { _ in true },
                                      testAction: { settings in self.result(.verified, for: settings) }, appleSpeech: true)
        working.startTest()
        try await waitUntil { working.test != .testing }
        XCTAssertEqual(working.note, "Your model answered the test.")
    }

    @MainActor
    func testMissingKeyIsFoundWithoutReadingIt() {
        let fixture = CheckFixture()
        var looked: [Settings] = []
        let model = SetupCheckModel(settings: { fixture.settings }, keyLookup: { settings in
            looked.append(settings)
            return false
        }, testAction: { _ in XCTFail("No test without a key"); return nil }, appleSpeech: true)
        let facts = model.facts(permissions: granted)
        XCTAssertEqual(looked, [fixture.settings])
        XCTAssertEqual(SetupCheck.findings(facts).first?.kind, .key)
        XCTAssertFalse(SetupCheck.canTest(facts))
        XCTAssertFalse(SetupCheck.keyStored(for: Settings()))
        XCTAssertFalse(SetupCheck.keyStored(for: .localLaunch))
    }

    @MainActor
    private func waitUntil(timeout: Duration = .seconds(2), condition: @MainActor () -> Bool) async throws {
        let deadline = ContinuousClock.now + timeout
        while !condition() {
            if ContinuousClock.now >= deadline {
                XCTFail("Timed out waiting for condition")
                return
            }
            try await Task.sleep(for: .milliseconds(10))
        }
    }
}
