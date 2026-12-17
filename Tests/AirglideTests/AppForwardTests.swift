import XCTest
@testable import Airglide

/// A model that acts can bring the app it needs to the front instead of asking the user to.
final class AppForwardTests: XCTestCase {
    func testTheActingInstructionsOfferTheOpenActionInsteadOfAskingTheUser() throws {
        let seeing = try Client.instruction(prompt: "close the chrome tab", previous: [], history: [], control: true)
        let blind = try Client.instruction(prompt: "close the chrome tab", previous: [], history: [], control: true,
                                           hasImage: false, withoutSight: true)
        for text in [seeing, blind] {
            XCTAssertTrue(text.contains(#"switch to it first with {"action":"open","text":"Calculator"} (an app name only)"#)
                          || text.contains(#"switch to it first with"#) && text.contains(#"{"action":"open","text":"Calculator"} (an app name only)"#))
            XCTAssertFalse(text.contains("ask the user to bring it forward"))
        }
        XCTAssertTrue(seeing.contains("Never guess a target."))
        let guide = try Client.instruction(prompt: "close the chrome tab", previous: [], history: [], control: false)
        XCTAssertFalse(guide.contains(#""action":"open""#))
    }

    func testTheOpenActionTakesOnlyAShortAppName() throws {
        XCTAssertEqual(try Action(action: .open, text: "Google Chrome").validated().text, "Google Chrome")
        XCTAssertEqual(Action(action: .open, text: "Notes").label, "Open Notes")
        XCTAssertFalse(Action(action: .open, text: "Notes").needsInput)
        for refused in ["", "/Applications/Calculator.app", "https://example.com", "www.example.com", "file:///etc", "../etc",
                        "rm -rf ~", "a; ls", "`ls`", String(repeating: "a", count: 61)] {
            XCTAssertThrowsError(try Action(action: .open, text: refused).validated(), refused)
        }
        let client = try Client(Settings(provider: .chat, endpoint: "https://fixture.invalid/v1/chat/completions",
                                         model: "fixture", allowActions: true), key: "fixture-key")
        let reply = try JSONSerialization.data(withJSONObject: ["choices": [["finish_reason": "stop",
            "message": ["content": #"{"action":"open","text":"Calculator"}"#]]]])
        XCTAssertEqual(try client.decode(reply), Action(action: .open, text: "Calculator"))
    }

    @MainActor
    func testAnUnknownAppGetsTheNotFoundLineAndALinkIsNoApp() {
        let catalog = AppCatalog.merged(installed: [], running: [], known: AppCatalog.builtInKnown)
        XCTAssertThrowsError(try MacTools.app("Balatro Deluxe", catalog: catalog)) { error in
            XCTAssertEqual(error.localizedDescription, "Couldn’t find an installed app named “Balatro Deluxe”.")
        }
        XCTAssertThrowsError(try MacTools.app("example.com", catalog: catalog)) { error in
            XCTAssertEqual(error.localizedDescription, "Say which app to open.")
        }
        XCTAssertEqual(try MacTools.app("Calculator", catalog: catalog).bundle, "com.apple.calculator")
    }

    func testARequestThatNamesItsAppIsReadForThatApp() {
        let apps: Set<String> = ["chrome", "safari", "notes", "google chrome"]
        let isApp: (String) -> Bool = { apps.contains($0.lowercased()) }
        XCTAssertEqual(DesktopRequest.namedApp(in: "scroll down in Chrome", isApp: isApp), "Chrome")
        XCTAssertEqual(DesktopRequest.namedApp(in: "search for cats on Safari.", isApp: isApp), "Safari")
        XCTAssertEqual(DesktopRequest.namedApp(in: "add milk in the Notes app", isApp: isApp), "Notes")
        XCTAssertNil(DesktopRequest.namedApp(in: "meet me in the morning", isApp: isApp))
        XCTAssertNil(DesktopRequest.namedApp(in: "scroll down", isApp: isApp))
    }
}
