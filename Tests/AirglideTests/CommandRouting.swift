import AppKit
import XCTest
@testable import Airglide

/// A second display next to the main one, for a side desk that draws no panel.
@MainActor
private struct OtherScreen: DisplayTopologyProviding, PrimaryFocusProbing {
    static let primary = DisplayDescriptor(id: 100, bounds: CGRect(x: 0, y: 0, width: 1440, height: 900),
                                           frame: CGRect(x: 0, y: 0, width: 1440, height: 900), isMain: true)
    static let secondary = DisplayDescriptor(id: 200, bounds: CGRect(x: 1440, y: 0, width: 1920, height: 1080),
                                             frame: CGRect(x: 1440, y: 0, width: 1920, height: 1080))

    func currentTopology() -> DisplayTopology { DisplayTopology(displays: [Self.primary, Self.secondary]) }
    func frontmostApp() -> PrimaryFocusSnapshot {
        PrimaryFocusSnapshot(pid: 4242, bundleIdentifier: "com.apple.TextEdit", localizedName: "TextEdit")
    }
}

final class CommandRouting: XCTestCase {
    @MainActor
    func testHistoryRequiresReviewBeforeDisplayingEarlierPrompts() async throws {
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)))
        defer { session.stop() }
        session.launchSettings = Settings()
        session.submit("Can you hear me?")
        session.submit("Show my task history")
        for _ in 0..<100 where session.pending == nil { try await Task.sleep(for: .milliseconds(10)) }
        let review = try XCTUnwrap(session.pending)
        XCTAssertFalse(review.label.contains("hear me"))
        XCTAssertNil(session.reply)
        session.approve()
        await session.current.task?.value
        XCTAssertTrue(session.reply?.text.contains("Can you hear me?") == true)
        XCTAssertTrue(session.current.previous.isEmpty)
        XCTAssertTrue(session.current.localOnlyReply)
    }

    @MainActor
    func testSelectedRowsImportedAtomicallyIntoOneWorker() async throws {
        let worker = Worker()
        let display = Desktop(screen: try XCTUnwrap(NSScreen.main))
        _ = try await SelectionImport.calendar.load("Review\tMonday\t09:30\t60", worker: worker, display: display)
        do {
            _ = try await SelectionImport.calendar.load("Trip\tWed\t06:00\t30\nBad\tFri\t25:22\t10",
                                                        worker: worker, display: display)
            XCTFail("Malformed calendar accepted")
        } catch is UserIssue {}
        XCTAssertEqual(worker.productivity.calendarEvents.map(\.title), ["Review"])
        XCTAssertEqual(worker.productivity.calendarEvents.first?.startMinute, 570)
        _ = try await SelectionImport.inbox.load("Alex\talex@example.invalid\tPlan\thttps://example.invalid\t90",
                                                 worker: worker, display: display)
        XCTAssertEqual(worker.productivity.inboxMessages.first?.links, ["https://example.invalid"])
        _ = try await SelectionImport.analytics.load("2026-01-01\tReport\t15\thttps://example.invalid",
                                                     worker: worker, display: display)
        XCTAssertEqual(worker.productivity.analyticsRows.first?.impressions, 15)
        _ = try await SelectionImport.contacts.load("Alex\talex@example.invalid", worker: worker, display: display)
        XCTAssertEqual(worker.productivity.contacts.first?.name, "Alex")
        XCTAssertTrue(Worker().productivity.calendarEvents.isEmpty)
    }

    @MainActor
    func testProviderUsagePausesOnlyAffectedWorkerAndPreservesNewDraft() async throws {
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)))
        let worker = session.current
        worker.draft = "Original"
        let response = try XCTUnwrap(HTTPURLResponse(url: URL(string: "https://example.invalid")!,
            statusCode: 200, httpVersion: nil, headerFields: [
                "x-ratelimit-limit-requests": "100", "x-ratelimit-remaining-requests": "40"
            ]))
        let metadata = ProviderLimitParser.extractMetadata(response: response, data: Data(), provider: .chat)
        let paused = Task { try await session.handleUsage(metadata, worker: worker) }
        defer { paused.cancel() }
        for _ in 0..<40 where worker.usageResume == nil { try await Task.sleep(for: .milliseconds(10)) }
        let resume = try XCTUnwrap(worker.usageResume)
        XCTAssertEqual(worker.status, .paused)
        XCTAssertEqual(worker.allowance.activePause?.usagePercent, 60)
        worker.draft = "Revised"
        resume.yield(.continueWork)
        try await paused.value
        XCTAssertEqual(worker.draft, "Revised")
        XCTAssertNil(worker.usageResume)
        XCTAssertNil(worker.allowance.activePause)
        XCTAssertEqual(worker.status, .running)
        let second = Worker()
        let stopped = Task { try await session.handleUsage(metadata, worker: second) }
        defer { stopped.cancel() }
        for _ in 0..<40 where second.usageResume == nil { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertEqual(second.status, .paused)
        second.cancel()
        do {
            try await stopped.value
            XCTFail("Stopped work resumed")
        } catch is CancellationError {}
        XCTAssertNil(second.usageResume)
        XCTAssertEqual(worker.status, .running)
    }

    @MainActor
    func testCorrectionSupersedesReviewAndLateApproval() async throws {
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)))
        session.launchSettings = Settings()
        session.submit("record a 3-second video of the animation for Kate")
        let first = session.current
        let oldTask = first.task
        for _ in 0..<100 where session.pending == nil { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertNotNil(session.pending)
        session.submit("Actually, can you hear me?", spoken: true)
        session.approve()
        await oldTask?.value
        XCTAssertTrue(first === session.current)
        XCTAssertEqual(first.history.first?.status, .cancelled)
        XCTAssertNil(session.pending)
        XCTAssertEqual(session.reply?.text, "Yes, I can hear you")
        session.submit("Write that in red")
        XCTAssertEqual(session.reply?.style.color, "red")
        session.submit("Make it way bigger")
        XCTAssertGreaterThan(session.reply?.style.size ?? 0, 1)
        session.submit("Get rid of that")
        XCTAssertNil(session.reply)
    }

    @MainActor
    func testConversationToolsRespectWorkerAndReviewBoundaries() async throws {
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)))
        session.launchSettings = Settings()
        session.current.editor.drawings = .offScreen()
        session.submit("draw what we talk about in a graphical way, live")
        await session.current.task?.value
        XCTAssertNil(session.current.error)
        let first = session.current
        session.submit("add to diagram: Network under Speed", spoken: true)
        await first.task?.value
        XCTAssertEqual(session.reply?.text, "Added Speed, with Network under it.", session.status)
        session.submit("Meanwhile, can you hear me?")
        XCTAssertFalse(session.current === first)
        XCTAssertTrue(session.current.visual.diagram.nodes.isEmpty)
        session.submit("record a 3-second video of the animation for Kate")
        let recording = session.current.task
        for _ in 0..<100 where session.pending == nil { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertNotNil(session.pending)
        session.denyReview()
        await recording?.value
        XCTAssertNil(session.pending)
        XCTAssertFalse(first.visual.diagram.nodes.isEmpty)
        XCTAssertNil(session.current.result)
        session.stop()
    }

    @MainActor
    func testIndependentRequestsDoNotInheritConversation() throws {
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)))
        session.launchSettings = Settings()
        session.submit("Can you hear me?")
        session.current.previous.append("Private context")
        session.submit("Meanwhile, can you hear me?")
        XCTAssertFalse(session.current.previous.contains("Private context"))
        XCTAssertEqual(session.workers.count, 2)
        let alpha = session.workers[0]
        let beta = session.current
        alpha.beginTask(prompt: "Alpha")
        beta.beginTask(prompt: "Beta")
        session.submit("Stop the first task")
        XCTAssertTrue(session.current === beta)
        XCTAssertEqual(beta.status, .running)
        XCTAssertTrue(session.status.isEmpty)
        let notice = StatusPresentation.resolve(
            workerTitle: alpha.title, workerProgress: alpha.progress, workerRunning: alpha.running,
            workerCancelled: alpha.status == .cancelled, workerError: alpha.error,
            sessionStatus: session.status, selected: false, team: true, folded: true, pending: nil,
            listening: false, speaking: false, synthesizing: false, previewing: false
        )
        XCTAssertTrue(notice.showBadge)
        XCTAssertTrue(notice.showDismiss)
        XCTAssertEqual(notice.caption, "Stopped · Alpha")
    }

    @MainActor
    func testExactCommandsTakeThePunctuationAndSpacingSpeechWrites() throws {
        XCTAssertEqual(CommandPhrase.normalized("  Chart  selected table. "), "chart selected table")
        XCTAssertEqual(CommandPhrase.normalized("Stop listening ;"), "stop listening")
        XCTAssertEqual(CommandPhrase.normalized("停止监听。"), "停止监听")

        let worker = Worker()
        for spoken in ["Chart selected table.", "chart  selected table", "Chart selected table!", "Chart select a table",
                       "chart select the table.", "Chart selected tables?", "chart select table", "chart selected table:",
                       "chart the selected table", "chart selected table now"] {
            XCTAssertEqual(SelectionImport(phrase: spoken), .chart, spoken)
            guard case .selection(.chart)? = ConversationTool(spoken, current: worker, spoken: true) else {
                return XCTFail("Expected the chart selection for \(spoken)")
            }
        }
        XCTAssertEqual(SelectionImport(phrase: "Use selected contacts."), .contacts)
        XCTAssertEqual(SelectionImport(phrase: "use selected  calendar;"), .calendar)
        XCTAssertEqual(SelectionImport(phrase: "Use selected recipe,"), .recipe)
        for other in ["chart selected", "use selected", "chart the selected text", "chart selected table and email it"] {
            XCTAssertNil(SelectionImport(phrase: other), other)
        }

        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)))
        defer { session.stop() }
        session.launchSettings = Settings()
        for spoken in ["Read that aloud.", "read  that aloud", "Read last reply!", "Read it aloud;"] {
            session.status = ""
            session.submit(spoken, spoken: true)
            XCTAssertEqual(session.status, "Choose a reply first.", spoken)
        }
    }

    @MainActor
    func testSpokenChartChangesReachTheChartWithoutAModel() async throws {
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)))
        defer { session.stop() }
        session.launchSettings = Settings()
        // With no chart drawn yet, each change reaches the chart tool, which says how to make one, and nothing else takes it.
        for spoken in ["Make it a pie chart.", "Make it a pi chart", "make it a pie", "Turn it into a pie chart",
                       "Make it a donut.", "Make it a doughnut chart", "Change it back to a bar chart.", "Back to a bar chart"] {
            session.submit(spoken, spoken: true)
            for _ in 0..<300 where session.current.running { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertNil(session.pending, spoken)
            XCTAssertEqual(session.current.error, "Select a table and say “chart selected table” first.", spoken)
        }
    }

    /// Waits while the request runs, until it finishes or asks for a review.
    @MainActor
    private func settle(_ session: Session) async throws {
        for _ in 0..<300 where session.current.running && session.pending == nil {
            try await Task.sleep(for: .milliseconds(10))
        }
    }

    @MainActor
    func testBuiltInCommandsRunAfterReviewUnderACloudModelWithoutAskingIt() async throws {
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)))
        defer { session.stop() }
        // A fresh cloud profile, with screen context and actions off. Its endpoint is invalid, so a model call fails.
        session.launchSettings = Settings(provider: .chat, endpoint: "invalid", model: "text")

        // With nothing made yet, a chart change and "show my files" each answer at once, without a review.
        for (words, line) in [("Make it a pie chart.", "Select a table and say “chart selected table” first."),
                              ("Show my files", "Create a chart, document, diagram or clock first.")] {
            session.submit(words, spoken: true)
            try await settle(session)
            XCTAssertNil(session.pending, words)
            XCTAssertEqual(session.current.error, line, words)
        }
        session.submit("Calculate 84*36")
        try await settle(session)
        XCTAssertNil(session.pending)
        XCTAssertEqual(session.reply?.text, "84*36 = 3024")

        // A chart drawn on a side desk that shows no panel, as "chart selected table" would draw it in Preview.
        let tools = session.current.tools
        let screens = OtherScreen()
        let side = SideDesk(OtherScreen.secondary.desktop, topologyProvider: screens, focusProbe: screens, renderPanel: false)
        let table = MacCommand(action: .bar, title: "Selected table", labels: ["North", "South"], values: [12, 18])
        _ = try await tools.perform(table, display: OtherScreen.secondary.desktop, side: side) { _ in }
        let saved = try XCTUnwrap(tools.lastSavedFile)
        defer { try? FileManager.default.removeItem(at: saved.deletingLastPathComponent()) }

        // Each built-in command now waits for its review instead of going to the model. Dismissed, it saves nothing.
        for (words, review) in [("Make it a pie chart.", "Drawing chart in Preview"), ("Make it a donut", "Drawing chart in Preview"),
                                ("Back to a bar chart", "Drawing chart in Preview"), ("Show my files", "Opening files in Finder"),
                                ("Write a note saying Lunch at noon", "Writing in TextEdit")] {
            session.submit(words, spoken: true)
            try await settle(session)
            XCTAssertEqual(session.pending?.message, review, words)
            XCTAssertNil(session.current.error, words)
            let task = session.current.task
            session.denyReview()
            await task?.value
            XCTAssertNil(session.pending, words)
            XCTAssertEqual(tools.lastSavedFile, saved, words)
        }
        XCTAssertEqual(try JSONDecoder().decode(ChartData.self, from: Data(tools.context.utf8)).action, .bar)
    }

    @MainActor
    func testMisheardExportsNeverReachTheMovieExportReview() async throws {
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)))
        defer { session.stop() }
        session.launchSettings = Settings()
        // With no movie open, an export that names no movie, video or clip is no movie edit.
        for spoken in ["Export the diagram as JPEG.", "Export Diagram as PINGO", "Let's export this and title it I Love Me"] {
            session.submit(spoken, spoken: true)
            XCTAssertNil(session.pending, spoken)
            XCTAssertEqual(session.status, "Choose a model in Settings to continue.", spoken)
        }
        // An export that names the clip still goes to the movie editor, behind its review.
        session.submit("Export the clip as Final")
        for _ in 0..<100 where session.pending == nil { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertNotNil(session.pending)
        session.denyReview()
    }

    @MainActor
    func testSpokenClickReadsAndBeforeAnAppAsIn() throws {
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)))
        defer { session.stop() }
        session.launchSettings = Settings()
        // A tail that names no app stays a request for two things, as before.
        session.submit("click Save and close", spoken: true)
        XCTAssertEqual(session.status, "Choose a model in Settings to continue.")
        XCTAssertTrue(session.workers.isEmpty)
        // So does a System Settings pane named after a system agent, and anything typed, which is taken as written.
        for (request, spoken) in [("Click Desktop and Dock", true), ("Click Apple Intelligence and Siri", true),
                                  ("Click 7 and Calculator", false)] {
            session.status = ""
            session.submit(request, spoken: spoken)
            XCTAssertEqual(session.status, "Choose a model in Settings to continue.", request)
            XCTAssertTrue(session.workers.isEmpty, request)
        }
        session.submit("Click 7 and Calculator", spoken: true)
        XCTAssertEqual(session.current.title, "Click 7 in Calculator")
    }

    @MainActor
    func testDiagramRequestsWithoutToReachTheModel() throws {
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)))
        defer { session.stop() }
        session.launchSettings = Settings()
        // Typed or spoken, these ask for something new. No diagram topic is added and nothing runs locally.
        for (request, spoken) in [("Add a diagram of the release flow", false), ("Add the diagram, then export it", false),
                                  ("Add a diagram, in Keynote", true), ("Add a summary to the diagram, then export it", true)] {
            session.status = ""
            session.submit(request, spoken: spoken)
            XCTAssertEqual(session.status, "Choose a model in Settings to continue.", request)
            XCTAssertTrue(session.workers.isEmpty, request)
        }
    }

    @MainActor
    func testTextOnlyProfileOpensAndReusesAppLocally() async throws {
        try XCTSkipUnless(ProcessInfo.processInfo.environment["AIRGLIDE_HOST_TESTS"] == "1",
                          "This test activates Calculator on the current desktop.")
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)))
        session.launchSettings = Settings(provider: .chat, endpoint: "invalid", model: "text")
        var firstPID: pid_t?
        for (index, spoken) in [false, true, false].enumerated() {
            if index == 2, let firstPID {
                let app = try XCTUnwrap(NSRunningApplication(processIdentifier: firstPID))
                _ = app.hide()
                for _ in 0..<40 where !app.isHidden { try await Task.sleep(for: .milliseconds(50)) }
                XCTAssertTrue(app.isHidden)
            }
            session.submit("Open Calculator", spoken: spoken)
            await session.current.task?.value
            XCTAssertNil(session.current.error)
            XCTAssertTrue(session.reply?.text.contains("in front") == true)
            let state = Workspace(session.desktop)
            XCTAssertEqual(state.frontBundle, "com.apple.calculator")
            XCTAssertTrue(state.windows.contains { $0.pid == state.front })
            if let firstPID { XCTAssertEqual(firstPID, state.front) }
            firstPID = state.front
        }
        if AXIsProcessTrusted() {
            defer { session.stop() }
            session.submit("Click 7 in Calculator")
            for _ in 0..<100 where session.pending == nil && session.running {
                try await Task.sleep(for: .milliseconds(30))
            }
            let review = try XCTUnwrap(session.pending, session.current.error ?? "Expected button review")
            XCTAssertTrue(review.label.contains("Calculator"))
            session.approve()
            await session.current.task?.value
            XCTAssertNil(session.current.error)
            XCTAssertTrue(session.reply?.text.contains("Pressed") == true)
        }
    }

    @MainActor
    func testReviewedEditRejectsChangedSelectionInTextEdit() async throws {
        try XCTSkipUnless(ProcessInfo.processInfo.environment["AIRGLIDE_HOST_TESTS"] == "1" && AXIsProcessTrusted())
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)))
        session.launchSettings = Settings()
        let original = UUID().uuidString
        let file = FileManager.default.temporaryDirectory.appendingPathComponent(original + ".txt")
        try original.write(to: file, atomically: true, encoding: .utf8)
        defer {
            session.stop()
            try? FileManager.default.removeItem(at: file)
        }
        let workspace = NSWorkspace.shared
        let url = try XCTUnwrap(workspace.urlForApplication(withBundleIdentifier: "com.apple.TextEdit"))
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.createsNewApplicationInstance = true
        configuration.arguments = ["-ApplePersistenceIgnoreState", "YES"]
        let priorInstances = NSRunningApplication.runningApplications(withBundleIdentifier: "com.apple.TextEdit")
        let app = try await workspace.open([file], withApplicationAt: url, configuration: configuration)
        defer {
            if !priorInstances.contains(app) { _ = app.terminate() }
        }
        let pid = app.processIdentifier
        for _ in 0..<80 {
            if app.isActive, (try? FocusedEdit.Selection(pid: pid).value) == original { break }
            try await Task.sleep(for: .milliseconds(50))
        }
        let initial = try FocusedEdit.Selection(pid: pid)
        guard app.isActive, initial.value == original else { return XCTFail("Scratch document was not focused") }
        func review(_ text: String) async throws {
            session.submit("type " + text)
            for _ in 0..<40 where session.pending == nil { try await Task.sleep(for: .milliseconds(50)) }
            _ = try XCTUnwrap(session.pending)
        }
        try await review("stale")
        var range = CFRange(location: 0, length: initial.range.length == 1 ? 2 : 1)
        let value = try XCTUnwrap(AXValueCreate(.cfRange, &range))
        XCTAssertEqual(AXUIElementSetAttributeValue(initial.field, kAXSelectedTextRangeAttribute as CFString, value), .success)
        session.approve()
        await session.current.task?.value
        XCTAssertNotNil(session.current.error)
        XCTAssertTrue(try FocusedEdit.Selection(pid: pid).value == original)
        try await review("Hello 世界")
        session.approve()
        await session.current.task?.value
        XCTAssertNil(session.current.error)
        XCTAssertTrue(try FocusedEdit.Selection(pid: pid).value == "Hello 世界" + original.dropFirst(range.length))

        let table = "North\t12\nSouth\t18"
        let field = initial.field
        XCTAssertEqual(AXUIElementSetAttributeValue(field, kAXValueAttribute as CFString, table as CFString), .success)
        var all = CFRange(location: 0, length: table.utf16.count)
        let allValue = try XCTUnwrap(AXValueCreate(.cfRange, &all))
        XCTAssertEqual(AXUIElementSetAttributeValue(field, kAXSelectedTextRangeAttribute as CFString, allValue), .success)
        for command in ["chart selected table", "draft chart for alex@example.invalid"] {
            session.submit(command)
            for _ in 0..<100 where session.pending == nil && session.running {
                try await Task.sleep(for: .milliseconds(20))
            }
            _ = try XCTUnwrap(session.pending, session.current.error ?? command)
            session.approve()
            await session.current.task?.value
            XCTAssertNil(session.current.error)
        }
        XCTAssertTrue(session.reply?.text.contains("unsent chart draft") == true)
        let draft = try XCTUnwrap(session.current.tools.lastChartDraft)
        let payload = try String(contentsOf: draft.draftURL, encoding: .utf8)
        XCTAssertTrue(payload.contains("X-Unsent: 1"))
        XCTAssertTrue(payload.contains("To: alex@example.invalid"))
        XCTAssertEqual(draft.attachmentSHA256, VisualGeometry.sha256Hex(try Data(contentsOf: draft.attachmentURL)))
        XCTAssertFalse(draft.isSent)
    }
}
