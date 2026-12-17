import AppKit
import XCTest
@testable import Airglide

/// "Find invoice on this page" opens Find and types the words into it, as one request with one review.
final class FindOnPageTests: XCTestCase {
    func testFindWordsOnThisPage() {
        for phrase in ["Find invoice on this page", "find invoice on this page.", "Please find invoice on this page",
                       "search this page for invoice", "find the word invoice on this page", "look for invoice on the page",
                       "find invoice on this page please"] {
            let request = ShortcutRequest(phrase)
            XCTAssertEqual(request?.typing, "invoice", phrase)
            guard case .keys(let shortcut)? = request?.intent else { return XCTFail(phrase) }
            XCTAssertEqual(shortcut.text, "cmd+f", phrase)
        }
        XCTAssertEqual(ShortcutRequest("find “Invoice 42” on this page")?.typing, "Invoice 42")
        // Find alone opens Find, and words that are no search on a page stay with their own commands or the model.
        XCTAssertNotNil(ShortcutRequest("find on this page"))
        XCTAssertNil(ShortcutRequest("find on this page")?.typing)
        for phrase in ["find invoice", "find the save button", "find cats in the video", "find it on this page",
                       "find invoice and total on this page"] {
            XCTAssertNil(ShortcutRequest(phrase)?.typing, phrase)
        }
    }

    func testWordsThatNameAControlAskWhereItIsInstead() {
        for phrase in ["find the Subscribe button on this page", "Find Subscribe button on this page.", "find the search field on this page",
                       "find the Pricing link on the page", "find the settings icon on this page", "find the File menu on this page",
                       "find the Reviews tab on this page", "find the dark mode toggle on this page", "find the terms checkbox on this page",
                       "find the volume control on this page"] {
            XCTAssertNil(ShortcutRequest(phrase), phrase)
            XCTAssertEqual(TargetQuery(phrase)?.intent, .locate, phrase)
        }
        XCTAssertEqual(TargetQuery("find the Subscribe button on this page")?.label, "Subscribe")
        // Text searches still open Find.
        XCTAssertEqual(ShortcutRequest("search this page for refund policy")?.typing, "refund policy")
        XCTAssertEqual(ShortcutRequest("find button batteries on this page")?.typing, "button batteries")
    }

    @MainActor
    func testFindingAControlOnThisPageStillPointsAtIt() async throws {
        let log = try PlannedStepLog()
        defer { log.close() }
        let steps = await log.run("find the Subscribe button on this page")
        XCTAssertFalse(steps.contains { if case .shortcut = $0 { return true } else { return false } }, "\(steps)")
        // With Accessibility the pointer goes to the control, as before.
        if AXIsProcessTrusted() {
            guard case .locate? = steps.first else { return XCTFail("\(steps)") }
        }
    }

    func testTheFindIsReviewedWithItsWordsAndNeverSearchesFiles() throws {
        let find = try XCTUnwrap(ShortcutRequest("find invoice on this page"))
        let safari = try find.plan(frontBundle: "com.apple.Safari", frontName: "Safari")
        XCTAssertEqual(safari.shortcut.text, "cmd+f")
        XCTAssertEqual(safari.question, "Find “invoice” in Safari?")
        XCTAssertEqual(find.need, .window)
        XCTAssertThrowsError(try find.plan(frontBundle: "com.apple.finder", frontName: "Finder")) { error in
            XCTAssertEqual(error.localizedDescription,
                           "Finder has no page to search. Bring a browser or document to the front, then try again.")
        }
    }

    @MainActor
    func testFindOnThisPageNeedsNoModel() async throws {
        let log = try PlannedStepLog()
        defer { log.close() }
        guard case .shortcut(let request, _)? = await log.run("Find invoice on this page").first else {
            return XCTFail("Find is decided here")
        }
        XCTAssertEqual(request.typing, "invoice")
    }
}
