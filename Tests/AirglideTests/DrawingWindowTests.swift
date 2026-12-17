import AppKit
import SwiftUI
import XCTest
@testable import Airglide

/// Stands in for a drawing window, so these tests open no real windows. It keeps what it was asked to show.
@MainActor
private final class RecordingPresenter: DrawingPresenting {
    let kind: LiveDrawingKind
    private(set) var shown: [LiveDrawing] = []
    private(set) var displays: [CGDirectDisplayID] = []
    private(set) var closes = 0
    private(set) var isVisible = false

    init(kind: LiveDrawingKind) {
        self.kind = kind
    }

    func show(_ drawing: LiveDrawing, on display: Desktop) {
        shown.append(drawing)
        displays.append(display.id)
        isVisible = true
    }

    func close() {
        closes += 1
        isVisible = false
    }

    /// The person closes the window with its close button.
    func closeByHand() {
        isVisible = false
    }
}

/// Makes desks of recording presenters and keeps every presenter a desk asked for.
@MainActor
private final class PresenterLog {
    private(set) var made: [RecordingPresenter] = []

    func window(_ kind: LiveDrawingKind) -> RecordingPresenter? {
        made.first { $0.kind == kind }
    }

    func desk() -> DrawingDesk {
        DrawingDesk { [unowned self] kind in
            let presenter = RecordingPresenter(kind: kind)
            self.made.append(presenter)
            return presenter
        }
    }
}

private struct NoCapture: ScreenCaptureProvider {
    func hasPermission() -> Bool { false }
    func captureRegion(_ normalizedRect: CGRect, on display: Desktop) async throws -> (pngData: Data, pixelSize: CGSize) {
        throw UserIssue("These tests capture nothing.")
    }
}

private struct NoRecorder: RegionVideoRecorder {
    func recordRegion(_ normalizedRect: CGRect, duration: TimeInterval, on display: Desktop,
                      destination: URL) async throws -> RecordedClip {
        throw UserIssue("These tests record nothing.")
    }
}

/// The RGBA bytes of a PNG, top row first.
private struct Pixels: Equatable {
    let width: Int
    let height: Int
    let bytes: [UInt8]

    init(_ png: Data) throws {
        let image = try XCTUnwrap(NSBitmapImageRep(data: png)?.cgImage)
        var bytes = [UInt8](repeating: 0, count: image.width * image.height * 4)
        let space = try XCTUnwrap(CGColorSpace(name: CGColorSpace.sRGB))
        let drawn = bytes.withUnsafeMutableBytes { buffer -> Bool in
            guard let context = CGContext(data: buffer.baseAddress, width: image.width, height: image.height,
                                          bitsPerComponent: 8, bytesPerRow: image.width * 4, space: space,
                                          bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return false }
            context.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
            return true
        }
        XCTAssertTrue(drawn)
        width = image.width
        height = image.height
        self.bytes = bytes
    }

    func at(_ point: CGPoint) -> (red: Int, green: Int, blue: Int) {
        let x = min(width - 1, max(0, Int(point.x.rounded())))
        let y = min(height - 1, max(0, Int(point.y.rounded())))
        let index = (y * width + x) * 4
        return (Int(bytes[index]), Int(bytes[index + 1]), Int(bytes[index + 2]))
    }
}

@MainActor
final class DrawingWindowTests: XCTestCase {
    private var tempDir: URL!

    override func setUpWithError() throws {
        tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("AirglideDrawingTests-\(UUID().uuidString.prefix(8))", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        if let tempDir {
            try? FileManager.default.removeItem(at: tempDir)
        }
    }

    private func mainDisplay() throws -> Desktop {
        Desktop(screen: try XCTUnwrap(NSScreen.main))
    }

    private func visualTools() -> VisualTools {
        VisualTools(capture: NoCapture(), recorder: NoRecorder(), outputDirectory: tempDir)
    }

    // MARK: - Each change shows once

    func testEachDiagramChangeUpdatesItsWindowOnceAndAnExportChangesNothing() async throws {
        let display = try mainDisplay()
        let log = PresenterLog()
        let desk = log.desk()
        let tools = visualTools()

        _ = try await tools.perform("Start live diagram", display: display, drawings: desk)
        let window = try XCTUnwrap(log.window(.diagram))
        XCTAssertEqual(window.shown, [.diagram(tools.diagram)])
        XCTAssertEqual(window.displays, [display.id])
        XCTAssertTrue(desk.isShowing)

        let changes = ["Add to the diagram, speech under voice control.", "Add to the diagram, actions under voice control.",
                       "Revise diagram node actions to clicks", "Add summary to the diagram, Ship it."]
        for (index, request) in changes.enumerated() {
            _ = try await tools.perform(request, display: display, drawings: desk)
            XCTAssertEqual(window.shown.count, index + 2, request)
            XCTAssertEqual(window.shown.last, .diagram(tools.diagram), request)
        }

        // An export writes a file and changes nothing on screen, and neither does a request that fails.
        _ = try await tools.perform("Export the diagram as a PNG.", display: display, drawings: desk)
        do {
            _ = try await tools.perform("Revise diagram node nothing to something", display: display, drawings: desk)
            XCTFail("Expected no topic to rename")
        } catch is UserIssue {}
        XCTAssertEqual(window.shown.count, 5)

        _ = try await tools.perform("Stop live diagram", display: display, drawings: desk)
        XCTAssertEqual(window.shown.count, 6)
        XCTAssertEqual(window.shown.last?.accessibilityLabel, "Live Discussion, diagram, 4 topics, 2 connections, stopped")
        // Stopping marks an open window as stopped but opens no window the person has closed.
        window.closeByHand()
        _ = try await tools.perform("Stop live diagram", display: display, drawings: desk)
        XCTAssertEqual(window.shown.count, 6)
        // One window for the diagram, made once and reused.
        XCTAssertEqual(log.made.count, 1)
    }

    func testTheExportedPictureIsTheDrawingTheWindowShows() async throws {
        let display = try mainDisplay()
        let log = PresenterLog()
        let desk = log.desk()
        let tools = visualTools()
        for request in ["Start live diagram, Voice", "Add to the diagram, speech under voice control.",
                        "Add to the diagram, actions under voice control.", "Add to the diagram, audio under speech."] {
            _ = try await tools.perform(request, display: display, drawings: desk)
        }
        let shown = try XCTUnwrap(log.window(.diagram)?.shown.last)
        XCTAssertEqual(shown, .diagram(tools.diagram))

        _ = try await tools.perform("Export the diagram as a PNG.", display: display, drawings: desk)
        let exported = try Data(contentsOf: try XCTUnwrap(tools.lastArtifactURL))
        let fresh = try ChartArtRenderer.renderPNG(DrawingArt(drawing: shown))
        XCTAssertEqual(try Pixels(exported), try Pixels(fresh.data))

        // The drawing is a white page in dark mode too, so the window matches the file in either appearance.
        let dark = try ChartArtRenderer.renderPNG(DrawingArt(drawing: shown).environment(\.colorScheme, .dark))
        XCTAssertEqual(try Pixels(dark.data), try Pixels(fresh.data))
    }

    func testEachClockChangeUpdatesItsWindowOnce() async throws {
        let display = try mainDisplay()
        let log = PresenterLog()
        let tools = EditingTools(outputDirectory: tempDir, drawings: log.desk())
        tools.secondsHandStepInterval = .zero

        // The lines of the clock clip, each with the title its window shows.
        let steps: [(request: String, title: String)] = [
            ("Please draw an analog clock.", "Untitled.svg*"),
            ("Set the clock to 1010.", "Untitled.svg*"),
            ("Add fine ticks around the clock.", "Untitled.svg*"),
            ("Save the clock as meridian.", "Meridian.svg")
        ]
        for (index, step) in steps.enumerated() {
            _ = try await tools.perform(step.request, display: display)
            let window = try XCTUnwrap(log.window(.vector), step.request)
            XCTAssertEqual(window.shown.count, index + 1, step.request)
            XCTAssertEqual(window.shown.last, .vector(title: step.title, state: tools.vector.state), step.request)
        }
        let window = try XCTUnwrap(log.window(.vector))
        XCTAssertEqual(window.shown.last?.accessibilityLabel, "Meridian.svg, clock showing 10:10, 77 objects")
        XCTAssertEqual(window.shown.last?.accessibilityValue, "675 by 675 points, 12 numerals, 60 fine ticks.")

        // Each step of the seconds hand shows on its own.
        _ = try await tools.perform("Move the seconds hand 3", display: display)
        XCTAssertEqual(window.shown.count, 7)
        let seconds = window.shown.suffix(3).map { drawing -> Double in
            guard case .vector(_, let state) = drawing else { return -1 }
            return state.objects.first { $0.id == "second-hand" }?.rotationDegrees ?? -1
        }
        XCTAssertEqual(seconds, [6, 12, 18])
        XCTAssertEqual(window.shown.last?.title, "Meridian.svg*")

        // Checking the file changes nothing; undo shows the step before.
        _ = try await tools.perform("Verify clock", display: display)
        XCTAssertEqual(window.shown.count, 7)
        _ = try await tools.perform("Undo", display: display)
        XCTAssertEqual(window.shown.count, 8)
        XCTAssertEqual(window.shown.last, .vector(title: tools.vector.displayTitle, state: tools.vector.state))
        XCTAssertEqual(log.made.count, 1)

        // A new blank document opens no window of its own.
        let blankLog = PresenterLog()
        let blank = EditingTools(outputDirectory: tempDir, drawings: blankLog.desk())
        _ = try await blank.perform("Make a new square document 600", display: display)
        XCTAssertNil(blankLog.window(.vector))
        // While the window is open, it shows the new page.
        _ = try await tools.perform("Make a new square document 600", display: display)
        XCTAssertEqual(window.shown.count, 9)
        XCTAssertEqual(window.shown.last?.accessibilityLabel, "Swiss Railway Clock.svg, empty page, 0 objects, not saved")
    }

    func testTheSavedClockFileAndItsWindowAgree() async throws {
        let display = try mainDisplay()
        let log = PresenterLog()
        let tools = EditingTools(outputDirectory: tempDir, drawings: log.desk())
        for request in ["Please draw an analog clock.", "Set the clock to 1010.", "Save the clock as meridian."] {
            _ = try await tools.perform(request, display: display)
        }
        guard case .vector(_, let state)? = log.window(.vector)?.shown.last else {
            return XCTFail("Expected the clock in its window")
        }
        let file = try XCTUnwrap(tools.savedFile)
        let svg = try String(contentsOf: file, encoding: .utf8)
        // The file lists the objects the window draws, in the same order and at the same places.
        XCTAssertEqual(try VectorDocument.reopenAndVerify(from: file).objectIDs, state.objects.map(\.id))
        for object in state.objects where object.kind == .line {
            let pattern = #"<line id=""# + object.id + #""[^>]* x2="([0-9.\-]+)" y2="([0-9.\-]+)""#
            let match = try XCTUnwrap(svg.firstMatch(of: try Regex(pattern)), object.id)
            let x2 = try XCTUnwrap(match.output[1].substring.flatMap { Double($0) })
            let y2 = try XCTUnwrap(match.output[2].substring.flatMap { Double($0) })
            XCTAssertEqual(x2, object.x2 ?? .nan, accuracy: 0.01, object.id)
            XCTAssertEqual(y2, object.y2 ?? .nan, accuracy: 0.01, object.id)
        }

        // The window draws the hands where the file has them: dark hour and minute hands, a red seconds hand,
        // a white hub and a white page around the face.
        let picture = try Pixels(ChartArtRenderer.renderPNG(VectorArt(state: state), scale: 1).data)
        XCTAssertEqual(picture.width, Int(state.width))
        XCTAssertEqual(picture.height, Int(state.height))
        func along(_ id: String, _ fraction: Double) throws -> CGPoint {
            let hand = try XCTUnwrap(state.objects.first { $0.id == id })
            let endX: Double = hand.x2 ?? hand.x
            let endY: Double = hand.y2 ?? hand.y
            return CGPoint(x: hand.x + (endX - hand.x) * fraction, y: hand.y + (endY - hand.y) * fraction)
        }
        for id in ["hour-hand", "minute-hand"] {
            let colour = picture.at(try along(id, 0.6))
            XCTAssertLessThan(max(colour.red, colour.green, colour.blue), 90, id)
        }
        let seconds = picture.at(try along("second-hand", 0.6))
        XCTAssertGreaterThan(seconds.red, 150)
        XCTAssertLessThan(max(seconds.green, seconds.blue), 110)
        let hub = picture.at(CGPoint(x: state.width / 2, y: state.height / 2))
        XCTAssertGreaterThan(min(hub.red, hub.green, hub.blue), 200)
        let corner = picture.at(CGPoint(x: 8, y: 8))
        XCTAssertGreaterThan(min(corner.red, corner.green, corner.blue), 240)

        // In dark mode the page is still white, as in the file.
        let dark = try Pixels(ChartArtRenderer.renderPNG(VectorArt(state: state).environment(\.colorScheme, .dark), scale: 1).data)
        XCTAssertEqual(dark, picture)
    }

    // MARK: - Windows per assistant

    func testEachAssistantKeepsItsOwnWindowsAndClosingOneKeepsTheDrawing() async throws {
        let display = try mainDisplay()
        let first = Worker()
        let second = Worker()
        let firstLog = PresenterLog()
        let secondLog = PresenterLog()
        first.editor.drawings = firstLog.desk()
        second.editor.drawings = secondLog.desk()
        first.visual = visualTools()
        second.visual = visualTools()
        second.editor.outputDirectory = tempDir
        func run(_ request: String, on worker: Worker) async throws {
            let tool = try XCTUnwrap(ConversationTool(request, current: worker, spoken: true), request)
            _ = try await tool.perform(request, worker: worker, display: display, config: Settings())
        }

        try await run("Start live diagram", on: first)
        try await run("Add to the diagram, speech under voice control.", on: first)
        try await run("Please draw an analog clock.", on: second)
        try await run("Start live diagram, Plans", on: second)
        try await run("Add to the diagram, review under actions.", on: second)

        // Each assistant has its own windows, one per kind of drawing, each made once and reused.
        XCTAssertEqual(firstLog.made.map(\.kind), [.diagram])
        XCTAssertEqual(secondLog.made.map(\.kind), [.vector, .diagram])
        XCTAssertEqual(firstLog.window(.diagram)?.shown.count, 2)
        XCTAssertEqual(secondLog.window(.diagram)?.shown.count, 2)
        XCTAssertEqual(secondLog.window(.vector)?.shown.count, 1)
        XCTAssertEqual(firstLog.window(.diagram)?.shown.last?.title, "Live Discussion")
        XCTAssertEqual(secondLog.window(.diagram)?.shown.last?.title, "Plans")
        XCTAssertEqual(firstLog.window(.diagram)?.displays.last, display.id)

        // While a drawing is on screen its assistant stays: it does not close by itself or take another request.
        XCTAssertTrue(first.hasLiveOutput)
        XCTAssertFalse(WorkerCoordinator().isFree(first))

        // The person closes the diagram window. The diagram stays, and its next change opens the same window again.
        firstLog.window(.diagram)?.closeByHand()
        XCTAssertFalse(first.hasLiveOutput)
        try await run("Add to the diagram, actions under voice control.", on: first)
        XCTAssertEqual(firstLog.window(.diagram)?.shown.count, 3)
        XCTAssertEqual(firstLog.made.count, 1)
        XCTAssertEqual(first.visual.diagram.nodes.count, 3)
        XCTAssertTrue(first.hasLiveOutput)

        // Closing an assistant closes its windows and leaves the other assistant's open.
        first.editor.close()
        XCTAssertEqual(firstLog.window(.diagram)?.closes, 1)
        XCTAssertFalse(first.hasLiveOutput)
        XCTAssertTrue(second.hasLiveOutput)
        XCTAssertEqual(secondLog.made.map(\.closes), [0, 0])
    }

    // MARK: - What the window says and where it opens

    func testTheDrawingIsDescribedInWordsForVoiceOver() throws {
        var diagram = LiveDiagram()
        diagram.start()
        try diagram.ingest(label: "speech", parentLabel: "voice control")
        try diagram.ingest(label: "actions", parentLabel: "voice control")
        try diagram.ingest(label: "audio", parentLabel: "speech")
        try diagram.ingest(label: "Latency budget", isSummary: true)
        let drawing = LiveDrawing.diagram(diagram)
        XCTAssertEqual(drawing.title, "Live Discussion")
        XCTAssertEqual(drawing.accessibilityLabel, "Live Discussion, diagram, 5 topics, 3 connections")
        XCTAssertEqual(drawing.accessibilityValue, "speech and actions under voice control. audio under speech. summary Latency budget.")
        XCTAssertEqual(drawing.canvasSize, CGSize(width: 960, height: max(560, diagram.viewport.height)))

        var single = LiveDiagram()
        single.start()
        try single.ingest(label: "speech", parentLabel: "voice control")
        XCTAssertEqual(LiveDrawing.diagram(single).accessibilityLabel, "Live Discussion, diagram, 2 topics, 1 connection")
        XCTAssertEqual(LiveDrawing.diagram(LiveDiagram()).accessibilityValue, "No topics yet.")

        let document = VectorDocument()
        try document.drawAnalogClock(hour: 10, minute: 10, second: 0)
        try document.addFineTicks()
        let clock = LiveDrawing.vector(title: document.displayTitle, state: document.state)
        XCTAssertEqual(clock.title, "Untitled.svg*")
        XCTAssertEqual(clock.accessibilityLabel, "Untitled.svg, clock showing 10:10, 77 objects, not saved")
        XCTAssertEqual(clock.accessibilityValue, "675 by 675 points, 12 numerals, 60 fine ticks.")
        XCTAssertEqual(clock.canvasSize, CGSize(width: 675, height: 675))

        // The canvas a window holds draws at the window's size, whatever the drawing's own size.
        let canvas = try ChartArtRenderer.renderPNG(DrawingCanvas(drawing: clock).frame(width: 300, height: 200), scale: 1)
        XCTAssertEqual(canvas.size, CGSize(width: 300, height: 200))
    }

    func testDrawingWindowsOpenBelowTheBarInsideTheVisibleArea() {
        let areas: [CGRect] = [
            CGRect(x: 0, y: 0, width: 1024, height: 743),
            CGRect(x: 0, y: 0, width: 1512, height: 944),
            CGRect(x: -1920, y: 0, width: 1920, height: 1055),
            CGRect(x: 1512, y: -1440, width: 2560, height: 1415),
            CGRect(x: 0, y: 0, width: 60, height: 40),
            CGRect(x: 10, y: 10, width: 0, height: 0),
            CGRect(x: CGFloat.nan, y: 0, width: CGFloat.infinity, height: 100)
        ]
        let canvases = [CGSize(width: 960, height: 560), CGSize(width: 675, height: 675), CGSize(width: 2400, height: 900),
                        CGSize.zero, CGSize(width: CGFloat.nan, height: 10)]
        for area in areas {
            for canvas in canvases {
                for slot in 0..<4 {
                    let frame = DrawingWindow.contentFrame(for: canvas, in: area, slot: slot)
                    let label = "\(area) \(canvas) \(slot)"
                    for value in [frame.minX, frame.minY, frame.width, frame.height] {
                        XCTAssertTrue(value.isFinite, label)
                        XCTAssertEqual(value.rounded(), value, label)
                    }
                    XCTAssertGreaterThanOrEqual(frame.width, 1, label)
                    XCTAssertGreaterThanOrEqual(frame.height, 1, label)
                    guard area.width >= 400, area.height >= 400, canvas.width > 0, canvas.height > 0 else { continue }
                    let left: CGFloat = area.minX + 24
                    let right: CGFloat = area.maxX - 24
                    let bottom: CGFloat = area.minY + 23
                    // The title bar stays below the band where Airglide's bar and replies sit.
                    let band: CGFloat = min(240, area.height / 4)
                    let titleTop: CGFloat = frame.maxY + 28
                    let ratio: CGFloat = frame.width / frame.height
                    let canvasRatio: CGFloat = canvas.width / canvas.height
                    XCTAssertGreaterThanOrEqual(frame.minX, left, label)
                    XCTAssertLessThanOrEqual(frame.maxX, right, label)
                    XCTAssertGreaterThanOrEqual(frame.minY, bottom, label)
                    XCTAssertLessThanOrEqual(titleTop, area.maxY - band + 1, label)
                    XCTAssertLessThanOrEqual(frame.width, canvas.width, label)
                    XCTAssertEqual(ratio, canvasRatio, accuracy: 0.02, label)
                }
            }
        }

        // A drawing that fits opens at its own size, centred. A second window opens lower and further right.
        let laptop = CGRect(x: 0, y: 0, width: 1512, height: 944)
        let first = DrawingWindow.contentFrame(for: CGSize(width: 960, height: 560), in: laptop, slot: 0)
        XCTAssertEqual(first.size, CGSize(width: 960, height: 560))
        XCTAssertEqual(first.midX, laptop.midX, accuracy: 1)
        let second = DrawingWindow.contentFrame(for: CGSize(width: 960, height: 560), in: laptop, slot: 1)
        XCTAssertGreaterThan(second.minX, first.minX)
        XCTAssertLessThan(second.maxY, first.maxY)
    }
}
