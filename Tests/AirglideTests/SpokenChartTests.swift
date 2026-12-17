import AppKit
import XCTest
@testable import Airglide

/// "Make a bar chart of 4, 8, 15, 16 and 23" draws the chart from the spoken numbers with no model.
final class SpokenChartTests: XCTestCase {
    func testNumbersAsSpokenDrawThatChart() throws {
        for words in ["Make a bar chart of 4, 8, 15, 16 and 23", "make a bar chart of 4 8 15 16 and 23",
                      "Can you make a bar chart of 4, 8, 15, 16 and 23?",
                      "Make a bar chart of four, eight, fifteen, sixteen and twenty-three."] {
            let command = try XCTUnwrap(MacCommand.direct(words), words)
            XCTAssertEqual(command.action, .bar, words)
            XCTAssertEqual(command.labels, ["1", "2", "3", "4", "5"], words)
            XCTAssertEqual(command.values, [4, 8, 15, 16, 23], words)
            XCTAssertEqual(command.title, "4, 8, 15, 16 and 23", words)
            XCTAssertEqual(try ChartData(command, previous: nil).previewReply, "Opened a bar chart of 4, 8, 15, 16 and 23 in Preview")
        }
        let labeled = try XCTUnwrap(MacCommand.direct("make a bar chart of monday 40 tuesday 90"))
        XCTAssertEqual(labeled.labels, ["Monday", "Tuesday"])
        XCTAssertEqual(labeled.values, [40, 90])
        XCTAssertEqual(MacCommand.direct("Draw a pie chart of 30 and 70")?.action, .pie)
        XCTAssertEqual(MacCommand.direct("make a doughnut chart of north 12, south 18 and east 5")?.action, .donut)
    }

    func testWordsThatAreNotTwoToEightNumbersStayAsTheyWere() {
        for words in ["make a bar chart of the selected table", "make a bar chart of 4", "make a chart of sales",
                      "make a bar chart of 1 2 3 4 5 6 7 8 9", "make a bar chart of monday 40 90", "make a bar chart of 0 and 0",
                      "make a line chart of 4 and 8", "make a bar chart of 4 and 8 and email it"] {
            XCTAssertNil(MacCommand.direct(words), words)
        }
        XCTAssertEqual(MacCommand.direct("Make it a pie chart")?.action, .pie)
        XCTAssertNil(MacCommand.direct("Make it a donut chart with updated numbers"))
    }

    @MainActor
    func testTheSpokenChartNeedsNoModel() async throws {
        let log = try PlannedStepLog()
        defer { log.close() }
        guard case .command(let command)? = await log.run("Make a bar chart of 4, 8, 15, 16 and 23").first else {
            return XCTFail("The chart is decided here")
        }
        XCTAssertEqual(command.values, [4, 8, 15, 16, 23])
    }
}
