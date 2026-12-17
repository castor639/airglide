import XCTest
@testable import Airglide

final class SelectedTableChartTests: XCTestCase {
    func testAHeadingRowNamesTheChartAndItsDraft() throws {
        let command = try SelectionImport.chartCommand([["Day", "Visitors"], ["Mon", "120"], ["Tue", "140"], ["Wed", "95"]])
        XCTAssertEqual(command.action, .bar)
        XCTAssertEqual(command.title, "Visitors")
        XCTAssertEqual(command.labels, ["Mon", "Tue", "Wed"])
        XCTAssertEqual(command.values, [120, 140, 95])
        // The chart keeps the title, and an e-mail draft of the chart takes it as its subject.
        XCTAssertEqual(try ChartData(command, previous: nil).title, "Visitors")

        // A heading with an empty corner cell still names the values.
        let cornerless = try SelectionImport.chartCommand([["", "Checks"], ["Live", "2"], ["Fixture", "44"]])
        XCTAssertEqual(cornerless.title, "Checks")
        XCTAssertEqual(cornerless.labels, ["Live", "Fixture"])
    }

    func testRowsWithoutAHeadingKeepTheGenericTitle() throws {
        let command = try SelectionImport.chartCommand([["North", "12"], ["South", "18"]])
        XCTAssertEqual(command.title, "Selected table")
        XCTAssertEqual(command.labels, ["North", "South"])
        XCTAssertEqual(command.values, [12, 18])
    }

    func testOnlyAFirstRowOfWordsIsAHeading() {
        let rejected: [[[String]]] = [
            // A number the app cannot read is a bad row, not a heading.
            [["Mon", "1,200"], ["Tue", "140"], ["Wed", "95"]],
            // A heading below the first row is a bad row too.
            [["Mon", "120"], ["Day", "Visitors"], ["Tue", "140"]],
            // Under a heading every row still needs a label and a value.
            [["Day", "Visitors"], ["Mon", "lots"], ["Tue", "3"]],
            [["Day", "Visitors"], ["", "3"], ["Tue", "4"]],
            [["Day", "Visitors", "Signups"], ["Mon", "3", "1"], ["Tue", "4", "2"]]
        ]
        for rows in rejected {
            XCTAssertThrowsError(try SelectionImport.chartCommand(rows), "\(rows)") { error in
                XCTAssertEqual(error.localizedDescription,
                               "Select two to eight rows of tab-separated labels and values, with or without a heading row.")
            }
        }
        // A heading alone is no table.
        XCTAssertThrowsError(try SelectionImport.chartCommand([["Day", "Visitors"]]))
    }
}
