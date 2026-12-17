import AppKit
import AVFoundation
import XCTest
@testable import Airglide

private final class MockShortcutHost: ShortcutHostAdapter {
    var installed: [String] = []
    var outcome: ShortcutRunOutcome = .permissionRequired(prompt: "Allow Shortcuts to access macstories.net?")
    var lastRunName: String?

    func listInstalledShortcuts() async throws -> [String] {
        installed
    }

    func runShortcut(named name: String) async throws -> ShortcutRunOutcome {
        lastRunName = name
        return outcome
    }
}

final class EditingToolsTests: XCTestCase {
    private var tempDir: URL!

    override func setUpWithError() throws {
        tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("airglide-n19-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        if let tempDir {
            try? FileManager.default.removeItem(at: tempDir)
        }
    }

    @MainActor
    private func testDesktop() throws -> Desktop {
        Desktop(screen: try XCTUnwrap(NSScreen.main))
    }

    private func makeSyntheticClip(name: String, durationSeconds: Double = 3.0) async throws -> URL {
        try XCTSkipUnless(LocalProcess.ffmpeg.isInstalled, "ffmpeg is not installed on this Mac.")
        let url = tempDir.appendingPathComponent(name)
        _ = try await LocalProcess.ffmpeg.run([
            "-v", "error", "-y",
            "-f", "lavfi", "-i", "testsrc=duration=\(durationSeconds):size=320x180:rate=24",
            "-f", "lavfi", "-i", "sine=frequency=440:duration=\(durationSeconds)",
            "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p",
            "-c:a", "aac", "-shortest", url.path
        ])
        return url
    }

    private func makeUnderexposedPhoto(name: String) throws -> URL {
        let url = tempDir.appendingPathComponent(name)
        let width = 160
        let height = 120
        guard let space = CGColorSpace(name: CGColorSpace.sRGB),
              let ctx = CGContext(
                data: nil, width: width, height: height, bitsPerComponent: 8,
                bytesPerRow: width * 4, space: space,
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
              ) else {
            throw UserIssue("Could not create test image context.")
        }
        ctx.setFillColor(red: 0.14, green: 0.15, blue: 0.17, alpha: 1)
        ctx.fill(CGRect(x: 0, y: 0, width: width, height: height))
        ctx.setFillColor(red: 0.24, green: 0.22, blue: 0.20, alpha: 1)
        ctx.fillEllipse(in: CGRect(x: 40, y: 20, width: 80, height: 80))
        let cg = try XCTUnwrap(ctx.makeImage())
        let png = try XCTUnwrap(NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:]))
        try png.write(to: url)
        return url
    }

    // MARK: - Contract: Strict accepts(_:)

    @MainActor
    func testAcceptsIsStrictAndActionable() {
        XCTAssertTrue(EditingTools.accepts("Open the shader tool"))
        XCTAssertTrue(EditingTools.accepts("have it rotate across different axes"))
        XCTAssertTrue(EditingTools.accepts("Make a two-by-two grid"))
        XCTAssertTrue(EditingTools.accepts("Make a new square document"))
        XCTAssertTrue(EditingTools.accepts("Could you draw a clock"))
        XCTAssertTrue(EditingTools.accepts("Make that the current time"))
        XCTAssertTrue(EditingTools.accepts("Can you move the seconds hand?"))
        XCTAssertTrue(EditingTools.accepts("Let's export this and title it I Love Me"))
        XCTAssertTrue(EditingTools.accepts("No, I don't like that. Go back."))
        XCTAssertTrue(EditingTools.accepts("I want you to create a shortcut to get the latest items from the MacStories RSS feed"))
        XCTAssertTrue(EditingTools.accepts("Go to an online editor and edit this photo /tmp/dog.png"))

        XCTAssertFalse(EditingTools.accepts("What is a shader?"))
        XCTAssertFalse(EditingTools.accepts("How do I create a shortcut?"))
        XCTAssertFalse(EditingTools.accepts("Don't raise the volume by two."))
        XCTAssertFalse(EditingTools.accepts("Never export this video."))
        XCTAssertFalse(EditingTools.accepts("What's the weather in Chicago?"))
    }

    // MARK: - SD-41: Accessible editing, relative values, pauses and undo

    func testAccessibleMovieEditParsing() throws {
        XCTAssertEqual(MovieEdit.parse("15:50", last: nil), .seek(950))
        XCTAssertEqual(MovieEdit.parse("Um... go to 1:40", last: nil), .seek(100))
        XCTAssertEqual(MovieEdit.parse("Zoom on Danny", last: nil), .adjust(.zoom, 15, relative: true))
        XCTAssertEqual(MovieEdit.parse("Go ten more", last: .zoom), .adjust(.zoom, 10, relative: true))
        XCTAssertEqual(MovieEdit.parse("No, I don't like that. Go back.", last: .saturation), .undo)
        XCTAssertEqual(MovieEdit.parse("Raise Steve's audio by two", last: nil), .adjust(.volume, 2, relative: true))
        XCTAssertNil(MovieEdit.parse("Don't raise the volume by two", last: .volume))

        let sequence = MovieEdit.parseSequence("saturation 130 and exposure one", last: nil)
        XCTAssertEqual(sequence, [
            .adjust(.saturation, 130, relative: false),
            .adjust(.exposure, 1, relative: false)
        ])
    }

    @MainActor
    func testSD41AndSD42MovieEditingExportCancelRetryAndVerify() async throws {
        let display = try testDesktop()
        let clipA = try await makeSyntheticClip(name: "ClipA.mp4", durationSeconds: 3.0)
        let clipB = try await makeSyntheticClip(name: "ClipB.mp4", durationSeconds: 2.0)

        let tools = EditingTools(outputDirectory: tempDir, headlessMovie: true)
        defer { tools.close() }

        let opened = try await tools.perform("open clip \(clipA.path)", display: display)
        XCTAssertTrue(opened.contains("ClipA"))
        // With the movie open, an export needs no word for it.
        XCTAssertFalse(tools.exportsWithoutMovie("Export as Premature Draft"))

        _ = try await tools.perform("go to 0:01", display: display)
        XCTAssertEqual(tools.studio.state.position, 1.0, accuracy: 0.01)

        _ = try await tools.perform("Cut there", display: display)
        XCTAssertEqual(tools.studio.state.start, 1.0, accuracy: 0.01)

        _ = try await tools.perform("Zoom on Danny", display: display)
        _ = try await tools.perform("Go ten more", display: display)
        XCTAssertEqual(tools.studio.state.zoom, 125.0, accuracy: 0.01)
        XCTAssertEqual(tools.studio.state.last, .zoom)

        _ = try await tools.perform("saturation 130 and exposure one", display: display)
        XCTAssertEqual(tools.studio.state.saturation, 130.0, accuracy: 0.01)
        XCTAssertEqual(tools.studio.state.exposure, 1.0, accuracy: 0.01)

        _ = try await tools.perform("No, I don't like that. Go back.", display: display)
        XCTAssertEqual(tools.studio.state.exposure, 0.0, accuracy: 0.01)
        XCTAssertEqual(tools.studio.state.saturation, 130.0, accuracy: 0.01)

        // Premature export -> cancel -> retry with corrected title "I Love Me"
        let prematureTask = Task { @MainActor in
            try await tools.perform("Export as Premature Draft", display: display)
        }
        try await Task.sleep(for: .milliseconds(25))
        let canceledTitle = tools.studio.cancelExport()
        do {
            _ = try await prematureTask.value
        } catch is CancellationError {
            // Expected when canceled mid-flight
        }
        if canceledTitle != nil {
            XCTAssertEqual(tools.studio.exportStatus, .canceled(title: "Premature Draft"))
        }

        let exportReply = try await tools.perform("Let's export this and title it I Love Me", display: display)
        XCTAssertTrue(exportReply.contains("I Love Me.mp4"))
        let report = try XCTUnwrap(tools.studio.lastExportReport)
        XCTAssertTrue(report.isPlayable)
        XCTAssertTrue(report.hasVideo)
        XCTAssertTrue(report.hasAudio)
        XCTAssertEqual(report.duration, 2.0, accuracy: 0.35)
        XCTAssertTrue(FileManager.default.fileExists(atPath: report.url.path))

        let verifiedReply = try await tools.perform("verify export", display: display)
        XCTAssertTrue(verifiedReply.contains("I Love Me.mp4"))
        XCTAssertTrue(verifiedReply.contains("audio ok"))

        let playReply = try await tools.perform("Play it", display: display)
        XCTAssertTrue(playReply.contains("Playing I Love Me.mp4"))
        XCTAssertNotNil(tools.studio.player)

        // Changed target resets clip state cleanly
        let switched = try await tools.perform("open clip \(clipB.path)", display: display)
        XCTAssertTrue(switched.contains("ClipB"))
        XCTAssertEqual(tools.studio.state.zoom, 100.0)
        XCTAssertNil(tools.studio.exported)
    }

    // MARK: - SD-31: Shader code and live visual iteration

    @MainActor
    func testSD31ShaderIterationGridCountAndSeparateSave() async throws {
        let display = try testDesktop()
        let tools = EditingTools(outputDirectory: tempDir)

        _ = try await tools.perform("Open the shader tool", display: display)
        _ = try await tools.perform("Use reds and blues for the shader", display: display)
        _ = try await tools.perform("Have it rotate across different axes", display: display)
        let gridReply = try await tools.perform("Make a two-by-two grid", display: display)

        let verification = try tools.shader.verify()
        XCTAssertEqual(verification.gridColumns, 2)
        XCTAssertEqual(verification.gridRows, 2)
        XCTAssertEqual(verification.expectedFormCount, 4)
        XCTAssertEqual(verification.renderedFormCount, 4)
        XCTAssertEqual(verification.rotationAxes, [.x, .y, .z])
        XCTAssertTrue(verification.codeMatchesState)
        XCTAssertFalse(verification.isSaved)
        XCTAssertTrue(gridReply.contains("4/4 forms"))

        // Undo reverts grid back to 1x1
        _ = try await tools.perform("Go back", display: display)
        XCTAssertEqual(tools.shader.state.expectedFormCount, 1)

        // Re-apply 2x2 and save separately
        _ = try await tools.perform("Make a 2x2 grid", display: display)
        let saveReply = try await tools.perform("Save shader as StageGrid", display: display)
        XCTAssertTrue(saveReply.contains("StageGrid.glsl"))
        let savedVerification = try tools.shader.verify()
        XCTAssertTrue(savedVerification.isSaved)
        XCTAssertTrue(FileManager.default.fileExists(atPath: try XCTUnwrap(savedVerification.savedURL).path))
    }

    // MARK: - Clock times as speech recognizers write them

    @MainActor
    func testClockTimesAreReadTheWaySpeechIsWritten() async throws {
        let display = try testDesktop()
        let tools = EditingTools(outputDirectory: tempDir)
        _ = try await tools.perform("Make a new square document 600", display: display)
        _ = try await tools.perform("Draw a clock", display: display)

        for spoken in ["Set the clock to 10:10", "Set the clock to 10.10", "set the clock to 10 10", "Set the clock to 1010",
                       "Set the clock to 10:10am", "Set the clock to 10.10 p.m.", "Set the clock to 1010 PM",
                       "Set the clock to ten ten"] {
            _ = try await tools.perform("Set clock to 3:00", display: display)
            XCTAssertTrue(EditingTools.accepts(spoken), spoken)
            _ = try await tools.perform(spoken, display: display)
            let clock = tools.vector.inspectClock()
            XCTAssertEqual(clock.minuteAngleDegrees ?? -1, 60.0, accuracy: 0.1, spoken)
            XCTAssertEqual(clock.hourAngleDegrees ?? -1, 305.0, accuracy: 0.1, spoken)
        }

        let others: [(spoken: String, hour: Double, minute: Double)] = [
            ("Set the clock to 905", 272.5, 30.0),
            ("Set the clock to ten oh five", 302.5, 30.0),
            ("Set the clock to eleven forty-five", 352.5, 270.0),
            ("Set the clock to seven o'clock", 210.0, 0.0),
            ("Set the clock to seven o’clock", 210.0, 0.0)
        ]
        for time in others {
            _ = try await tools.perform("Set clock to 3:00", display: display)
            _ = try await tools.perform(time.spoken, display: display)
            let clock = tools.vector.inspectClock()
            XCTAssertEqual(clock.minuteAngleDegrees ?? -1, time.minute, accuracy: 0.1, time.spoken)
            XCTAssertEqual(clock.hourAngleDegrees ?? -1, time.hour, accuracy: 0.1, time.spoken)
        }

        // A typed time with seconds reads as before.
        _ = try await tools.perform("Set clock to 10:10:30", display: display)
        XCTAssertEqual(tools.vector.inspectClock().minuteAngleDegrees ?? -1, 63.0, accuracy: 0.1)

        // Digits that are no time are not taken for one.
        for spoken in ["Set the clock to 1075", "Set the clock to 10.75", "Set the clock to 10 75", "Set the clock to 2400",
                       "Set the clock to ten"] {
            XCTAssertFalse(EditingTools.accepts(spoken), spoken)
        }

        // An impossible typed time is still reported rather than passed on.
        do {
            _ = try await tools.perform("Set clock to 25:00", display: display)
            XCTFail("Expected an invalid clock time")
        } catch let issue as UserIssue {
            XCTAssertTrue(issue.localizedDescription.contains("valid clock time"))
        }
    }

    @MainActor
    func testWhisperClockRequestsDrawSetAndSaveTheClock() async throws {
        let display = try testDesktop()
        for spoken in ["Draw clock", "Draw clock.", "draw a clock", "Draw a clock.", "Draw an analogue clock!", "draw analog clock",
                       "Draw the analog clock", "Please draw clock", "Draw  clock", "Draw  a  clock.", "draw   analogue   clock!"] {
            XCTAssertTrue(EditingTools.accepts(spoken), spoken)
        }
        XCTAssertFalse(EditingTools.accepts("Draw clockwise arrows"))
        XCTAssertFalse(EditingTools.accepts("draw clock hands bigger"))
        XCTAssertFalse(EditingTools.accepts("Draw  clock  hands bigger"))

        let tools = EditingTools(outputDirectory: tempDir)
        let drawn = try await tools.perform("Draw clock", display: display)
        XCTAssertTrue(drawn.hasPrefix("Drew a clock showing "), drawn)
        XCTAssertGreaterThan(tools.vector.inspectClock().numeralCount, 0)

        for spoken in ["Set the clock to 10/10", "Set the clock to 10/10.", "set the clock to 10/10 am"] {
            XCTAssertTrue(EditingTools.accepts(spoken), spoken)
            _ = try await tools.perform("Set clock to 3:00", display: display)
            _ = try await tools.perform(spoken, display: display)
            let clock = tools.vector.inspectClock()
            XCTAssertEqual(clock.minuteAngleDegrees ?? -1, 60.0, accuracy: 0.1, spoken)
            XCTAssertEqual(clock.hourAngleDegrees ?? -1, 305.0, accuracy: 0.1, spoken)
        }
        // A slash between digits that make no time is no time.
        for spoken in ["Set the clock to 10/75", "Set the clock to 25/10"] {
            XCTAssertFalse(EditingTools.accepts(spoken), spoken)
        }

        // A save tells which file it wrote; a drawing step writes none.
        _ = try await tools.perform("Save the clock", display: display)
        XCTAssertEqual(tools.savedFile?.pathExtension, "svg")
        _ = try await tools.perform("Add fine ticks", display: display)
        XCTAssertNil(tools.savedFile)
    }

    @MainActor
    func testClockRepliesSayWhatChangedInPlainWords() async throws {
        let display = try testDesktop()
        let tools = EditingTools(outputDirectory: tempDir)
        tools.secondsHandStepInterval = .zero

        let drawn = try await tools.perform("Please draw an analog clock.", display: display)
        let shown = try XCTUnwrap(tools.vector.state.clockTime())
        XCTAssertEqual(drawn, "Drew a clock showing \(shown).")
        var reply = try await tools.perform("Set the clock to 1010.", display: display)
        XCTAssertEqual(reply, "Set the clock to 10:10.")
        reply = try await tools.perform("Set clock to 12:05:30", display: display)
        XCTAssertEqual(reply, "Set the clock to 12:05:30.")
        reply = try await tools.perform("Set clock to 0:00", display: display)
        XCTAssertEqual(reply, "Set the clock to 12:00.")
        reply = try await tools.perform("Add fine ticks around the clock.", display: display)
        XCTAssertEqual(reply, "Added 60 fine ticks around the clock.")
        // One step reads as one step.
        reply = try await tools.perform("Move the seconds hand 1", display: display)
        XCTAssertEqual(reply, "Moved the seconds hand 1 step.")
        reply = try await tools.perform("Verify clock", display: display)
        XCTAssertEqual(reply, "Untitled.svg is not saved yet.")
        reply = try await tools.perform("Save the clock as meridian.", display: display)
        XCTAssertEqual(reply, "Saved Meridian.svg.")
        reply = try await tools.perform("Verify clock", display: display)
        XCTAssertEqual(reply, "Meridian.svg matches the saved file.")
        reply = try await tools.perform("Undo", display: display)
        XCTAssertEqual(reply, "Undid the last drawing change.")

        // The time is read from the hands, down to each hand's own unit.
        var state = VectorDocumentState()
        XCTAssertNil(state.clockTime())
        let document = VectorDocument()
        try document.drawAnalogClock(hour: 23, minute: 59, second: 59)
        state = document.state
        XCTAssertEqual(state.clockTime(), "11:59")
        XCTAssertEqual(state.clockTime(withSeconds: true), "11:59:59")
    }

    @MainActor
    func testAnExportWithNoMovieOpenOrNamedIsNoMovieEdit() {
        let tools = EditingTools(outputDirectory: tempDir)
        for misheard in ["Export the diagram as JPEG.", "Export Diagram as PINGO", "Let's export this and title it I Love Me",
                         "export as Final"] {
            XCTAssertTrue(tools.exportsWithoutMovie(misheard), misheard)
            XCTAssertTrue(tools.runsExportWithoutMovie(misheard), misheard)
        }
        for named in ["Export the clip as Final", "Export this video", "Export the movie as Trailer", "export clips"] {
            XCTAssertFalse(tools.exportsWithoutMovie(named), named)
            XCTAssertFalse(tools.runsExportWithoutMovie(named), named)
        }
        for other in ["Draw clock", "zoom in 10 percent", "cancel export", "verify export"] {
            XCTAssertFalse(tools.exportsWithoutMovie(other), other)
            XCTAssertFalse(tools.runsExportWithoutMovie(other), other)
        }
        // The editor saves a photo or a clock for these, so they are no movie export to it.
        for save in ["Export photo as Dog Corrected", "Save the clock and title it Morning"] {
            XCTAssertTrue(tools.exportsWithoutMovie(save), save)
            XCTAssertFalse(tools.runsExportWithoutMovie(save), save)
        }
        // The grammar is unchanged; only the routing asks for a movie.
        XCTAssertTrue(EditingTools.accepts("Let's export this and title it I Love Me"))

        let worker = Worker()
        XCTAssertNil(ConversationTool("Export the diagram as JPEG.", current: worker, spoken: true))
        guard case .editing? = ConversationTool("Export the clip as Final", current: worker, spoken: true) else {
            return XCTFail("Expected an export that names the clip to reach the editor")
        }
    }

    @MainActor
    func testThePhotoAndClockSavesAreNoMovieExport() async throws {
        let display = try testDesktop()
        let worker = Worker()
        worker.editor.drawings = .offScreen()
        worker.editor.outputDirectory = tempDir
        func run(_ request: String) async throws -> String {
            guard case .editing? = ConversationTool(request, current: worker, spoken: true) else {
                XCTFail("Expected the editor to take \(request)")
                return ""
            }
            return try await ConversationTool.editing.perform(request, worker: worker, display: display, config: Settings()).message ?? ""
        }

        // With a photo open, "export photo" saves the photo.
        let source = try makeUnderexposedPhoto(name: "dog.png")
        _ = try await worker.editor.perform("Edit photo \(source.path)", display: display)
        XCTAssertEqual(worker.editor.activeDomain, .photo)
        let saved = try await run("Export photo as Dog Corrected")
        XCTAssertTrue(saved.contains("Dog Corrected.png"), saved)
        let photo = tempDir.appendingPathComponent("Dog Corrected.png")
        XCTAssertTrue(FileManager.default.fileExists(atPath: photo.path))
        XCTAssertEqual(worker.tools.lastSavedFile?.standardizedFileURL, photo.standardizedFileURL)

        // With a clock open, "title it" does not make a save a movie export.
        _ = try await run("Draw clock")
        XCTAssertEqual(worker.editor.activeDomain, .vector)
        let clock = try await run("Save the clock and title it Morning")
        XCTAssertTrue(clock.hasPrefix("Saved "), clock)
        XCTAssertEqual(worker.tools.lastSavedFile?.pathExtension, "svg")

        // A misheard export is still no movie export while another editor is open.
        XCTAssertNil(ConversationTool("Export the diagram as JPEG.", current: worker, spoken: true))
    }

    // MARK: - SD-34 & SD-36: Vector clock, timed repeated edits, cancellation & reopen

    @MainActor
    func testSD34AndSD36VectorClockTimedEditsCancelAndReopen() async throws {
        let display = try testDesktop()
        let tools = EditingTools(outputDirectory: tempDir)
        tools.secondsHandStepInterval = .milliseconds(10)

        let squareReply = try await tools.perform("Make a new square document 675", display: display)
        XCTAssertEqual(squareReply, "Made a new square document, 675 by 675 points.")

        let drawReply = try await tools.perform("Could you draw a clock", display: display)
        XCTAssertTrue(drawReply.hasPrefix("Drew a clock showing "), drawReply)
        XCTAssertEqual(tools.vector.inspectClock().numeralCount, 12)

        _ = try await tools.perform("Set clock to 11:08", display: display)
        let inspection = tools.vector.inspectClock()
        XCTAssertTrue(inspection.isSquare)
        XCTAssertEqual(inspection.numeralCount, 12)
        XCTAssertEqual(inspection.hourAngleDegrees ?? -1, 334.0, accuracy: 0.1)
        XCTAssertEqual(inspection.minuteAngleDegrees ?? -1, 48.0, accuracy: 0.1)
        XCTAssertTrue(inspection.isModified)

        // Save and verify reopened SVG
        let saveReply = try await tools.perform("Save clock as Swiss Railway Clock", display: display)
        XCTAssertEqual(saveReply, "Saved Swiss Railway Clock.svg.")
        XCTAssertFalse(tools.vector.isModified)

        // SD-36: Add fine ticks and run 9 timed seconds-hand edits
        _ = try await tools.perform("Add fine ticks", display: display)
        XCTAssertEqual(tools.vector.inspectClock().fineTickCount, 60)

        let moveReply = try await tools.perform("Can you move the seconds hand?", display: display)
        XCTAssertEqual(moveReply, "Moved the seconds hand 9 steps.")
        XCTAssertTrue(tools.vector.isModified)
        XCTAssertTrue(tools.vector.displayTitle.hasSuffix("*"))
        XCTAssertEqual(tools.vector.state.selectedID, "second-hand")
        XCTAssertEqual(tools.vector.timedRecords.count, 9)

        // Reopen saved file separately -> reports unsaved local edits honestly
        let verifyReply = try await tools.perform("Reopen clock", display: display)
        XCTAssertEqual(verifyReply, "Swiss Railway Clock.svg is saved, but the newest changes are not.")

        // Cancellation during timed movement stops promptly and preserves modified marker & selection
        tools.secondsHandStepInterval = .milliseconds(80)
        let timedTask = Task { @MainActor in
            try await tools.perform("Move the seconds hand 20", display: display)
        }
        try await Task.sleep(for: .milliseconds(30))
        timedTask.cancel()
        do {
            _ = try await timedTask.value
            XCTFail("Expected cancellation")
        } catch is CancellationError {
            XCTAssertTrue(tools.vector.isModified)
            XCTAssertEqual(tools.vector.state.selectedID, "second-hand")
        }
    }

    // MARK: - SD-52: Shortcuts workflow creation & permission separation

    @MainActor
    func testSD52ShortcutsCreationPermissionAndDenial() async throws {
        let display = try testDesktop()
        let mock = MockShortcutHost()
        mock.installed = ["Morning Brief"]
        let tools = EditingTools(outputDirectory: tempDir, shortcutHost: mock)

        let created = try await tools.perform(
            "I want you to create a shortcut to get the latest items from the MacStories RSS feed",
            display: display
        )
        XCTAssertTrue(created.contains("MacStories RSS"))
        XCTAssertTrue(created.contains("https://www.macstories.net/feed/"))
        let savedURL = try XCTUnwrap(tools.shortcut?.savedURL)
        let verified = try ShortcutWorkflow.verifyExportedPlist(at: savedURL)
        XCTAssertEqual(verified.actionIdentifiers, [
            "is.workflow.actions.downloadurl",
            "is.workflow.actions.rss",
            "is.workflow.actions.showresult"
        ])

        // Permission prompt separated from feed items
        mock.outcome = .permissionRequired(prompt: "Allow MacStories RSS to connect to macstories.net?")
        let permReply = try await tools.perform("Run shortcut MacStories RSS", display: display)
        XCTAssertTrue(permReply.contains("paused for system permission"))
        XCTAssertEqual(tools.lastShortcutOutcome, mock.outcome)

        // Denied access throws UserIssue
        mock.outcome = .denied(reason: "User declined privacy prompt.")
        do {
            _ = try await tools.perform("Run shortcut MacStories RSS", display: display)
            XCTFail("Expected denied UserIssue")
        } catch let issue as UserIssue {
            XCTAssertTrue(issue.localizedDescription.contains("denied"))
        }

        // Approved run returns items truthfully
        mock.outcome = .completed(items: ["Item 1", "Item 2", "Item 3"], rawOutput: "Item 1\nItem 2\nItem 3")
        let okReply = try await tools.perform("Run shortcut MacStories RSS", display: display)
        XCTAssertTrue(okReply.contains("returned 3 items"))

        // Live read-only macOS CLI check
        let liveAdapter = MacShortcutsAdapter()
        _ = try await liveAdapter.listInstalledShortcuts()
    }

    // MARK: - SD-64: Non-destructive photo editing, overexposure refinement & save verification

    @MainActor
    func testSD64PhotoEditingLayersRefinementAndReopenVerification() async throws {
        let display = try testDesktop()
        let photoURL = try makeUnderexposedPhoto(name: "underexposed-dog.png")
        let tools = EditingTools(outputDirectory: tempDir)

        let edited = try await tools.perform("Go to an online editor and edit this photo \(photoURL.path)", display: display)
        XCTAssertTrue(edited.contains("photopea.com"))
        let doc = try XCTUnwrap(tools.photo)
        let (_, initialInspection) = try doc.render()
        XCTAssertGreaterThan(initialInspection.editedMeanLuminance, initialInspection.originalMeanLuminance)
        XCTAssertTrue(doc.isModified)

        // Push exposure too far -> detect overexposure -> refine
        doc.addLayer(AdjustmentLayer(name: "Excessive Boost", kind: .exposure(4.2)))
        let (_, overInspection) = try doc.render()
        XCTAssertTrue(overInspection.isOverexposed)

        let refined = try await tools.perform("It is overexposed, darken the photo", display: display)
        let (_, refinedInspection) = try doc.render()
        XCTAssertLessThan(refinedInspection.editedMeanLuminance, overInspection.editedMeanLuminance)
        XCTAssertTrue(refined.contains("luminance"))

        // Layer visibility toggle
        _ = try await tools.perform("Hide layer Curves Brighten", display: display)
        XCTAssertFalse(try XCTUnwrap(doc.layers.first(where: { $0.name == "Curves Brighten" })?.visible))
        _ = try await tools.perform("Show layer Curves Brighten", display: display)
        XCTAssertTrue(try XCTUnwrap(doc.layers.first(where: { $0.name == "Curves Brighten" })?.visible))

        // Separate save and independent reopen verification
        let savedReply = try await tools.perform("Save photo as Dog Corrected", display: display)
        XCTAssertTrue(savedReply.contains("Dog Corrected.png"))
        XCTAssertFalse(doc.isModified)
        let reopened = try PhotoDocument.reopenAndVerify(from: try XCTUnwrap(doc.savedURL))
        XCTAssertEqual(reopened.width, 160)
        XCTAssertEqual(reopened.height, 120)

        // Missing file fails truthfully with UserIssue
        do {
            _ = try await tools.perform("Edit photo /nonexistent/path/missing.png", display: display)
            XCTFail("Expected missing file error")
        } catch let issue as UserIssue {
            XCTAssertTrue(issue.localizedDescription.contains("Could not read image"))
        }
    }
}
