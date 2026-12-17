import AppKit
import XCTest
@testable import Airglide

/// Everyday requests a new user tries, and the layer that answers each with no model involved.
final class EverydayRequestsTests: XCTestCase {
    enum Layer: Equatable {
        case shortcut(String)
        case asksFirst
        case browserOnly
        case namedApp(String)
        case click
        case typing
        case openApp
        case openThenRest
        case model
    }

    static let table: [(String, Layer)] = [
        ("close this tab", .asksFirst), ("close the tab", .asksFirst), ("close tab", .asksFirst),
        ("close this window", .shortcut("cmd+w")), ("open a new tab", .shortcut("cmd+t")), ("new window", .shortcut("cmd+n")),
        ("scroll down", .shortcut("pagedown")), ("scroll up", .shortcut("pageup")), ("type hello world", .typing),
        ("press return", .shortcut("return")), ("press escape", .shortcut("escape")), ("click save", .click),
        ("switch to safari", .openApp), ("open notes", .openApp), ("quit safari", .namedApp("safari")),
        ("copy", .shortcut("cmd+c")), ("paste", .shortcut("cmd+v")), ("cut", .shortcut("cmd+x")),
        ("undo", .shortcut("cmd+z")), ("redo", .shortcut("cmd+shift+z")), ("select all", .shortcut("cmd+a")),
        ("save", .shortcut("cmd+s")), ("find", .shortcut("cmd+f")), ("reload the page", .browserOnly),
        ("go back", .browserOnly), ("zoom in", .shortcut("cmd+=")), ("search the web for cats", .model),
        ("what is on my screen", .model), ("where is the save button", .model), ("what is the capital of france", .model),
        ("open safari and open a new tab", .openThenRest), ("open notes and type hello", .openThenRest),
        ("close the chrome tab", .namedApp("chrome"))
    ]

    @MainActor
    private func layer(_ request: String) -> Layer {
        let isApp: (String) -> Bool = { AppTarget.isKnownOrRunning($0) }
        if let shortcut = ShortcutRequest(request, isApp: isApp) {
            if let app = shortcut.app { return .namedApp(app) }
            switch shortcut.intent {
            case .keys(let keys): return .shortcut(keys.text)
            case .closeTab: return .asksFirst
            case .closeWindow: return .shortcut("cmd+w")
            case .reload, .back, .forward: return .browserOnly
            case .quit: return .shortcut("cmd+q")
            case .nextTab, .previousTab: return .asksFirst
            }
        }
        if NamedClick(request) != nil { return .click }
        if FocusedEdit(request) != nil { return .typing }
        if AppTarget.resolve(request) != nil { return .openApp }
        if AppTarget.leadingOpen(request) != nil { return .openThenRest }
        return .model
    }

    @MainActor
    func testEachEverydayRequestReachesTheLayerTheTableNames() {
        XCTAssertGreaterThanOrEqual(Self.table.count, 30)
        for (request, expected) in Self.table {
            XCTAssertEqual(layer(request), expected, request)
        }
        // In a text editor "close this tab" asks first, since ⌘W would close the window.
        XCTAssertEqual(try ShortcutRequest("close this tab")?.plan(frontBundle: "com.apple.TextEdit", frontName: "TextEdit").question,
                       "Close this TextEdit window? (⌘W)")
        // The rest of a two-step request is a built-in too once the app is in front.
        XCTAssertEqual(AppTarget.leadingOpen("open safari and open a new tab")?.rest, "open a new tab")
        XCTAssertNotNil(ShortcutRequest("open a new tab"))
    }

    @MainActor
    func testWithNoModelOnlyTheModelRowsAskForOne() async throws {
        try XCTSkipIf(AXIsProcessTrusted(), "With Accessibility these requests would press keys on this desktop.")
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)))
        defer { session.stop() }
        session.launchSettings = Settings()
        // Rows that open apps or press keys for real are left out here; their routing is checked above.
        for (request, expected) in Self.table where expected != .openApp && expected != .openThenRest {
            if case .namedApp = expected { continue }
            session.status = ""
            session.submit(request, spoken: true)
            await session.current.task?.value
            let asksForModel = session.status == "Choose a model in Settings to continue."
            XCTAssertEqual(asksForModel, expected == .model, request)
        }
    }
}
