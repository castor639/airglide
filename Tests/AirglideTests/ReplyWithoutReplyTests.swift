import AppKit
import XCTest
@testable import Airglide

/// "Make it way bigger" and "get rid of that" change the reply on screen, and never go to a model as a desktop action.
final class ReplyWithoutReplyTests: XCTestCase {
    @MainActor
    func testWordsThatCanOnlyMeanTheReply() {
        for words in ["Make it way bigger", "make it way bigger.", "Write that in red", "Get rid of that", "get rid of that please",
                      "Okay, nice. Um, get rid of that.", "dismiss it", "make it bold"] {
            XCTAssertTrue(Session.changesOnlyAReply(words), words)
        }
        // These can mean a window too, so they go on as before.
        for words in ["close it", "hide that", "remove that", "open notes", "make it a pie chart", "zoom in"] {
            XCTAssertFalse(Session.changesOnlyAReply(words), words)
        }
    }

    @MainActor
    func testWithNoReplyShowingTheyAreAnsweredHere() async throws {
        let log = try PlannedStepLog()
        defer { log.close() }
        for words in ["Make it way bigger", "Get rid of that"] {
            let steps = await log.run(words)
            XCTAssertTrue(steps.isEmpty, "\(words): \(steps)")
            XCTAssertEqual(log.session.status, "There’s no reply on screen to change.", words)
        }
        // Words that can mean a window still go on as before.
        _ = await log.run("close it")
        XCTAssertEqual(log.session.status, "Choose a model in Settings to continue.")
    }

    @MainActor
    func testWithAReplyShowingTheyChangeIt() async throws {
        let log = try PlannedStepLog()
        defer { log.close() }
        _ = await log.run("Can you hear me?")
        XCTAssertNotNil(log.session.reply)
        log.session.submit("Make it way bigger", spoken: true)
        XCTAssertGreaterThan(log.session.reply?.style.scale ?? 1, 1)
        log.session.submit("Get rid of that", spoken: true)
        XCTAssertNil(log.session.reply)
        XCTAssertNotEqual(log.session.status, "There’s no reply on screen to change.")
    }
}
