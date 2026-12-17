import AppKit
import XCTest
@testable import Airglide

/// "Email the chart to alex@example.com" saves the same unsent draft as "draft the chart for", and nothing is sent.
final class ChartEmailDraftTests: XCTestCase {
    @MainActor
    func testEmailMailAndSendTheChartSaveAnUnsentDraft() {
        let worker = Worker()
        func address(_ request: String) -> String? {
            guard case .chartDraft(let address)? = ConversationTool(request, current: worker, spoken: true) else { return nil }
            return address
        }
        for request in ["Email the chart to alex@example.com", "email the chart to alex@example.com.",
                        "Please email the chart to alex@example.com", "email this chart to alex at example dot com",
                        "Mail the chart to Alex@example.com please", "Send the chart to alex at example dot com.",
                        "e-mail the chart to alex@example.com", "Can you draft the chart to alex at example dot com?"] {
            XCTAssertEqual(address(request), "alex@example.com", request)
        }
        // Without an address only "draft" saves a draft, which then asks for one. The other words go on as before.
        XCTAssertEqual(address("Draft the chart to Alex"), "Alex")
        for request in ["email the chart to Alex", "send the chart to the team", "send this to alex@example.com",
                        "email the report to alex@example.com"] {
            XCTAssertNil(address(request), request)
        }
        // The review and the reply say the draft is unsent.
        XCTAssertEqual(ConversationTool.chartDraft("alex@example.com").review, "Save an unsent email with the last chart attached")
    }

    @MainActor
    func testPreviewTheEmailDraftShowsTheNewestDraft() async throws {
        let worker = Worker()
        for request in ["Preview the email draft", "preview the email draft.", "Can you Preview the email draft?",
                        "show me the email draft", "preview the draft", "Preview the draft email please"] {
            guard case .draftPreview? = ConversationTool(request, current: worker, spoken: true) else {
                return XCTFail(request)
            }
        }
        for request in ["open the draft", "show the draft", "preview the email", "draft an email", "show drafts"] {
            if case .draftPreview? = ConversationTool(request, current: worker, spoken: true) { XCTFail(request) }
        }
        // It only shows a file this task saved, so it needs no review, and with no draft it says what to do first.
        XCTAssertNil(ConversationTool.draftPreview.review)
        let display = Desktop(screen: try XCTUnwrap(NSScreen.main))
        do {
            _ = try await ConversationTool.draftPreview.perform("preview the email draft", worker: worker, display: display,
                                                               config: Settings())
            XCTFail("A preview with no draft should say so")
        } catch {
            XCTAssertEqual(error.localizedDescription, "Draft the chart for an address first.")
        }
    }

    @MainActor
    func testTheChartEmailNeedsNoModel() async throws {
        let log = try PlannedStepLog()
        defer { log.close() }
        let steps = await log.run("Email the chart to alex at example dot com")
        guard case .tool(.chartDraft("alex@example.com"))? = steps.first else {
            return XCTFail("\(steps)")
        }
        XCTAssertNotEqual(log.session.status, "Choose a model in Settings to continue.")
        guard case .tool(.draftPreview)? = await log.run("Preview the email draft").first else {
            return XCTFail("The preview is decided here")
        }
    }
}
