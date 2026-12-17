import AppKit
import XCTest
@testable import Airglide

final class ShortcutTests: XCTestCase {
    private func keys(_ phrase: String) -> String? {
        guard case .keys(let shortcut)? = ShortcutRequest(phrase)?.intent else { return nil }
        return shortcut.text
    }

    func testBuiltInPhrasesAndTheirHearingVariants() {
        let expected: [String: String] = [
            "new tab": "cmd+t", "newtab": "cmd+t", "New tab.": "cmd+t", "open a new tab": "cmd+t", "Open new tab": "cmd+t",
            "new window": "cmd+n", "open a new window": "cmd+n",
            "copy": "cmd+c", "Copy that.": "cmd+c", "copy it please": "cmd+c", "can you copy this": "cmd+c",
            "paste": "cmd+v", "paste it here": "cmd+v", "cut": "cmd+x", "cut that": "cmd+x",
            "undo": "cmd+z", "undo that": "cmd+z", "redo": "cmd+shift+z", "select all": "cmd+a", "select everything": "cmd+a",
            "save": "cmd+s", "save the file": "cmd+s", "find": "cmd+f", "find on this page": "cmd+f",
            "zoom in": "cmd+=", "zoom out": "cmd+-", "actual size": "cmd+0",
            "scroll down": "pagedown", "Scroll up.": "pageup", "page down": "pagedown", "scroll to the top": "home",
            "go to the bottom": "end",
            "press return": "return", "Press Enter.": "return", "hit the escape key": "escape", "press tab": "tab",
            "press the down arrow": "down", "please press escape": "escape",
            "press command w": "cmd+w", "press command-shift-z": "cmd+shift+z", "hit cmd t": "cmd+t"
        ]
        for (phrase, shortcut) in expected {
            XCTAssertEqual(keys(phrase), shortcut, phrase)
        }
        for phrase in ["close this tab", "Close the tab.", "close tab", "can you close the tab please", "close the current tab"] {
            XCTAssertEqual(ShortcutRequest(phrase)?.intent, .closeTab, phrase)
        }
        for phrase in ["close this window", "close the window", "close window"] {
            XCTAssertEqual(ShortcutRequest(phrase)?.intent, .closeWindow, phrase)
        }
        XCTAssertEqual(ShortcutRequest("reload the page")?.intent, .reload)
        XCTAssertEqual(ShortcutRequest("refresh")?.intent, .reload)
        XCTAssertEqual(ShortcutRequest("go back")?.intent, .back)
        XCTAssertEqual(ShortcutRequest("go forward")?.intent, .forward)
        XCTAssertEqual(ShortcutRequest("quit this app")?.intent, .quit)
        XCTAssertNil(ShortcutRequest("quit this app")?.app)

        // An app named in the request comes forward first; words that name no app are no shortcut.
        let apps: Set<String> = ["safari", "chrome", "google chrome"]
        let isApp: (String) -> Bool = { apps.contains($0) }
        XCTAssertEqual(ShortcutRequest("quit safari", isApp: isApp)?.intent, .quit)
        XCTAssertEqual(ShortcutRequest("quit safari", isApp: isApp)?.app, "safari")
        XCTAssertEqual(ShortcutRequest("close the chrome tab", isApp: isApp)?.app, "chrome")
        XCTAssertEqual(ShortcutRequest("close the tab in google chrome", isApp: isApp)?.app, "google chrome")
        XCTAssertEqual(ShortcutRequest("close the safari window", isApp: isApp)?.intent, .closeWindow)
        XCTAssertNil(ShortcutRequest("quit trying", isApp: isApp))
        XCTAssertNil(ShortcutRequest("close the tab in the background", isApp: isApp))
    }

    func testNearMissesStayWithTheirOwnCommandsOrTheModel() {
        let others = [
            "copy the chart into an email", "save the diagram as png", "save the clock", "save shader as Grid",
            "cut here", "cut there", "zoom in a little", "zoom in 10 percent", "undo calendar move", "undo portrait",
            "close it", "close that", "close compose", "close player", "type hello", "scroll down a bit",
            "press keys c e g", "press New Game", "find the save button", "find cats in the video", "quit", "stop",
            "open the file menu", "open safari", "press command shift t", "press command option escape",
            "go to google.com", "switch to safari", "copy the text from the pdf and paste it into notes",
            "please write a note saying copy that"
        ]
        for phrase in others {
            XCTAssertNil(ShortcutRequest(phrase, isApp: { $0 == "safari" }), phrase)
        }
    }

    func testOnlyListedShortcutsAreAccepted() {
        XCTAssertEqual(KeyShortcut.named("Command-W")?.text, "cmd+w")
        XCTAssertEqual(KeyShortcut.named("⇧⌘Z")?.text, "cmd+shift+z")
        XCTAssertEqual(KeyShortcut.named("cmd+plus")?.text, "cmd+=")
        XCTAssertEqual(KeyShortcut.named("Enter")?.text, "return")
        XCTAssertEqual(KeyShortcut.named("page down")?.text, "pagedown")
        for refused in ["cmd+shift+t", "ctrl+c", "cmd+option+escape", "cmd+shift+3", "cmd+tab", "space", "cmd+", "fn+f1",
                        "cmd+k", "cmd+delete"] {
            XCTAssertNil(KeyShortcut.named(refused), refused)
            XCTAssertThrowsError(try Action(action: .key, text: refused).validated(), refused)
        }
        XCTAssertEqual(try Action(action: .key, text: "Command+W").validated().text, "cmd+w")
        XCTAssertEqual(Action(action: .key, text: "cmd+w").label, "Press ⌘W · Close tab or window")
        XCTAssertEqual(Action(action: .key, text: "return").label, "Press return")
        XCTAssertEqual(KeyShortcut.named("cmd+shift+w")?.symbols, "⇧⌘W")
        XCTAssertTrue(KeyShortcut.menu.contains("cmd+w (close tab or window)"))
        XCTAssertFalse(KeyShortcut.menu.contains("cmd+shift+t"))
    }

    func testTheFrontAppDecidesAndUncertainCasesAsk() throws {
        let tab = try XCTUnwrap(ShortcutRequest("close this tab"))
        let browser = try tab.plan(frontBundle: "com.google.Chrome", frontName: "Google Chrome")
        XCTAssertEqual(browser.shortcut.text, "cmd+w")
        XCTAssertNil(browser.question)
        let editor = try tab.plan(frontBundle: "com.apple.TextEdit", frontName: "TextEdit")
        XCTAssertEqual(editor.shortcut.text, "cmd+w")
        XCTAssertEqual(editor.question, "Close this TextEdit window? (⌘W)")

        // ⌘T opens a tab for certain in a browser, Finder or Terminal; elsewhere it asks first, as TextEdit's ⌘T shows
        // its fonts and Calculator has no tabs.
        let newTab = try XCTUnwrap(ShortcutRequest("open a new tab"))
        for (bundle, name) in [("com.apple.Safari", "Safari"), ("com.google.Chrome", "Google Chrome"), ("com.apple.finder", "Finder"),
                               ("com.apple.Terminal", "Terminal")] {
            let plan = try newTab.plan(frontBundle: bundle, frontName: name)
            XCTAssertEqual(plan.shortcut.text, "cmd+t", name)
            XCTAssertNil(plan.question, name)
        }
        XCTAssertEqual(try newTab.plan(frontBundle: "com.apple.TextEdit", frontName: "TextEdit").question, "New tab in TextEdit? (⌘T)")
        XCTAssertEqual(try newTab.plan(frontBundle: "com.apple.calculator", frontName: "Calculator").question, "New tab in Calculator? (⌘T)")
        XCTAssertEqual(try newTab.plan(frontBundle: nil, frontName: "the front app").question, "New tab in the front app? (⌘T)")

        let window = try XCTUnwrap(ShortcutRequest("close this window"))
        XCTAssertEqual(try window.plan(frontBundle: "com.apple.Safari", frontName: "Safari").shortcut.text, "cmd+shift+w")
        XCTAssertEqual(try window.plan(frontBundle: "com.apple.TextEdit", frontName: "TextEdit").shortcut.text, "cmd+w")

        let reload = try XCTUnwrap(ShortcutRequest("reload the page"))
        XCTAssertEqual(try reload.plan(frontBundle: "org.mozilla.firefox", frontName: "Firefox").shortcut.text, "cmd+r")
        XCTAssertThrowsError(try reload.plan(frontBundle: "com.apple.mail", frontName: "Mail")) { error in
            XCTAssertEqual(error.localizedDescription, "Reload works in a web browser. Bring one to the front, then try again.")
        }
        let back = try XCTUnwrap(ShortcutRequest("go back"))
        XCTAssertEqual(try back.plan(frontBundle: "com.apple.finder", frontName: "Finder").shortcut.text, "cmd+[")
        XCTAssertThrowsError(try back.plan(frontBundle: "com.apple.Notes", frontName: "Notes"))

        XCTAssertEqual(ShortcutRequest("paste")?.need, .focus)
        XCTAssertEqual(ShortcutRequest("cut")?.need, .focus)
        XCTAssertEqual(ShortcutRequest("save")?.need, .window)
        XCTAssertEqual(ShortcutRequest("new tab")?.need, .nothing)
        XCTAssertEqual(ShortcutRequest("quit this app")?.need, .nothing)
    }

    func testShortcutReviewFollowsThePolicyCategories() {
        let manual = ReviewContext(prompt: "close this tab", provider: .tools, appName: "Safari")
        guard case .requireReview(let close) = ReviewPolicy.evaluate(action: Action(action: .key, text: "cmd+w"), context: manual) else {
            return XCTFail("Closing needs a review")
        }
        XCTAssertEqual(close.category, .systemOrExportEffect)
        XCTAssertEqual(close.title, "Review file action")
        XCTAssertEqual(close.actionLabel, "Press ⌘W · Close tab or window")
        for text in ["cmd+q", "cmd+s", "cmd+shift+w"] {
            guard case .requireReview(let request) = ReviewPolicy.evaluate(action: Action(action: .key, text: text), context: manual) else {
                return XCTFail(text)
            }
            XCTAssertEqual(request.category, .systemOrExportEffect, text)
        }
        for text in ["cmd+c", "cmd+v", "cmd+x", "cmd+z", "cmd+t", "pagedown"] {
            guard case .requireReview(let request) = ReviewPolicy.evaluate(action: Action(action: .key, text: text), context: manual) else {
                return XCTFail(text)
            }
            XCTAssertEqual(request.category, .standardInput, text)
        }
        var automatic = manual
        automatic.automaticActionsEnabled = true
        guard case .allow(let shield?) = ReviewPolicy.evaluate(action: Action(action: .key, text: "cmd+q"), context: automatic) else {
            return XCTFail("Automatic actions allow a file or app action with its safety shield")
        }
        XCTAssertTrue(shield.isTransientBanner)
        XCTAssertEqual(ReviewPolicy.evaluate(action: Action(action: .key, text: "cmd+c"), context: automatic), .allow(notice: nil))
        var noAccess = manual
        noAccess.hasAccessibility = false
        guard case .missingConsent(.accessibility, _) = ReviewPolicy.evaluate(action: Action(action: .key, text: "cmd+t"),
                                                                              context: noAccess) else {
            return XCTFail("A shortcut needs Accessibility")
        }
    }

    @MainActor
    func testBuiltInShortcutsNeedNoModel() async throws {
        try XCTSkipIf(AXIsProcessTrusted(), "With Accessibility these requests would press keys on this desktop.")
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)))
        defer { session.stop() }
        session.launchSettings = Settings()
        for request in ["close this tab", "open a new tab", "copy", "undo", "zoom in", "scroll down", "press return"] {
            session.status = ""
            session.submit(request, spoken: true)
            XCTAssertNotEqual(session.status, "Choose a model in Settings to continue.", request)
            await session.current.task?.value
            XCTAssertEqual(session.current.error, ShortcutRequest.needsAccessibility, request)
        }
        // Dictation that only starts like a shortcut still needs a model.
        session.status = ""
        session.submit("copy the chart into an email", spoken: true)
        XCTAssertEqual(session.status, "Choose a model in Settings to continue.")
    }
}


/// The end-of-speech check asks the same matcher, so a short built-in runs at the normal pause.
final class ShortcutListeningTests: XCTestCase {
    private func judge(_ text: String) -> TaskCompleteness {
        TaskCompleteness.judge(text) { ShortcutRequest($0, isApp: { _ in true }) != nil }
    }

    func testOneAndTwoWordBuiltInsAreCompleteAtThePause() {
        for text in ["copy", "Paste.", "undo", "redo", "save", "find", "refresh", "scroll down", "Scroll up.", "new tab", "newtab",
                     "close tab", "go back", "go forward", "select all", "zoom in", "zoom out", "press enter", "press return",
                     "press escape", "page down", "copy that", "cut it", "quit safari"] {
            XCTAssertEqual(judge(text), .complete, text)
        }
    }

    func testFragmentsStillWaitOrDrop() {
        for text in ["uh", "okay so", "um okay"] {
            XCTAssertEqual(judge(text), .filler, text)
        }
        // "Scroll" and "zoom" alone still lack their direction, like "press" without its key.
        for text in ["and then", "close the", "press", "copy the", "scroll", "zoom"] {
            XCTAssertEqual(judge(text), .incomplete, text)
        }
        // Short requests no built-in knows run at the pause too, and are answered by the model or by a plain message.
        for text in ["open notes", "scroll left"] {
            XCTAssertEqual(judge(text), .complete, text)
        }
    }
}
