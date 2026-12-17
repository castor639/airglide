import XCTest
@testable import Airglide

/// "Chart the selected table" is said with "the", "please" and other words around the typed command.
final class SelectedTableWordsTests: XCTestCase {
    func testTheWaysPeopleSayChartTheSelectedTable() {
        for phrase in ["Chart the selected table", "chart the selected table.", "Please chart the selected table",
                       "Can you chart the selected table?", "chart selected table", "Chart select a table.", "Chart selected tables?",
                       "chart this selected table", "Make a chart of the selected table", "make a bar chart from the selected table",
                       "Chart the selected table, please"] {
            XCTAssertEqual(SelectionImport(phrase: phrase), .chart, phrase)
        }
        XCTAssertEqual(SelectionImport(phrase: "Use selected contacts please"), .contacts)
    }

    func testNearMissesAreNoSelectedTable() {
        for phrase in ["chart the selected text", "chart the selected table and email it", "chart the table",
                       "make it a bar chart", "select the table", "chart selected table now with more rows"] {
            XCTAssertNil(SelectionImport(phrase: phrase), phrase)
        }
    }
}
