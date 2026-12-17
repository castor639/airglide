import XCTest
@testable import Airglide

/// Replies never claim what Airglide did not do, and a model that refuses pictures is not sent more. Fixture replies only.
final class HonestRepliesTests: XCTestCase {
    override func tearDown() {
        ReplyFixture.reset()
        super.tearDown()
    }

    private func chat(_ content: String) -> Data {
        try! JSONSerialization.data(withJSONObject: ["choices": [["finish_reason": "stop", "message": ["content": content]]]])
    }

    private func client(allowActions: Bool = false, screen: Bool = false) throws -> Client {
        let settings = Settings(provider: .chat, endpoint: "https://fixture.invalid/v1/chat/completions", model: "fixture",
                                allowActions: allowActions, screenContext: screen)
        return try Client(settings, key: "fixture-key", session: ReplyFixture.session())
    }

    func testClaimedActionsAreRecognised() {
        for claim in ["Calculator opened. Result of 2 + 2 is 4.", "I've closed the tab.", "Done, I clicked Save.",
                      "Opened Safari for you.", "I have typed your message", "The file was saved."] {
            XCTAssertTrue(ModelReply.claimsAction(claim), claim)
        }
        for answer in ["Paris", "4", "The store opened in 1990 and is still there.", "To close a tab, press Command+W.",
                       "You can open Safari from the Dock.", "Yes, I can hear you"] {
            XCTAssertFalse(ModelReply.claimsAction(answer), answer)
        }
    }

    func testAModelThatCannotActNeverReportsAnActionAsDone() async throws {
        // Text only and actions off: a claim is asked again, then reported plainly, never shown as the answer.
        let textOnly = try client()
        let claim = chat(#"{"action":"done","message":"Calculator opened. Result of 2 + 2 is 4."}"#)
        ReplyFixture.replies = [(200, claim), (200, claim)]
        do {
            _ = try await textOnly.next(prompt: "open calculator and add 2 and 2", jpeg: Data(), previous: [], history: [])
            XCTFail("A claimed action reached the user as an answer")
        } catch let issue as ModelReplyIssue {
            XCTAssertEqual(issue.kind, .claimed)
            XCTAssertEqual(issue.localizedDescription,
                           "This model said it did something, but Airglide did not do it, so nothing changed. " + ModelReplyIssue.advice)
        }
        XCTAssertEqual(ReplyFixture.bodies.count, 2)
        XCTAssertTrue(ReplyFixture.bodies[0].contains("never say that you did"))

        // A plain answer is still an answer.
        ReplyFixture.reset()
        ReplyFixture.replies = [(200, chat(#"{"action":"done","message":"2 + 2 is 4."}"#))]
        let answer = try await textOnly.next(prompt: "what is 2 and 2", jpeg: Data(), previous: [], history: [])
        XCTAssertEqual(answer.message, "2 + 2 is 4.")

        // After Airglide acted for this request, the model may report what happened.
        let acting = try client(allowActions: true)
        let reported = try acting.decode(chat(#"{"action":"done","message":"I've closed the tab."}"#), expectsAction: true)
        XCTAssertEqual(reported.message, "I've closed the tab.")

        // A Mac tools answer only talks.
        XCTAssertThrowsError(try Client.macPlan(from: Data(#"{"action":"answer","text":"Calculator opened."}"#.utf8))) { error in
            XCTAssertEqual((error as? ModelReplyIssue)?.kind, .claimed)
        }
        XCTAssertTrue(MacCommand.instructions.contains("never say in it that you opened, clicked, typed or changed anything"))
        let guide = try Client.instruction(prompt: "click save", previous: [], history: [], control: false)
        XCTAssertTrue(guide.contains("You cannot click, type or change anything, so never say that you did."))
    }

    func testAPictureRefusalIsRecognisedOnlyForPictures() async throws {
        let refusals = [
            #"{"error":{"message":"Invalid content type. image_url is only supported by certain models.","type":"invalid_request_error","param":"messages","code":null}}"#,
            #"{"message":"This model does not support multimodal input"}"#,
            #"{"detail":"Vision input is not supported for this model"}"#
        ]
        let seeing = try client(allowActions: true, screen: true)
        for body in refusals {
            ReplyFixture.reset()
            ReplyFixture.replies = [(400, Data(body.utf8))]
            do {
                _ = try await seeing.nextOnce(prompt: "click save", jpeg: Data([0xFF, 0xD8]), previous: [], history: [], strict: false)
                XCTFail("Expected the picture refusal for \(body)")
            } catch is PicturesRefused {
            } catch {
                XCTFail("Expected the picture refusal, got \(error.localizedDescription)")
            }
            XCTAssertEqual(ReplyFixture.bodies.count, 1, "A refused picture is not sent again")
        }
        // The same answer to a request without a picture, or another 400, stays the provider's message.
        ReplyFixture.reset()
        ReplyFixture.replies = [(400, Data(refusals[0].utf8))]
        do {
            _ = try await seeing.nextOnce(prompt: "hello", jpeg: Data(), previous: [], history: [], strict: false)
            XCTFail("Expected an error")
        } catch is PicturesRefused {
            XCTFail("No picture was sent")
        } catch {}
        ReplyFixture.reset()
        ReplyFixture.replies = [(400, Data(#"{"error":{"message":"This model's maximum context length is 8192 tokens."}}"#.utf8))]
        do {
            _ = try await seeing.nextOnce(prompt: "hello", jpeg: Data([0xFF]), previous: [], history: [], strict: false)
            XCTFail("Expected an error")
        } catch is PicturesRefused {
            XCTFail("A context length error is no picture refusal")
        } catch {}
        XCTAssertEqual(PicturesRefused().localizedDescription,
                       "This model can’t read pictures. Turn off “Use screen context” for it in Manage Models.")
        XCTAssertTrue(Session.picturesRefusedControls.hasPrefix(
            "This model can’t read pictures, so Airglide is working from the list of controls instead."))
    }
}
