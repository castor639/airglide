import AppKit
import XCTest
@testable import Airglide

/// "Open Calculator and press 7, 8, 9" presses the keys in Calculator once it is in front, with no model.
final class CalculatorKeysTests: XCTestCase {
    func testKeysAsSpoken() {
        let keys = [
            "press 7, 8, 9": "789", "Press 7, 8, 9.": "789", "press seven eight nine": "789", "press 7 8 and 9": "789",
            "press 8": "8", "Press eight.": "8", "press 12": "12", "enter 2 plus 2 equals": "2+2=", "hit 1 0 0": "100",
            "press 7 8 9 please": "789"
        ]
        for (words, wanted) in keys {
            XCTAssertEqual(CalculatorKeys.request(words), wanted, words)
        }
        XCTAssertEqual(CalculatorKeys.typed("7 8 9"), "789")
        XCTAssertEqual(CalculatorKeys.typed("2+2="), "2+2=")
    }

    func testOtherKeysAndWordsAreNoCalculatorKeys() {
        for words in ["press enter", "press return", "press tab", "press 1 for yes", "press plus", "press New Game", "press",
                      "press command w", "press 2.5"] {
            XCTAssertNil(CalculatorKeys.request(words), words)
        }
        for text in ["x = 1", "hello", "see you at noon"] {
            XCTAssertNil(CalculatorKeys.typed(text), text)
        }
        // A key such as return keeps its own built-in.
        guard case .keys(let shortcut)? = ShortcutRequest("press enter")?.intent else { return XCTFail("press enter") }
        XCTAssertEqual(shortcut.text, "return")
    }

    @MainActor
    func testOpenCalculatorAndPressTheKeysNeedsNoModel() async throws {
        let log = try PlannedStepLog()
        defer { log.close() }
        let steps = await log.run("Open Calculator and press 7, 8, 9")
        XCTAssertEqual(steps.count, 2, "\(steps)")
        guard case .open(let app)? = steps.first, case .calculatorKeys("789")? = steps.last else {
            return XCTFail("\(steps)")
        }
        XCTAssertEqual(app.name, "Calculator")
        for words in ["press 7, 8, 9", "Press eight."] {
            XCTAssertTrue(log.session.recognizesCommand(words), words)
        }
    }

    @MainActor
    func testWithAnotherAppInFrontTheKeysAreNotPressed() async throws {
        try XCTSkipIf(NSWorkspace.shared.frontmostApplication?.bundleIdentifier?.lowercased() == Calculator.bundle,
                      "Calculator is in front here.")
        let log = try PlannedStepLog()
        defer { log.close() }
        log.passes = { step in
            if case .calculatorKeys = step { return true }
            return false
        }
        _ = await log.run("press 7, 8, 9")
        XCTAssertEqual(log.session.current.error, "Bring Calculator to the front, then try again.")
    }
}
