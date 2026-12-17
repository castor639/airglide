import XCTest
@testable import Airglide

/// Lists models for discovery, the way a provider's models endpoint does.
private final class ModelListFixture: URLProtocol {
    private static let lock = NSLock()
    private static var _models: [String] = []

    /// Model IDs to list. All but gpt-6-luna come with a large context window, which ranks them above it.
    static var models: [String] {
        get { lock.withLock { _models } }
        set { lock.withLock { _models = newValue } }
    }

    static func session() -> URLSession {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [ModelListFixture.self]
        return URLSession(configuration: config, delegate: RedirectPolicy(), delegateQueue: nil)
    }

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        let listed: [[String: Any]] = Self.models.map { $0 == "gpt-6-luna" ? ["id": $0] : ["id": $0, "context_window": 1_000_000] }
        let body = (try? JSONSerialization.data(withJSONObject: ["data": listed])) ?? Data()
        let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: body)
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

/// Holds no keys and never reaches the Keychain.
private struct NoKeys: KeyStore {
    func read(account: String) throws -> String { "" }
    func write(_ key: String, account: String) throws {}
}

/// A reasoning effort saved with a model goes out with its requests, a server that turns it down gets them without it,
/// and OpenAI's own endpoint suggests gpt-6-luna with low effort without ever changing what a person saved.
final class ReasoningEffortTests: XCTestCase {
    override func tearDown() {
        ReplyFixture.reset()
        super.tearDown()
    }

    /// An endpoint no other test uses, so nothing learned elsewhere about refused fields applies to it.
    private func unique(_ host: String = "effort") -> String {
        "https://\(host)-\(UUID().uuidString.prefix(8).lowercased()).invalid/v1/chat/completions"
    }

    private func body(_ request: URLRequest) throws -> [String: Any] {
        try XCTUnwrap(JSONSerialization.jsonObject(with: XCTUnwrap(request.httpBody)) as? [String: Any])
    }

    private func body(_ text: String) throws -> [String: Any] {
        try XCTUnwrap(JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: Any])
    }

    private let answer: Data = {
        let reply: [String: Any] = ["choices": [["finish_reason": "stop", "message": ["content": #"{"action":"done","message":"ok"}"#]]]]
        return (try? JSONSerialization.data(withJSONObject: reply)) ?? Data()
    }()

    // MARK: Requests

    func testASavedEffortGoesOutOnlyWithProvidersThatTakeIt() throws {
        var chat = Settings(provider: .chat, endpoint: unique(), model: "gpt-6-luna")
        chat.effort = "low"
        XCTAssertEqual(try body(Client(chat, key: "").request(prompt: "Hello", jpeg: Data()))["reasoning_effort"] as? String, "low")

        var tools = Settings(provider: .tools, endpoint: "http://127.0.0.1:8080/v1/chat/completions",
                             model: "effort-tools-\(UUID().uuidString)")
        tools.effort = "medium"
        let toolsBody = try body(Client(tools, key: "").request(prompt: "Hello", jpeg: Data()))
        XCTAssertEqual(toolsBody["reasoning_effort"] as? String, "medium")
        XCTAssertEqual(toolsBody["max_tokens"] as? Int, 640)

        let provider = try XCTUnwrap(Provider.allCases.first { $0.rawValue.hasSuffix(" Messages") })
        var messages = Settings(provider: provider, endpoint: unique("messages"), model: "messages-model")
        messages.effort = "high"
        let messagesBody = try body(Client(messages, key: "").request(prompt: "Hello", jpeg: Data()))
        XCTAssertEqual((messagesBody["output_config"] as? [String: Any])?["effort"] as? String, "high")
        XCTAssertNil(messagesBody["reasoning_effort"])

        var gemini = Settings(provider: .gemini, endpoint: Provider.gemini.endpoint, model: "gemini-model")
        gemini.effort = "low"
        var custom = Settings(provider: .custom, endpoint: "https://custom.invalid/step")
        custom.effort = "low"
        for settings in [gemini, custom] {
            let text = String(decoding: try XCTUnwrap(Client(settings, key: "").request(prompt: "Hello", jpeg: Data()).httpBody),
                              as: UTF8.self)
            XCTAssertFalse(text.contains("effort"), settings.provider.rawValue)
        }

        // The provider's default, and a value Manage Models never offers, send nothing.
        for effort in [nil, "none", "max"] as [String?] {
            var settings = Settings(provider: .chat, endpoint: unique(), model: "gpt-6-luna")
            settings.effort = effort
            XCTAssertNil(try body(Client(settings, key: "").request(prompt: "Hello", jpeg: Data()))["reasoning_effort"])
        }
        XCTAssertEqual(Settings.effortLevels, ["low", "medium", "high"])
        XCTAssertFalse(Settings(provider: .gemini).takesEffort)
        XCTAssertTrue(Settings(provider: .tools).takesEffort)
    }

    func testTheLaunchOptionWinsForItsRun() throws {
        var saved = Settings(provider: .chat, endpoint: unique(), model: "gpt-6-luna", keyScope: UUID())
        saved.effort = "high"
        // A launch model for another model leaves the saved effort in place.
        let launch = LaunchModel(settings: Settings(provider: .chat, endpoint: unique(), model: "gpt-6-luna", keyScope: UUID()),
                                 key: "", effort: "low")
        var client = try Client(saved, key: "")
        client.effort = launch.effort(for: saved)
        XCTAssertEqual(try body(client.request(prompt: "Hello", jpeg: Data()))["reasoning_effort"] as? String, "high")
        // The launch option's own effort goes out over a saved one.
        client.effort = "low"
        XCTAssertEqual(try body(client.request(prompt: "Hello", jpeg: Data()))["reasoning_effort"] as? String, "low")
    }

    func testARefusedEffortIsSentOnceMoreWithoutItAndRememberedForTheSession() async throws {
        let refusal = #"{"error":{"message":"Unrecognized request argument supplied: reasoning_effort","type":"invalid_request_error","param":"reasoning_effort"}}"#
        var chat = Settings(provider: .chat, endpoint: unique(), model: "gpt-6-luna")
        chat.effort = "low"
        ReplyFixture.reset()
        ReplyFixture.replies = [(400, Data(refusal.utf8)), (200, answer), (200, answer)]
        let first = try Client(chat, key: "fixture-key", session: ReplyFixture.session())
        let step = try await first.nextOnce(prompt: "Hello", jpeg: Data(), previous: [], history: [], strict: false)
        XCTAssertEqual(step.message, "ok")
        let second = try Client(chat, key: "fixture-key", session: ReplyFixture.session())
        _ = try await second.nextOnce(prompt: "Hello", jpeg: Data(), previous: [], history: [], strict: false)
        let bodies = ReplyFixture.bodies
        XCTAssertEqual(bodies.count, 3)
        XCTAssertEqual(try body(bodies[0])["reasoning_effort"] as? String, "low")
        XCTAssertNil(try body(bodies[1])["reasoning_effort"])
        XCTAssertNil(try body(bodies[2])["reasoning_effort"], "The refusal was not remembered")

        // The Messages provider names its field in the message.
        let provider = try XCTUnwrap(Provider.allCases.first { $0.rawValue.hasSuffix(" Messages") })
        var messages = Settings(provider: provider, endpoint: unique("messages"), model: "messages-model")
        messages.effort = "low"
        let messagesRefusal = #"{"type":"error","error":{"type":"invalid_request_error","message":"output_config: Extra inputs are not permitted"}}"#
        let messagesAnswer = try JSONSerialization.data(withJSONObject: ["type": "message", "stop_reason": "end_turn",
            "content": [["type": "text", "text": #"{"action":"done","message":"ok"}"#]]])
        ReplyFixture.reset()
        ReplyFixture.replies = [(400, Data(messagesRefusal.utf8)), (200, messagesAnswer)]
        _ = try await Client(messages, key: "fixture-key", session: ReplyFixture.session())
            .nextOnce(prompt: "Hello", jpeg: Data(), previous: [], history: [], strict: false)
        XCTAssertEqual(ReplyFixture.bodies.count, 2)
        XCTAssertNotNil(try body(ReplyFixture.bodies[0])["output_config"])
        XCTAssertNil(try body(ReplyFixture.bodies[1])["output_config"])
        XCTAssertEqual(try body(ReplyFixture.bodies[1])["max_tokens"] as? Int, 1024)

        // Any other bad request is not sent again.
        var other = Settings(provider: .chat, endpoint: unique(), model: "gpt-6-luna")
        other.effort = "low"
        ReplyFixture.reset()
        ReplyFixture.replies = [(400, Data(#"{"error":{"message":"Invalid value for messages","param":"messages"}}"#.utf8))]
        do {
            _ = try await Client(other, key: "fixture-key", session: ReplyFixture.session())
                .nextOnce(prompt: "Hello", jpeg: Data(), previous: [], history: [], strict: false)
            XCTFail("A bad request was read as an answer")
        } catch {}
        XCTAssertEqual(ReplyFixture.bodies.count, 1)
    }

    func testTheSavedEffortSurvivesARelaunch() throws {
        let suite = "airglide.effort.test.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        var settings = Settings(provider: .chat, endpoint: Provider.chat.endpoint, model: "gpt-6-luna", keyScope: UUID())
        settings.effort = "low"
        var library = ModelLibrary()
        library.use(ModelProfile(settings: settings))
        try library.save(to: defaults)
        XCTAssertEqual(ModelLibrary.load(from: defaults).active?.settings.effort, "low")

        // A model saved before the setting existed reads as the provider default.
        var stored = try body(String(decoding: JSONEncoder().encode(settings), as: UTF8.self))
        stored["effort"] = nil
        let older = try JSONDecoder().decode(Settings.self, from: JSONSerialization.data(withJSONObject: stored))
        XCTAssertNil(older.effort)
        XCTAssertEqual(older.model, "gpt-6-luna")
    }

    // MARK: The suggestion for OpenAI

    private func discover(_ settings: Settings, models: [String]) async throws -> ModelCatalog {
        ModelListFixture.models = models
        return try await ProviderCatalog.discover(settings: settings, key: "fixture-key", session: ModelListFixture.session(),
                                                  maxRetries: 0)
    }

    func testOpenAIsEndpointSuggestsGPT6LunaWithLowEffort() async throws {
        let openAI = Settings(provider: .chat, endpoint: Provider.chat.endpoint)
        // gpt-6.1-terra ranks above it on this list, so the pick is the suggestion, not the ranking.
        let ranked = try await discover(Settings(provider: .chat, endpoint: "https://proxy.invalid/v1/chat/completions"),
                                        models: ["gpt-4.1", "gpt-6.1-terra", "gpt-6-luna"])
        XCTAssertEqual(ranked.recommendation?.modelID, "gpt-6.1-terra")
        let listed = try await discover(openAI, models: ["gpt-4.1", "gpt-6.1-terra", "gpt-6-luna"])
        XCTAssertEqual(listed.recommendation?.modelID, "gpt-6-luna")
        XCTAssertEqual(listed.recommendation?.effort, "low")
        // A key that does not list it gets the usual pick, at the provider's default effort.
        let unlisted = try await discover(openAI, models: ["gpt-4.1", "gpt-6.1-terra"])
        XCTAssertNotEqual(unlisted.recommendation?.modelID, "gpt-6-luna")
        XCTAssertNil(unlisted.recommendation?.effort)
        // Other endpoints, a local server included, keep the provider default.
        let proxy = try await discover(Settings(provider: .chat, endpoint: "https://proxy.invalid/v1/chat/completions"),
                                       models: ["gpt-6-luna"])
        XCTAssertNil(proxy.recommendation?.effort)
        let local = try await discover(Settings(provider: .tools, endpoint: Provider.tools.endpoint), models: ["gpt-6-luna"])
        XCTAssertNil(local.recommendation?.effort)
    }

    func testTheSuggestionFillsOnlyWhatIsNotChosen() async throws {
        let rec = ModelRecommendation(modelID: "gpt-6-luna", provider: .chat, screenContext: true, allowActions: true,
                                      reason: "Suggested", gaps: [], provenance: .inferred, effort: "low")
        var chosen = Settings(provider: .chat, endpoint: Provider.chat.endpoint, model: "gpt-6.1-terra")
        chosen.effort = "high"
        XCTAssertEqual(rec.applied(to: chosen).effort, "high")
        XCTAssertEqual(rec.applied(to: Settings(provider: .chat, endpoint: Provider.chat.endpoint)).effort, "low")
    }

    @MainActor
    func testSetupOffersTheSuggestionButNeverChangesASavedModel() async throws {
        let suite = "airglide.effort.setup.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        ModelListFixture.models = ["gpt-4.1", "gpt-6.1-terra", "gpt-6-luna"]
        let session = ModelListFixture.session()
        let discover: ProfileSetupModel.DiscoverAction = { settings, key in
            try await ProviderCatalog.discover(settings: settings, key: key, session: session, maxRetries: 0)
        }
        func loaded(_ model: ProfileSetupModel) async throws {
            let deadline = ContinuousClock.now + .seconds(3)
            while true {
                if case .loaded = model.discovery { return }
                guard ContinuousClock.now < deadline else { return XCTFail("Discovery did not finish") }
                try await Task.sleep(for: .milliseconds(10))
            }
        }

        // A new OpenAI model with nothing chosen gets the suggestion.
        let fresh = ProfileSetupModel(library: ModelLibrary(), keyStore: NoKeys(), defaults: defaults,
                                      discoverAction: discover)
        XCTAssertEqual(fresh.draft.settings.endpoint, Provider.chat.endpoint)
        fresh.key = "fixture-key"
        fresh.startDiscovery()
        try await loaded(fresh)
        XCTAssertEqual(fresh.draft.settings.model, "gpt-6-luna")
        XCTAssertEqual(fresh.draft.settings.effort, "low")

        // A saved model keeps its model and its effort.
        var library = ModelLibrary()
        library.use(ModelProfile(settings: Settings(provider: .chat, endpoint: Provider.chat.endpoint, model: "gpt-6.1-terra",
                                                    keyScope: UUID())))
        let saved = ProfileSetupModel(library: library, keyStore: NoKeys(), defaults: defaults,
                                      discoverAction: discover)
        saved.key = "fixture-key"
        saved.startDiscovery()
        try await loaded(saved)
        XCTAssertEqual(saved.draft.settings.model, "gpt-6.1-terra")
        XCTAssertNil(saved.draft.settings.effort)
    }
}
