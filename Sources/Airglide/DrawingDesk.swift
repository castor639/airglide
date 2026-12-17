import AppKit

/// The kinds of drawing an assistant keeps on screen while they change, each in a window of its own.
enum LiveDrawingKind: String, CaseIterable, Sendable {
    case diagram, vector
}

/// A drawing the way its window shows it: the live diagram, or the vector document with the title its window bears.
enum LiveDrawing: Equatable {
    case diagram(LiveDiagram)
    case vector(title: String, state: VectorDocumentState)

    var kind: LiveDrawingKind {
        switch self {
        case .diagram: return .diagram
        case .vector: return .vector
        }
    }

    /// The window title: the diagram's title, or the document's file name, with an asterisk while it has unsaved changes.
    var title: String {
        switch self {
        case .diagram(let diagram): return diagram.title
        case .vector(let title, _): return title
        }
    }

    /// The size the drawing is drawn at, in points: the size of its PNG export or its SVG file.
    var canvasSize: CGSize {
        switch self {
        case .diagram(let diagram):
            return CGSize(width: max(960, diagram.viewport.width), height: max(560, diagram.viewport.height))
        case .vector(_, let state):
            return CGSize(width: state.width > 0 ? state.width : 675, height: state.height > 0 ? state.height : 675)
        }
    }

    /// What the drawing is, in words for VoiceOver, such as "Live Discussion, diagram, 4 topics, 3 connections".
    var accessibilityLabel: String {
        switch self {
        case .diagram(let diagram):
            var parts = [diagram.title, "diagram", CountPhrase.of(diagram.nodes.count, "topic"),
                         CountPhrase.of(diagram.edges.count, "connection")]
            if !diagram.isDrawing { parts.append("stopped") }
            return parts.joined(separator: ", ")
        case .vector(let title, let state):
            var parts = [state.title]
            if let time = state.clockTime() {
                parts.append("clock showing \(time)")
            } else {
                parts.append(state.objects.isEmpty ? "empty page" : "drawing")
            }
            parts.append(CountPhrase.of(state.objects.count, "object"))
            if title.hasSuffix("*") { parts.append("not saved") }
            return parts.joined(separator: ", ")
        }
    }

    /// How the drawing is built, in words for VoiceOver, such as "speech and actions under voice control. audio under speech."
    var accessibilityValue: String {
        switch self {
        case .diagram(let diagram):
            guard !diagram.nodes.isEmpty else { return "No topics yet." }
            var sentences: [String] = []
            for node in diagram.nodes {
                let children = diagram.nodes.filter { $0.parentID == node.id && $0.id != node.id }
                if !children.isEmpty {
                    sentences.append("\(Self.list(children.map(\.label))) under \(node.label)")
                } else if node.parentID == nil {
                    sentences.append(node.isSummary ? "summary \(node.label)" : node.label)
                }
            }
            return sentences.joined(separator: ". ") + "."
        case .vector(_, let state):
            var parts = ["\(Int(state.width)) by \(Int(state.height)) points"]
            let numerals = state.objects.filter { $0.id.hasPrefix("numeral-") }.count
            let ticks = state.objects.filter { $0.id.hasPrefix("tick-") }.count
            if numerals > 0 { parts.append(CountPhrase.of(numerals, "numeral")) }
            if ticks > 0 { parts.append(CountPhrase.of(ticks, "fine tick")) }
            return parts.joined(separator: ", ") + "."
        }
    }

    /// "a", "a and b", "a, b and c".
    private static func list(_ items: [String]) -> String {
        guard let last = items.last else { return "" }
        return items.count == 1 ? last : items.dropLast().joined(separator: ", ") + " and " + last
    }
}

/// What puts a drawing on screen. The app shows each drawing in a window of its own; tests stand in a fake.
@MainActor
protocol DrawingPresenting: AnyObject {
    /// True while the drawing is on screen.
    var isVisible: Bool { get }
    /// Shows the drawing on the display: it opens the window if it is not on screen and changes the open one in place.
    func show(_ drawing: LiveDrawing, on display: Desktop)
    /// Takes the window off screen. The drawing itself lives on in the tool that made it.
    func close()
}

/// The drawings one assistant keeps on screen: a window for its live diagram and one for its vector document.
/// Each window is made once and reused for every change. After the person closes one, the next change of
/// that drawing opens it again, so closing a window never loses the drawing.
@MainActor
final class DrawingDesk {
    private let makePresenter: @MainActor (LiveDrawingKind) -> any DrawingPresenting
    private var presenters: [LiveDrawingKind: any DrawingPresenting] = [:]
    /// The drawing each window shows, or showed last.
    private(set) var shown: [LiveDrawingKind: LiveDrawing] = [:]

    init(makePresenter: @escaping @MainActor (LiveDrawingKind) -> any DrawingPresenting) {
        self.makePresenter = makePresenter
    }

    /// Drawings in Airglide's own windows on screen, for the assistants of the app.
    static func onScreen() -> DrawingDesk {
        DrawingDesk { _ in DrawingWindow() }
    }

    /// Drawings kept without a window, for tools made outside an assistant, such as in tests.
    static func offScreen() -> DrawingDesk {
        DrawingDesk { _ in HiddenDrawing() }
    }

    /// True while any drawing of this assistant is on screen.
    var isShowing: Bool {
        presenters.values.contains { $0.isVisible }
    }

    func isShowing(_ kind: LiveDrawingKind) -> Bool {
        presenters[kind]?.isVisible ?? false
    }

    func show(_ drawing: LiveDrawing, on display: Desktop) {
        shown[drawing.kind] = drawing
        let presenter = presenters[drawing.kind] ?? makePresenter(drawing.kind)
        presenters[drawing.kind] = presenter
        presenter.show(drawing, on: display)
    }

    /// Closes every drawing window of this assistant, as closing the assistant does.
    func close() {
        for presenter in presenters.values { presenter.close() }
    }
}

/// Keeps a drawing without showing it.
@MainActor
private final class HiddenDrawing: DrawingPresenting {
    var isVisible: Bool { false }
    func show(_ drawing: LiveDrawing, on display: Desktop) {}
    func close() {}
}
