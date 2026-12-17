import AppKit
import XCTest
@testable import Airglide

/// "Open Calculator and add 2 and 2" enters the sum in Calculator and says the result, with no model.
final class CalculatorSumTests: XCTestCase {
    func testSumsSaidAsCommands() {
        let sums: [(String, String, String?)] = [
            ("add 2 and 2", "2 plus 2 is 4", "2+2"),
            ("Add 2 and 2.", "2 plus 2 is 4", "2+2"),
            ("add two and two", "2 plus 2 is 4", "2+2"),
            ("add 2 to 2", "2 plus 2 is 4", "2+2"),
            ("add 2 plus 2", "2 plus 2 is 4", "2+2"),
            ("add 12, 7 and 30", "12 plus 7 plus 30 is 49", "12+7+30"),
            ("subtract 3 from 10", "10 minus 3 is 7", "10-3"),
            ("multiply 6 by 7", "6 times 7 is 42", "6*7"),
            ("multiply 6 and 7", "6 times 7 is 42", "6*7"),
            ("divide 10 by 2", "10 divided by 2 is 5", "10/2"),
            ("Please add two and two.", "2 plus 2 is 4", "2+2"),
            ("can you add 2 and 2 for me", "2 plus 2 is 4", "2+2"),
            // Calculator takes whole numbers only, and nothing divides by zero.
            ("add 2.5 and 1", "2.5 plus 1 is 3.5", nil),
            ("divide 10 by 0", "Dividing by zero has no answer.", nil)
        ]
        for (words, answer, expression) in sums {
            let sum = SpokenSum.command(words)
            XCTAssertEqual(sum?.answer, answer, words)
            XCTAssertEqual(sum?.expression, expression, words)
            XCTAssertEqual(MacCommand.direct(words)?.action, .answer, words)
            XCTAssertEqual(MacCommand.direct(words)?.text, answer, words)
        }
    }

    func testOtherRequestsThatBeginLikeASumAreNoSum() {
        for words in ["add milk and eggs to my list", "add speech under voice control", "add 2 and 2 to the chart",
                      "multiply the image", "add 2", "subtract 3", "divide 10", "add a column", "add 2 to the list",
                      "open calculator and add 2 and 2", "add 2 and 2 apples"] {
            XCTAssertNil(SpokenSum.command(words), words)
            XCTAssertNil(MacCommand.direct(words), words)
        }
    }

    @MainActor
    func testWhileADiagramDrawsASumOfNumbersStaysASum() {
        for words in ["add 2 and 2", "add 2 plus 2", "add 2 to 2"] {
            XCTAssertNil(VisualIntent.parse(words, diagramActive: true), words)
        }
        XCTAssertEqual(VisualIntent.parse("add speech under voice control", diagramActive: true),
                       .addDiagramTopic(label: "speech", parent: "voice control", isSummary: false))
        let worker = Worker()
        _ = worker.visual.startLiveDiagram()
        if case .visual? = ConversationTool("add 2 plus 2", current: worker, spoken: true) {
            XCTFail("A sum of numbers is no diagram topic")
        }
    }

    @MainActor
    func testOpenCalculatorAndAddEntersTheSumAndSaysTheResult() async throws {
        let log = try PlannedStepLog()
        defer { log.close() }
        for words in ["Open calculator and add 2 and 2", "open calculator and add two and two", "Open Calculator, and add 2 and 2."] {
            let steps = await log.run(words)
            guard steps.count == 2, case .open(let app)? = steps.first, case .calculation("2+2")? = steps.last else {
                return XCTFail("\(words): \(steps)")
            }
            XCTAssertEqual(app.name, "Calculator", words)
            XCTAssertEqual(log.session.reply?.text, "2 plus 2 is 4", words)
            XCTAssertNotEqual(log.session.status, "Choose a model in Settings to continue.", words)
        }
        XCTAssertTrue(log.session.recognizesCommand("add 2 and 2"))
    }

    @MainActor
    func testAwayFromCalculatorTheSumIsAnsweredInWords() async throws {
        try XCTSkipIf(NSWorkspace.shared.frontmostApplication?.bundleIdentifier?.lowercased() == Calculator.bundle,
                      "Calculator is in front here.")
        let log = try PlannedStepLog()
        defer { log.close() }
        log.passes = { step in
            switch step {
            case .calculation: return true
            case .command(let command): return command.action == .answer
            default: return false
            }
        }
        let steps = await log.run("add 2 and 2")
        XCTAssertFalse(steps.contains { if case .open = $0 { return true } else { return false } }, "\(steps)")
        XCTAssertEqual(log.session.reply?.text, "2 plus 2 is 4")
    }
}
