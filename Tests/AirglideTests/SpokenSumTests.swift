import AppKit
import XCTest
@testable import Airglide

/// A request that is only a sum is answered here, exactly, in a sentence that reads well aloud.
final class SpokenSumTests: XCTestCase {
    func testSumsInSpokenAndWrittenWords() {
        let answers = [
            "What is 84 times 36?": "84 times 36 is 3024",
            "Um, what is 84 times 36?": "84 times 36 is 3024",
            "What is eighty four times thirty six?": "84 times 36 is 3024",
            "84 times 36": "84 times 36 is 3024",
            "84 x 36": "84 times 36 is 3024",
            "84x36": "84 times 36 is 3024",
            "what's 12 plus 30": "12 plus 30 is 42",
            "two plus two": "2 plus 2 is 4",
            "10 divided by 4": "10 divided by 4 is 2.5",
            "15 percent of 80": "15 percent of 80 is 12",
            "What is 15% of 80?": "15 percent of 80 is 12",
            "what is 2 plus 3 times 4": "2 plus 3 times 4 is 14",
            "what is one hundred and five minus five": "105 minus 5 is 100",
            "what is twenty-three times 2": "23 times 2 is 46",
            "10 divided by 3": "10 divided by 3 is about 3.3333",
            "8 divided by 0": "Dividing by zero has no answer."
        ]
        for (words, answer) in answers {
            XCTAssertEqual(SpokenSum.answer(words), answer, words)
        }
    }

    func testWordsThatAreNotOnlyASumAreNoSum() {
        for words in ["What is the capital of Australia?", "84", "what is 84", "times 36", "what is x times 2", "add 2 and 2",
                      "two plus", "what is 2 plus 2 apples", "open calculator and add 2 and 2", "what time is it",
                      "what is four eight times 2", "percent of 80"] {
            XCTAssertNil(SpokenSum.answer(words), words)
        }
    }

    func testASumIsAnAnswerAndTypedSumsStayCalculations() {
        let sum = MacCommand.direct("What is 84 times 36?")
        XCTAssertEqual(sum?.action, .answer)
        XCTAssertEqual(sum?.text, "84 times 36 is 3024")
        XCTAssertEqual(MacCommand.direct("Calculate 84*36")?.action, .calculate)
        XCTAssertEqual(MacCommand.direct("84*36")?.text, "84*36")
        XCTAssertNil(MacCommand.direct("What is the capital of Australia?"))
    }

    @MainActor
    func testASpokenSumIsAnsweredWithNoModel() async throws {
        let log = try PlannedStepLog()
        defer { log.close() }
        log.passes = { step in
            if case .command(let command) = step { return command.action == .answer }
            return false
        }
        let steps = await log.run("What is 84 times 36?")
        guard case .command(let command)? = steps.first else { return XCTFail("\(steps)") }
        XCTAssertEqual(command.action, .answer)
        XCTAssertEqual(log.session.reply?.text, "84 times 36 is 3024")
        XCTAssertTrue(log.session.recognizesCommand("two plus two"))
    }
}
