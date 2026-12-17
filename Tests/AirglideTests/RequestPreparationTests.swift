import Foundation
import Network
import XCTest
@testable import Airglide

private let firstKey = "fixture-key-one"
private let secondKey = "fixture-key-two"

/// A key store that counts how often it is asked, the way the Keychain would be.
private final class CountingKeyStore: KeyStore, @unchecked Sendable {
    private let lock = NSLock()
    private var saved: [String: String]
    private var asked = 0

    init(_ saved: [String: String] = [:]) {
        self.saved = saved
    }

    var reads: Int { lock.withLock { asked } }

    func read(account: String) throws -> String {
        lock.withLock {
            asked += 1
            return saved[account] ?? ""
        }
    }

    func write(_ key: String, account: String) throws {
        lock.withLock { saved[account] = key.isEmpty ? nil : key }
    }
}

/// A clock the test moves by hand.
private final class HandClock: @unchecked Sendable {
    private let lock = NSLock()
    private var now = ContinuousClock.now

    func read() -> ContinuousClock.Instant { lock.withLock { now } }
    func advance(_ duration: Duration) { lock.withLock { now += duration } }
}

private final class SentRequests: @unchecked Sendable {
    private let lock = NSLock()
    private var items: [URLRequest] = []

    var all: [URLRequest] { lock.withLock { items } }
    func add(_ request: URLRequest) { lock.withLock { items.append(request) } }
}

final class RequestPreparationTests: XCTestCase {
    private let remote = Settings(provider: .chat, endpoint: "https://fixture.invalid/v1/chat/completions", model: "fixture-model",
                                  keyScope: UUID())

    private func authorization(_ client: Client) throws -> String? {
        try client.request(prompt: "Hello", jpeg: Data()).value(forHTTPHeaderField: "Authorization")
    }

    // MARK: The key is read once

    func testAModelKeyIsReadFromTheStoreOnceAcrossRequests() throws {
        let account = try remote.account()
        let store = CountingKeyStore([account: firstKey])
        let memory = KeyMemory(store: store)
        for _ in 0..<3 {
            XCTAssertEqual(try authorization(Client(remote, keys: memory)), "Bearer " + firstKey)
        }
        XCTAssertEqual(store.reads, 1)
        // A model with no saved key is not asked about again either.
        let local = Settings(provider: .tools, endpoint: Provider.tools.endpoint, model: "local", keyScope: UUID())
        for _ in 0..<3 {
            XCTAssertNil(try authorization(Client(local, keys: memory)))
        }
        XCTAssertEqual(store.reads, 2)
    }

    func testSavingOrRemovingAKeyReadsItAgain() throws {
        let account = try remote.account()
        let store = CountingKeyStore([account: firstKey])
        let memory = KeyMemory(store: store)
        XCTAssertEqual(try authorization(Client(remote, keys: memory)), "Bearer " + firstKey)
        try memory.write(secondKey, account: account)
        XCTAssertEqual(try authorization(Client(remote, keys: memory)), "Bearer " + secondKey)
        try memory.write("", account: account)
        XCTAssertNil(try authorization(Client(remote, keys: memory)))
        XCTAssertEqual(store.reads, 3)
        try store.write(firstKey, account: account)
        memory.forget(account: account)
        XCTAssertEqual(try authorization(Client(remote, keys: memory)), "Bearer " + firstKey)
        try store.write(secondKey, account: account)
        memory.forgetAll()
        XCTAssertEqual(try authorization(Client(remote, keys: memory)), "Bearer " + secondKey)
        XCTAssertEqual(store.reads, 5)
    }

    @MainActor
    func testManageModelsChangesReachTheNextRequest() throws {
        let suite = "airglide.keys.test.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        var library = ModelLibrary()
        library.use(ModelProfile(settings: remote))
        let profile = try XCTUnwrap(library.active)
        let account = try profile.settings.account()
        let store = CountingKeyStore([account: firstKey])
        let memory = KeyMemory(store: store)
        XCTAssertEqual(try authorization(Client(profile.settings, keys: memory)), "Bearer " + firstKey)

        // A new key saved for the profile.
        let setup = ProfileSetupModel(library: library, keyStore: memory, defaults: defaults)
        setup.key = secondKey
        library = try setup.save()
        XCTAssertEqual(try authorization(Client(profile.settings, keys: memory)), "Bearer " + secondKey)

        // The saved key removed.
        setup.selectProfile(profile)
        setup.remove = true
        library = try setup.save()
        XCTAssertNil(try authorization(Client(profile.settings, keys: memory)))

        // The profile moved to another endpoint: the old account's key goes with it.
        try memory.write(firstKey, account: account)
        _ = try Client(profile.settings, keys: memory)
        setup.selectProfile(profile)
        setup.draft.settings.endpoint = "https://other.invalid/v1/chat/completions"
        setup.key = secondKey
        library = try setup.save()
        XCTAssertNil(try authorization(Client(profile.settings, keys: memory)))
        let moved = try XCTUnwrap(library.active)
        XCTAssertEqual(try authorization(Client(moved.settings, keys: memory)), "Bearer " + secondKey)

        // The profile deleted.
        setup.selectProfile(moved)
        _ = try setup.delete()
        XCTAssertNil(try authorization(Client(moved.settings, keys: memory)))
    }

    func testTheAppsKeychainWritesAndModelChangesEmptyTheSharedMemory() throws {
        // An account no test or person uses: reading it finds nothing, and removing it changes nothing.
        let account = "Airglide tests " + UUID().uuidString
        guard (try? KeyMemory.shared.read(account: account)) != nil else {
            throw XCTSkip("The Keychain cannot be read here.")
        }
        XCTAssertTrue(KeyMemory.shared.holds(account: account))
        try? Vault.write("", account: account)
        XCTAssertFalse(KeyMemory.shared.holds(account: account))

        _ = try KeyMemory.shared.read(account: account)
        XCTAssertTrue(KeyMemory.shared.holds(account: account))
        let suite = "airglide.keys.models.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        try ModelLibrary().save(to: defaults)
        XCTAssertFalse(KeyMemory.shared.holds(account: account))
    }

    func testTheSpokenReplyKeyIsReadOnceAndAgainAfterAChange() async throws {
        let store = CountingKeyStore([VoiceSettings.account: firstKey])
        let memory = KeyMemory(store: store)
        _ = try await ElevenLabs.load(keys: memory)
        _ = try await ElevenLabs.load(keys: memory)
        XCTAssertEqual(store.reads, 1)
        try memory.write("", account: VoiceSettings.account)
        do {
            _ = try await ElevenLabs.load(keys: memory)
            XCTFail("A removed key was still used")
        } catch {
            XCTAssertEqual(error.localizedDescription, "Enter your ElevenLabs API key in Voice settings.")
        }
        XCTAssertEqual(store.reads, 2)
    }

    func testKeysInMemoryNeverShowInDescriptions() throws {
        let account = try remote.account()
        let memory = KeyMemory(store: CountingKeyStore([account: firstKey]))
        _ = try memory.read(account: account)
        var dumped = ""
        dump(memory, to: &dumped)
        for text in [String(describing: memory), String(reflecting: memory), dumped] {
            XCTAssertFalse(text.contains(firstKey), text)
        }
    }

    // MARK: The connection is opened early

    func testTheWarmUpCarriesNoKeyNoBodyAndNothingOfTheRequest() throws {
        var custom = Settings(provider: .custom, endpoint: "https://models.fixture.invalid:8443/step?token=secret", keyScope: UUID())
        custom.authHeader = "X-Api-Key"
        let models = [
            remote,
            Settings(provider: .anthropic, endpoint: Provider.anthropic.endpoint, model: "fixture-model"),
            Settings(provider: .gemini, endpoint: Provider.gemini.endpoint + "?key=secret", model: "fixture-model"),
            custom
        ]
        for settings in models {
            let request = try XCTUnwrap(ConnectionWarmUp.request(for: settings), settings.provider.rawValue)
            let endpoint = try settings.validatedEndpointURL()
            XCTAssertEqual(request.httpMethod, "HEAD")
            XCTAssertEqual(request.url?.host, endpoint.host)
            XCTAssertEqual(request.url?.port, endpoint.port)
            XCTAssertEqual(request.url?.path, "/")
            XCTAssertNil(request.url?.query)
            XCTAssertNil(request.httpBody)
            XCTAssertNil(request.httpBodyStream)
            XCTAssertEqual(request.allHTTPHeaderFields ?? [:], [:])
            for header in ["Authorization", "x-api-key", "x-goog-api-key", "X-Api-Key", "anthropic-version"] {
                XCTAssertNil(request.value(forHTTPHeaderField: header), header)
            }
            XCTAssertFalse(request.httpShouldHandleCookies)
            XCTAssertFalse(request.url?.absoluteString.contains("secret") ?? true)
            XCTAssertFalse(request.url?.absoluteString.contains("fixture-model") ?? true)
        }
    }

    func testNoWarmUpForLocalModelsOrTheOfflinePreview() {
        let local = [
            Settings(),
            Settings(provider: .tools, endpoint: Provider.tools.endpoint, model: "local"),
            Settings(provider: .custom, endpoint: Provider.custom.endpoint),
            Settings(provider: .chat, endpoint: "https://localhost:8443/v1/chat/completions", model: "local"),
            Settings(provider: .chat, endpoint: "http://[::1]:8080/v1/chat/completions", model: "local"),
            Settings(provider: .chat, endpoint: "not a url", model: "local")
        ]
        let sent = SentRequests()
        let warmUps = ConnectionWarmUp(enabled: true) { sent.add($0) }
        for settings in local {
            XCTAssertNil(ConnectionWarmUp.request(for: settings), settings.endpoint)
            XCTAssertFalse(warmUps.warm(settings), settings.endpoint)
        }
        XCTAssertTrue(sent.all.isEmpty)
    }

    func testNoWarmUpIsSentWithoutTheLaunchOption() {
        XCTAssertFalse(ConnectionWarmUp.enabledAtLaunch)
        let sent = SentRequests()
        let warmUps = ConnectionWarmUp { sent.add($0) }
        XCTAssertFalse(warmUps.warm(remote))
        XCTAssertFalse(ConnectionWarmUp(enabled: false) { sent.add($0) }.warm(remote))
        XCTAssertTrue(sent.all.isEmpty)
        XCTAssertTrue(ConnectionWarmUp(enabled: true) { sent.add($0) }.warm(remote))
        XCTAssertEqual(sent.all.count, 1)
    }

    func testAtMostOneWarmUpPerIdleWindow() {
        let clock = HandClock()
        let sent = SentRequests()
        let warmUps = ConnectionWarmUp(enabled: true, clock: { clock.read() }) { sent.add($0) }
        XCTAssertTrue(warmUps.warm(remote))
        XCTAssertFalse(warmUps.warm(remote))
        clock.advance(ConnectionWarmUp.idle - .seconds(1))
        XCTAssertFalse(warmUps.warm(remote))
        clock.advance(.seconds(1))
        XCTAssertTrue(warmUps.warm(remote))
        XCTAssertEqual(sent.all.count, 2)

        // A model request keeps its host warm, so the words after it open nothing.
        clock.advance(ConnectionWarmUp.idle)
        warmUps.used(URL(string: remote.endpoint))
        clock.advance(.seconds(10))
        XCTAssertFalse(warmUps.warm(remote))

        // Each host has its own window.
        let other = Settings(provider: .anthropic, endpoint: Provider.anthropic.endpoint, model: "fixture-model")
        XCTAssertTrue(warmUps.warm(other))
        XCTAssertEqual(sent.all.map { $0.url?.host }, ["fixture.invalid", "fixture.invalid", "api.anthropic.com"])
    }

    func testTheNextRequestReusesTheWarmedConnection() async throws {
        let server = KeepAliveServer()
        let port = try await server.start()
        defer { server.stop() }
        let session = URLSession(configuration: .ephemeral)
        defer { session.invalidateAndCancel() }

        // The warm-up as it is built for a model on the internet, sent here instead.
        var warmUp = try XCTUnwrap(ConnectionWarmUp.request(for: remote))
        warmUp.url = URL(string: "http://127.0.0.1:\(port)/")
        _ = try await session.data(for: warmUp)

        let local = Settings(provider: .chat, endpoint: "http://127.0.0.1:\(port)/v1/chat/completions", model: "fixture-model")
        let client = try Client(local, key: firstKey, session: session)
        let step = try await client.nextOnce(prompt: "Hello", jpeg: Data(), previous: [], history: [], strict: false)
        XCTAssertEqual(step, Action(action: .done, message: "ok"))

        let heads = server.heads
        XCTAssertEqual(heads.count, 2)
        XCTAssertTrue(heads.first?.hasPrefix("HEAD / HTTP/1.1") ?? false, heads.first ?? "")
        XCTAssertFalse(heads.first?.lowercased().contains("authorization") ?? true)
        XCTAssertTrue(heads.last?.hasPrefix("POST /v1/chat/completions HTTP/1.1") ?? false, heads.last ?? "")
        XCTAssertEqual(server.connections, 1)
    }
}

/// A small HTTP/1.1 server on 127.0.0.1 that keeps each connection open between requests,
/// counts the connections it accepts and keeps the head of every request.
private final class KeepAliveServer: @unchecked Sendable {
    private let listener: NWListener
    private let queue = DispatchQueue(label: "airglide.tests.keepalive")
    private let lock = NSLock()
    private var accepted = 0
    private var received: [String] = []

    init() {
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: .any)
        listener = try! NWListener(using: parameters)
    }

    var connections: Int { lock.withLock { accepted } }
    var heads: [String] { lock.withLock { received } }

    private final class Once: @unchecked Sendable {
        private let lock = NSLock()
        private var done = false
        func claim() -> Bool {
            lock.withLock {
                defer { done = true }
                return !done
            }
        }
    }

    func start() async throws -> UInt16 {
        let once = Once()
        return try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<UInt16, Error>) in
            listener.stateUpdateHandler = { [listener] state in
                switch state {
                case .ready: if once.claim() { continuation.resume(returning: listener.port?.rawValue ?? 0) }
                case .failed(let error): if once.claim() { continuation.resume(throwing: error) }
                case .cancelled: if once.claim() { continuation.resume(throwing: CancellationError()) }
                default: break
                }
            }
            listener.newConnectionHandler = { [weak self] connection in
                guard let self else { return }
                self.lock.withLock { self.accepted += 1 }
                connection.start(queue: self.queue)
                self.receive(connection, buffer: Data())
            }
            listener.start(queue: queue)
        }
    }

    func stop() {
        listener.cancel()
    }

    private func receive(_ connection: NWConnection, buffer: Data) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 1 << 20) { [weak self] data, _, complete, error in
            guard let self else { connection.cancel(); return }
            var buffer = buffer
            if let data { buffer.append(data) }
            if let request = Self.request(in: buffer) {
                let head = request.head
                self.lock.withLock { self.received.append(head) }
                let body = head.hasPrefix("HEAD ") ? Data() : Data(#"{"choices":[{"finish_reason":"stop","message":{"content":"{\"action\":\"done\",\"message\":\"ok\"}"}}]}"#.utf8)
                var reply = Data("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: \(body.count)\r\n\r\n".utf8)
                if !head.hasPrefix("HEAD ") { reply.append(body) }
                connection.send(content: reply, completion: .contentProcessed { _ in })
                self.receive(connection, buffer: Data(buffer.dropFirst(request.used)))
            } else if complete || error != nil {
                connection.cancel()
            } else {
                self.receive(connection, buffer: buffer)
            }
        }
    }

    /// The head of the first whole request in the buffer, and how many bytes the request takes with its body.
    private static func request(in data: Data) -> (head: String, used: Int)? {
        let bytes = [UInt8](data)
        let separator: [UInt8] = [13, 10, 13, 10]
        guard bytes.count >= 4, let end = (0...(bytes.count - 4)).first(where: { Array(bytes[$0..<$0 + 4]) == separator })
        else { return nil }
        let head = String(decoding: bytes[0..<end], as: UTF8.self)
        let length = head.components(separatedBy: "\r\n").compactMap { line -> Int? in
            let parts = line.split(separator: ":", maxSplits: 1)
            guard parts.count == 2, parts[0].trimmingCharacters(in: .whitespaces).lowercased() == "content-length" else { return nil }
            return Int(parts[1].trimmingCharacters(in: .whitespaces))
        }.first ?? 0
        guard bytes.count - end - 4 >= length else { return nil }
        return (head, end + 4 + length)
    }
}
