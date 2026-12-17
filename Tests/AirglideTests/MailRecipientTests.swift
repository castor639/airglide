import XCTest
@testable import Airglide

final class MailRecipientTests: XCTestCase {
    func testSpokenAddressesAreWrittenTheWayMailExpectsThem() {
        let spoken: [(words: String, address: String)] = [
            ("alex at example dot com", "alex@example.com"),
            ("Alex at example dot com.", "alex@example.com"),
            ("Alex at example.com.", "alex@example.com"),
            ("Alex@example.com", "alex@example.com"),
            ("ALEX@EXAMPLE.COM", "alex@example.com"),
            ("alex@example.com.", "alex@example.com"),
            ("Alex at example. com", "alex@example.com"),
            ("alex @ example.com", "alex@example.com"),
            ("Alex dot Smith at Example dot co dot uk!", "alex.smith@example.co.uk"),
            ("<Alex@Example.com>", "alex@example.com")
        ]
        for item in spoken {
            XCTAssertEqual(EmailAddress.parse(item.words, spoken: true), item.address, item.words)
        }
        // Typed, the part before the @ keeps its case. The domain is lower-cased either way.
        XCTAssertEqual(EmailAddress.parse("ALEX@EXAMPLE.COM", spoken: false), "ALEX@example.com")
        XCTAssertEqual(EmailAddress.parse("Alex.Smith@Example.com.", spoken: false), "Alex.Smith@example.com")
        // Words that hold no single address are no address.
        for words in ["Alex", "Alex Smith at example dot com", "alex at example", "the team", "",
                      "alex at example dot com and kim at example dot com"] {
            XCTAssertNil(EmailAddress.parse(words, spoken: true), words)
        }
        XCTAssertEqual(EmailAddress.lowercasingDomain("Kate"), "Kate")
        XCTAssertEqual(EmailAddress.lowercasingDomain("Alex@EXAMPLE.com"), "Alex@example.com")
    }

    @MainActor
    func testAChartDraftGoesToTheAddressAsSpoken() {
        let worker = Worker()
        func address(_ request: String, spoken: Bool) -> String? {
            guard case .chartDraft(let address)? = ConversationTool(request, current: worker, spoken: spoken) else { return nil }
            return address
        }
        XCTAssertEqual(address("Draft the chart to alex at example.com.", spoken: true), "alex@example.com")
        XCTAssertEqual(address("Draft the chart to Alex at example dot com.", spoken: true), "alex@example.com")
        XCTAssertEqual(address("Draft the chart to ALEX@EXAMPLE.COM", spoken: true), "alex@example.com")
        XCTAssertEqual(address("draft chart for Alex@example.com.", spoken: true), "alex@example.com")
        XCTAssertEqual(address("draft chart for Alex@Example.com", spoken: false), "Alex@example.com")
        // Words that are no address reach the draft as they are, and the draft asks for one.
        XCTAssertEqual(address("Draft the chart to Alex", spoken: true), "Alex")
    }

    func testTheDraftCarriesTheAddressWithALowerCaseDomain() throws {
        let folder = FileManager.default.temporaryDirectory
            .appendingPathComponent("AirglideRecipient-\(UUID().uuidString.prefix(8))", isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let attachment = folder.appendingPathComponent("chart.png")
        try Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3]).write(to: attachment)

        func draft(to recipient: String) throws -> DraftTransfer {
            try MailDraftBuilder.writeUnsentDraft(recipient: recipient, subject: "Visitors", body: "Here is the chart for review.",
                                                  attachmentURL: attachment, contentType: "image/png", inlineImage: true,
                                                  quotedAttachmentHashes: [], draftDirectory: folder)
        }
        let addressed = try draft(to: "Alex@EXAMPLE.COM")
        XCTAssertEqual(addressed.recipient, "Alex@example.com")
        XCTAssertTrue(try String(contentsOf: addressed.draftURL, encoding: .utf8).contains("To: Alex@example.com\r\n"))
        XCTAssertEqual(try draft(to: "Kate").recipient, "Kate")
    }
}
