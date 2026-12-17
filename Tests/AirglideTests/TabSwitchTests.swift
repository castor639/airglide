import AppKit
import XCTest
@testable import Airglide

/// "Switch to the next tab" presses ⌃⇥ where it switches tabs for certain, and asks first anywhere else.
final class TabSwitchTests: XCTestCase {
    func testNextAndPreviousTabPhrases() {
        for phrase in ["Switch to the next tab", "switch to the next tab.", "Can you switch to the next tab?", "next tab",
                       "Next tab.", "go to the next tab", "switch to the next tab please"] {
            XCTAssertEqual(ShortcutRequest(phrase)?.intent, .nextTab, phrase)
        }
        for phrase in ["previous tab", "Go to the previous tab.", "switch to the previous tab", "go back a tab"] {
            XCTAssertEqual(ShortcutRequest(phrase)?.intent, .previousTab, phrase)
        }
        // Near misses keep their own commands, or none.
        XCTAssertEqual(ShortcutRequest("go to the previous page")?.intent, .back)
        for phrase in ["switch tabs", "next", "switch to the analytics tab", "next tab over there"] {
            XCTAssertNotEqual(ShortcutRequest(phrase)?.intent, .nextTab, phrase)
        }
    }

    func testABrowserOrFinderSwitchesTabsAndOtherAppsAsk() throws {
        let next = try XCTUnwrap(ShortcutRequest("next tab"))
        let chrome = try next.plan(frontBundle: "com.google.Chrome", frontName: "Google Chrome")
        XCTAssertEqual(chrome.shortcut.text, "ctrl+tab")
        XCTAssertNil(chrome.question)
        XCTAssertNil(try next.plan(frontBundle: "com.apple.finder", frontName: "Finder").question)
        XCTAssertEqual(try next.plan(frontBundle: "com.apple.TextEdit", frontName: "TextEdit").question, "Next tab in TextEdit? (⌃⇥)")
        let previous = try XCTUnwrap(ShortcutRequest("previous tab"))
        XCTAssertEqual(try previous.plan(frontBundle: "com.apple.Safari", frontName: "Safari").shortcut.text, "ctrl+shift+tab")
        XCTAssertEqual(next.need, .window)
    }

    func testControlTabIsOnTheListWithControlHeld() throws {
        let next = try XCTUnwrap(KeyShortcut.named("ctrl+tab"))
        XCTAssertEqual(KeyShortcut.named("Control-Tab")?.text, "ctrl+tab")
        XCTAssertEqual(KeyShortcut.named("⌃⇧⇥")?.text, "ctrl+shift+tab")
        XCTAssertEqual(next.modifiers, KeyModifiers.control)
        XCTAssertEqual(try XCTUnwrap(KeyShortcut.named("ctrl+shift+tab")).modifiers, [KeyModifiers.control, .shift])
        XCTAssertEqual(next.symbols, "⌃⇥")
        XCTAssertEqual(Action(action: .key, text: "ctrl+tab").label, "Press ⌃⇥ · Next tab")
        XCTAssertEqual(try Action(action: .key, text: "Control+Tab").validated().text, "ctrl+tab")
        XCTAssertTrue(KeyShortcut.menu.contains("ctrl+tab (next tab)"))
        // The plain tab key and other control keys are unchanged.
        XCTAssertEqual(try XCTUnwrap(KeyShortcut.named("tab")).modifiers, KeyModifiers())
        XCTAssertNil(KeyShortcut.named("ctrl+c"))
    }

    @MainActor
    func testTheNextTabIsNoTabToReuseAndNewtabIsANewTab() {
        XCTAssertNil(ProductivityTools.reviewDescriptor(for: "switch to the next tab"))
        XCTAssertNil(ProductivityTools.reviewDescriptor(for: "Can you switch to the previous tab?"))
        XCTAssertNotNil(ProductivityTools.reviewDescriptor(for: "switch to the analytics tab"))
        for phrase in ["open a newtab", "newtab", "Open a newtab."] {
            guard case .keys(let shortcut)? = ShortcutRequest(phrase)?.intent else { return XCTFail(phrase) }
            XCTAssertEqual(shortcut.text, "cmd+t", phrase)
        }
    }

    @MainActor
    func testTheNextTabNeedsNoModel() async throws {
        let log = try PlannedStepLog()
        defer { log.close() }
        for words in ["Switch to the next tab", "previous tab", "open a newtab"] {
            guard case .shortcut? = await log.run(words).first else { return XCTFail(words) }
            XCTAssertNotEqual(log.session.status, "Choose a model in Settings to continue.", words)
        }
        XCTAssertTrue(log.session.recognizesCommand("next tab"))
        XCTAssertEqual(TaskCompleteness.judge("next tab") { log.session.recognizesCommand($0) }, .complete)
    }
}
