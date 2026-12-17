import AppKit
import SwiftUI

/// Where a titled window goes on a display's visible area, the part without the menu bar and the Dock.
enum WindowPlacement {
    /// A window of `size` centred on `area`, then kept inside it.
    static func centered(_ size: CGSize, in area: CGRect) -> CGRect {
        let visible = finite(area)
        let origin = CGPoint(x: visible.midX - size.width / 2, y: visible.midY - size.height / 2)
        return inside(CGRect(origin: origin, size: size), area: visible)
    }

    /// The window at a new size with its top edge where it was, so the content does not move under the pointer,
    /// then kept inside `area`.
    static func refit(_ frame: CGRect, to size: CGSize, in area: CGRect) -> CGRect {
        let top = frame.maxY.isFinite ? frame.maxY : finite(area).maxY
        return inside(CGRect(x: frame.minX, y: top - size.height, width: size.width, height: size.height), area: area)
    }

    /// The frame moved as little as it takes to lie inside `area`, in whole points. A frame wider or taller than
    /// the area keeps its left or top edge on the area's, so the title bar and the close button stay reachable.
    static func inside(_ frame: CGRect, area: CGRect) -> CGRect {
        let visible = finite(area)
        let width = frame.width.isFinite ? max(1, frame.width) : 1
        let height = frame.height.isFinite ? max(1, frame.height) : 1
        var left = frame.minX.isFinite ? frame.minX.rounded() : visible.minX
        var top = frame.maxY.isFinite ? frame.maxY.rounded() : visible.maxY
        if width >= visible.width {
            left = visible.minX
        } else {
            left = min(max(left, visible.minX.rounded(.up)), (visible.maxX - width).rounded(.down))
        }
        if height >= visible.height {
            top = visible.maxY
        } else {
            top = min(max(top, (visible.minY + height).rounded(.up)), visible.maxY.rounded(.down))
        }
        return CGRect(x: left, y: top - height, width: width, height: height)
    }

    /// The height a window's content may take on `area` below a title bar of `titleBar` points.
    static func contentRoom(in area: CGRect, titleBar: CGFloat) -> CGFloat {
        max(0, finite(area).height - max(0, titleBar.isFinite ? titleBar : 0))
    }

    private static func finite(_ area: CGRect) -> CGRect {
        let visible = area.standardized
        guard visible.minX.isFinite, visible.minY.isFinite, visible.width.isFinite, visible.height.isFinite else { return .zero }
        return visible
    }
}

/// What a window tells its content: the height its display leaves, and whether the click being handled is the one
/// that brought the window forward. The window keeps both up to date.
final class WindowRoom: ObservableObject {
    /// The height the content may take on the window's display; nil means no limit.
    @Published var height: CGFloat?
    /// True from a click that brought the window forward until the next click or key press. A switch that such a
    /// click must never change checks it.
    var activatingClick = false

    init(height: CGFloat? = nil) {
        self.height = height
    }
}

/// How a titled window handles clicks while it or the app is not active. By default, as everywhere on macOS, a click
/// in the content of such a window only brings it forward. A window that takes the first click also presses the button
/// under that click, and marks it as activating until the next click or key press.
struct ClickRouting: Equatable {
    enum Outcome: Equatable {
        /// The event goes to the window as usual.
        case deliver
        /// The window comes forward with the keyboard and the click goes to what is under it, as in the title bar.
        case bringForwardAndDeliver
        /// The window comes forward with the keyboard and the button under the click is pressed for it. SwiftUI
        /// ignores a click that activates its window, whatever the hosting view answers to the first mouse.
        case bringForwardAndPress
        /// The window comes forward with the keyboard; the click goes nowhere.
        case bringForwardOnly
        /// The rest of a click that brought the window forward.
        case drop
    }

    let takesFirstClick: Bool
    private(set) var swallowing = false
    private(set) var activating = false
    /// The last click brought the window forward and had its button pressed for it.
    private(set) var pressedFirst = false
    /// The last click is to be given to the window again once it has the keyboard.
    private(set) var replayPending = false

    init(takesFirstClick: Bool) {
        self.takesFirstClick = takesFirstClick
    }

    /// Clicks in the title bar always act, so the window can be dragged or closed with its first click.
    /// One click presses a button once: the second half of a double click whose first half had its button pressed
    /// goes nowhere, and any new click cancels a click waiting to be given again.
    mutating func route(_ type: NSEvent.EventType, inContent: Bool, windowIsKey: Bool, appIsActive: Bool,
                        clickCount: Int = 1) -> Outcome {
        switch type {
        case .leftMouseDown, .rightMouseDown, .otherMouseDown:
            replayPending = false
            if pressedFirst && clickCount >= 2 {
                swallowing = true
                return .drop
            }
            pressedFirst = false
            if windowIsKey && appIsActive {
                swallowing = false
                activating = false
                return .deliver
            }
            if !inContent {
                swallowing = false
                activating = false
                return .bringForwardAndDeliver
            }
            swallowing = true
            activating = takesFirstClick
            pressedFirst = takesFirstClick
            return takesFirstClick ? .bringForwardAndPress : .bringForwardOnly
        case .leftMouseUp, .rightMouseUp, .otherMouseUp:
            guard swallowing else { return .deliver }
            swallowing = false
            return .drop
        case .leftMouseDragged, .rightMouseDragged, .otherMouseDragged:
            return swallowing ? .drop : .deliver
        case .keyDown:
            activating = false
            pressedFirst = false
            return .deliver
        default:
            return .deliver
        }
    }

    /// No button was found under the click that brought the window forward: it is to be given again once the window
    /// has the keyboard, and a quick second click replaces it instead of adding to it.
    mutating func passToReplay() {
        pressedFirst = false
        replayPending = true
    }

    /// Whether the click waiting to be given again still should be, at most once.
    mutating func takeReplay() -> Bool {
        defer { replayPending = false }
        return replayPending
    }
}

/// What the click that activates the setup window does to the control under it, found through the window's own
/// accessibility elements: a button is pressed, a switch is left alone, and anything else gets the click as usual.
enum FirstClickPress {
    enum Decision {
        /// Press this button.
        case press(AnyObject)
        /// A switch or a disabled button: the click only brings the window forward.
        case leave
        /// No control was found: the click goes to the window.
        case pass
    }

    static let buttons: Set<NSAccessibility.Role> = [.button, .disclosureTriangle]
    /// Never changed by the click that brings the window forward, so turning on actions without review stays deliberate.
    static let switches: Set<NSAccessibility.Role> = [.checkBox, .radioButton, .slider, .incrementor, .popUpButton,
                                                      .comboBox, .textField, .textArea]

    /// An element's role and label, for the window report.
    static func describe(_ element: AnyObject?) -> String {
        guard let element else { return "nothing" }
        let role = element.accessibilityRole?()?.rawValue ?? "no role"
        let label = element.accessibilityLabel?() ?? ""
        return label.isEmpty ? role : "\(role) \"\(label)\""
    }

    /// The element under the click and the elements it sits in, nearest first.
    static func decide(_ hit: Any?) -> Decision {
        var node: AnyObject? = hit.map { $0 as AnyObject }
        for _ in 0..<8 {
            guard let element = node else { return .pass }
            let role = element.accessibilityRole?()
            if let role, switches.contains(role) { return .leave }
            if let role, buttons.contains(role) {
                return element.isAccessibilityEnabled?() == false ? .leave : .press(element)
            }
            if role == .window || role == .application { return .pass }
            node = element.accessibilityParent?().map { $0 as AnyObject }
        }
        return .pass
    }
}

/// Stacks a fixed top, a middle and a fixed bottom. The stack is as tall as all three, or as tall as `maxHeight`
/// when that is less, and then the middle gets the height left over. The middle is never shorter than `minMiddle`,
/// or than its own height when that is less, so it never collapses. Every height is measured, none is estimated.
struct ScrollingMiddleLayout: Layout {
    var maxHeight: CGFloat?
    var spacing: CGFloat
    var minMiddle: CGFloat

    private struct Parts {
        var width: CGFloat = 0
        var top: CGFloat = 0
        var middle: CGFloat = 0
        var floor: CGFloat = 0
        var bottom: CGFloat = 0
        var height: CGFloat = 0
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let parts = measure(width: proposal.width, subviews)
        return CGSize(width: parts.width, height: parts.height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        guard subviews.count == 3 else { return }
        let parts = measure(width: bounds.width, subviews)
        let left = bounds.height - parts.top - parts.bottom - 2 * spacing
        let middle = min(parts.middle, max(parts.floor, left))
        subviews[0].place(at: CGPoint(x: bounds.minX, y: bounds.minY), anchor: .topLeading,
                          proposal: ProposedViewSize(width: bounds.width, height: parts.top))
        subviews[1].place(at: CGPoint(x: bounds.minX, y: bounds.minY + parts.top + spacing), anchor: .topLeading,
                          proposal: ProposedViewSize(width: bounds.width, height: middle))
        subviews[2].place(at: CGPoint(x: bounds.minX, y: bounds.maxY - parts.bottom), anchor: .topLeading,
                          proposal: ProposedViewSize(width: bounds.width, height: parts.bottom))
    }

    private func measure(width: CGFloat?, _ subviews: Subviews) -> Parts {
        guard subviews.count == 3 else { return Parts() }
        let proposal = ProposedViewSize(width: width, height: nil)
        let sizes = subviews.map { $0.sizeThatFits(proposal) }
        var parts = Parts()
        parts.width = width ?? sizes.map(\.width).max() ?? 0
        parts.top = sizes[0].height
        parts.middle = sizes[1].height
        parts.bottom = sizes[2].height
        parts.floor = min(parts.middle, minMiddle)
        let fixed = parts.top + parts.bottom + 2 * spacing
        var height = fixed + parts.middle
        if let maxHeight, maxHeight.isFinite {
            height = min(height, max(maxHeight, fixed + parts.floor))
        }
        parts.height = height.rounded(.up)
        return parts
    }
}

/// A fixed top and bottom with a middle between them that scrolls only when the stack would be taller than
/// `maxHeight`. When `reveal` names a view in the middle, the middle scrolls it into view.
struct ScrollingMiddleStack<Top: View, Middle: View, Bottom: View>: View {
    let maxHeight: CGFloat?
    let spacing: CGFloat
    let minMiddle: CGFloat
    let reveal: String?
    let top: Top
    let middle: Middle
    let bottom: Bottom

    init(maxHeight: CGFloat?, spacing: CGFloat = 16, minMiddle: CGFloat = 120, reveal: String? = nil,
         @ViewBuilder top: () -> Top, @ViewBuilder middle: () -> Middle, @ViewBuilder bottom: () -> Bottom) {
        self.maxHeight = maxHeight
        self.spacing = spacing
        self.minMiddle = minMiddle
        self.reveal = reveal
        self.top = top()
        self.middle = middle()
        self.bottom = bottom()
    }

    var body: some View {
        ScrollingMiddleLayout(maxHeight: maxHeight, spacing: spacing, minMiddle: minMiddle) {
            VStack(alignment: .leading, spacing: spacing) { top }
            // The first view that fits the height it is given: the whole middle, or the middle in a scroll view.
            ViewThatFits(in: .vertical) {
                VStack(alignment: .leading, spacing: spacing) { middle }
                ScrollViewReader { proxy in
                    ScrollView {
                        VStack(alignment: .leading, spacing: spacing) { middle }
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .onAppear { scroll(proxy, to: reveal) }
                    .onChange(of: reveal) { _, id in scroll(proxy, to: id) }
                }
            }
            VStack(alignment: .leading, spacing: spacing) { bottom }
        }
    }

    private func scroll(_ proxy: ScrollViewProxy, to id: String?) {
        guard let id else { return }
        // After the view that just opened has its height.
        DispatchQueue.main.async {
            withAnimation(.easeOut(duration: 0.2)) { proxy.scrollTo(id, anchor: .bottom) }
        }
    }
}

/// The hosting view of a titled window. It takes the click that brings its window forward only when the window does.
final class TitledHostingView<Content: View>: NSHostingView<Content> {
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool {
        (window as? TitledWindow)?.clicks.takesFirstClick ?? false
    }
}

/// Reports the ideal size of a window's content, so the window can fit it.
struct FittedContent<Content: View>: View {
    let content: Content
    let fit: (CGSize) -> Void

    var body: some View {
        content
            .fixedSize()
            .onGeometryChange(for: CGSize.self) { proxy in
                proxy.size
            } action: { size in
                DispatchQueue.main.async { fit(size) }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
    }
}

/// A window with a title bar and a close button around a SwiftUI view, for setup, settings and rules.
/// It takes the size of its content, opens centred on the display Airglide is on, stays inside that display's
/// visible area when its content changes height, and tells the content how much height the display leaves.
/// Only a window made to take the first click lets the click that brings it forward act on a control.
@MainActor
final class TitledWindow: NSWindow {
    /// The content height the display leaves below the title bar, and whether a click is the one that activated.
    let room = WindowRoom()
    /// How clicks are handled while the window or the app is not active.
    private(set) var clicks = ClickRouting(takesFirstClick: false)
    /// Told what each click on the window did, for `--window-report`.
    var clickReport: ((String) -> Void)?
    /// Whether the window has had the keyboard since it opened. After that it never asks for it again by itself.
    private var hasBeenKey = false
    /// Marks a click given to the window again once it has the keyboard.
    private static let replayNumber = 0x41474C44
    /// The display the window opens on.
    private weak var home: NSScreen?
    /// Whether the window has been placed on its display since it was last presented.
    private var placed = false

    /// Builds the window for the display `screen`; `present()` shows it. The content gets the window's room.
    /// With `firstClick`, the click that brings the window forward also acts on the control under it.
    static func make<Content: View>(title: String, on screen: NSScreen?, firstClick: Bool = false,
                                    content: (WindowRoom) -> Content) -> TitledWindow {
        let window = TitledWindow(contentRect: CGRect(x: 0, y: 0, width: 480, height: 320),
                                  styleMask: [.titled, .closable], backing: .buffered, defer: false)
        window.title = title
        window.isReleasedWhenClosed = false
        window.clicks = ClickRouting(takesFirstClick: firstClick)
        window.home = screen ?? NSScreen.main
        window.updateRoom()
        let view = content(window.room)
        let host = TitledHostingView(rootView: FittedContent(content: view) { [weak window] size in
            window?.fit(size)
        })
        // Gives the content's ideal size before the window is shown, so it opens at its final size.
        host.sizingOptions = [.intrinsicContentSize]
        host.safeAreaRegions = []
        window.contentView = host
        NotificationCenter.default.addObserver(window, selector: #selector(TitledWindow.screenChanged(_:)),
                                               name: NSWindow.didChangeScreenNotification, object: window)
        NotificationCenter.default.addObserver(window, selector: #selector(TitledWindow.screenChanged(_:)),
                                               name: NSApplication.didChangeScreenParametersNotification, object: nil)
        NotificationCenter.default.addObserver(window, selector: #selector(TitledWindow.resized(_:)),
                                               name: NSWindow.didResizeNotification, object: window)
        NotificationCenter.default.addObserver(window, selector: #selector(TitledWindow.becameKey(_:)),
                                               name: NSWindow.didBecomeKeyNotification, object: window)
        return window
    }

    /// Shows the window centred on its display at its content's size, in front, with the keyboard when macOS
    /// lets Airglide take it. macOS may turn down the first request of an app without a Dock icon, so it asks
    /// again after the first turn of the run loop and once more a moment later, but only while the window has
    /// never had the keyboard: once it has, losing it means the person went to another app, which keeps it.
    func present() {
        place()
        bringForward()
        DispatchQueue.main.async { [weak self] in self?.askForKeyboardAgain() }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { [weak self] in self?.askForKeyboardAgain() }
    }

    private func askForKeyboardAgain() {
        guard isVisible, !hasBeenKey, !(isKeyWindow && NSApp.isActive) else { return }
        bringForward()
    }

    @objc private func becameKey(_ notification: Notification) {
        hasBeenKey = true
    }

    /// Sizes the window to its content and centres it on its display, without showing it.
    func place() {
        placed = false
        contentView?.layoutSubtreeIfNeeded()
        if let ideal = contentView?.intrinsicContentSize, ideal.width > 0, ideal.height > 0 {
            fit(ideal)
        }
    }

    /// Brings the window in front and gives it the keyboard.
    func bringForward() {
        NSApp.activate()
        NSApp.activate(ignoringOtherApps: true)
        makeKeyAndOrderFront(nil)
        orderFrontRegardless()
    }

    /// Sizes the window to its content. The first time after `present()` it centres the window on its display,
    /// later it keeps the top edge; either way the whole window stays inside the display's visible area.
    func fit(_ size: CGSize) {
        guard size.width.isFinite, size.height.isFinite, size.width >= 1, size.height >= 1 else { return }
        // Never taller than the display leaves: content that does not scroll by itself is cut at the bottom instead.
        let tallest = room.height.map { max(1, $0.rounded(.down)) } ?? .greatestFiniteMagnitude
        let content = CGSize(width: size.width.rounded(.up), height: min(size.height.rounded(.up), tallest))
        let outer = frameRect(forContentRect: CGRect(origin: .zero, size: content)).size
        let area = visibleArea
        let target = placed ? WindowPlacement.refit(frame, to: outer, in: area) : WindowPlacement.centered(outer, in: area)
        placed = true
        if target != frame { setFrame(target, display: isVisible) }
    }

    /// A click on a window that is not key makes it key first. In a window that takes the first click the button
    /// under the click is then pressed; otherwise, in the content, the click goes nowhere.
    override func sendEvent(_ event: NSEvent) {
        if [.leftMouseDown, .leftMouseUp].contains(event.type), event.eventNumber == Self.replayNumber {
            // The activating click again: it still counts as activating for a switch that checks.
            room.activatingClick = true
            super.sendEvent(event)
            return
        }
        let downs: [NSEvent.EventType] = [.leftMouseDown, .rightMouseDown, .otherMouseDown]
        let mouse: [NSEvent.EventType] = downs + [.leftMouseUp, .rightMouseUp, .otherMouseUp,
                                                  .leftMouseDragged, .rightMouseDragged, .otherMouseDragged]
        let inContent = mouse.contains(event.type) && contentLayoutRect.contains(event.locationInWindow)
        let isDown = downs.contains(event.type)
        let outcome = clicks.route(event.type, inContent: inContent, windowIsKey: isKeyWindow, appIsActive: NSApp.isActive,
                                   clickCount: isDown ? event.clickCount : 1)
        room.activatingClick = clicks.activating
        switch outcome {
        case .deliver:
            if isDown { clickReport?("click delivered to the window, which has the keyboard") }
            super.sendEvent(event)
        case .bringForwardAndDeliver:
            clickReport?("click in the title bar of a window without the keyboard: brought forward and delivered")
            bringForward()
            super.sendEvent(event)
        case .bringForwardAndPress:
            let point = convertPoint(toScreen: event.locationInWindow)
            let hit = contentView?.accessibilityHitTest(point)
            let decision = FirstClickPress.decide(hit)
            bringForward()
            switch decision {
            case .press(let button):
                let done = button.accessibilityPerformPress?() ?? false
                clickReport?("click on a window without the keyboard: pressed \(FirstClickPress.describe(button)) through accessibility, done \(done)")
            case .leave:
                clickReport?("click on a window without the keyboard: left \(FirstClickPress.describe(hit.map { $0 as AnyObject })) alone")
            case .pass:
                // Nothing under the click says what it is: the window gets the click again once it has the keyboard.
                clickReport?("click on a window without the keyboard found no control (\(FirstClickPress.describe(hit.map { $0 as AnyObject }))); giving it again")
                clicks.passToReplay()
                let location = event.locationInWindow
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.15) { [weak self] in self?.replayClick(at: location) }
            }
        case .bringForwardOnly:
            clickReport?("click on a window without the keyboard: brought forward only")
            bringForward()
        case .drop:
            if isDown { clickReport?("click dropped: the second half of a double click whose first half was pressed") }
        }
    }

    private func replayClick(at location: CGPoint) {
        guard isVisible, clicks.takeReplay() else { return }
        clickReport?("click given again, the window has the keyboard \(isKeyWindow && NSApp.isActive)")
        for (type, pressure) in [(NSEvent.EventType.leftMouseDown, Float(1)), (.leftMouseUp, Float(0))] {
            if let click = NSEvent.mouseEvent(with: type, location: location, modifierFlags: [],
                                              timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: windowNumber,
                                              context: nil, eventNumber: Self.replayNumber, clickCount: 1, pressure: pressure) {
                NSApp.postEvent(click, atStart: false)
            }
        }
    }

    private var visibleArea: CGRect {
        ((placed ? screen : nil) ?? home ?? screen ?? NSScreen.main)?.visibleFrame ?? .zero
    }

    private func updateRoom() {
        let titleBar = frameRect(forContentRect: CGRect(x: 0, y: 0, width: 100, height: 100)).height - 100
        let height = WindowPlacement.contentRoom(in: visibleArea, titleBar: titleBar)
        if room.height != height { room.height = height }
    }

    @objc private func screenChanged(_ notification: Notification) {
        if let screen { home = screen }
        updateRoom()
        keepInside()
    }

    @objc private func resized(_ notification: Notification) {
        // After AppKit has finished this resize.
        DispatchQueue.main.async { [weak self] in self?.keepInside() }
    }

    private func keepInside() {
        guard placed else { return }
        let target = WindowPlacement.inside(frame, area: visibleArea)
        if target != frame { setFrame(target, display: isVisible) }
    }
}
