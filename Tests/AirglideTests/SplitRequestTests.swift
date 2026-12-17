import AppKit
import XCTest
@testable import Airglide

/// "Open Calculator and add 2 and 2" runs the rest once the app is in front, and nothing is left showing as running.
/// The open runs for real here, with only Launch Services stood in for, so it can be held in flight.
final class SplitRequestTests: XCTestCase {
    @MainActor
    private final class LaunchGate {
        private(set) var released = false
        func open() { released = true }
        func wait() async throws {
            while !released { try await Task.sleep(for: .milliseconds(5)) }
        }
    }

    @MainActor
    private func log(launch: @escaping @MainActor (AppTarget) async throws -> Void) throws -> PlannedStepLog {
        try XCTSkipIf(NSWorkspace.shared.frontmostApplication?.bundleIdentifier?.lowercased() == Calculator.bundle,
                      "Calculator is in front here, so nothing would open.")
        let log = try PlannedStepLog()
        log.passes = { step in
            if case .open = step { return true }
            return false
        }
        log.session.appLaunch = launch
        return log
    }

    @MainActor
    private func waitUntil(_ condition: () -> Bool) async {
        let deadline = ContinuousClock.now + .seconds(3)
        while !condition() && ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(5))
        }
    }

    @MainActor
    func testTheRestRunsOnceTheAppIsInFrontAndARevisedRepeatChangesNothing() async throws {
        let gate = LaunchGate()
        let log = try log { _ in try await gate.wait() }
        defer { log.close() }
        let session = log.session
        session.submit("Open calculator and add two and two", spoken: true)
        let worker = session.current
        await waitUntil { worker.progress == "Opening Calculator" }
        XCTAssertEqual(worker.progress, "Opening Calculator")
        XCTAssertEqual(worker.queue.count, 1)
        // The recognizer writes the same words again with digits while the open is in flight.
        session.submit("Open calculator and add 2 and 2", spoken: true)
        XCTAssertEqual(worker.queue.count, 1, "A repeat of the request in hand waits nowhere")
        XCTAssertTrue(worker.running)
        XCTAssertEqual(worker.progress, "Opening Calculator")
        gate.open()
        await waitUntil { !session.running }
        XCTAssertEqual(log.steps.count, 2, "\(log.steps)")
        guard case .open(let app)? = log.steps.first, case .calculation("2+2")? = log.steps.last else {
            return XCTFail("\(log.steps)")
        }
        XCTAssertEqual(app.name, "Calculator")
        XCTAssertEqual(session.reply?.text, "2 plus 2 is 4")
        XCTAssertEqual(worker.progress, "")
        XCTAssertNil(worker.error)
        XCTAssertTrue(worker.queue.isEmpty)
    }

    @MainActor
    func testAnOpenThatEndsWithoutFinishingSaysSoAndDropsTheRest() async throws {
        let log = try log { _ in try await Task.sleep(for: .seconds(30)) }
        defer { log.close() }
        let session = log.session
        session.submit("Open calculator and add two and two", spoken: true)
        let worker = session.current
        await waitUntil { worker.progress == "Opening Calculator" }
        // Something ends the task without stopping the assistant, as a launch cancelled elsewhere does.
        worker.task?.cancel()
        await waitUntil { !worker.running }
        XCTAssertFalse(worker.running, "No caption stays on with nothing running")
        XCTAssertEqual(worker.error, Session.stoppedEarly)
        XCTAssertEqual(session.status, Session.stoppedEarly + " Didn’t run “add two and two”.")
        XCTAssertTrue(worker.queue.isEmpty)
        XCTAssertFalse(log.steps.contains { if case .calculation = $0 { return true } else { return false } })
    }

    @MainActor
    func testAnOpenThatFailsSaysWhyAndDropsTheRest() async throws {
        let log = try log { target in throw UserIssue("Couldn’t verify a \(target.name) window on this display.") }
        defer { log.close() }
        let steps = await log.run("Open calculator and add two and two")
        let worker = log.session.current
        XCTAssertEqual(worker.error, "Couldn’t verify a Calculator window on this display.")
        XCTAssertEqual(log.session.status, "Couldn’t verify a Calculator window on this display. Didn’t run “add two and two”.")
        XCTAssertFalse(worker.running)
        XCTAssertTrue(worker.queue.isEmpty)
        XCTAssertFalse(steps.contains { if case .calculation = $0 { return true } else { return false } })
    }

    @MainActor
    func testStoppingOrClosingDuringTheOpenSaysTheRestDidNotRun() async throws {
        for close in [false, true] {
            let log = try log { _ in try await Task.sleep(for: .seconds(30)) }
            defer { log.close() }
            let session = log.session
            session.submit("Open calculator and add two and two", spoken: true)
            let worker = session.current
            await waitUntil { worker.progress == "Opening Calculator" }
            if close { session.remove(worker) } else { session.stop() }
            XCTAssertEqual(session.status, "Stopped before “add two and two”.", close ? "close" : "stop")
            // The stopped open ends later; the line stays and nothing more runs.
            await waitUntil { !worker.running }
            XCTAssertEqual(session.status, "Stopped before “add two and two”.", close ? "close" : "stop")
            XCTAssertTrue(worker.queue.isEmpty)
            XCTAssertFalse(log.steps.contains { if case .calculation = $0 { return true } else { return false } })
        }
    }

    @MainActor
    func testARestThatCannotRunSaysWhy() async throws {
        // The open finishes at once, and the rest needs a model this profile does not have.
        let log = try log { _ in }
        defer { log.close() }
        _ = await log.run("Open calculator and tell me a joke")
        XCTAssertEqual(log.session.status, "Choose a model in Settings to continue.")
        XCTAssertEqual(log.session.reply?.text, "Calculator is in front")
    }

    /// The app a test shows in front, and the longest the main actor went without a turn.
    @MainActor
    private final class Desk {
        var front: String?
        var longestGap: Duration = .zero
        private var beat: Task<Void, Never>?

        func listen() {
            beat = Task { @MainActor [weak self] in
                var last = ContinuousClock.now
                while !Task.isCancelled {
                    try? await Task.sleep(for: .milliseconds(10))
                    let now = ContinuousClock.now
                    self?.longestGap = max(self?.longestGap ?? .zero, now - last)
                    last = now
                }
            }
        }

        func stop() { beat?.cancel() }
    }

    @MainActor
    func testWhenALaunchNeverReportsBackTheAppInFrontLetsTheRestOpen() async throws {
        let desk = Desk()
        let log = try PlannedStepLog()
        defer { log.close(); desk.stop() }
        log.passes = { step in
            if case .open = step { return true }
            return false
        }
        log.session.appInFront = { target in desk.front == target.name }
        log.session.appLaunch = { target in
            desk.front = target.name
            // Launch Services never reports back on the first launch, though the app comes to the front.
            if target.name == "Safari" { try await Task.sleep(for: .seconds(60)) }
        }
        desk.listen()
        let started = ContinuousClock.now
        let steps = await log.run("Open Safari and Mail")
        XCTAssertLessThan(ContinuousClock.now - started, .seconds(2), "Neither open waits on the first launch")
        let opened = steps.compactMap { step -> String? in
            if case .open(let target) = step { return target.name }
            return nil
        }
        XCTAssertEqual(opened, ["Safari", "Mail"])
        XCTAssertEqual(log.session.reply?.text, "Mail is in front")
        XCTAssertNil(log.session.current.error)
        XCTAssertFalse(log.session.running)
        XCTAssertLessThan(desk.longestGap, .seconds(1), "The main actor keeps its turns throughout")
    }

    @MainActor
    func testATypedRepeatIsANewRequest() async throws {
        let log = try log { _ in try await Task.sleep(for: .seconds(30)) }
        defer { log.close() }
        let session = log.session
        session.submit("Open calculator and add two and two", spoken: true)
        let worker = session.current
        await waitUntil { worker.progress == "Opening Calculator" }
        session.submit("Open calculator and add two and two")
        XCTAssertEqual(worker.queue.count, 2)
    }

    @MainActor
    func testTheSameWordsWithNumbersInWordsOrDigits() {
        XCTAssertTrue(Session.sameWords("add two and two", "add 2 and 2"))
        XCTAssertTrue(Session.sameWords("Open calculator and add two and two", "Open Calculator and add 2 and 2."))
        XCTAssertFalse(Session.sameWords("add 2 and 3", "add 2 and 2"))
        XCTAssertFalse(Session.sameWords("open calculator", "open calculator and add 2 and 2"))
        XCTAssertFalse(Session.sameWords("", ""))
    }
}
