import XCTest
@testable import Airglide

/// Model defaults that do not decide ability from a name alone. Fixture listings only.
final class ModelAbilityTests: XCTestCase {
    override func tearDown() {
        ReplyFixture.reset()
        super.tearDown()
    }

    /// The provider that speaks the Messages API, picked by its endpoint.
    private let messagesProvider = Provider.allCases.first { $0.endpoint.hasSuffix("/v1/messages") }!

    @MainActor
    func testProfileDefaultsDoNotDecideAbilityFromTheNameAlone() {
        func candidate(vision: Bool?, actions: Bool?) -> ModelCandidate {
            ModelCandidate(
                id: "fixture", displayName: "Fixture", provider: .chat, availability: .available,
                capabilities: ModelCapabilities(
                    text: CapabilityValue(true, provenance: .apiMetadata),
                    vision: CapabilityValue(vision, provenance: vision == nil ? .unknown : .inferred),
                    structuredJSON: CapabilityValue(true, provenance: .inferred),
                    tools: CapabilityValue(true, provenance: .inferred),
                    desktopActions: CapabilityValue(actions, provenance: .inferred),
                    pace: PaceCapability(available: [.unavailable], recommended: .unavailable, provenance: .unknown, note: nil)),
                provenance: .apiMetadata, contextWindow: nil, notes: [], rankScore: 50)
        }
        var seeing = ModelProfile()
        seeing.apply(candidate: candidate(vision: true, actions: true))
        XCTAssertTrue(seeing.settings.usesScreen)
        XCTAssertTrue(seeing.settings.allowActions)

        var textOnly = ModelProfile()
        textOnly.apply(candidate: candidate(vision: false, actions: false))
        XCTAssertFalse(textOnly.settings.usesScreen)
        XCTAssertFalse(textOnly.settings.allowActions)

        // Unknown sight: no screenshots, but actions on, since they work through Accessibility.
        var unknown = ModelProfile()
        unknown.apply(candidate: candidate(vision: nil, actions: nil))
        XCTAssertFalse(unknown.settings.usesScreen)
        XCTAssertTrue(unknown.settings.allowActions)

        // A test request that found no action wins over the guess.
        var probed = ModelProfile()
        probed.recordProbe(ProbeResult(status: .reachableTextOnly, provider: .chat, endpoint: "", model: "fixture",
                                       httpStatus: 200, latencyMs: 1, message: "", verifiedStructuredAction: false,
                                       provenance: .verifiedProbe))
        probed.apply(candidate: candidate(vision: nil, actions: nil))
        XCTAssertFalse(probed.settings.allowActions)

        XCTAssertTrue(ProfileSetupModel.actionsNote(allowActions: false).contains("can only answer"))
        XCTAssertTrue(ProfileSetupModel.actionsNote(allowActions: true).contains("even without screen context"))
    }

    func testLocalModelNamesThatSayNothingAboutSightStayUnknownButMayAct() async throws {
        let listing = #"{"data":[{"id":"qwen2.5:7b-instruct"},{"id":"qwen2.5-vl-7b"},{"id":"o3-mini"},{"id":"marvlous-7b"},{"id":"pro3-chat"},{"id":"television-13b"}]}"#
        ReplyFixture.replies = [(200, Data(listing.utf8))]
        let catalog = try await ProviderCatalog.discover(
            settings: Settings(provider: .chat, endpoint: "http://127.0.0.1:11434/v1/chat/completions"),
            key: "", session: ReplyFixture.session(), maxRetries: 0)
        XCTAssertNil(catalog.candidate(id: "qwen2.5:7b-instruct")?.capabilities.vision.supported)
        XCTAssertEqual(catalog.candidate(id: "qwen2.5-vl-7b")?.capabilities.vision.supported, true)
        XCTAssertEqual(catalog.candidate(id: "o3-mini")?.capabilities.vision.supported, true)
        for loose in ["marvlous-7b", "pro3-chat", "television-13b"] {
            XCTAssertNil(catalog.candidate(id: loose)?.capabilities.vision.supported, loose)
        }

        ReplyFixture.reset()
        ReplyFixture.replies = [(200, Data(#"{"data":[{"id":"qwen2.5:7b-instruct"}]}"#.utf8))]
        let local = try await ProviderCatalog.discover(
            settings: Settings(provider: .chat, endpoint: "http://127.0.0.1:11434/v1/chat/completions"),
            key: "", session: ReplyFixture.session(), maxRetries: 0)
        XCTAssertEqual(local.recommendation?.modelID, "qwen2.5:7b-instruct")
        XCTAssertEqual(local.recommendation?.screenContext, false)
        XCTAssertEqual(local.recommendation?.allowActions, true)
    }

    func testMessagesModelsReadTheNestedAbilityTreeAndAnyVersionTakesImages() async throws {
        let listing = """
        {"data":[
          {"id":"fixture-sonnet-5-5","display_name":"Fixture Sonnet","max_input_tokens":200000,"max_tokens":64000,
           "capabilities":{"image_input":{"supported":true},"structured_outputs":{"supported":true},
                           "thinking":{"supported":true,"types":{"enabled":{"supported":false},"adaptive":{"supported":true}}},
                           "effort":{"supported":true,"low":{"supported":true}}}},
          {"id":"fixture-text-5","display_name":"Fixture Text","capabilities":{"image_input":{"supported":false},
                                                                              "structured_outputs":{"supported":false}}},
          {"id":"fixture-opus-5","display_name":"Fixture Opus"},
          {"id":"fixture-flat","display_name":"Fixture Flat","capabilities":{"vision":false}}
        ],"has_more":false}
        """
        ReplyFixture.replies = [(200, Data(listing.utf8))]
        let catalog = try await ProviderCatalog.discover(
            settings: Settings(provider: messagesProvider, endpoint: messagesProvider.endpoint),
            key: "fixture-key", session: ReplyFixture.session(), maxRetries: 0)
        let nested = try XCTUnwrap(catalog.candidate(id: "fixture-sonnet-5-5"))
        XCTAssertEqual(nested.capabilities.vision.supported, true)
        XCTAssertEqual(nested.capabilities.vision.provenance, .apiMetadata)
        XCTAssertEqual(nested.capabilities.structuredJSON.supported, true)
        XCTAssertEqual(nested.capabilities.structuredJSON.provenance, .apiMetadata)
        let text = try XCTUnwrap(catalog.candidate(id: "fixture-text-5"))
        XCTAssertEqual(text.capabilities.vision.supported, false)
        XCTAssertEqual(text.capabilities.structuredJSON.supported, false)
        XCTAssertEqual(catalog.candidate(id: "fixture-opus-5")?.capabilities.vision.supported, true)
        XCTAssertEqual(catalog.candidate(id: "fixture-flat")?.capabilities.vision.supported, false)
    }

    func testGeminiNamesOfAnyVersionTakeImages() async throws {
        let listing = """
        {"models":[{"name":"models/gemini-9.0-pro","supportedGenerationMethods":["generateContent"]},
                   {"name":"models/gemini-text","supportedGenerationMethods":["generateContent"],"supportedInputModalities":["text"]}]}
        """
        ReplyFixture.replies = [(200, Data(listing.utf8))]
        let catalog = try await ProviderCatalog.discover(
            settings: Settings(provider: .gemini, endpoint: Provider.gemini.endpoint),
            key: "fixture-key", session: ReplyFixture.session(), maxRetries: 0)
        XCTAssertEqual(catalog.candidate(id: "gemini-9.0-pro")?.capabilities.vision.supported, true)
        XCTAssertEqual(catalog.candidate(id: "gemini-text")?.capabilities.vision.supported, false)
    }
}
