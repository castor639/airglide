import AppKit
import XCTest
@testable import Airglide

/// Built-ins a recognizer wrote a little wrong on a real Mac, taken where the meaning is plain and asked about where not.
final class MisheardBuiltInsTests: XCTestCase {
    @MainActor
    func testChartToRunTogetherAndAnAddressWithoutItsAt() {
        let worker = Worker()
        func address(_ request: String) -> String? {
            guard case .chartDraft(let address)? = ConversationTool(request, current: worker, spoken: true) else { return nil }
            return address
        }
        XCTAssertEqual(address("Email the chartto alex@example.com"), "alex@example.com")
        XCTAssertEqual(address("draft the chartto alex at example dot com"), "alex@example.com")
        XCTAssertEqual(address("Draft the chart to Alex example.com."), "alex@example.com")
        XCTAssertEqual(address("email the chart to alex example.com"), "alex@example.com")
        // Run together with no name to tell apart, the address is asked about, never guessed.
        XCTAssertEqual(address("draft the chartto Alexanexample.com"), "Alexanexample.com")
        XCTAssertEqual(address("Email the chartto Alexanexample.com"), "Alexanexample.com")
        // Words that hold no address keep what they did before.
        XCTAssertEqual(address("Draft the chart to Alex"), "Alex")
        for request in ["email the chart to Alex", "email the chart today", "send the chart to the team",
                        "email the chart to alex example"] {
            XCTAssertNil(address(request), request)
        }
    }

    func testAnAddressWithoutItsAtIsOnlyANameAndADomain() {
        XCTAssertEqual(EmailAddress.withoutAt("alex example.com"), "alex@example.com")
        for words in ["Alexanexample.com", "the team example.com", "alex example", "alex@example.com", "Alex"] {
            XCTAssertNil(EmailAddress.withoutAt(words), words)
        }
        XCTAssertTrue(EmailAddress.looksMisheard("Alexanexample.com"))
        XCTAssertFalse(EmailAddress.looksMisheard("Alex"))
        XCTAssertFalse(EmailAddress.looksMisheard("alex@example.com"))
    }

    @MainActor
    func testAMisheardAddressIsAskedAbout() async throws {
        let display = Desktop(screen: try XCTUnwrap(NSScreen.main))
        do {
            _ = try await ConversationTool.chartDraft("Alexanexample.com").perform("draft the chartto Alexanexample.com",
                                                                                 worker: Worker(), display: display,
                                                                                 config: Settings())
            XCTFail("A misheard address should be asked about")
        } catch {
            XCTAssertEqual(error.localizedDescription, "Which address should get the draft? I heard “Alexanexample.com”.")
        }
    }

    @MainActor
    func testFineTakesAroundTheClockAddsTheTicks() async throws {
        XCTAssertTrue(EditingTools.accepts("Add fine takes around the clock"))
        // Without the clock named, takes are no ticks.
        XCTAssertFalse(EditingTools.accepts("add fine takes"))
        XCTAssertFalse(EditingTools.accepts("add takes to the timeline"))
        guard case .editing? = ConversationTool("Add fine takes around the clock", current: Worker(), spoken: true) else {
            return XCTFail("The ticks are decided here")
        }
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("ticks-" + UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let tools = EditingTools(outputDirectory: folder)
        defer { tools.close() }
        let display = Desktop(screen: try XCTUnwrap(NSScreen.main))
        _ = try await tools.perform("Draw a clock", display: display)
        _ = try await tools.perform("Add fine takes around the clock", display: display)
        XCTAssertGreaterThan(tools.vector.inspectClock().fineTickCount, 0)
    }
}
