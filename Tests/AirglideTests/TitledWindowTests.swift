import AppKit
import SwiftUI
import XCTest
@testable import Airglide

/// A Mac where nothing has been granted yet, as on a fresh install.
private final class NothingGranted: PermissionClient {
    func snapshot(requestedScreen: Bool, requestedControl: Bool) -> PermissionSnapshot {
        PermissionSnapshot(screenRecording: false, accessibility: false, microphone: .notDetermined,
                           speechRecognition: .notDetermined, requestedScreen: false, requestedControl: false)
    }
    func requestMicrophone() async {}
    func requestRecognition() async {}
    func requestAccessibility() -> Bool { false }
    func requestScreenRecording() -> Bool { false }
    func openSettings(pane: String) {}
    func revealAppInFinder() {}
    func relaunchApp() {}
}

final class TitledWindowTests: XCTestCase {
    /// A 1024 by 768 display with a 25 point menu bar and a 70 point Dock, as on the test runners.
    private let small = CGRect(x: 0, y: 70, width: 1024, height: 673)
    private let titledStyle: NSWindow.StyleMask = [.titled, .closable]

    private var titleBar: CGFloat {
        NSWindow.frameRect(forContentRect: CGRect(x: 0, y: 0, width: 100, height: 100), styleMask: titledStyle).height - 100
    }

    @MainActor
    private func idealHeight<V: View>(_ view: V) -> CGFloat {
        let host = NSHostingView(rootView: view)
        host.layoutSubtreeIfNeeded()
        return host.intrinsicContentSize.height
    }

    // MARK: - Placement

    func testWindowCentredOnASmallDisplayStaysInsideItsVisibleArea() {
        for size in [CGSize(width: 640, height: 600), CGSize(width: 640, height: 673), CGSize(width: 812, height: 618),
                     CGSize(width: 580, height: 588)] {
            let frame = WindowPlacement.centered(size, in: small)
            XCTAssertTrue(small.contains(frame), "\(size) at \(frame)")
            XCTAssertEqual(frame.size, size)
            XCTAssertEqual(frame.midX, small.midX, accuracy: 1)
            XCTAssertEqual(frame.midY, small.midY, accuracy: 1)
        }
    }

    /// A window centred while it was still empty and then grown to the right had its left edge at the middle
    /// of the display and ran off its right edge. Placement brings it back.
    func testWindowRunningOffTheRightEdgeMovesBackInside() {
        let frame = WindowPlacement.inside(CGRect(x: 512, y: 290, width: 640, height: 450), area: small)
        XCTAssertTrue(small.contains(frame))
        XCTAssertEqual(frame, CGRect(x: 384, y: 290, width: 640, height: 450))
    }

    func testWindowTallerThanTheDisplayKeepsItsTitleBarOnScreen() {
        let frame = WindowPlacement.centered(CGSize(width: 640, height: 900), in: small)
        XCTAssertEqual(frame.maxY, small.maxY)
        XCTAssertEqual(frame.minX, 192)
    }

    func testTinyAndUltrawideDisplays() {
        let tiny = CGRect(x: 0, y: 0, width: 500, height: 360)
        let cramped = WindowPlacement.centered(CGSize(width: 640, height: 700), in: tiny)
        XCTAssertEqual(cramped.minX, tiny.minX)
        XCTAssertEqual(cramped.maxY, tiny.maxY)

        let fitting = WindowPlacement.centered(CGSize(width: 400, height: 300), in: tiny)
        XCTAssertTrue(tiny.contains(fitting))

        let ultrawide = CGRect(x: -3440, y: 40, width: 3440, height: 1360)
        let wide = WindowPlacement.centered(CGSize(width: 640, height: 673), in: ultrawide)
        XCTAssertTrue(ultrawide.contains(wide))
        XCTAssertEqual(wide.midX, ultrawide.midX, accuracy: 1)
    }

    func testResizedWindowKeepsItsTopEdgeAndStaysInside() {
        let start = CGRect(x: 192, y: 107, width: 640, height: 600)
        let shorter = WindowPlacement.refit(start, to: CGSize(width: 640, height: 500), in: small)
        XCTAssertEqual(shorter.maxY, start.maxY)
        XCTAssertEqual(shorter.minX, start.minX)

        let taller = WindowPlacement.refit(start, to: CGSize(width: 640, height: 660), in: small)
        XCTAssertTrue(small.contains(taller))
        XCTAssertEqual(taller.height, 660)

        let tallest = WindowPlacement.refit(start, to: CGSize(width: 640, height: 900), in: small)
        XCTAssertEqual(tallest.maxY, small.maxY)
    }

    func testPlacementSurvivesNonFiniteValues() {
        let frame = WindowPlacement.inside(CGRect(x: CGFloat.nan, y: 0, width: 640, height: CGFloat.infinity), area: small)
        XCTAssertTrue(frame.minX.isFinite && frame.minY.isFinite && frame.width.isFinite && frame.height.isFinite)
        let nowhere = WindowPlacement.centered(CGSize(width: 640, height: 400), in: CGRect(x: CGFloat.nan, y: 0, width: 10, height: 10))
        XCTAssertTrue(nowhere.minX.isFinite && nowhere.minY.isFinite)
    }

    func testRoomLeavesSpaceForTheTitleBar() {
        XCTAssertEqual(WindowPlacement.contentRoom(in: small, titleBar: 28), 645)
        XCTAssertEqual(WindowPlacement.contentRoom(in: CGRect(x: 0, y: 0, width: 100, height: 20), titleBar: 28), 0)
    }

    // MARK: - The scrolling middle

    @MainActor
    private func stack(maxHeight: CGFloat?) -> some View {
        ScrollingMiddleStack(maxHeight: maxHeight, spacing: 16, minMiddle: 120) {
            Color.red.frame(height: 50)
        } middle: {
            ForEach(0..<4) { _ in Color.blue.frame(height: 60) }
        } bottom: {
            Color.green.frame(height: 40)
        }
        .frame(width: 300)
    }

    /// Top 50, four rows of 60 with 16 between them, bottom 40, and 16 on each side of the middle.
    @MainActor
    func testScrollingMiddleShowsEveryRowWhenThereIsRoom() {
        // 50 + 4 * 60 + 3 * 16 + 40 + 2 * 16
        let whole: CGFloat = 410
        XCTAssertEqual(idealHeight(stack(maxHeight: nil)), whole, accuracy: 0.5)
        XCTAssertEqual(idealHeight(stack(maxHeight: 2000)), 410, accuracy: 0.5)
    }

    @MainActor
    func testScrollingMiddleTakesTheRoomLeftAndNeverCollapses() {
        XCTAssertEqual(idealHeight(stack(maxHeight: 300)), 300, accuracy: 0.5)
        // Less room than the top and bottom need: the middle keeps its smallest height and the stack grows past the room.
        // 50 + 120 + 40 + 2 * 16
        let grown: CGFloat = 242
        XCTAssertEqual(idealHeight(stack(maxHeight: 100)), grown, accuracy: 0.5)
    }

    // MARK: - The setup view

    @MainActor
    func testSetupViewShowsTheHeaderAndAllFourPermissionRows() {
        let fresh = NothingGranted()
        let free = idealHeight(AccessSetup(room: WindowRoom(), permissions: fresh, close: {}))
        let least = idealHeight(AccessSetup(room: WindowRoom(height: 0), permissions: fresh, close: {}))
        // The 56 point icon in the header, four rows of at least a title and a line of detail, and the padding.
        XCTAssertGreaterThanOrEqual(free, 56 + 4 * 34 + 2 * AccessSetup.padding)
        // With no room the middle keeps 120 points; the rest of the full height is the middle's own content,
        // the findings and the four rows, which a collapsed middle would not have.
        XCTAssertGreaterThan(free - least, 4 * 34)
    }

    /// Five findings and four rows are taller than a 768 point display leaves, so the middle scrolls and the
    /// window, buttons included, fits between the menu bar and the Dock.
    @MainActor
    func testFreshInstallSetupFitsASmallDisplay() {
        let fresh = NothingGranted()
        let room = WindowPlacement.contentRoom(in: small, titleBar: titleBar)
        let free = idealHeight(AccessSetup(room: WindowRoom(), permissions: fresh, close: {}))
        let capped = idealHeight(AccessSetup(room: WindowRoom(height: room), permissions: fresh, close: {}))
        XCTAssertGreaterThan(free, room)
        XCTAssertLessThanOrEqual(capped, room)
        XCTAssertGreaterThan(capped, room - 2)
        let outer = NSWindow.frameRect(forContentRect: CGRect(x: 0, y: 0, width: 640, height: capped), styleMask: titledStyle)
        let frame = WindowPlacement.centered(outer.size, in: small)
        XCTAssertTrue(small.contains(frame), "\(frame) outside \(small)")
    }

    // MARK: - The window

    @MainActor
    func testSetupWindowOpensInsideTheMainDisplayAndTakesTheFirstClick() throws {
        let screen = try XCTUnwrap(NSScreen.main)
        let window = TitledWindow.make(title: "Airglide Permissions", on: screen, firstClick: true) { room in
            AccessSetup(room: room, permissions: NothingGranted(), close: {})
        }
        defer { window.close() }
        window.place()
        let visible = screen.visibleFrame
        XCTAssertTrue(visible.insetBy(dx: -0.5, dy: -0.5).contains(window.frame), "\(window.frame) outside \(visible)")
        XCTAssertGreaterThanOrEqual(window.frame.width, 640)
        let room = try XCTUnwrap(window.room.height)
        XCTAssertEqual(room, WindowPlacement.contentRoom(in: visible, titleBar: titleBar), accuracy: 0.5)
        XCTAssertLessThanOrEqual(window.contentLayoutRect.height, room + 0.5)
        XCTAssertEqual(window.styleMask, titledStyle)
        XCTAssertTrue(window.canBecomeKey)
        XCTAssertTrue(try XCTUnwrap(window.contentView).acceptsFirstMouse(for: nil))
    }

    /// Content taller than the display leaves never makes the window taller than the visible area.
    @MainActor
    func testTallerContentNeverMakesTheWindowTallerThanTheDisplay() throws {
        let screen = try XCTUnwrap(NSScreen.main)
        let window = TitledWindow.make(title: "Airglide Rules", on: screen) { _ in Color.clear.frame(width: 580, height: 5000) }
        defer { window.close() }
        window.place()
        let visible = screen.visibleFrame
        XCTAssertLessThanOrEqual(window.frame.height, visible.height + 0.5)
        XCTAssertTrue(visible.insetBy(dx: -0.5, dy: -0.5).contains(window.frame), "\(window.frame) outside \(visible)")
        window.fit(CGSize(width: 580, height: 9000))
        XCTAssertLessThanOrEqual(window.frame.height, visible.height + 0.5)
    }

    // MARK: - The first click

    @MainActor
    func testRulesAndSettingsWindowsTakeNoFirstClickAndSetupDoes() throws {
        let screen = try XCTUnwrap(NSScreen.main)
        let rules = TitledWindow.make(title: "Airglide Rules", on: screen) { _ in Text("Rules") }
        let settings = TitledWindow.make(title: "Airglide Settings", on: screen) { _ in Text("Settings") }
        let setup = TitledWindow.make(title: "Airglide Permissions", on: screen, firstClick: true) { _ in Text("Setup") }
        defer {
            for window in [rules, settings, setup] { window.close() }
        }
        for window in [rules, settings] {
            XCTAssertFalse(window.clicks.takesFirstClick, window.title)
            XCTAssertFalse(try XCTUnwrap(window.contentView).acceptsFirstMouse(for: nil), window.title)
        }
        XCTAssertTrue(setup.clicks.takesFirstClick)
        XCTAssertTrue(try XCTUnwrap(setup.contentView).acceptsFirstMouse(for: nil))
    }

    /// As everywhere on macOS, a click in the content of a window that is not active only brings it forward,
    /// and the rest of that click goes nowhere. The next click acts.
    func testClickThatBringsSettingsOrRulesForwardActsOnNothing() {
        var routing = ClickRouting(takesFirstClick: false)
        XCTAssertEqual(routing.route(.leftMouseDown, inContent: true, windowIsKey: false, appIsActive: true), .bringForwardOnly)
        XCTAssertEqual(routing.route(.leftMouseDragged, inContent: true, windowIsKey: true, appIsActive: true), .drop)
        XCTAssertEqual(routing.route(.leftMouseUp, inContent: true, windowIsKey: true, appIsActive: true), .drop)
        XCTAssertEqual(routing.route(.leftMouseDown, inContent: true, windowIsKey: true, appIsActive: true), .deliver)
        XCTAssertEqual(routing.route(.leftMouseUp, inContent: true, windowIsKey: true, appIsActive: true), .deliver)
        // A key window of an app that is not in front counts as not active.
        XCTAssertEqual(routing.route(.leftMouseDown, inContent: true, windowIsKey: true, appIsActive: false), .bringForwardOnly)
        XCTAssertFalse(routing.activating)
    }

    func testTitleBarTakesTheFirstClickSoTheWindowCanBeDragged() {
        var routing = ClickRouting(takesFirstClick: false)
        XCTAssertEqual(routing.route(.leftMouseDown, inContent: false, windowIsKey: false, appIsActive: false), .bringForwardAndDeliver)
        XCTAssertEqual(routing.route(.leftMouseDragged, inContent: true, windowIsKey: true, appIsActive: true), .deliver)
        XCTAssertEqual(routing.route(.leftMouseUp, inContent: true, windowIsKey: true, appIsActive: true), .deliver)
        XCTAssertFalse(routing.activating)
    }

    func testSetupTakesTheFirstClickAndMarksItUntilTheNextClickOrKeyPress() {
        var routing = ClickRouting(takesFirstClick: true)
        XCTAssertEqual(routing.route(.leftMouseDown, inContent: true, windowIsKey: false, appIsActive: false), .bringForwardAndPress)
        XCTAssertTrue(routing.activating)
        // The button was pressed for the click, so its release goes nowhere.
        XCTAssertEqual(routing.route(.leftMouseUp, inContent: true, windowIsKey: true, appIsActive: true), .drop)
        XCTAssertTrue(routing.activating)
        XCTAssertEqual(routing.route(.leftMouseDown, inContent: true, windowIsKey: true, appIsActive: true), .deliver)
        XCTAssertFalse(routing.activating)

        _ = routing.route(.leftMouseDown, inContent: true, windowIsKey: false, appIsActive: true)
        XCTAssertTrue(routing.activating)
        _ = routing.route(.keyDown, inContent: false, windowIsKey: true, appIsActive: true)
        XCTAssertFalse(routing.activating)

    }

    /// One click presses a button once. A click that brought the window forward had its button pressed for it, so
    /// its release, and the second half of a double click, go nowhere; the next single click acts again.
    func testOneClickNeverPressesAButtonTwice() {
        var routing = ClickRouting(takesFirstClick: true)
        XCTAssertEqual(routing.route(.leftMouseDown, inContent: true, windowIsKey: false, appIsActive: false), .bringForwardAndPress)
        XCTAssertEqual(routing.route(.leftMouseUp, inContent: true, windowIsKey: true, appIsActive: true), .drop)
        XCTAssertEqual(routing.route(.leftMouseDown, inContent: true, windowIsKey: true, appIsActive: true, clickCount: 2), .drop)
        XCTAssertEqual(routing.route(.leftMouseUp, inContent: true, windowIsKey: true, appIsActive: true), .drop)
        XCTAssertEqual(routing.route(.leftMouseDown, inContent: true, windowIsKey: true, appIsActive: true, clickCount: 1), .deliver)
        XCTAssertEqual(routing.route(.leftMouseUp, inContent: true, windowIsKey: true, appIsActive: true), .deliver)
        // A double click on a window that already has the keyboard is two ordinary clicks, as anywhere on macOS.
        XCTAssertEqual(routing.route(.leftMouseDown, inContent: true, windowIsKey: true, appIsActive: true, clickCount: 2), .deliver)
    }

    /// The keyboard can change hands between the press and the release of one click: the release follows its press.
    func testKeyChangingInTheMiddleOfAClickStillGivesOnePress() {
        var routing = ClickRouting(takesFirstClick: true)
        // Pressed on a window with the keyboard, released after it lost it: the window gets both halves, once.
        XCTAssertEqual(routing.route(.leftMouseDown, inContent: true, windowIsKey: true, appIsActive: true), .deliver)
        XCTAssertEqual(routing.route(.leftMouseUp, inContent: true, windowIsKey: false, appIsActive: false), .deliver)
        // Pressed on a window without it, released after it got it: pressed once for the click, release dropped.
        XCTAssertEqual(routing.route(.leftMouseDown, inContent: true, windowIsKey: false, appIsActive: true), .bringForwardAndPress)
        XCTAssertEqual(routing.route(.leftMouseDragged, inContent: true, windowIsKey: true, appIsActive: true), .drop)
        XCTAssertEqual(routing.route(.leftMouseUp, inContent: true, windowIsKey: true, appIsActive: true), .drop)
    }

    /// A click with no button found under it is given again once, unless a new click comes first.
    func testClickGivenAgainOnlyOnceAndNeverAfterANewClick() {
        var routing = ClickRouting(takesFirstClick: true)
        _ = routing.route(.leftMouseDown, inContent: true, windowIsKey: false, appIsActive: false)
        routing.passToReplay()
        XCTAssertTrue(routing.takeReplay())
        XCTAssertFalse(routing.takeReplay())

        _ = routing.route(.leftMouseDown, inContent: true, windowIsKey: false, appIsActive: false)
        routing.passToReplay()
        // The second half of a double click comes before the click is given again: it acts, and replaces it.
        XCTAssertEqual(routing.route(.leftMouseDown, inContent: true, windowIsKey: true, appIsActive: true, clickCount: 2), .deliver)
        XCTAssertFalse(routing.takeReplay())
    }

    private func element(_ role: NSAccessibility.Role, in parent: NSAccessibilityElement?, enabled: Bool = true) -> NSAccessibilityElement {
        let element = NSAccessibilityElement()
        element.setAccessibilityRole(role)
        element.setAccessibilityEnabled(enabled)
        element.setAccessibilityParent(parent)
        return element
    }

    private func pressed(_ hit: Any?) -> AnyObject? {
        if case .press(let target) = FirstClickPress.decide(hit) { return target }
        return nil
    }

    private func leftAlone(_ hit: Any?) -> Bool {
        if case .leave = FirstClickPress.decide(hit) { return true }
        return false
    }

    /// The click that activates the setup window presses the button it lands on, also when it lands on the button's
    /// label, and never a checkbox or a disabled button. Off any control the click goes to the window.
    func testActivatingClickPressesTheButtonUnderItButNeverASwitch() {
        let window = element(.window, in: nil)
        let group = element(.group, in: window)
        let enable = element(.button, in: group)
        let enableLabel = element(.staticText, in: enable)
        let runWithoutAsking = element(.checkBox, in: group)
        let switchLabel = element(.staticText, in: runWithoutAsking)
        let stopped = element(.button, in: group, enabled: false)
        let text = element(.staticText, in: group)

        XCTAssertTrue(pressed(enable) === enable)
        XCTAssertTrue(pressed(enableLabel) === enable)
        XCTAssertTrue(leftAlone(runWithoutAsking))
        XCTAssertTrue(leftAlone(switchLabel))
        XCTAssertTrue(leftAlone(stopped))
        XCTAssertNil(pressed(text))
        XCTAssertFalse(leftAlone(text))
        XCTAssertNil(pressed(nil))
    }

    /// "Run desktop actions without asking each time" turns off reviews for every model. The click that brings the
    /// setup window forward, as when coming back from System Settings, must not change it; a click on the window
    /// once it has the keyboard does.
    @MainActor
    func testRunWithoutAskingIgnoresTheActivatingClickAndTakesANormalOne() {
        final class Stored {
            var on = false
        }
        let stored = Stored()
        let value = Binding(get: { stored.on }, set: { stored.on = $0 })
        let room = WindowRoom()
        var refusals = 0
        var routing = ClickRouting(takesFirstClick: true)

        _ = routing.route(.leftMouseDown, inContent: true, windowIsKey: false, appIsActive: false)
        room.activatingClick = routing.activating
        AccessSetup.keyWindowOnly(value, room: room) { refusals += 1 }.wrappedValue = true
        XCTAssertFalse(stored.on)
        XCTAssertEqual(refusals, 1)

        _ = routing.route(.leftMouseUp, inContent: true, windowIsKey: true, appIsActive: true)
        _ = routing.route(.leftMouseDown, inContent: true, windowIsKey: true, appIsActive: true)
        room.activatingClick = routing.activating
        AccessSetup.keyWindowOnly(value, room: room) { refusals += 1 }.wrappedValue = true
        XCTAssertTrue(stored.on)
        AccessSetup.keyWindowOnly(value, room: room) { refusals += 1 }.wrappedValue = false
        XCTAssertFalse(stored.on)
        XCTAssertEqual(refusals, 1)
    }
}
