import AppKit
import SwiftUI

/// A titled panel that never takes the keyboard or activates Airglide, so the app the person works in keeps
/// its focus while the drawing changes, as with the side desk.
private final class DrawingPanel: NSPanel {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
}

/// The drawing a window shows. The window's view watches it, so each change redraws the window in place.
@MainActor
final class DrawingModel: ObservableObject {
    @Published private(set) var drawing: LiveDrawing?
    /// Counts the changes, so the view can fade from one to the next.
    @Published private(set) var revision = 0

    func show(_ drawing: LiveDrawing) {
        self.drawing = drawing
        revision += 1
    }
}

/// One drawing in a window of its own on the display Airglide is on. The window opens below the band at the top
/// where Airglide's bar and replies sit, at the drawing's own size or smaller, and stays where the person puts
/// it while the drawing changes. It never takes the keyboard, so the app in front keeps its focus.
@MainActor
final class DrawingWindow: DrawingPresenting {
    /// The places taken by drawing windows on screen, shared by every assistant, so the window of a second
    /// assistant opens beside the first instead of on top of it.
    private static var takenSlots = Set<Int>()
    private let model = DrawingModel()
    private var panel: NSPanel?
    private var slot: Int?
    private var closeObserver: NSObjectProtocol?

    deinit {
        if let closeObserver {
            NotificationCenter.default.removeObserver(closeObserver)
        }
    }

    var isVisible: Bool { panel?.isVisible ?? false }

    func show(_ drawing: LiveDrawing, on display: Desktop) {
        model.show(drawing)
        let window = panel ?? makePanel()
        window.title = drawing.title
        if !window.isVisible {
            guard let screen = NSScreen.screens.first(where: { Desktop(screen: $0).id == display.id }) ?? NSScreen.main else { return }
            let place = slot ?? Self.takeSlot()
            slot = place
            window.animationBehavior = NSWorkspace.shared.accessibilityDisplayShouldReduceMotion ? .none : .utilityWindow
            let content = Self.contentFrame(for: drawing.canvasSize, in: screen.visibleFrame, slot: place)
            window.setFrame(window.frameRect(forContentRect: content), display: false)
        }
        window.orderFrontRegardless()
    }

    func close() {
        panel?.close()
        releaseSlot()
    }

    private func makePanel() -> NSPanel {
        let window = DrawingPanel(contentRect: CGRect(x: 0, y: 0, width: 480, height: 320),
                                  styleMask: [.titled, .closable, .resizable, .nonactivatingPanel],
                                  backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.hidesOnDeactivate = false
        window.collectionBehavior = [.moveToActiveSpace, .fullScreenAuxiliary]
        window.contentMinSize = CGSize(width: 240, height: 160)
        // The window's frame alone sizes the view, so a drawing that grows never resizes the window under the person.
        window.contentView = BorderlessHosting.view(DrawingWindowView(model: model))
        closeObserver = NotificationCenter.default.addObserver(forName: NSWindow.willCloseNotification, object: window,
                                                               queue: .main) { [weak self] _ in
            // A change can open the window again before this runs. Its place stays taken then.
            Task { @MainActor [weak self] in
                guard let self, !self.isVisible else { return }
                self.releaseSlot()
            }
        }
        panel = window
        return window
    }

    private func releaseSlot() {
        if let slot { Self.takenSlots.remove(slot) }
        slot = nil
    }

    private static func takeSlot() -> Int {
        let free = (0...).first { !takenSlots.contains($0) } ?? 0
        takenSlots.insert(free)
        return free
    }

    /// The frame of a drawing's content on a display's visible area, in whole points: below the band at the top
    /// where Airglide's bar and replies sit, at the drawing's own size or scaled down to fit with its proportions,
    /// centred across, and moved down and to the right for each place taken before it.
    static func contentFrame(for canvas: CGSize, in area: CGRect, slot: Int) -> CGRect {
        let margin: CGFloat = 24
        let titleBar: CGFloat = 28
        let finite = area.width.isFinite && area.height.isFinite && area.minX.isFinite && area.minY.isFinite
        let visible = finite ? area.standardized : .zero
        let band: CGFloat = min(240, visible.height / 4)
        let step = CGFloat(max(0, slot) % 6) * 36
        let roomWidth: CGFloat = visible.width - 2 * margin - step
        let roomHeight: CGFloat = visible.height - band - titleBar - margin - step
        let room = CGSize(width: max(160, roomWidth), height: max(120, roomHeight))
        let width = canvas.width.isFinite && canvas.width > 0 ? canvas.width : 960
        let height = canvas.height.isFinite && canvas.height > 0 ? canvas.height : 560
        let scale = min(1, room.width / width, room.height / height)
        let size = CGSize(width: max(1, (width * scale).rounded(.down)), height: max(1, (height * scale).rounded(.down)))
        let left: CGFloat = visible.minX + margin + step + (room.width - size.width) / 2
        let top: CGFloat = visible.maxY - band - titleBar - step
        return CGRect(x: left.rounded(), y: (top - size.height).rounded(), width: size.width, height: size.height)
    }
}

private struct DrawingWindowView: View {
    @ObservedObject var model: DrawingModel
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack {
            Color(nsColor: .windowBackgroundColor)
            if let drawing = model.drawing {
                // Each change fades in over the one before. With Reduce Motion it replaces it at once.
                DrawingCanvas(drawing: drawing)
                    .id(model.revision)
                    .transition(.opacity)
            }
        }
        .animation(reduceMotion ? nil : .easeInOut(duration: 0.18), value: model.revision)
    }
}
