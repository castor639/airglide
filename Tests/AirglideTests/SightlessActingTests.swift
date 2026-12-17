import XCTest
@testable import Airglide

/// A model without a picture acts through Accessibility: listed controls, keys and typing, never a place on the screen.
final class SightlessActingTests: XCTestCase {
    override func tearDown() {
        ReplyFixture.reset()
        super.tearDown()
    }

    func testTextOnlyModelsActOnListedControlsKeysAndTyping() throws {
        let blind = try Client.instruction(prompt: "close this tab", previous: [], history: [], control: true,
                                           workspace: "Front app: Safari\n1 AXButton \"Reload\"", hasImage: false,
                                           withoutSight: true)
        XCTAssertTrue(blind.contains("without seeing it"))
        XCTAssertTrue(blind.contains(#"{"action":"click","control":2}"#))
        XCTAssertTrue(blind.contains(#"{"action":"type","text":"hello"}"#))
        XCTAssertTrue(blind.contains("cmd+w (close tab or window)"))
        XCTAssertTrue(blind.contains("Front app: Safari"))
        XCTAssertTrue(blind.contains("You cannot point, highlight, click at a position or scroll by pixels."))
        XCTAssertFalse(blind.contains("Coordinates are fractions"))
        XCTAssertFalse(blind.contains("You are a text assistant"))
        // With actions off the model only answers, and no window or control names leave the Mac.
        let answerOnly = try Client.instruction(prompt: "close this tab", previous: [], history: [], control: false,
                                                workspace: "Private window", hasImage: false, withoutSight: true)
        XCTAssertTrue(answerOnly.contains("You are a text assistant"))
        XCTAssertFalse(answerOnly.contains("Private window"))
    }

    func testAPlaceOnTheScreenIsRefusedWithoutAPicture() throws {
        let noScreen = PlannerCapabilities(usesScreen: false, allowActions: true, screenPermissionGranted: false,
                                           accessibilityGranted: true)
        for step in [Action(action: .click, x: 0.5, y: 0.5), Action(action: .scroll, x: 0.5, y: 0.5, pixels: -400),
                     Action(action: .point, x: 0.2, y: 0.2)] {
            XCTAssertThrowsError(try noScreen.blindStep(step)) { error in
                XCTAssertEqual(error.localizedDescription,
                               "That needs a place on the screen. Turn on “Use screen context” in Manage Models for a model that can see images.")
            }
        }
        let noRecording = PlannerCapabilities(usesScreen: true, allowActions: true, screenPermissionGranted: false,
                                              accessibilityGranted: true)
        XCTAssertThrowsError(try noRecording.blindStep(Action(action: .click, x: 0.1, y: 0.1))) { error in
            XCTAssertEqual(error.localizedDescription,
                           "That needs a place on the screen. Enable Screen Recording in Airglide → Permissions.")
        }
        for step in [Action(action: .click, control: 2), Action(action: .key, text: "cmd+w"), Action(action: .type, text: "hello"),
                     Action(action: .done, message: "Done")] {
            XCTAssertEqual(try noScreen.blindStep(step), step)
        }
        XCTAssertNil(noScreen.actingBlocker)
    }

    func testTheStricterAskWithoutSightNamesOnlyTheActionsItAllows() async throws {
        let settings = Settings(provider: .chat, endpoint: "https://fixture.invalid/v1/chat/completions", model: "text-model",
                                allowActions: true, screenContext: false)
        let client = try Client(settings, key: "fixture-key", session: ReplyFixture.session())
        let reply = try JSONSerialization.data(withJSONObject: ["choices": [["finish_reason": "stop",
            "message": ["content": #"{"action":"click","control":1}"#]]]])
        ReplyFixture.replies = [(200, reply)]
        let step = try await client.nextOnce(prompt: "press reload", jpeg: Data(), previous: [], history: [],
                                             workspace: "1 AXButton \"Reload\"", withoutSight: true, strict: true)
        XCTAssertEqual(step, Action(action: .click, control: 1))
        let body = try XCTUnwrap(ReplyFixture.bodies.first)
        XCTAssertTrue(body.contains("Allowed actions: click with a listed control ID, type, key, open, done"))
        XCTAssertFalse(body.contains("image_url"))
    }
}
