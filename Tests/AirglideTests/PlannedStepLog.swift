import AppKit
import XCTest
@testable import Airglide

/// A session with no model whose steps are answered in place of the desktop, so a test sees what each request
/// decides without any input reaching this machine.
@MainActor
final class PlannedStepLog {
    let session: Session
    private(set) var steps: [PlannedStep] = []
    /// Steps let through to run as they are, such as an answer that only shows text.
    var passes: (PlannedStep) -> Bool = { _ in false }

    init() throws {
        session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)))
        session.launchSettings = Settings()
        session.standIn = { [unowned self] step in
            self.steps.append(step)
            return self.passes(step) ? nil : Action(action: .done, message: "Done")
        }
    }

    /// The steps one spoken request takes, including what runs after an app it opens. A review is turned down.
    func run(_ words: String) async -> [PlannedStep] {
        session.stop()
        steps = []
        session.submit(words, spoken: true)
        let deadline = ContinuousClock.now + .seconds(3)
        await Task.yield()
        while ContinuousClock.now < deadline {
            if session.pending != nil { session.denyReview() }
            if !session.running && session.pending == nil { break }
            try? await Task.sleep(for: .milliseconds(5))
        }
        return steps
    }

    func close() {
        session.standIn = nil
        session.stop()
    }
}
