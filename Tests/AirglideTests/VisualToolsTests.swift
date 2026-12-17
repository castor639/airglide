import AppKit
import XCTest
@testable import Airglide

private final class StubCaptureProvider: ScreenCaptureProvider, @unchecked Sendable {
    var permitted: Bool
    var failCountBeforeSuccess: Int
    var failureMessage: String
    var pngData: Data
    var pixelSize: CGSize
    var delay: Duration?
    private(set) var attempts = 0

    init(permitted: Bool = true,
         failCountBeforeSuccess: Int = 0,
         failureMessage: String = "Transient capture error",
         pngData: Data = Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4]),
         pixelSize: CGSize = CGSize(width: 640, height: 420),
         delay: Duration? = nil) {
        self.permitted = permitted
        self.failCountBeforeSuccess = failCountBeforeSuccess
        self.failureMessage = failureMessage
        self.pngData = pngData
        self.pixelSize = pixelSize
        self.delay = delay
    }

    func hasPermission() -> Bool { permitted }

    func captureRegion(_ normalizedRect: CGRect, on display: Desktop) async throws -> (pngData: Data, pixelSize: CGSize) {
        try Task.checkCancellation()
        attempts += 1
        if let delay {
            try await Task.sleep(for: delay)
            try Task.checkCancellation()
        }
        guard permitted else {
            throw UserIssue("Allow Screen Recording in System Settings before capturing a screen region.")
        }
        if attempts <= failCountBeforeSuccess {
            throw UserIssue(failureMessage)
        }
        let width = max(1, (normalizedRect.width * pixelSize.width).rounded())
        let height = max(1, (normalizedRect.height * pixelSize.height).rounded())
        return (pngData, CGSize(width: width, height: height))
    }
}

private final class StubVideoRecorder: RegionVideoRecorder, @unchecked Sendable {
    var measuredDuration: TimeInterval
    var delay: Duration?
    private(set) var recordedDestinations: [URL] = []

    init(measuredDuration: TimeInterval = 3.0, delay: Duration? = nil) {
        self.measuredDuration = measuredDuration
        self.delay = delay
    }

    func recordRegion(_ normalizedRect: CGRect,
                      duration: TimeInterval,
                      on display: Desktop,
                      destination: URL) async throws -> RecordedClip {
        try Task.checkCancellation()
        if let delay {
            try await Task.sleep(for: delay)
            try Task.checkCancellation()
        }
        let bytes = Data("FAKE-MOV-\(UUID().uuidString)".utf8)
        try bytes.write(to: destination, options: .atomic)
        recordedDestinations.append(destination)
        return RecordedClip(
            url: destination,
            normalizedRect: normalizedRect,
            requestedDuration: duration,
            measuredDuration: measuredDuration,
            fileSizeBytes: bytes.count,
            frameCount: max(1, Int(measuredDuration * 10)),
            sha256Hex: VisualGeometry.sha256Hex(bytes),
            isNewFile: true
        )
    }
}

/// A second display next to the main one, for a side desk that draws no panel.
@MainActor
private struct ChartScreens: DisplayTopologyProviding, PrimaryFocusProbing {
    static let primary = DisplayDescriptor(id: 100, bounds: CGRect(x: 0, y: 0, width: 1440, height: 900),
                                           frame: CGRect(x: 0, y: 0, width: 1440, height: 900), isMain: true)
    static let secondary = DisplayDescriptor(id: 200, bounds: CGRect(x: 1440, y: 0, width: 1920, height: 1080),
                                             frame: CGRect(x: 1440, y: 0, width: 1920, height: 1080))

    func currentTopology() -> DisplayTopology { DisplayTopology(displays: [Self.primary, Self.secondary]) }
    func frontmostApp() -> PrimaryFocusSnapshot {
        PrimaryFocusSnapshot(pid: 4242, bundleIdentifier: "com.apple.TextEdit", localizedName: "TextEdit")
    }
}

/// A chart picture read back as 8-bit sRGB, with the circle its pie or donut slices make left of the legend.
private struct ChartPixels {
    let width: Int
    let height: Int
    let rgba: [UInt8]
    /// The first four slice colors of ChartArt, enough for charts of up to four values.
    private static let slices: [[Int]] = [[69, 214, 196], [140, 140, 255], [255, 158, 94], [245, 102, 158]]

    init(_ image: CGImage) throws {
        let width = image.width, height = image.height
        var rgba = [UInt8](repeating: 0, count: width * height * 4)
        let space = try XCTUnwrap(CGColorSpace(name: CGColorSpace.sRGB))
        let drawn = rgba.withUnsafeMutableBytes { buffer -> Bool in
            guard let context = CGContext(data: buffer.baseAddress, width: width, height: height, bitsPerComponent: 8,
                                          bytesPerRow: width * 4, space: space,
                                          bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return false }
            context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
            return true
        }
        XCTAssertTrue(drawn)
        self.width = width
        self.height = height
        self.rgba = rgba
    }

    func pixel(_ x: Int, _ y: Int) -> [Int] {
        let index = (y * width + x) * 4
        return [Int(rgba[index]), Int(rgba[index + 1]), Int(rgba[index + 2])]
    }

    func isSlice(_ x: Int, _ y: Int) -> Bool {
        let color = pixel(x, y)
        return Self.slices.contains { slice in zip(slice, color).allSatisfy { abs($0 - $1) < 32 } }
    }

    /// The slice pixels in the left part of the picture, where the circle is, and the circle they span.
    var circle: (area: Int, x: Int, y: Int, radius: Int) {
        var area = 0, minX = width, maxX = 0, minY = height, maxY = 0
        for y in 0..<height {
            for x in 0..<(width * 45 / 100) where isSlice(x, y) {
                area += 1
                minX = min(minX, x)
                maxX = max(maxX, x)
                minY = min(minY, y)
                maxY = max(maxY, y)
            }
        }
        return (area, (minX + maxX) / 2, (minY + maxY) / 2, (maxX - minX) / 2)
    }

    /// True when the point a quarter of the radius left of the circle's center is a slice: a pie, not a donut's hole.
    var isFilled: Bool {
        let circle = self.circle
        return isSlice(circle.x - circle.radius / 4, circle.y)
    }
}

@MainActor
final class VisualToolsTests: XCTestCase {
    private var tempDir: URL!

    override func setUpWithError() throws {
        tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("AirglideVisualTests-\(UUID().uuidString.prefix(8))", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        if let tempDir {
            try? FileManager.default.removeItem(at: tempDir)
        }
    }

    private func testDesktop() throws -> Desktop {
        Desktop(screen: try XCTUnwrap(NSScreen.main))
    }

    private func makeTools(capture: StubCaptureProvider = StubCaptureProvider(),
                           recorder: StubVideoRecorder = StubVideoRecorder(),
                           sleep: @escaping @Sendable (Duration) async throws -> Void = { _ in try Task.checkCancellation() }) -> VisualTools {
        VisualTools(capture: capture, recorder: recorder, outputDirectory: tempDir, sleep: sleep)
    }

    // MARK: - Contract & Strict Intent Parsing

    func testContractDefaultInitAndStrictAccepts() {
        let defaultInstance = VisualTools()
        XCTAssertNil(defaultInstance.lastArtifactURL)

        let accepted = [
            "Can you overlay this on top of that elevation map?",
            "clear elevation overlay",
            "validate elevation overlay",
            "take a screenshot of this chart",
            "take a screenshot of this chart and reply to Leah saying six or seven days",
            "capture region 0.1,0.1,0.5,0.5",
            "record a 3-second video of the animation for Kate",
            "draw what we talk about in a graphical way, live",
            "add to diagram: Model under Speed",
            "revise diagram node Model to Model latency",
            "stop drawing in Excalidraw",
            "export diagram",
            "Give Peter a countdown",
            "draw a freehand portrait of Peter",
            "add a moustache and dark glasses to the portrait",
            "add canvas task: Check export file",
            "stop portrait transcription"
        ]
        for input in accepted {
            XCTAssertTrue(VisualTools.accepts(input), "Expected accepts=true for: \(input)")
        }

        let rejected = [
            "open Notes",
            "write a note saying Hello",
            "calculate 45*9",
            "make it a bar chart",
            "click 7 in Calculator",
            "can you hear me?",
            "stop",
            "stop listening",
            "start my morning playlist",
            "zoom in 10 percent"
        ]
        for input in rejected {
            XCTAssertFalse(VisualTools.accepts(input), "Expected accepts=false for: \(input)")
        }
    }

    func testDiagramTopicsAreHeardWithOrWithoutTheColon() {
        for spoken in ["add to diagram: Model under Speed", "Add to Diagram, Model under Speed", "add to diagram Model under Speed"] {
            XCTAssertEqual(VisualIntent.parse(spoken), .addDiagramTopic(label: "Model", parent: "Speed", isSummary: false), spoken)
        }
        XCTAssertEqual(VisualIntent.parse("Diagram topic, Model"), .addDiagramTopic(label: "Model", parent: nil, isSummary: false))
        for spoken in ["Add summary to diagram: Ship it", "Add summary to diagram, Ship it", "add summary to diagram Ship it",
                       "Add red summary to diagram, Ship it"] {
            XCTAssertEqual(VisualIntent.parse(spoken), .addDiagramTopic(label: "Ship it", parent: nil, isSummary: true), spoken)
        }
        for spoken in ["add canvas note: Keep it", "Add canvas note, Keep it", "add canvas note Keep it"] {
            XCTAssertEqual(VisualIntent.parse(spoken), .addAnnotation(text: "Keep it", kind: .note), spoken)
        }
        for spoken in ["add canvas task: Check export", "Add canvas task, Check export", "add canvas task Check export"] {
            XCTAssertEqual(VisualIntent.parse(spoken), .addAnnotation(text: "Check export", kind: .task), spoken)
        }
        for spoken in ["Transcribe to canvas: Pose approved", "Transcribe to canvas, Pose approved", "transcribe to canvas Pose approved"] {
            XCTAssertEqual(VisualIntent.parse(spoken), .addAnnotation(text: "Pose approved", kind: .transcript), spoken)
        }
        for spoken in ["Start live diagram: Roadmap", "Start live diagram, Roadmap", "Open live diagram, Roadmap"] {
            XCTAssertEqual(VisualIntent.parse(spoken), .startLiveDiagram(title: "Roadmap"), spoken)
        }
        // Only the comma right after the lead-in names the diagram.
        XCTAssertEqual(VisualIntent.parse("draw what we talk about in a graphical way, live"), .startLiveDiagram(title: nil))
        XCTAssertEqual(VisualIntent.parse("Start live diagram"), .startLiveDiagram(title: nil))
        for spoken in ["Annotate paused frame: Speaker", "Annotate paused frame, Speaker", "annotate paused frame Speaker"] {
            XCTAssertEqual(PlaybackCommand.parse(spoken), .addFieldMarking(kind: "text", detail: "Speaker"), spoken)
        }

        // A lead-in with nothing after it, or inside a longer word, adds nothing.
        for spoken in ["add to diagram", "add to diagram,", "add to diagrams Model", "add canvas notes Keep it", "transcribe to canvas,"] {
            XCTAssertNil(VisualIntent.parse(spoken), spoken)
        }
        XCTAssertNil(PlaybackCommand.parse("annotate paused frame"))
        XCTAssertNil(PlaybackCommand.parse("annotate paused frames Speaker"))
    }

    func testDiagramTopicsAndExportsAreHeardTheWayWhisperWritesThem() {
        XCTAssertEqual(VisualIntent.parse("Add to the diagram, speech under voice control."),
                       .addDiagramTopic(label: "speech", parent: "voice control", isSummary: false))
        XCTAssertEqual(VisualIntent.parse("Add to the diagram, Model, under Speed."),
                       .addDiagramTopic(label: "Model", parent: "Speed", isSummary: false))
        for spoken in ["Add to the diagram, Model.", "add to the diagram Model", "Diagram topics, Model.", "diagram topics Model",
                       "Add to diagram. Model!", "Add to diagram, Model.", "Add  to  the  diagram,  Model"] {
            XCTAssertEqual(VisualIntent.parse(spoken), .addDiagramTopic(label: "Model", parent: nil, isSummary: false), spoken)
        }
        for spoken in ["Add summary to the diagram, Ship it.", "Add red summary to the diagram: Ship it",
                       "add summary to the diagram Ship it"] {
            XCTAssertEqual(VisualIntent.parse(spoken), .addDiagramTopic(label: "Ship it", parent: nil, isSummary: true), spoken)
        }
        XCTAssertEqual(VisualIntent.parse("Add to diagram, To-do list"), .addDiagramTopic(label: "To-do list", parent: nil, isSummary: false))
        XCTAssertEqual(VisualIntent.parse("add to diagram: For each user"),
                       .addDiagramTopic(label: "For each user", parent: nil, isSummary: false))
        // A lead-in with no topic after it, or inside a longer word, still adds nothing.
        for spoken in ["add to diagram", "Add to the diagram.", "add to the diagram, .", "add to diagrams Model", "diagram topics,",
                       "Add a diagramming tool"] {
            XCTAssertNil(VisualIntent.parse(spoken), spoken)
        }
        // Only "to diagram" and "diagram topic" lead to a topic. "Add a diagram", "add the diagram" and "add a summary
        // to the diagram" begin ordinary requests, whatever follows them, and words that carry on a request name no
        // topic. These stay requests for the model.
        for request in ["add diagram Model", "Add a diagram of the login flow", "Add the diagram to the email.",
                        "Add a diagram to this slide", "Add a diagram. Show the login flow.", "Add a diagram, showing the login flow",
                        "Add a diagram, please.", "Add a summary to the diagram of the meeting", "Add a summary to the diagram",
                        "add summary to diagram of the meeting", "Add to the diagram for the login flow", "Add to the diagram, please",
                        "Add a diagram of the release flow", "Add the diagram, then export it", "Add a diagram, in Keynote",
                        "Add a diagram, then email it to the team", "Add a diagram, below the title",
                        "Add a diagram, like a flowchart", "Add the diagram, and send it", "Add a diagram, uh, of the login flow",
                        "Add a summary to the diagram, then export it", "Add a diagram, Model", "Add the diagram: Model",
                        "add diagram, Model"] {
            XCTAssertNil(VisualIntent.parse(request), request)
        }

        for spoken in ["Export Diagram as PINGE.", "export the diagram as png", "Export diagram as ping!", "Export the diagram to P.N.G.",
                       "export diagram as p n g", "Export the diagram as an image.", "Export the diagram as a picture",
                       "Can you export the diagram as PNG?", "Save the diagram as PNG.", "Export diagram as PNG", "save diagram as png",
                       "Export diagram as  png", "Export  the  diagram  as  PINGE."] {
            XCTAssertEqual(VisualIntent.parse(spoken), .exportDiagram(format: .png), spoken)
        }
        for spoken in ["Export the diagram.", "export diagram", "Export diagram!"] {
            XCTAssertEqual(VisualIntent.parse(spoken), .exportDiagram(format: .excalidraw), spoken)
        }
        // A format no diagram exports is not taken for a picture.
        for spoken in ["Export the diagram as JPEG", "export diagram as pings", "Export as PNG"] {
            XCTAssertNil(VisualIntent.parse(spoken), spoken)
        }
    }

    // MARK: - SD-29 · Route, Terrain & Derived Chart Overlay

    func testSD29RouteOverlayValidationRecordsMismatchesAndRendersWithoutAccumulation() throws {
        let tools = makeTools()
        let profile = [
            ElevationPoint(distance: 0.0, elevation: 120),
            ElevationPoint(distance: 10.0, elevation: 540),
            ElevationPoint(distance: 22.5, elevation: 1160),
            ElevationPoint(distance: 35.0, elevation: 720),
            ElevationPoint(distance: 46.9, elevation: 180)
        ]
        let bands = [
            OverlayBand(label: "Day 1", detail: "4h 30m", start: 0.0, end: 8.5),
            OverlayBand(label: "Day 2", detail: "5h 10m", start: 8.5, end: 17.0),
            OverlayBand(label: "Day 3", detail: "6h 00m", start: 17.0, end: 26.5),
            OverlayBand(label: "Day 4", detail: "5h 20m", start: 26.5, end: 35.0),
            OverlayBand(label: "Day 5", detail: "4h 05m", start: 35.0, end: 42.0)
        ]
        let overlay = try RouteOverlayData(
            title: "Coastal Trail 5-Day Itinerary",
            distanceUnit: .miles,
            elevationUnit: .feet,
            declaredTotalDistance: 68.3,
            declaredHighPoint: 1160,
            profile: profile,
            bands: bands
        )

        let (url, validation) = try tools.applyRouteOverlay(overlay)
        XCTAssertTrue(FileManager.default.fileExists(atPath: url.path))
        XCTAssertGreaterThan(try Data(contentsOf: url).count, 1000)
        XCTAssertFalse(validation.isConsistent)
        XCTAssertEqual(validation.bandCount, 5)
        XCTAssertEqual(validation.profileDistance, 46.9, accuracy: 0.01)
        XCTAssertEqual(validation.profileHighPoint, 1160, accuracy: 0.01)
        XCTAssertEqual(try XCTUnwrap(validation.mileageMismatch), 21.4, accuracy: 0.05)
        XCTAssertTrue(validation.warnings.contains { $0.contains("68.3 mi") && $0.contains("46.9 mi") })
        XCTAssertTrue(validation.warnings.contains { $0.contains("ends early") })

        // Revising with corrected mapping replaces overlay cleanly (no band accumulation).
        let correctedBands = [
            OverlayBand(label: "Day 1", detail: "4h 30m", start: 0.0, end: 9.4),
            OverlayBand(label: "Day 2", detail: "5h 10m", start: 9.4, end: 18.8),
            OverlayBand(label: "Day 3", detail: "6h 00m", start: 18.8, end: 28.2),
            OverlayBand(label: "Day 4", detail: "5h 20m", start: 28.2, end: 37.6),
            OverlayBand(label: "Day 5", detail: "4h 05m", start: 37.6, end: 46.9)
        ]
        let corrected = try RouteOverlayData(
            title: "Coastal Trail Corrected",
            distanceUnit: .miles,
            elevationUnit: .feet,
            declaredTotalDistance: 46.9,
            declaredHighPoint: 1160,
            profile: profile,
            bands: correctedBands
        )
        let (_, cleanValidation) = try tools.applyRouteOverlay(corrected)
        XCTAssertTrue(cleanValidation.isConsistent)
        XCTAssertEqual(tools.routeOverlay?.bands.count, 5)
        XCTAssertEqual(tools.routeOverlay?.title, "Coastal Trail Corrected")

        // Clearing removes active overlay.
        _ = tools.clearRouteOverlay()
        XCTAssertNil(tools.routeOverlay)

        // Unit conversion sanity check + baseline ChartArt compatibility.
        XCTAssertEqual(try XCTUnwrap(RouteUnit.miles.convert(10, to: .kilometers)), 16.09344, accuracy: 0.001)
        XCTAssertNil(RouteUnit.miles.convert(10, to: .feet))
        let baselineChart = try ChartData(MacCommand(action: .bar, title: "Trips", labels: ["A", "B"], values: [12, 24]), previous: nil)
        let rendered = try ChartArtRenderer.renderPNG(ChartArt(data: baselineChart))
        XCTAssertGreaterThan(rendered.data.count, 500)
    }

    func testSD29DetectsUnitMismatchAndOverlappingBands() throws {
        let profile = [ElevationPoint(distance: 0, elevation: 100), ElevationPoint(distance: 20, elevation: 500)]
        let bands = [
            OverlayBand(label: "Leg 1", start: 0, end: 12, unit: .kilometers),
            OverlayBand(label: "Leg 2", start: 10, end: 20)
        ]
        let overlay = try RouteOverlayData(title: "Mixed", distanceUnit: .miles, elevationUnit: .feet, profile: profile, bands: bands)
        let validation = overlay.validate()
        XCTAssertFalse(validation.isConsistent)
        XCTAssertTrue(validation.warnings.contains { $0.contains("km instead of mi") })
        XCTAssertTrue(validation.warnings.contains { $0.contains("overlaps") })
    }

    // MARK: - SD-30 · Capture Region, Transfer to Mail Draft & Region Video

    func testSD30CaptureRegionAndTransferToUnsentMailDraft() async throws {
        let chart = try ChartData(MacCommand(action: .bar, title: "Route", labels: ["D1", "D2"], values: [10, 14]), previous: nil)
        let chartPNG = try ChartArtRenderer.renderPNG(ChartArt(data: chart)).data
        let captureStub = StubCaptureProvider(pngData: chartPNG, pixelSize: CGSize(width: 1000, height: 600))
        let tools = makeTools(capture: captureStub)
        let display = try testDesktop()

        let reply = try await tools.perform(
            "take a screenshot of this chart 0.1,0.1,0.8,0.7 and reply to Leah saying Let's plan six or seven days",
            display: display
        )
        XCTAssertTrue(reply.contains("Leah"))
        let captured = try XCTUnwrap(tools.lastCapture)
        XCTAssertEqual(captured.pixelSize.width, 800, accuracy: 1)
        XCTAssertEqual(captured.pixelSize.height, 420, accuracy: 1)

        let draft = try XCTUnwrap(tools.lastDraft)
        XCTAssertEqual(draft.recipient, "Leah")
        XCTAssertFalse(draft.isSent)
        XCTAssertTrue(draft.isNewAttachment)
        XCTAssertEqual(draft.attachmentContentType, "image/png")

        let eml = try String(contentsOf: draft.draftURL, encoding: .utf8)
        XCTAssertTrue(eml.contains("To: Leah"))
        XCTAssertTrue(eml.contains("X-Unsent: 1"))
        XCTAssertTrue(eml.contains("Content-Disposition: inline;"))
        XCTAssertTrue(eml.contains("six or seven days"))

        // If the same hash already existed in a quoted thread, transfer flags isNewAttachment == false.
        tools.registerQuotedAttachmentHash(captured.sha256Hex)
        let duplicateDraft = try tools.transferCaptureToDraft(captured, recipient: "Leah", subject: "Re: Route", body: "Retry")
        XCTAssertFalse(duplicateDraft.isNewAttachment)
        XCTAssertFalse(duplicateDraft.isSent)
    }

    func testSD30DeniedAccessInvalidCropChangedTargetRetriesAndCancellation() async throws {
        let display = try testDesktop()

        // Denied Screen Recording access
        let deniedTools = makeTools(capture: StubCaptureProvider(permitted: false))
        do {
            _ = try await deniedTools.captureRegion(CGRect(x: 0.1, y: 0.1, width: 0.5, height: 0.5), display: display)
            XCTFail("Expected Screen Recording permission error")
        } catch let issue as UserIssue {
            XCTAssertTrue(issue.localizedDescription.contains("Screen Recording"))
        }

        // Invalid crop boundaries
        let validTools = makeTools()
        do {
            _ = try await validTools.captureRegion(CGRect(x: 0.8, y: 0.8, width: 0.5, height: 0.5), display: display)
            XCTFail("Expected out-of-bounds crop error")
        } catch let issue as UserIssue {
            XCTAssertTrue(issue.localizedDescription.contains("0...1"))
        }

        // Changed display target must NOT retry
        let changedStub = StubCaptureProvider(failCountBeforeSuccess: 2, failureMessage: "Display target changed before capture.")
        let changedTools = makeTools(capture: changedStub)
        do {
            _ = try await changedTools.captureRegion(CGRect(x: 0.1, y: 0.1, width: 0.5, height: 0.5), display: display, retries: 2)
            XCTFail("Expected changed display target error")
        } catch let issue as UserIssue {
            XCTAssertTrue(issue.localizedDescription.contains("Display target changed"))
            XCTAssertEqual(changedStub.attempts, 1)
        }

        // Transient capture failure succeeds on retry
        let flakyStub = StubCaptureProvider(failCountBeforeSuccess: 1, failureMessage: "Temporary frame drop")
        let retryTools = makeTools(capture: flakyStub)
        let recovered = try await retryTools.captureRegion(CGRect(x: 0.1, y: 0.1, width: 0.5, height: 0.5), display: display, retries: 1)
        XCTAssertEqual(flakyStub.attempts, 2)
        XCTAssertTrue(FileManager.default.fileExists(atPath: recovered.url.path))

        // Cancellation mid-capture
        let slowStub = StubCaptureProvider(delay: .seconds(5))
        let cancelTools = makeTools(capture: slowStub)
        let task = Task {
            try await cancelTools.captureRegion(CGRect(x: 0.1, y: 0.1, width: 0.5, height: 0.5), display: display)
        }
        try await Task.sleep(for: .milliseconds(30))
        task.cancel()
        do {
            _ = try await task.value
            XCTFail("Expected CancellationError")
        } catch is CancellationError {
            XCTAssertNil(cancelTools.lastCapture)
        }
    }

    func testSD30RegionVideoRecordingVerifiesNewFileAndDurationForKate() async throws {
        let display = try testDesktop()
        let recorder = StubVideoRecorder(measuredDuration: 3.12)
        let tools = makeTools(recorder: recorder)

        let result = try await tools.perform("record a 3-second video of the animation for Kate", display: display)
        XCTAssertTrue(result.contains("3.12s"))
        XCTAssertTrue(result.contains("Kate"))

        let clip = try XCTUnwrap(tools.lastClip)
        XCTAssertTrue(clip.isNewFile)
        XCTAssertEqual(clip.requestedDuration, 3.0, accuracy: 0.01)
        XCTAssertEqual(clip.measuredDuration, 3.12, accuracy: 0.01)
        XCTAssertTrue(FileManager.default.fileExists(atPath: clip.url.path))

        let draft = try XCTUnwrap(tools.lastDraft)
        XCTAssertEqual(draft.recipient, "Kate")
        XCTAssertFalse(draft.isSent)
        XCTAssertEqual(draft.attachmentContentType, "video/quicktime")
    }

    // MARK: - SD-32 · Live Discussion Diagramming & Stop Control

    func testSD32LiveDiagramTracksTopicsRevisesWithoutDuplicationStopsAndExportsExcalidraw() async throws {
        let display = try testDesktop()
        let tools = makeTools()

        _ = try await tools.perform("draw what we talk about in a graphical way, live", display: display)
        XCTAssertTrue(tools.diagram.isDrawing)

        _ = try await tools.perform("add to diagram: Model under Speed", display: display)
        _ = try await tools.perform("add to diagram: Network under Speed", display: display)
        _ = try await tools.perform("add to diagram: Client under Speed", display: display)
        _ = try await tools.perform("add red summary to diagram: Latency budget", display: display)

        XCTAssertEqual(tools.diagram.topicOrder, ["Speed", "Model", "Network", "Client", "Latency budget"])
        XCTAssertEqual(tools.diagram.nodes.count, 5)
        XCTAssertEqual(tools.diagram.edges.count, 3)

        // Revise wording in place without duplicating node.
        _ = try await tools.perform("revise diagram node Model to Model inference", display: display)
        XCTAssertEqual(tools.diagram.nodes.count, 5)
        XCTAssertTrue(tools.diagram.nodes.contains { $0.label == "Model inference" })

        // Export valid Excalidraw v2 JSON and PNG.
        let excalidrawURL = try tools.exportDiagram(format: .excalidraw)
        let jsonObject = try XCTUnwrap(JSONSerialization.jsonObject(with: try Data(contentsOf: excalidrawURL)) as? [String: Any])
        XCTAssertEqual(jsonObject["type"] as? String, "excalidraw")
        XCTAssertEqual(jsonObject["version"] as? Int, 2)
        let elements = try XCTUnwrap(jsonObject["elements"] as? [[String: Any]])
        XCTAssertTrue(elements.contains { $0["type"] as? String == "rectangle" })
        XCTAssertTrue(elements.contains { $0["type"] as? String == "arrow" })

        let pngURL = try tools.exportDiagram(format: .png)
        XCTAssertGreaterThan(try Data(contentsOf: pngURL).count, 1000)

        // "stop drawing in Excalidraw" must strictly end new additions.
        _ = try await tools.perform("stop drawing in Excalidraw", display: display)
        XCTAssertFalse(tools.diagram.isDrawing)
        do {
            _ = try await tools.perform("add to diagram: After stop under Speed", display: display)
            XCTFail("Expected additions after stop drawing to fail")
        } catch let issue as UserIssue {
            XCTAssertTrue(issue.localizedDescription.contains("stopped"))
            XCTAssertEqual(tools.diagram.nodes.count, 5)
        }
    }

    func testSpokenDiagramAndCanvasRequestsRunWithoutTheColon() async throws {
        let display = try testDesktop()
        let tools = makeTools()

        _ = try await tools.perform("Start live diagram, Roadmap", display: display)
        XCTAssertTrue(tools.diagram.isDrawing)
        XCTAssertEqual(tools.diagram.title, "Roadmap")
        _ = try await tools.perform("Add to Diagram, Model under Speed", display: display)
        _ = try await tools.perform("add to diagram Network under Speed", display: display)
        _ = try await tools.perform("Add summary to diagram, Latency budget", display: display)
        XCTAssertEqual(tools.diagram.topicOrder, ["Speed", "Model", "Network", "Latency budget"])
        XCTAssertEqual(tools.diagram.edges.count, 2)
        XCTAssertEqual(tools.diagram.nodes.first(where: { $0.label == "Latency budget" })?.isSummary, true)

        _ = try await tools.perform("Add canvas task, Keep task list visible", display: display)
        _ = try await tools.perform("add canvas note Answers stay on right panel", display: display)
        _ = try await tools.perform("Transcribe to canvas, Initial pose approved", display: display)
        XCTAssertEqual(tools.portrait.annotations.map(\.kind), [.task, .note, .transcript])
        XCTAssertEqual(tools.portrait.annotations.map(\.text),
                       ["Keep task list visible", "Answers stay on right panel", "Initial pose approved"])

        // A comma later in the request is no title.
        let other = makeTools()
        _ = try await other.perform("draw what we talk about in a graphical way, live", display: display)
        XCTAssertEqual(other.diagram.title, "Live Discussion")
    }

    func testALiveDiagramStartsWithOrWithoutAnArticle() async throws {
        for request in ["Start a live diagram.", "start the live diagram", "Open a live diagram", "Start  live  diagram"] {
            guard case .startLiveDiagram(let title)? = VisualIntent.parse(request) else {
                XCTFail("Expected \(request) to start a live diagram")
                continue
            }
            XCTAssertNil(title, request)
        }
        guard case .startLiveDiagram(let title)? = VisualIntent.parse("Start a live diagram, Roadmap") else {
            return XCTFail("Expected a titled live diagram")
        }
        XCTAssertEqual(title, "Roadmap")
        // A diagram that is not live is something else to make, for the model.
        XCTAssertNil(VisualIntent.parse("Start a diagram of the release flow"))

        let tools = makeTools()
        _ = try await tools.perform("Start a live diagram.", display: try testDesktop())
        XCTAssertTrue(tools.diagram.isDrawing)
        XCTAssertEqual(tools.diagram.title, "Live Discussion")
    }

    func testWhisperDiagramRequestsAddTopicsAndExportAPicture() async throws {
        let display = try testDesktop()
        let tools = makeTools()

        _ = try await tools.perform("Start live diagram, Voice", display: display)
        _ = try await tools.perform("Add to the diagram, speech under voice control.", display: display)
        _ = try await tools.perform("Diagram topics, Latency.", display: display)
        XCTAssertEqual(tools.diagram.topicOrder, ["voice control", "speech", "Latency"])
        XCTAssertEqual(tools.diagram.edges.count, 1)

        let reply = try await tools.perform("Export Diagram as PINGE.", display: display)
        let picture = try XCTUnwrap(tools.lastArtifactURL)
        XCTAssertEqual(picture.pathExtension, "png")
        XCTAssertTrue(reply.contains(picture.lastPathComponent))
        XCTAssertGreaterThan(try Data(contentsOf: picture).count, 1000)
    }

    func testDiagramRepliesSayWhatChangedInPlainWords() async throws {
        let display = try testDesktop()
        let tools = makeTools()

        var reply = try await tools.perform("Start live diagram", display: display)
        XCTAssertEqual(reply, "Started the live diagram Live Discussion. Add topics with “add to diagram”.")
        // A parent that was not there yet is named as added too.
        reply = try await tools.perform("Add to the diagram, speech under voice control.", display: display)
        XCTAssertEqual(reply, "Added voice control, with speech under it.")
        reply = try await tools.perform("Add to the diagram, actions under voice control.", display: display)
        XCTAssertEqual(reply, "Added actions under voice control.")
        reply = try await tools.perform("Diagram topics, Latency.", display: display)
        XCTAssertEqual(reply, "Added Latency.")
        reply = try await tools.perform("Add to the diagram, Latency under speech.", display: display)
        XCTAssertEqual(reply, "Put Latency under speech.")
        reply = try await tools.perform("Add to the diagram, latency.", display: display)
        XCTAssertEqual(reply, "Already in the diagram: latency.")
        reply = try await tools.perform("Add summary to the diagram, Ship it.", display: display)
        XCTAssertEqual(reply, "Added the summary Ship it.")
        reply = try await tools.perform("Revise diagram node actions to clicks", display: display)
        XCTAssertEqual(reply, "Renamed actions to clicks.")
        reply = try await tools.perform("Export the diagram as a PNG.", display: display)
        XCTAssertEqual(reply, "Saved the diagram with 5 topics as \(try XCTUnwrap(tools.lastArtifactURL).lastPathComponent).")

        // One topic reads as one topic, and no reply shows a revision or an edge count.
        let single = makeTools()
        _ = try await single.perform("Start live diagram", display: display)
        reply = try await single.perform("Diagram topics, Latency.", display: display)
        XCTAssertFalse(reply.contains("rev"), reply)
        reply = try await single.perform("Export the diagram as a PNG.", display: display)
        XCTAssertEqual(reply, "Saved the diagram with 1 topic as \(try XCTUnwrap(single.lastArtifactURL).lastPathComponent).")
        reply = try await single.perform("Stop live diagram", display: display)
        XCTAssertEqual(reply, "Stopped the live diagram with 1 topic.")

        XCTAssertEqual(CountPhrase.of(0, "topic"), "0 topics")
        XCTAssertEqual(CountPhrase.of(1, "connection"), "1 connection")
        XCTAssertEqual(CountPhrase.of(2, "person", plural: "people"), "2 people")
    }

    // MARK: - Diagram layout

    func testDiagramTopicsSitUnderTheirParentAndKeepTheirOrder() throws {
        var diagram = LiveDiagram()
        diagram.start()
        func frame(_ label: String) throws -> CGRect {
            try XCTUnwrap(diagram.nodes.first { $0.label == label }, label).frame
        }

        // The topics of the diagram clip, in the order they were spoken.
        try diagram.ingest(label: "speech", parentLabel: "voice control")
        XCTAssertEqual(try frame("speech").midX, try frame("voice control").midX, accuracy: 0.001)
        try diagram.ingest(label: "actions", parentLabel: "voice control")
        XCTAssertLessThan(try frame("speech").midX, try frame("actions").midX)
        XCTAssertEqual(try frame("voice control").midX, try (frame("speech").midX + frame("actions").midX) / 2, accuracy: 0.001)
        // A lone child sits straight under its parent, not in the middle of its row.
        try diagram.ingest(label: "audio", parentLabel: "speech")
        XCTAssertEqual(try frame("audio").midX, try frame("speech").midX, accuracy: 0.001)
        XCTAssertNotEqual(try frame("audio").midX, try frame("voice control").midX, accuracy: 1)
        try diagram.ingest(label: "review", parentLabel: "actions")
        XCTAssertEqual(try frame("review").midX, try frame("actions").midX, accuracy: 0.001)
        XCTAssertEqual(try frame("audio").minY, try frame("review").minY)

        // Another child widens its row without reordering it, and every child stays under its own parent.
        let rootCentre = try frame("voice control").midX
        try diagram.ingest(label: "replies", parentLabel: "voice control")
        let centres = try ["speech", "actions", "replies"].map { try frame($0).midX }
        XCTAssertEqual(centres, centres.sorted())
        XCTAssertEqual(try frame("voice control").midX, rootCentre, accuracy: 0.001)
        XCTAssertEqual(rootCentre, (centres[0] + centres[2]) / 2, accuracy: 0.001)
        XCTAssertEqual(try frame("audio").midX, try frame("speech").midX, accuracy: 0.001)
        XCTAssertEqual(try frame("review").midX, try frame("actions").midX, accuracy: 0.001)

        // Summaries take a row of their own below the deepest topic.
        try diagram.ingest(label: "Latency budget", isSummary: true)
        XCTAssertGreaterThan(try frame("Latency budget").minY, try frame("audio").maxY)
        XCTAssertEqual(diagram.viewport.height, try frame("Latency budget").maxY + 64, accuracy: 0.001)

        // Every edge runs down from its parent, no two topics overlap and all stay inside the canvas margins.
        let byID = Dictionary(uniqueKeysWithValues: diagram.nodes.map { ($0.id, $0) })
        for edge in diagram.edges {
            let parent = try XCTUnwrap(byID[edge.fromID]), child = try XCTUnwrap(byID[edge.toID])
            XCTAssertGreaterThan(child.frame.minY, parent.frame.maxY, edge.id)
            XCTAssertEqual(child.tier, parent.tier + 1, edge.id)
        }
        for (position, node) in diagram.nodes.enumerated() {
            XCTAssertGreaterThanOrEqual(node.frame.minX, 48, node.label)
            XCTAssertLessThanOrEqual(node.frame.maxX, diagram.viewport.width - 48, node.label)
            for other in diagram.nodes[(position + 1)...] {
                XCTAssertFalse(node.frame.intersects(other.frame), "\(node.label) overlaps \(other.label)")
            }
        }
    }

    func testWideDiagramsGrowTheCanvasAndMovedTopicsBringTheirChildren() throws {
        var wide = LiveDiagram()
        wide.start()
        for step in 1...6 { try wide.ingest(label: "Step \(step)", parentLabel: "Plan") }
        // Six cards of 196 points, five gaps of 32 and two margins of 48.
        XCTAssertEqual(wide.viewport.width, 1432, accuracy: 0.001)
        let steps = wide.nodes.filter { $0.parentID != nil }
        XCTAssertEqual(steps.map(\.label), (1...6).map { "Step \($0)" })
        XCTAssertEqual(steps.map(\.frame.minX), steps.map(\.frame.minX).sorted())
        XCTAssertEqual(steps.first?.frame.minX ?? 0, 48, accuracy: 0.001)

        // A topic that gets a parent later moves under it, and the topics under it come along.
        var moved = LiveDiagram()
        moved.start()
        try moved.ingest(label: "audio", parentLabel: "speech")
        try moved.ingest(label: "speech", parentLabel: "voice")
        let node = Dictionary(uniqueKeysWithValues: moved.nodes.map { ($0.label, $0) })
        XCTAssertEqual(node["voice"]?.tier, 0)
        XCTAssertEqual(node["speech"]?.tier, 1)
        XCTAssertEqual(node["audio"]?.tier, 2)
        XCTAssertEqual(node["audio"]?.frame.midX, node["speech"]?.frame.midX)
        XCTAssertEqual(node["speech"]?.frame.midX, node["voice"]?.frame.midX)
        XCTAssertGreaterThan(node["audio"]?.frame.minY ?? 0, node["speech"]?.frame.maxY ?? .infinity)
    }

    func testShowMyFilesOpensTheFolderOfTheNewestDiagramOrClock() async throws {
        let display = try testDesktop()
        let worker = Worker()
        worker.editor.drawings = .offScreen()
        worker.visual = makeTools()
        let clocks = tempDir.appendingPathComponent("Clocks", isDirectory: true)
        worker.editor.outputDirectory = clocks

        // Before anything is saved there are no files to show.
        do {
            _ = try await worker.tools.perform(MacCommand(action: .reveal), display: display, point: { _ in })
            XCTFail("Expected no files to show")
        } catch let issue as UserIssue {
            XCTAssertTrue(issue.localizedDescription.contains("diagram or clock"))
        }

        func run(_ request: String) async throws {
            let tool = try XCTUnwrap(ConversationTool(request, current: worker, spoken: true), request)
            _ = try await tool.perform(request, worker: worker, display: display, config: Settings())
        }
        for request in ["Start live diagram, Voice", "Add to the diagram, speech under voice control.", "Export Diagram as PINGE."] {
            try await run(request)
        }
        let picture = try XCTUnwrap(worker.tools.lastSavedFile)
        XCTAssertEqual(picture, worker.visual.lastArtifactURL)
        XCTAssertEqual(picture.pathExtension, "png")

        for request in ["Make a new square document 600", "Draw clock", "Save the clock"] {
            try await run(request)
        }
        let clock = try XCTUnwrap(worker.tools.lastSavedFile)
        XCTAssertEqual(clock.pathExtension, "svg")
        XCTAssertEqual(clock.deletingLastPathComponent().standardizedFileURL, clocks.standardizedFileURL)

        // A step that saves nothing leaves the newest file in place.
        try await run("Add fine ticks")
        XCTAssertEqual(worker.tools.lastSavedFile, clock)
    }

    func testDiagramRequestsWithoutToStayRequestsForTheModel() async throws {
        let display = try testDesktop()
        let worker = Worker()
        worker.editor.drawings = .offScreen()
        worker.visual = makeTools()
        let requests = ["Add a diagram, in Keynote", "Add a diagram, then email it to the team", "Add the diagram, then export it",
                        "Add a diagram of the release flow", "Add a summary to the diagram, then export it", "Add a diagram, Model"]
        // Typed or spoken, these are no diagram topics, so no local tool takes them.
        for request in requests {
            XCTAssertNil(ConversationTool(request, current: worker, spoken: true), request)
            XCTAssertNil(ConversationTool(request, current: worker, spoken: false), request)
        }

        func run(_ request: String) async throws {
            let tool = try XCTUnwrap(ConversationTool(request, current: worker, spoken: true), request)
            _ = try await tool.perform(request, worker: worker, display: display, config: Settings())
        }
        try await run("Start live diagram")
        XCTAssertTrue(worker.visual.diagram.isDrawing)
        // A live diagram changes nothing: only "to diagram" and "diagram topic" add to it.
        for request in requests {
            XCTAssertNil(ConversationTool(request, current: worker, spoken: true), request)
        }
        for request in ["Add to the diagram, Model.", "Diagram topics, Latency.", "Add summary to the diagram, Ship it."] {
            try await run(request)
        }
        XCTAssertEqual(worker.visual.diagram.topicOrder, ["Model", "Latency", "Ship it"])
        XCTAssertEqual(worker.visual.diagram.nodes.first(where: { $0.label == "Ship it" })?.isSummary, true)
    }

    // MARK: - SD-58 · Countdown Reference, Portrait & Persistent Annotations

    func testSD58CountdownReferencePortraitRevisionWithoutAccumulationAndPersistentAnnotations() async throws {
        let display = try testDesktop()
        let tools = makeTools()
        var ticks: [Int] = []

        let ref1 = try await tools.runCountdownAndCaptureReference(
            subject: "Peter",
            seconds: 3,
            region: CGRect(x: 0.05, y: 0.1, width: 0.3, height: 0.4),
            display: display,
            onTick: { ticks.append($0) }
        )
        XCTAssertEqual(ticks, [3, 2, 1])
        XCTAssertEqual(ref1.subject, "Peter")
        XCTAssertTrue(tools.portrait.regions.areDisjoint)

        // Add separate persistent annotations (task list + note + transcript).
        _ = try await tools.perform("add canvas task: Keep task list visible", display: display)
        _ = try await tools.perform("add canvas note: Answers stay on right panel", display: display)
        _ = try await tools.perform("transcribe to canvas: Initial pose approved", display: display)
        XCTAssertEqual(tools.portrait.annotations.count, 3)

        // Draw freehand portrait.
        _ = try await tools.perform("draw a freehand portrait of Peter", display: display)
        let initialCount = tools.portrait.features.count
        XCTAssertEqual(initialCount, 7)
        XCTAssertTrue(tools.portrait.features.contains { $0.kind == .glasses })

        // Revise portrait: add moustache + dark glasses (replaces glasses layer without eyewear accumulation!).
        _ = try await tools.perform("add a moustache and dark glasses to the portrait", display: display)
        XCTAssertEqual(tools.portrait.features.count, initialCount + 1)
        XCTAssertTrue(tools.portrait.features.contains { $0.kind == .moustache })
        XCTAssertTrue(tools.portrait.features.contains { $0.kind == .darkGlasses })
        XCTAssertFalse(tools.portrait.features.contains { $0.kind == .glasses })

        // Separate annotations must remain completely untouched after portrait revisions & reference replacement!
        XCTAssertEqual(tools.portrait.annotations.count, 3)

        // Export editable SVG separately from rendered PNG.
        let svgURL = try tools.exportPortraitSVG()
        let svg = try String(contentsOf: svgURL, encoding: .utf8)
        XCTAssertTrue(svg.contains("<svg"))
        XCTAssertTrue(svg.contains(#"id="moustache""#))
        XCTAssertTrue(svg.contains(#"id="eyewear""#))

        // Undo restores earlier portrait revision while keeping annotations.
        _ = try await tools.perform("undo portrait", display: display)
        XCTAssertFalse(tools.portrait.features.contains { $0.kind == .moustache })
        XCTAssertEqual(tools.portrait.annotations.count, 3)

        // Stopping transcript annotation capture blocks new transcript items while preserving earlier ones.
        _ = try await tools.perform("stop portrait transcription", display: display)
        XCTAssertFalse(tools.portrait.annotationCaptureEnabled)
        XCTAssertEqual(tools.portrait.annotations.count, 3)
        do {
            _ = try await tools.perform("transcribe to canvas: Should be blocked", display: display)
            XCTFail("Expected blocked transcript annotation")
        } catch let issue as UserIssue {
            XCTAssertTrue(issue.localizedDescription.contains("stopped"))
            XCTAssertEqual(tools.portrait.annotations.count, 3)
        }
    }

    func testSD58CountdownCancellationStopsBeforeCapture() async throws {
        let display = try testDesktop()
        let captureStub = StubCaptureProvider()
        let tools = makeTools(capture: captureStub, sleep: { _ in try await Task.sleep(for: .seconds(5)) })

        let task = Task {
            try await tools.runCountdownAndCaptureReference(
                subject: "Peter",
                seconds: 3,
                region: CGRect(x: 0.05, y: 0.1, width: 0.3, height: 0.4),
                display: display
            )
        }
        try await Task.sleep(for: .milliseconds(30))
        task.cancel()
        do {
            _ = try await task.value
            XCTFail("Expected CancellationError")
        } catch is CancellationError {
            XCTAssertEqual(captureStub.attempts, 0)
            XCTAssertNil(tools.portrait.reference)
        }
    }

    // MARK: - Worker Fork Isolation

    func testForkIsolatesParallelWorkerState() throws {
        let workerA = makeTools()
        _ = workerA.startLiveDiagram(title: "Worker A")
        _ = try workerA.ingestDiscussionTopic("Audio")

        let workerB = workerA.fork()
        _ = try workerB.ingestDiscussionTopic("Video")
        _ = workerB.stopLiveDiagram()

        XCTAssertTrue(workerA.diagram.isDrawing)
        XCTAssertEqual(workerA.diagram.nodes.count, 1)
        XCTAssertFalse(workerB.diagram.isDrawing)
        XCTAssertEqual(workerB.diagram.nodes.count, 2)
    }

    func testLiveRegionVideoRecorderEncodesAndInspectsActualDuration() async throws {
        let display = try testDesktop()
        let chart = try ChartData(MacCommand(action: .donut, title: "Frames", labels: ["A", "B"], values: [3, 7]), previous: nil)
        let rendered = try ChartArtRenderer.renderPNG(ChartArt(data: chart), scale: 0.5)
        let frameStub = StubCaptureProvider(pngData: rendered.data, pixelSize: rendered.size)
        let realRecorder = LiveRegionVideoRecorder(capture: frameStub, fps: 5)
        let tools = VisualTools(capture: frameStub, recorder: realRecorder, outputDirectory: tempDir)

        let (clip, draft) = try await tools.recordRegionVideo(
            CGRect(x: 0.1, y: 0.1, width: 0.5, height: 0.5),
            duration: 0.6,
            display: display,
            recipient: "Kate",
            subject: "Animation clip"
        )
        XCTAssertTrue(FileManager.default.fileExists(atPath: clip.url.path))
        XCTAssertGreaterThan(clip.fileSizeBytes, 500)
        XCTAssertGreaterThan(clip.measuredDuration, 0.2)
        XCTAssertGreaterThanOrEqual(clip.frameCount, 2)
        XCTAssertTrue(clip.isNewFile)
        XCTAssertEqual(draft?.recipient, "Kate")
        XCTAssertEqual(draft?.isSent, false)
    }

    // MARK: - Pie and Donut Charts

    /// The table's chart redrawn as the kind given, at one point a pixel.
    private func chartPicture(_ kind: MacCommand.Kind, of table: MacCommand) throws -> ChartPixels {
        let chart = try ChartData(MacCommand(action: kind), previous: ChartData(table, previous: nil))
        let png = try ChartArtRenderer.renderPNG(ChartArt(data: chart), scale: 1).data
        return try ChartPixels(try XCTUnwrap(NSBitmapImageRep(data: png)?.cgImage))
    }

    func testPieChartIsFilledAndDonutKeepsItsHole() throws {
        let table = MacCommand(action: .bar, title: "Visits", labels: ["North", "South"], values: [1, 1])
        let pie = try chartPicture(.pie, of: table)
        let donut = try chartPicture(.donut, of: table)
        let pieCircle = pie.circle
        let donutCircle = donut.circle
        XCTAssertGreaterThan(pieCircle.radius, 150)
        // The pie fills the donut's outer edge.
        XCTAssertLessThanOrEqual(abs(pieCircle.radius - donutCircle.radius), 3)
        XCTAssertLessThanOrEqual(abs(pieCircle.x - donutCircle.x), 3)
        XCTAssertLessThanOrEqual(abs(pieCircle.y - donutCircle.y), 3)
        // Near the center a pie shows a slice and a donut shows the dark background of its hole.
        XCTAssertTrue(pie.isFilled, "\(pie.pixel(pieCircle.x - pieCircle.radius / 4, pieCircle.y))")
        XCTAssertTrue(pie.isSlice(pieCircle.x - pieCircle.radius / 2, pieCircle.y))
        XCTAssertFalse(donut.isFilled)
        let hole = donut.pixel(donutCircle.x - donutCircle.radius / 4, donutCircle.y)
        XCTAssertLessThan(hole.max() ?? 255, 90, "\(hole)")
        // A whole circle covers about 1.8 times the donut's ring.
        XCTAssertGreaterThan(Double(pieCircle.area), Double(donutCircle.area) * 1.5)
    }

    func testChartChangesSaveThePieOrDonutAskedForAndKeepTheData() async throws {
        let screens = ChartScreens()
        let side = SideDesk(ChartScreens.secondary.desktop, topologyProvider: screens, focusProbe: screens, renderPanel: false)
        let tools = MacTools()
        defer {
            if let folder = tools.lastSavedFile?.deletingLastPathComponent() { try? FileManager.default.removeItem(at: folder) }
        }
        let table = MacCommand(action: .bar, title: "Selected table", labels: ["North", "South", "East"], values: [12, 18, 30])
        let steps: [(command: MacCommand?, kind: MacCommand.Kind, file: String, filled: Bool?)] = [
            (table, .bar, "Bar chart ", nil),
            (MacCommand.direct("Make it a pie chart."), .pie, "Pie chart ", true),
            (MacCommand.direct("Make it a donut"), .donut, "Donut chart ", false),
            (MacCommand.direct("Back to a bar chart"), .bar, "Bar chart ", nil)
        ]
        var files: [URL] = []
        for step in steps {
            let command = try XCTUnwrap(step.command, step.file)
            let reply = try await tools.perform(command, display: ChartScreens.secondary.desktop, side: side) { _ in }
            XCTAssertEqual(reply, "Opened on the other screen")
            let file = try XCTUnwrap(tools.lastSavedFile)
            XCTAssertTrue(file.lastPathComponent.hasPrefix(step.file), file.lastPathComponent)
            XCTAssertEqual(file.pathExtension, "png")
            files.append(file)
            let chart = try JSONDecoder().decode(ChartData.self, from: Data(tools.context.utf8))
            XCTAssertEqual(chart.action, step.kind, file.lastPathComponent)
            XCTAssertEqual(chart.title, "Selected table")
            XCTAssertEqual(chart.labels, ["North", "South", "East"])
            XCTAssertEqual(chart.values, [12, 18, 30])
            XCTAssertEqual(tools.lastOutput?.action, step.kind)
            if let filled = step.filled {
                let saved = try XCTUnwrap(NSBitmapImageRep(data: try Data(contentsOf: file))?.cgImage)
                XCTAssertEqual(try ChartPixels(saved).isFilled, filled, file.lastPathComponent)
            }
        }
        XCTAssertEqual(Set(files).count, steps.count)
        XCTAssertEqual(Set(files.map { $0.deletingLastPathComponent() }).count, 1)
    }
}
