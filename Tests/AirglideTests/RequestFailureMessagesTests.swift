import XCTest
@testable import Airglide

final class RequestFailureMessagesTests: XCTestCase {
    private let timeoutMessage = "OpenAI compatible took longer than a minute to answer. Try a faster model, or try again once a local model has loaded."

    private func failure(_ code: URLError.Code) -> TransportFailure? {
        guard case .transportFailure(let failure) = ProviderLimitParser.classify(error: URLError(code), provider: .chat) else {
            return nil
        }
        return failure
    }

    func testTimeoutSaysTheModelTookTooLong() throws {
        let timeout = try XCTUnwrap(failure(.timedOut))
        XCTAssertEqual(timeout.kind, .timeout)
        XCTAssertTrue(timeout.retryable)
        XCTAssertEqual(timeout.message, timeoutMessage)
        XCTAssertEqual(ProviderLimitParser.userIssue(from: .transportFailure(timeout))?.localizedDescription, timeoutMessage)
        // The message names the limit every model request waits for an answer.
        for provider in [Provider.chat, .tools, .gemini, .custom] {
            let settings = Settings(provider: provider, endpoint: provider.endpoint, model: "test-model")
            XCTAssertEqual(try Client(settings, key: "").request(prompt: "Test", jpeg: Data()).timeoutInterval, 60)
        }
    }

    func testTimedOutRequestShowsTheTimeoutMessage() async throws {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [TimingOut.self]
        let session = URLSession(configuration: config, delegate: RedirectPolicy(), delegateQueue: nil)
        let settings = Settings(provider: .chat, endpoint: Provider.chat.endpoint, model: "test-model")
        do {
            _ = try await Client(settings, key: "", session: session).next(prompt: "Hello", jpeg: Data(), previous: [], history: [])
            XCTFail("A timed out request returned")
        } catch {
            XCTAssertEqual(error.localizedDescription, timeoutMessage)
        }
    }

    func testConnectionFailuresKeepTheirOwnWording() {
        let host = "Could not reach OpenAI compatible. Check the endpoint URL."
        let refused = "Could not reach OpenAI compatible. Check that its server is running and the endpoint URL is right."
        let secure = "Could not reach OpenAI compatible securely. Check the endpoint URL."
        let offline = "No network connection while contacting OpenAI compatible."
        let cases: [(URLError.Code, TransportFailure.Kind, String)] = [
            (.cannotFindHost, .tlsOrHost, host),
            (.dnsLookupFailed, .tlsOrHost, host),
            (.cannotConnectToHost, .tlsOrHost, refused),
            (.secureConnectionFailed, .tlsOrHost, secure),
            (.serverCertificateUntrusted, .tlsOrHost, secure),
            (.serverCertificateHasBadDate, .tlsOrHost, secure),
            (.serverCertificateNotYetValid, .tlsOrHost, secure),
            (.notConnectedToInternet, .offline, offline),
            (.networkConnectionLost, .offline, offline),
            (.dataNotAllowed, .offline, offline),
            (.cancelled, .cancelled, "Request cancelled.")
        ]
        for (code, kind, message) in cases {
            let result = failure(code)
            XCTAssertEqual(result?.kind, kind, "\(code.rawValue)")
            XCTAssertEqual(result?.message, message, "\(code.rawValue)")
        }
    }
}

/// Fails every request the way URLSession reports a request that waited too long.
private final class TimingOut: URLProtocol {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() { client?.urlProtocol(self, didFailWithError: URLError(.timedOut)) }
    override func stopLoading() {}
}
