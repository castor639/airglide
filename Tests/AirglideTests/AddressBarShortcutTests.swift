import XCTest
@testable import Airglide

/// A model that searches the web focuses the browser's address bar with ⌘L. It is on the list, for browsers only.
final class AddressBarShortcutTests: XCTestCase {
    func testTheAddressBarIsOnTheListAModelReads() throws {
        let address = try XCTUnwrap(KeyShortcut.named("cmd+l"))
        XCTAssertEqual(address.symbols, "⌘L")
        XCTAssertEqual(Action(action: .key, text: "cmd+l").label, "Press ⌘L · Address bar")
        XCTAssertEqual(try Action(action: .key, text: "Command-L").validated().text, "cmd+l")
        XCTAssertTrue(KeyShortcut.menu.contains("cmd+l (address bar)"))
        XCTAssertTrue(address.browsersOnly)
        XCTAssertEqual(address.effect, .addressBar)
        XCTAssertFalse(try XCTUnwrap(KeyShortcut.named("cmd+t")).browsersOnly)
    }

    func testOnlyABrowserGetsIt() throws {
        let address = ShortcutRequest(try XCTUnwrap(KeyShortcut.named("cmd+l")))
        let safari = try address.plan(frontBundle: "com.apple.Safari", frontName: "Safari")
        XCTAssertEqual(safari.shortcut.text, "cmd+l")
        XCTAssertNil(safari.question)
        XCTAssertEqual(try address.plan(frontBundle: "com.google.Chrome", frontName: "Google Chrome").shortcut.text, "cmd+l")
        for (bundle, name) in [("com.apple.TextEdit", "TextEdit"), ("com.apple.finder", "Finder"), ("com.apple.mail", "Mail")] {
            XCTAssertThrowsError(try address.plan(frontBundle: bundle, frontName: name), name) { error in
                XCTAssertEqual(error.localizedDescription, "The address bar is in a web browser. Bring one to the front, then try again.")
            }
        }
    }

    func testTheAddressBarIsSeenWhenATextFieldTakesTheKeyboard() {
        let page = WindowShape(windows: 1, title: "Apple", tabs: nil, typing: false)
        XCTAssertTrue(ShortcutEffect.addressBar.seen(from: page, to: WindowShape(windows: 1, title: "Apple", tabs: nil, typing: true)))
        XCTAssertFalse(ShortcutEffect.addressBar.seen(from: page, to: page))
        XCTAssertFalse(ShortcutEffect.addressBar.seen(from: page, to: nil))
        XCTAssertTrue(ShortcutEffect.addressBar.checkable(page))
        XCTAssertFalse(ShortcutEffect.addressBar.checkable(WindowShape(windows: 1, title: "Apple", tabs: nil)))
        XCTAssertTrue(ShortcutEffect.newTab.checkable(WindowShape(windows: 1, title: "Apple", tabs: nil)))
    }

    func testWebSearchStaysWithTheModel() {
        // Which search engine gets the words is the person's choice, so no spoken built-in searches the web.
        for words in ["search the web for weather in paris", "focus the address bar", "search for cats"] {
            XCTAssertNil(ShortcutRequest(words), words)
        }
        // Naming the keys outright presses them, in a browser only.
        guard case .keys(let named)? = ShortcutRequest("press command L")?.intent else { return XCTFail("press command L") }
        XCTAssertEqual(named.text, "cmd+l")
    }
}
