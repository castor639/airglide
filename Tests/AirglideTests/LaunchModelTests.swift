import AppKit
import XCTest
@testable import Airglide

private let fakeKey = "test-key-not-real"
/// The provider whose label in Manage Models ends in Messages.
private let messages = Provider.allCases.first { $0.rawValue.hasSuffix(" Messages") }

private final class RecordingKeyStore: KeyStore {
    var entries: [String: String] = [:]

    func read(account: String) throws -> String { entries[account] ?? "" }

    func write(_ key: String, account: String) throws {
        entries[account] = key.isEmpty ? nil : key
    }
}

final class LaunchModelTests: XCTestCase {
    private func folder() throws -> URL {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("airglide-launch-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: url) }
        return url
    }

    private func keyFile(_ contents: String, permissions: Int = 0o600) throws -> String {
        try keyFile(Data(contents.utf8), permissions: permissions)
    }

    private func keyFile(_ contents: Data, permissions: Int = 0o600) throws -> String {
        let url = try folder().appendingPathComponent("key")
        try contents.write(to: url)
        try FileManager.default.setAttributes([.posixPermissions: permissions], ofItemAtPath: url.path)
        return url.path
    }

    private func parse(_ options: [String], home: String = "/nonexistent-home") -> LaunchChoice {
        LaunchModel.parse(["Airglide"] + options, home: home)
    }

    private func issue(forKeyFile contents: String) throws -> String? {
        parse(["--provider", "openai", "--model", "gpt-test", "--key-file", try keyFile(contents)]).issue
    }

    func testEveryProviderName() throws {
        let messagesProvider = try XCTUnwrap(messages)
        let names: [String: Provider] = ["openai": .chat, "messages": messagesProvider, "gemini": .gemini,
                                         "custom": .custom, "tools": .tools]
        for (name, provider) in names {
            let settings = try XCTUnwrap(parse(["--provider", name, "--model", "test-model"]).model?.settings, name)
            XCTAssertEqual(settings.provider, provider, name)
            XCTAssertEqual(settings.endpoint, provider.endpoint, name)
            XCTAssertEqual(settings.model, "test-model", name)
            XCTAssertNotNil(settings.keyScope, name)
        }
        XCTAssertEqual(Set(LaunchModel.providers.map { $0.provider }), Set(Provider.allCases.filter { $0 != .demo }))
        XCTAssertEqual(LaunchModel.providers.map { $0.name }, ["openai", "tools", "messages", "gemini", "custom"])
        XCTAssertEqual(parse(["--provider", "OpenAI", "--model", "gpt-test"]).model?.settings.provider, .chat)
        XCTAssertEqual(parse(["--provider", "Anthropic", "--model", "test-model"]).model?.settings.provider, messagesProvider)
        XCTAssertNil(parse(["--provider", "anthropic", "--model", "test-model", "--effort", "low"]).issue)
        XCTAssertEqual(parse(["--provider", "anthropic", "--model", "test-model", "--effort", "none"]).issue,
                       "Use low, medium, high, xhigh or max after --effort.")
        for name in ["demo", "offline", "openai-compatible"] {
            XCTAssertEqual(parse(["--provider", name, "--model", "gpt-test"]).issue,
                           "Unknown provider. Use openai, tools, messages, gemini or custom.")
        }
        // Only the custom JSON provider runs without a model ID.
        XCTAssertEqual(parse(["--provider", "custom"]).model?.settings.model, "")
        for name in ["openai", "messages", "gemini", "tools"] {
            XCTAssertEqual(parse(["--provider", name]).issue, "Add --model with the model ID.", name)
        }
        // Each run gets its own key scope, so a launch model never shares a saved model's Keychain entry.
        XCTAssertNotEqual(parse(["--provider", "openai", "--model", "gpt-test"]).model?.settings.keyScope,
                          parse(["--provider", "openai", "--model", "gpt-test"]).model?.settings.keyScope)
    }

    func testEndpointDefaultsAndOverrides() throws {
        let gemini = try XCTUnwrap(parse(["--provider", "gemini", "--model", "geminitest"]).model?.settings)
        XCTAssertEqual(try gemini.url().absoluteString,
                       "https://generativelanguage.googleapis.com/v1beta/models/geminitest:generateContent")
        for endpoint in ["https://example.invalid/v1/chat/completions", "http://localhost:1234/v1/chat/completions",
                         "http://127.0.0.1:8080/v1/chat/completions"] {
            let settings = try XCTUnwrap(parse(["--provider", "openai", "--model", "gpt-test", "--endpoint", endpoint])
                .model?.settings, endpoint)
            XCTAssertEqual(settings.endpoint, endpoint)
        }
        XCTAssertEqual(parse(["--provider", "custom", "--endpoint", " https://example.invalid/step "]).model?.settings.endpoint,
                       "https://example.invalid/step")
        for endpoint in ["http://example.invalid/v1/chat/completions", "not a url", "ftp://example.invalid/step",
                         "https://user:secret@example.invalid/v1"] {
            XCTAssertEqual(parse(["--provider", "openai", "--model", "gpt-test", "--endpoint", endpoint]).issue,
                           "Use an HTTPS endpoint or HTTP on localhost.", endpoint)
        }
    }

    func testScreenAndActionsSwitches() throws {
        let plain = try XCTUnwrap(parse(["--provider", "openai", "--model", "gpt-test"]).model?.settings)
        XCTAssertEqual(plain.screenContext, false)
        XCTAssertFalse(plain.usesScreen)
        XCTAssertFalse(plain.allowActions)
        let screen = try XCTUnwrap(parse(["--provider", "openai", "--model", "gpt-test", "--screen"]).model?.settings)
        XCTAssertTrue(screen.usesScreen)
        XCTAssertFalse(screen.allowActions)
        let both = try XCTUnwrap(parse(["--provider", "messages", "--model", "test-model", "--actions", "--screen"])
            .model?.settings)
        XCTAssertTrue(both.usesScreen)
        XCTAssertTrue(both.allowActions)
        let blind = try XCTUnwrap(parse(["--provider", "openai", "--model", "gpt-test", "--actions"]).model?.settings)
        XCTAssertFalse(blind.usesScreen)
        XCTAssertTrue(blind.allowActions)
        XCTAssertEqual(parse(["--provider", "tools", "--model", "local", "--screen"]).issue,
                       "Mac tools do not use --screen or --actions.")
    }

    func testMissingAndInconsistentOptions() throws {
        for options in [[], ["--local"], ["--demo"], ["--voice-file", "/tmp/voice.wav", "--whisper"]] {
            guard case .notRequested = parse(options) else { return XCTFail("\(options)") }
        }
        let expected: [([String], String)] = [
            (["--model", "gpt-test"], "Add --provider to use --model."),
            (["--endpoint", "https://example.invalid/v1"], "Add --provider to use --endpoint."),
            (["--key-file", "/nonexistent/key"], "Add --provider to use --key-file."),
            (["--screen"], "Add --provider to use --screen."),
            (["--actions"], "Add --provider to use --actions."),
            (["--provider"], "Add a value after --provider."),
            (["--provider", "--model", "gpt-test"], "Add a value after --provider."),
            (["--provider", "openai", "--model"], "Add a value after --model."),
            (["--provider", "openai", "--model", " "], "Add a value after --model."),
            (["--provider", "openai", "--model", "gpt-test", "--key-file"], "Add a value after --key-file."),
            (["--provider", "openai", "--model", "gpt-test", "--endpoint", "--screen"], "Add a value after --endpoint."),
            (["--provider", "openai", "--provider", "gemini", "--model", "gpt-test"], "Use --provider only once."),
            (["--provider", "openai", "--model", "a", "--model", "b"], "Use --model only once."),
            (["--provider", "openai", "--model", "gpt-test", "--screen", "--screen"], "Use --screen only once."),
            (["--provider=openai", "--model", "gpt-test"], "Put a space between --provider and its value."),
            (["--provider", "openai", "--model", "gpt-test", "--key-file=/nonexistent/key"],
             "Put a space between --key-file and its value."),
            (["--local", "--provider", "openai", "--model", "gpt-test"], "Use either --local or --provider, not both.")
        ]
        for (options, message) in expected {
            XCTAssertEqual(parse(options).issue, message, "\(options)")
        }
        // A key typed in place of another value is never repeated.
        XCTAssertEqual(parse(["--provider", fakeKey]).issue, "Unknown provider. Use openai, tools, messages, gemini or custom.")
        XCTAssertEqual(parse(["--provider", "openai", "--model", "gpt-test", "--endpoint", fakeKey]).issue,
                       "Use an HTTPS endpoint or HTTP on localhost.")
        // The key file is read only once every other option is usable.
        let readable = try keyFile(fakeKey)
        XCTAssertEqual(parse(["--provider", "openai", "--key-file", readable]).issue, "Add --model with the model ID.")
    }

    func testKeyFileReading() throws {
        let trimmed = try keyFile("  \n\t" + fakeKey + " \r\n\n")
        let launch = try XCTUnwrap(parse(["--provider", "openai", "--model", "gpt-test", "--key-file", trimmed]).model)
        XCTAssertEqual(launch.key(for: launch.settings), fakeKey)
        XCTAssertNil(parse(["--provider", "openai", "--model", "gpt-test", "--key-file", trimmed]).warning)

        XCTAssertEqual(try issue(forKeyFile: ""), "The key file is empty.")
        XCTAssertEqual(try issue(forKeyFile: " \n\n\t "), "The key file is empty.")
        XCTAssertEqual(try issue(forKeyFile: String(repeating: "k", count: LaunchModel.keyFileLimit + 1)),
                       "The key file is larger than 4 KB. Put only the API key in it.")
        XCTAssertNil(try issue(forKeyFile: String(repeating: "k", count: LaunchModel.keyFileLimit)))
        for contents in ["test-key not-real", "test-key\nnot-real", "test-key\tnot-real", "test-key\u{7}not-real",
                         "test-key\u{0}", "test-key\u{00A0}not-real"] {
            XCTAssertEqual(try issue(forKeyFile: contents),
                           "The key file must hold only the API key, on one line without spaces.", contents.debugDescription)
        }
        let binary = try keyFile(Data([0x74, 0xC3, 0x28, 0x74]))
        XCTAssertEqual(parse(["--provider", "openai", "--model", "gpt-test", "--key-file", binary]).issue,
                       "The key file must hold only the API key, on one line without spaces.")

        let missing = try folder().appendingPathComponent("missing").path
        XCTAssertEqual(parse(["--provider", "openai", "--model", "gpt-test", "--key-file", missing]).issue,
                       "The key file was not found.")
        let directory = try folder().path
        XCTAssertEqual(parse(["--provider", "openai", "--model", "gpt-test", "--key-file", directory]).issue,
                       "The key file could not be read.")
        if getuid() != 0 {
            let locked = try keyFile(fakeKey, permissions: 0o000)
            XCTAssertEqual(parse(["--provider", "openai", "--model", "gpt-test", "--key-file", locked]).issue,
                           "The key file could not be read.")
        }
    }

    func testHomeFolderExpansion() throws {
        XCTAssertEqual(LaunchModel.expand("~", home: "/Home/tester"), "/Home/tester")
        XCTAssertEqual(LaunchModel.expand("~/keys/airglide", home: "/Home/tester"), "/Home/tester/keys/airglide")
        XCTAssertEqual(LaunchModel.expand("/keys/~/airglide", home: "/Home/tester"), "/keys/~/airglide")
        XCTAssertEqual(LaunchModel.expand("~other/key", home: "/Home/tester"), "~other/key")
        let home = try folder()
        try Data((fakeKey + "\n").utf8).write(to: home.appendingPathComponent("airglide-key"))
        try FileManager.default.setAttributes([.posixPermissions: 0o600],
                                              ofItemAtPath: home.appendingPathComponent("airglide-key").path)
        let launch = try XCTUnwrap(parse(["--provider", "messages", "--model", "test-model",
                                          "--key-file", "~/airglide-key"], home: home.path).model)
        XCTAssertEqual(launch.key(for: launch.settings), fakeKey)
    }

    func testPermissionsWarning() throws {
        let warning = "The key file can be read by other users. Restrict it to your account with chmod 600."
        let cases: [(Int, String?)] = [(0o600, nil), (0o400, nil), (0o640, warning), (0o604, warning), (0o644, warning)]
        for (permissions, expected) in cases {
            let path = try keyFile(fakeKey, permissions: permissions)
            let choice = parse(["--provider", "openai", "--model", "gpt-test", "--key-file", path])
            XCTAssertEqual(choice.model.flatMap { $0.key(for: $0.settings) }, fakeKey, String(permissions, radix: 8))
            XCTAssertEqual(choice.warning, expected, String(permissions, radix: 8))
        }
        // A link is judged by the file it points to.
        let target = try keyFile(fakeKey)
        let link = try folder().appendingPathComponent("link").path
        try FileManager.default.createSymbolicLink(atPath: link, withDestinationPath: target)
        let linked = parse(["--provider", "openai", "--model", "gpt-test", "--key-file", link])
        XCTAssertEqual(linked.model.flatMap { $0.key(for: $0.settings) }, fakeKey)
        XCTAssertNil(linked.warning)
    }

    func testKeyNeverAppearsInMessagesDescriptionsOrEncodings() throws {
        let path = try keyFile(fakeKey, permissions: 0o644)
        let choice = parse(["--provider", "openai", "--model", "gpt-test", "--key-file", path, "--screen", "--actions"])
        let launch = try XCTUnwrap(choice.model)
        let client = try Client(launch.settings, key: launch.key(for: launch.settings))
        var dumped = ""
        dump(launch, to: &dumped)
        dump(client, to: &dumped)
        var library = ModelLibrary()
        library.use(ModelProfile(settings: launch.settings))
        var texts: [String] = [String(describing: launch), String(reflecting: launch), "\(launch)",
                               String(describing: client), String(reflecting: client), dumped,
                               String(describing: choice), choice.warning ?? ""]
        texts.append(String(decoding: try JSONEncoder().encode(launch.settings), as: UTF8.self))
        texts.append(String(decoding: try JSONEncoder().encode(library), as: UTF8.self))
        texts += Mirror(reflecting: launch).children.map { String(describing: $0.value) }
        texts += Mirror(reflecting: client).children.map { String(describing: $0.value) }
        for text in texts {
            XCTAssertFalse(text.contains(fakeKey), text)
        }
        XCTAssertEqual(String(describing: launch), "LaunchModel(provider: OpenAI compatible, model: gpt-test, key: redacted)")
        XCTAssertFalse((launch as Any) is Encodable)
        XCTAssertFalse((client as Any) is Encodable)
        for contents in [fakeKey + " " + fakeKey, String(repeating: fakeKey, count: 300), fakeKey + "\n" + fakeKey] {
            let message = try XCTUnwrap(try issue(forKeyFile: contents))
            XCTAssertFalse(message.contains(fakeKey), message)
            XCTAssertFalse(message.contains("test-key"), message)
        }
    }

    func testRequestsCarryTheLaunchKeyOnlyForTheLaunchModel() throws {
        let path = try keyFile(fakeKey)
        let headers = [("openai", "Authorization", "Bearer " + fakeKey), ("messages", "x-api-key", fakeKey),
                       ("gemini", "x-goog-api-key", fakeKey), ("custom", "Authorization", "Bearer " + fakeKey)]
        for (name, header, value) in headers {
            let launch = try XCTUnwrap(parse(["--provider", name, "--model", "test-model", "--key-file", path]).model, name)
            let request = try Client(launch.settings, key: launch.key(for: launch.settings)).request(prompt: "Test", jpeg: Data())
            XCTAssertEqual(request.value(forHTTPHeaderField: header), value, name)
        }
        let launch = try XCTUnwrap(parse(["--provider", "openai", "--model", "gpt-test", "--key-file", path,
                                          "--screen", "--actions"]).model)
        // A step that runs without actions still belongs to the launch model.
        var textOnly = launch.settings
        textOnly.allowActions = false
        XCTAssertEqual(launch.key(for: textOnly), fakeKey)
        // A saved model with the same provider, endpoint and model keeps its own Keychain key.
        var saved = launch.settings
        saved.keyScope = UUID()
        XCTAssertNil(launch.key(for: saved))
        saved.keyScope = nil
        XCTAssertNil(launch.key(for: saved))
        var other = launch.settings
        other.endpoint = "https://example.invalid/v1/chat/completions"
        XCTAssertNil(launch.key(for: other))
        XCTAssertNil(launch.key(for: Settings()))
        // Without a key file the launch model sends no key and never reads the Keychain.
        let keyless = try XCTUnwrap(parse(["--provider", "openai", "--model", "gpt-test",
                                           "--endpoint", "http://localhost:1234/v1/chat/completions"]).model)
        XCTAssertEqual(keyless.key(for: keyless.settings), "")
        XCTAssertEqual(String(describing: keyless), "LaunchModel(provider: OpenAI compatible, model: gpt-test, key: none)")
        let request = try Client(keyless.settings, key: keyless.key(for: keyless.settings)).request(prompt: "Test", jpeg: Data())
        XCTAssertNil(request.value(forHTTPHeaderField: "Authorization"))
    }

    @MainActor
    func testEffortOption() throws {
        for level in ["none", "low", "medium", "high", "xhigh", "max"] {
            let launch = try XCTUnwrap(parse(["--provider", "openai", "--model", "gpt-test", "--effort", level]).model, level)
            XCTAssertEqual(launch.effort, level)
            XCTAssertEqual(launch.effort(for: launch.settings), level)
        }
        for level in ["low", "medium", "high", "xhigh", "max"] {
            XCTAssertEqual(parse(["--provider", "messages", "--model", "test-model", "--effort", level]).model?.effort, level)
        }
        XCTAssertEqual(parse(["--provider", "openai", "--model", "gpt-test", "--effort", "High"]).model?.effort, "high")
        let plain = try XCTUnwrap(parse(["--provider", "openai", "--model", "gpt-test"]).model)
        XCTAssertNil(plain.effort)
        XCTAssertNil(plain.effort(for: plain.settings))
        let expected: [([String], String)] = [
            (["--effort", "low"], "Add --provider to use --effort."),
            (["--provider", "openai", "--model", "gpt-test", "--effort"], "Add a value after --effort."),
            (["--provider", "openai", "--model", "gpt-test", "--effort", "low", "--effort", "high"], "Use --effort only once."),
            (["--provider", "openai", "--model", "gpt-test", "--effort=low"], "Put a space between --effort and its value."),
            (["--provider", "openai", "--model", "gpt-test", "--effort", "minimal"],
             "Use none, low, medium, high, xhigh or max after --effort."),
            (["--provider", "messages", "--model", "test-model", "--effort", "none"],
             "Use low, medium, high, xhigh or max after --effort."),
            (["--provider", "gemini", "--model", "gemini-test", "--effort", "low"],
             "Only the openai and messages providers take --effort."),
            (["--provider", "custom", "--effort", "low"], "Only the openai and messages providers take --effort."),
            (["--provider", "tools", "--model", "local", "--effort", "low"], "Only the openai and messages providers take --effort.")
        ]
        for (options, message) in expected {
            XCTAssertEqual(parse(options).issue, message, "\(options)")
        }
        // The effort belongs to this run only: it is not part of the settings a profile saves.
        let path = try keyFile(fakeKey)
        let launch = try XCTUnwrap(parse(["--provider", "openai", "--model", "gpt-test", "--effort", "low",
                                          "--key-file", path]).model)
        let encoded = String(decoding: try JSONEncoder().encode(launch.settings), as: UTF8.self)
        XCTAssertFalse(encoded.contains("effort"))
        let setup = ProfileSetupModel(library: ModelLibrary(), launchSettings: launch.settings, keyStore: RecordingKeyStore())
        XCTAssertFalse(String(decoding: try JSONEncoder().encode(setup.draft), as: UTF8.self).contains("effort"))
        var saved = launch.settings
        saved.keyScope = UUID()
        XCTAssertNil(launch.effort(for: saved))
    }

    func testEffortChangesRequestBodiesOnlyWhenSet() throws {
        func canonical(_ request: URLRequest) throws -> String {
            let object = try JSONSerialization.jsonObject(with: try XCTUnwrap(request.httpBody))
            return String(decoding: try JSONSerialization.data(withJSONObject: object, options: .sortedKeys), as: UTF8.self)
        }
        let text = #""messages":[{"content":[{"text":"Test","type":"text"}],"role":"user"}]"#
        let chat = Settings(provider: .chat, endpoint: Provider.chat.endpoint, model: "gpt-test")
        let plainChat = try Client(chat, key: "").request(prompt: "Test", jpeg: Data())
        XCTAssertEqual(try canonical(plainChat), "{" + text + #","model":"gpt-test"}"#)
        var tunedChat = try Client(chat, key: "")
        tunedChat.effort = "low"
        XCTAssertEqual(try canonical(tunedChat.request(prompt: "Test", jpeg: Data())),
                       "{" + text + #","model":"gpt-test","reasoning_effort":"low"}"#)

        let provider = try XCTUnwrap(messages)
        let api = Settings(provider: provider, endpoint: provider.endpoint, model: "test-model")
        let plainMessages = try Client(api, key: "").request(prompt: "Test", jpeg: Data())
        XCTAssertEqual(try canonical(plainMessages), #"{"max_tokens":1024,"# + text + #","model":"test-model"}"#)
        var tunedMessages = try Client(api, key: "")
        tunedMessages.effort = "xhigh"
        XCTAssertEqual(try canonical(tunedMessages.request(prompt: "Test", jpeg: Data())),
                       #"{"max_tokens":1024,"# + text + #","model":"test-model","output_config":{"effort":"xhigh"}}"#)

        // Other providers never send it, even if a client carries one.
        let gemini = Settings(provider: .gemini, endpoint: Provider.gemini.endpoint, model: "gemini-test")
        var tunedGemini = try Client(gemini, key: "")
        tunedGemini.effort = "low"
        XCTAssertEqual(try canonical(tunedGemini.request(prompt: "Test", jpeg: Data())),
                       try canonical(Client(gemini, key: "").request(prompt: "Test", jpeg: Data())))
    }

    func testBadRequestMessageDoesNotBlameTheKey() throws {
        func message(status: Int, body: String) throws -> String? {
            let response = try XCTUnwrap(HTTPURLResponse(url: try XCTUnwrap(URL(string: "https://example.invalid")),
                                                         statusCode: status, httpVersion: nil, headerFields: [:]))
            let outcome = ProviderLimitParser.classify(response: response, data: Data(body.utf8), provider: .chat)
            return ProviderLimitParser.userIssue(from: outcome)?.localizedDescription
        }
        XCTAssertEqual(try message(status: 400, body: ""), "OpenAI compatible returned HTTP 400. Check endpoint and model.")
        let unknown = #"{"error":{"message":"Unrecognized request argument supplied: reasoning_effort","type":"invalid_request_error"}}"#
        XCTAssertEqual(try message(status: 400, body: unknown),
                       "OpenAI compatible returned HTTP 400: Unrecognized request argument supplied: reasoning_effort")
        XCTAssertEqual(try message(status: 404, body: ""), "OpenAI compatible returned HTTP 404. Check endpoint, model and key.")
    }

    @MainActor
    func testSessionKeepsTheLaunchKeyOnlyWhileTheLaunchModelIsActive() throws {
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)))
        defer { session.stop() }
        let path = try keyFile(fakeKey)
        XCTAssertNil(session.applyLaunchOptions(["Airglide", "--provider", "messages", "--model", "test-model",
                                                 "--key-file", path, "--screen", "--actions"]))
        let launch = try XCTUnwrap(session.launchModel)
        XCTAssertEqual(session.launchSettings, launch.settings)
        XCTAssertEqual(session.settings.provider, messages)
        XCTAssertTrue(session.settings.usesScreen)
        XCTAssertTrue(session.settings.allowActions)
        XCTAssertEqual(session.modelTitle, "test-model")
        XCTAssertEqual(session.launchModel?.key(for: session.settings), fakeKey)
        if let active = session.models.active {
            XCTAssertNil(session.launchModel?.key(for: active.settings))
        }

        // Choosing a model in Manage Models or the menu drops the key with the launch settings.
        session.applyModels(session.models)
        XCTAssertNil(session.launchSettings)
        XCTAssertNil(session.launchModel)

        session.useLaunchModel(launch)
        XCTAssertEqual(session.launchModel?.key(for: session.settings), fakeKey)
        session.launchSettings = Settings()
        XCTAssertNil(session.launchModel)

        // Rejected options start with no launch model at all, not even the one --local chose.
        session.launchSettings = Settings(provider: .tools, endpoint: Provider.tools.endpoint, model: "local")
        let missing = try folder().appendingPathComponent("missing").path
        XCTAssertEqual(session.applyLaunchOptions(["Airglide", "--local", "--provider", "openai", "--model", "gpt-test"]),
                       "Use either --local or --provider, not both.")
        XCTAssertNil(session.launchSettings)
        session.useLaunchModel(launch)
        XCTAssertEqual(session.applyLaunchOptions(["Airglide", "--provider", "openai", "--model", "gpt-test",
                                                   "--key-file", missing]), "The key file was not found.")
        XCTAssertNil(session.launchSettings)
        XCTAssertNil(session.launchModel)
        XCTAssertEqual(session.settings, session.models.active?.settings ?? Settings())
        // Without launch model options nothing changes.
        session.useLaunchModel(launch)
        XCTAssertNil(session.applyLaunchOptions(["Airglide"]))
        XCTAssertEqual(session.launchModel?.key(for: session.settings), fakeKey)
    }

    @MainActor
    func testManageModelsShowsTheLaunchModelWithoutItsKey() throws {
        let path = try keyFile(fakeKey)
        let launch = try XCTUnwrap(parse(["--provider", "openai", "--model", "gpt-test", "--key-file", path,
                                          "--screen"]).model)
        let suite = "airglide.launch.test.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let store = RecordingKeyStore()
        let setup = ProfileSetupModel(library: ModelLibrary(), launchSettings: launch.settings,
                                      keyStore: store, defaults: defaults)
        XCTAssertEqual(setup.draft.settings.provider, .chat)
        XCTAssertEqual(setup.draft.settings.model, "gpt-test")
        XCTAssertTrue(setup.draft.settings.usesScreen)
        XCTAssertFalse(setup.draft.settings.allowActions)
        XCTAssertNotEqual(setup.draft.settings.keyScope, launch.settings.keyScope)
        XCTAssertEqual(setup.key, "")
        XCTAssertEqual(try setup.resolveEffectiveKey(), "")
        XCTAssertFalse(setup.keyStatusLabel.contains(fakeKey))
        let saved = try setup.save()
        XCTAssertEqual(saved.active?.settings.model, "gpt-test")
        XCTAssertTrue(store.entries.isEmpty)
        let stored = try XCTUnwrap(defaults.data(forKey: "models"))
        XCTAssertFalse(String(decoding: stored, as: UTF8.self).contains(fakeKey))
    }
}
