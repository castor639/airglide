import XCTest
@testable import Airglide

final class OpenWordsTests: XCTestCase {
    @MainActor
    func testOpenWordsThatNameNoAppGoOnInsteadOfFailing() throws {
        let news = AppEntry(name: "News", bundle: "com.apple.news", url: URL(fileURLWithPath: "/System/Applications/News.app"))
        let catalog = AppCatalog.merged(installed: [news], running: [], known: AppCatalog.builtInKnown)
        // What these words gave before: an app-not-found message.
        XCTAssertEqual(AppTarget.resolveResult("open a new tab", catalog: catalog).failureIssue?.localizedDescription,
                       "Couldn’t find “new tab”. Installed similar apps: News.")
        for words in ["open a new tab", "open new tab", "open a new window", "open the file menu", "open downloads",
                      "open the link", "open that pdf file"] {
            XCTAssertNil(try AppTarget.resolveOrFail(words, catalog: catalog), words)
        }
        // A real or misspelt app name still opens or gets the helpful message.
        XCTAssertEqual(try AppTarget.resolveOrFail("open the settings", catalog: catalog)?.bundle, "com.apple.systempreferences")
        XCTAssertEqual(try AppTarget.resolveOrFail("open news", catalog: catalog)?.bundle, "com.apple.news")
        for words in ["open Safarii", "open Balatro", "open the newz app"] {
            XCTAssertThrowsError(try AppTarget.resolveOrFail(words, catalog: catalog), words)
        }
        XCTAssertFalse(AppPromptParser.namesNoApp("Safari"))
        XCTAssertTrue(AppPromptParser.namesNoApp("file menu"))
    }
}
