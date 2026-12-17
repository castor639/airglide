import AppKit
import XCTest
@testable import Airglide

/// While a live diagram is drawing, "add speech under voice control" adds a topic as the demo says it.
final class LiveDiagramTopicTests: XCTestCase {
    func testTopicsWithoutTheLeadInOnlyWhileADiagramDraws() {
        let topics: [(String, String, String?)] = [
            ("Add speech under voice control", "speech", "voice control"),
            ("Can you add speech under voice control?", "speech", "voice control"),
            ("Please add actions under voice control", "actions", "voice control"),
            ("Add audio under speech.", "audio", "speech"),
            ("add review under actions please", "review", "actions"),
            ("Add speech under the voice control", "speech", "voice control"),
            ("add audio", "audio", nil)
        ]
        for (words, label, parent) in topics {
            XCTAssertEqual(VisualIntent.parse(words, diagramActive: true),
                           .addDiagramTopic(label: label, parent: parent, isSummary: false), words)
            // With no diagram drawing, the same words are no diagram request.
            XCTAssertNil(VisualIntent.parse(words), words)
        }
        // Ordinary requests stay away from the diagram even while one draws.
        for words in ["add a diagram of the release flow", "add this to the email", "add 2 and 2", "add a reminder",
                      "add the review under actions", "add speech and audio under voice control", "add milk to the list"] {
            XCTAssertNil(VisualIntent.parse(words, diagramActive: true), words)
        }
        // A polite start still starts the diagram, rather than looking for an app named "live diagram".
        for words in ["Please Start a live diagram", "please start live diagram.", "Can you start a live diagram?"] {
            XCTAssertEqual(VisualIntent.parse(words), .startLiveDiagram(title: nil), words)
        }
        XCTAssertEqual(VisualIntent.parse("Please start a live diagram, Roadmap"), .startLiveDiagram(title: "Roadmap"))
        // The lead-in still works either way.
        XCTAssertEqual(VisualIntent.parse("Add to the diagram, speech under voice control."),
                       .addDiagramTopic(label: "speech", parent: "voice control", isSummary: false))
    }

    @MainActor
    func testTheAssistantsOwnDiagramDecides() throws {
        let worker = Worker()
        if case .visual? = ConversationTool("add speech under voice control", current: worker, spoken: true) {
            XCTFail("No diagram is drawing yet")
        }
        _ = worker.visual.startLiveDiagram()
        guard case .visual(let intent)? = ConversationTool("add speech under voice control", current: worker, spoken: true) else {
            return XCTFail("A topic while the diagram draws")
        }
        XCTAssertEqual(intent, .addDiagramTopic(label: "speech", parent: "voice control", isSummary: false))
        _ = worker.visual.stopLiveDiagram()
        if case .visual? = ConversationTool("add audio under speech", current: worker, spoken: true) {
            XCTFail("The diagram stopped")
        }
    }

    @MainActor
    func testATopicIsAddedToTheDrawingDiagram() async throws {
        let tools = VisualTools(capture: TopicCapture(), recorder: TopicRecorder(),
                                outputDirectory: FileManager.default.temporaryDirectory)
        let display = Desktop(screen: try XCTUnwrap(NSScreen.main))
        _ = tools.startLiveDiagram()
        let reply = try await tools.perform("Add speech under voice control", display: display)
        XCTAssertEqual(reply, "Added voice control, with speech under it.")
        let second = try await tools.perform("add audio under speech", display: display)
        XCTAssertEqual(second, "Added audio under speech.")
    }
}

private struct TopicCapture: ScreenCaptureProvider {
    func hasPermission() -> Bool { false }
    func captureRegion(_ normalizedRect: CGRect, on display: Desktop) async throws -> (pngData: Data, pixelSize: CGSize) {
        throw UserIssue("These tests capture nothing.")
    }
}

private struct TopicRecorder: RegionVideoRecorder {
    func recordRegion(_ normalizedRect: CGRect, duration: TimeInterval, on display: Desktop,
                      destination: URL) async throws -> RecordedClip {
        throw UserIssue("These tests record nothing.")
    }
}
