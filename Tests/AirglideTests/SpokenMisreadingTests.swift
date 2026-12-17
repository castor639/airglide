import AppKit
import XCTest
@testable import Airglide

/// Requests a speech recognizer writes a little differently from the typed command, read the way they were meant.
final class SpokenMisreadingTests: XCTestCase {
    func testClosersAtTheEndAreDroppedOnceWithTheirPunctuation() {
        XCTAssertEqual(CommandPhrase.droppingClosers("click Save please"), "click Save")
        XCTAssertEqual(CommandPhrase.droppingClosers("Click Save, thanks."), "Click Save")
        XCTAssertEqual(CommandPhrase.droppingClosers("open notes for me now please"), "open notes")
        // Words that are only closers, or end on none, stay exactly as they were.
        for words in ["please", "thank you", "see you at noon.", "Snow", "click Save"] {
            XCTAssertEqual(CommandPhrase.droppingClosers(words), words, words)
        }
        XCTAssertEqual(CommandPhrase.droppingClosers("click No thanks", keeping: ["thanks"]), "click No thanks")
        XCTAssertEqual(CommandPhrase.droppingClosers("yes please", afterComma: true), "yes please")
        XCTAssertEqual(CommandPhrase.droppingClosers("see you at noon, please", afterComma: true), "see you at noon")
    }

    func testAClickEndingInPleaseClicksTheControlNamed() {
        XCTAssertEqual(NamedClick("click Save please")?.label, "Save")
        XCTAssertEqual(NamedClick("Click the Save button, please.")?.label, "Save")
        XCTAssertEqual(NamedClick("click Save in TextEdit please")?.app, "TextEdit")
        // Labels that end like a closer keep their words.
        XCTAssertEqual(NamedClick("click No thanks")?.label, "No thanks")
        XCTAssertEqual(NamedClick("Click Buy Now")?.label, "Buy Now")
    }

    func testAQuestionAboutWhereEndingInPleaseLooksForTheControlNamed() {
        XCTAssertEqual(TargetQuery("Where is the Save button please?")?.label, "Save")
        XCTAssertEqual(TargetQuery("point to Save in TextEdit, please")?.contextHint, "TextEdit")
        XCTAssertEqual(TargetQuery("where is No thanks")?.label, "No thanks")
    }

    func testTypeTheFollowingWithoutACommaTypesWhatFollows() {
        XCTAssertEqual(FocusedEdit("type the following see you at noon")?.text, "see you at noon")
        XCTAssertEqual(FocusedEdit("Type the following, see you at noon.")?.text, "see you at noon.")
        XCTAssertEqual(FocusedEdit("type see you at noon, please")?.text, "see you at noon")
        // A word the lead-in describes keeps it in the text, and closers that can be meant stay too.
        XCTAssertEqual(FocusedEdit("type the following day works")?.text, "the following day works")
        XCTAssertEqual(FocusedEdit("type the following,")?.text, "the following,")
        XCTAssertEqual(FocusedEdit("type yes please")?.text, "yes please")
        XCTAssertEqual(FocusedEdit("type thanks")?.text, "thanks")
    }

    @MainActor
    func testShowMeOpensAnAppOnlyWhenItNamesOne() {
        let weather = AppEntry(name: "Weather", bundle: "com.apple.weather", url: URL(fileURLWithPath: "/System/Applications/Weather.app"))
        let catalog = AppCatalog.merged(installed: [weather], running: [], known: AppCatalog.builtInKnown)
        XCTAssertEqual(catalog.resolve("show me the weather in Paris"), .notAnAppRequest)
        XCTAssertNil(try AppTarget.resolveOrFail("Show me the weather in Paris.", catalog: catalog))
        XCTAssertEqual(catalog.resolve("show me Weather").target?.bundle, "com.apple.weather")
        // Other verbs still say what is missing.
        XCTAssertThrowsError(try AppTarget.resolveOrFail("open the weather in Paris", catalog: catalog))
    }

    @MainActor
    func testOpeningAnAppThatIsMissingOrUnclearIsSaidInFull() throws {
        AppCatalog.fixedApps = (installed: [AppEntry(name: "Notes", bundle: "com.apple.Notes"),
                                            AppEntry(name: "Notability", bundle: "com.example.notability")], running: [])
        defer { AppCatalog.fixedApps = nil }
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)))
        defer { session.stop() }
        // Two words, fewer than an unknown request needs, so only a recognized command runs at the pause.
        for words in ["open Balatro", "open Not", "open Notes"] {
            XCTAssertTrue(session.recognizesCommand(words), words)
            XCTAssertEqual(TaskCompleteness.judge(words) { session.recognizesCommand($0) }, .complete, words)
        }
    }
}
