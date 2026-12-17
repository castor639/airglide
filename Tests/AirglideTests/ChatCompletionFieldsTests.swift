import XCTest
@testable import Airglide

/// OpenAI's answers to a Mac tools request body, as current models send them.
private let tokensRefusal = #"{"error":{"message":"Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.","type":"invalid_request_error","param":"max_tokens","code":"unsupported_parameter"}}"#
private let temperatureRefusal = #"{"error":{"message":"Unsupported value: 'temperature' does not support 0 with this model. Only the default (1) value is supported.","type":"invalid_request_error","param":"temperature","code":"unsupported_value"}}"#
private let unknownModel = #"{"error":{"message":"The model 'fixture' does not exist or you do not have access to it.","type":"invalid_request_error","param":"model","code":"model_not_found"}}"#
private let done = #"{"choices":[{"finish_reason":"stop","message":{"content":"{\"action\":\"done\",\"message\":\"ok\"}"}}]}"#
private let cutOff = #"{"choices":[{"finish_reason":"length","message":{"content":"{\"action\":\"do"}}]}"#

final class ChatCompletionFieldsTests: XCTestCase {
    override func tearDown() {
        ToolsFixture.reset([])
        super.tearDown()
    }

    private func client(_ provider: Provider = .tools, endpoint: String = "https://models.example.invalid/v1/chat/completions",
                        model: String = "fixture-\(UUID().uuidString)") throws -> Client {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [ToolsFixture.self]
        let session = URLSession(configuration: config, delegate: RedirectPolicy(), delegateQueue: nil)
        return try Client(Settings(provider: provider, endpoint: endpoint, model: model), key: "", session: session)
    }

    private func ask(_ client: Client) async throws -> String? {
        try await client.next(prompt: "Hello", jpeg: Data(), previous: [], history: []).message
    }

    private func failure(_ client: Client) async -> String? {
        do {
            _ = try await ask(client)
            return nil
        } catch {
            return error.localizedDescription
        }
    }

    func testRefusedTokenLimitIsSentAgainOnceAndRemembered() async throws {
        let model = "fixture-\(UUID().uuidString)"
        let tools = try client(model: model)
        ToolsFixture.reset([(400, tokensRefusal), (200, done)])
        let answer = try await ask(tools)
        XCTAssertEqual(answer, "ok")
        var bodies = ToolsFixture.bodies
        XCTAssertEqual(bodies.count, 2)
        XCTAssertEqual(bodies.first?["max_tokens"] as? Int, 640)
        XCTAssertEqual(bodies.first?["temperature"] as? Int, 0)
        XCTAssertNil(bodies.last?["max_tokens"])
        XCTAssertEqual(bodies.last?["max_completion_tokens"] as? Int, ChatCompletionFields.completionTokens)
        XCTAssertEqual(bodies.last?["temperature"] as? Int, 0)

        // Later requests to the same endpoint and model go out adjusted at once, from any client.
        ToolsFixture.reset([(200, done)])
        let again = try await ask(client(model: model))
        XCTAssertEqual(again, "ok")
        bodies = ToolsFixture.bodies
        XCTAssertEqual(bodies.count, 1)
        XCTAssertNil(bodies.first?["max_tokens"])
        XCTAssertEqual(bodies.first?["max_completion_tokens"] as? Int, ChatCompletionFields.completionTokens)

        // Another model on the same endpoint starts as before.
        ToolsFixture.reset([(200, done)])
        let other = try await ask(client(model: model + "-other"))
        XCTAssertEqual(other, "ok")
        XCTAssertEqual(ToolsFixture.bodies.first?["max_tokens"] as? Int, 640)
    }

    func testTemperatureAndTokenLimitAreEachDroppedOnce() async throws {
        ToolsFixture.reset([(400, tokensRefusal), (400, temperatureRefusal), (200, done)])
        let answer = try await ask(client())
        XCTAssertEqual(answer, "ok")
        let bodies = ToolsFixture.bodies
        XCTAssertEqual(bodies.count, 3)
        XCTAssertNil(bodies.last?["max_tokens"])
        XCTAssertNil(bodies.last?["temperature"])
        XCTAssertEqual(bodies.last?["max_completion_tokens"] as? Int, ChatCompletionFields.completionTokens)
        XCTAssertEqual((bodies.last?["response_format"] as? [String: String])?["type"], "json_object")

        // The same refusal after its field is gone is not followed again.
        ToolsFixture.reset([(400, tokensRefusal), (400, tokensRefusal), (200, done)])
        let message = try await failure(client())
        XCTAssertEqual(ToolsFixture.bodies.count, 2)
        XCTAssertEqual(message, "Mac tools · Chat Completions returned HTTP 400: Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.")
    }

    func testOtherBadRequestsAreNotSentAgain() async throws {
        for body in [unknownModel, "", #"{"error":{"message":"Invalid 'messages': empty array.","param":"messages"}}"#] {
            ToolsFixture.reset([(400, body), (200, done)])
            let message = try await failure(client())
            XCTAssertNotNil(message, body)
            XCTAssertEqual(ToolsFixture.bodies.count, 1, body)
        }
        for status in [401, 404, 422, 500] {
            ToolsFixture.reset([(status, tokensRefusal), (200, done)])
            _ = try await failure(client())
            XCTAssertEqual(ToolsFixture.bodies.count, 1, "\(status)")
        }
        // OpenAI compatible requests never send these fields, so they are never adjusted.
        ToolsFixture.reset([(400, tokensRefusal), (200, done)])
        _ = try await failure(client(.chat))
        XCTAssertEqual(ToolsFixture.bodies.count, 1)
        XCTAssertNil(ToolsFixture.bodies.first?["max_tokens"])
        XCTAssertNil(ToolsFixture.bodies.first?["temperature"])
    }

    func testLocalEndpointsKeepTokenLimitAndTemperature() async throws {
        for endpoint in [Provider.tools.endpoint, "http://localhost:1234/v1/chat/completions"] {
            ToolsFixture.reset([(200, done)])
            let answer = try await ask(client(endpoint: endpoint))
            XCTAssertEqual(answer, "ok")
            let body = try XCTUnwrap(ToolsFixture.bodies.first)
            XCTAssertEqual(body["max_tokens"] as? Int, 640, endpoint)
            XCTAssertEqual(body["temperature"] as? Int, 0, endpoint)
            XCTAssertNil(body["max_completion_tokens"], endpoint)
        }
    }

    func testOpenAIHostStartsAdjusted() async throws {
        let settings = Settings(provider: .tools, endpoint: "https://api.openai.com/v1/chat/completions", model: "gpt-test")
        let request = try Client(settings, key: "").request(prompt: "Test", jpeg: Data())
        let body = try XCTUnwrap(JSONSerialization.jsonObject(with: try XCTUnwrap(request.httpBody)) as? [String: Any])
        XCTAssertEqual(Set(body.keys), ["model", "messages", "response_format", "max_completion_tokens"])
        XCTAssertEqual(body["max_completion_tokens"] as? Int, ChatCompletionFields.completionTokens)

        ToolsFixture.reset([(200, done)])
        let answer = try await ask(client(endpoint: "https://api.openai.com/v1/chat/completions"))
        XCTAssertEqual(answer, "ok")
        XCTAssertEqual(ToolsFixture.bodies.count, 1)
        XCTAssertNil(ToolsFixture.bodies.first?["max_tokens"])
        XCTAssertNil(ToolsFixture.bodies.first?["temperature"])
    }

    func testReplyCutOffAtTheLimitGetsAPlainMessage() async throws {
        ToolsFixture.reset([(200, cutOff)])
        let message = try await failure(client(endpoint: "https://api.openai.com/v1/chat/completions"))
        XCTAssertEqual(message, "The model’s reply was cut off at its length limit. Try again or choose another model.")
        XCTAssertEqual(ToolsFixture.bodies.count, 1)
    }

    func testConnectionCheckAdjustsTheSameWay() async throws {
        ToolsFixture.reset([(400, tokensRefusal), (200, done)])
        let result = try await client().probe()
        XCTAssertEqual(result.status, .verified)
        XCTAssertEqual(ToolsFixture.bodies.count, 2)
        XCTAssertEqual(ToolsFixture.bodies.last?["max_completion_tokens"] as? Int, ChatCompletionFields.completionTokens)
    }
}

/// Answers requests in order and keeps each request body.
private final class ToolsFixture: URLProtocol {
    private static let lock = NSLock()
    private static var answers: [(Int, Data)] = []
    private static var recorded: [[String: Any]] = []

    static func reset(_ next: [(Int, String)]) {
        lock.withLock {
            answers = next.map { ($0.0, Data($0.1.utf8)) }
            recorded = []
        }
    }

    static var bodies: [[String: Any]] { lock.withLock { recorded } }

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        let body = Self.body(of: request)
        let (status, data) = Self.lock.withLock { () -> (Int, Data) in
            Self.recorded.append(body)
            return Self.answers.isEmpty ? (500, Data()) : Self.answers.removeFirst()
        }
        guard let url = request.url,
              let response = HTTPURLResponse(url: url, statusCode: status, httpVersion: nil, headerFields: nil) else { return }
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: data)
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}

    private static func body(of request: URLRequest) -> [String: Any] {
        var data = request.httpBody ?? Data()
        if data.isEmpty, let stream = request.httpBodyStream {
            stream.open()
            defer { stream.close() }
            var buffer = [UInt8](repeating: 0, count: 4096)
            while true {
                let count = stream.read(&buffer, maxLength: buffer.count)
                if count <= 0 { break }
                data.append(buffer, count: count)
            }
        }
        return (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] ?? [:]
    }
}
