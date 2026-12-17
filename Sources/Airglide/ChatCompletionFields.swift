import Foundation

/// Changes to the Mac tools request body for servers that turn down some of its fields.
struct ChatFieldAdjustment: OptionSet, Hashable {
    let rawValue: Int
    /// Sends `max_completion_tokens` in place of `max_tokens`.
    static let completionTokens = ChatFieldAdjustment(rawValue: 1)
    /// Leaves `temperature` out.
    static let noTemperature = ChatFieldAdjustment(rawValue: 2)
    /// Leaves the reasoning effort out: `reasoning_effort`, or the Messages provider's `output_config`.
    static let noEffort = ChatFieldAdjustment(rawValue: 4)
}

/// Local servers such as llama.cpp, Ollama and LM Studio take `max_tokens` and `temperature`.
/// OpenAI's current models answer HTTP 400 to both: they ask for `max_completion_tokens` and keep
/// their own temperature. A request turned down for one of these fields is sent again once without it,
/// and the change is kept for that endpoint and model until the app quits, so later requests go out
/// right the first time. Nothing is saved.
enum ChatCompletionFields {
    /// A reasoning model spends part of `max_completion_tokens` on reasoning before it writes
    /// the small JSON reply that 640 tokens of `max_tokens` cover, so the limit leaves room for both.
    static let completionTokens = 8192
    /// Hosts known to need every adjustment.
    static let adjustedHosts: [String: ChatFieldAdjustment] = ["api.openai.com": [.completionTokens, .noTemperature]]
    private static let lock = NSLock()
    private static var learned: [String: ChatFieldAdjustment] = [:]

    private static func entry(_ url: URL, _ model: String) -> String { url.absoluteString + " " + model }

    /// The adjustment requests to this endpoint and model start with.
    static func adjustment(for url: URL, model: String) -> ChatFieldAdjustment {
        let known = adjustedHosts[url.host?.lowercased() ?? ""] ?? []
        return known.union(lock.withLock { learned[entry(url, model)] ?? [] })
    }

    static func remember(_ adjustment: ChatFieldAdjustment, for url: URL, model: String) {
        lock.withLock { learned[entry(url, model), default: []].formUnion(adjustment) }
    }

    /// The body with the adjustment applied. Fields the body does not have stay out.
    static func adjusted(_ body: [String: Any], _ adjustment: ChatFieldAdjustment) -> [String: Any] {
        var body = body
        if adjustment.contains(.completionTokens), body["max_tokens"] != nil {
            body["max_tokens"] = nil
            body["max_completion_tokens"] = completionTokens
        }
        if adjustment.contains(.noTemperature) { body["temperature"] = nil }
        if adjustment.contains(.noEffort) {
            body["reasoning_effort"] = nil
            body["output_config"] = nil
        }
        return body
    }

    /// The fields an HTTP 400 answer names as not supported, read from an OpenAI or Messages style error object.
    /// Any other answer names none, so it is never sent again.
    static func refused(status: Int, data: Data) -> ChatFieldAdjustment {
        guard status == 400, let root = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let error = root["error"] as? [String: Any] else { return [] }
        let param = error["param"] as? String
        let message = (error["message"] as? String ?? "").lowercased()
        var refused: ChatFieldAdjustment = []
        if param == "max_tokens" || (message.contains("max_tokens") && message.contains("max_completion_tokens")) {
            refused.insert(.completionTokens)
        }
        if param == "temperature" || (message.contains("unsupported") && message.contains("temperature")) {
            refused.insert(.noTemperature)
        }
        if param == "reasoning_effort" || message.contains("reasoning_effort") || message.contains("output_config") {
            refused.insert(.noEffort)
        }
        return refused
    }

    /// Sends a request. A Mac tools request turned down for `max_tokens`, `temperature` or its reasoning effort,
    /// and an OpenAI compatible or Messages request turned down for its reasoning effort, is sent again without
    /// that field, at most twice in all. A Mac tools reply cut off at its length limit becomes a plain message
    /// unless `requireComplete` is false.
    static func exchange(_ request: URLRequest, provider: Provider, session: URLSession,
                         delegate: (any URLSessionTaskDelegate)? = nil,
                         requireComplete: Bool = true) async throws -> (Data, URLResponse) {
        var (data, response) = try await session.data(for: request, delegate: delegate)
        guard [.tools, .chat, .anthropic].contains(provider) else { return (data, response) }
        var request = request
        for _ in 0..<2 {
            guard let status = (response as? HTTPURLResponse)?.statusCode, let url = request.url,
                  let sent = request.httpBody,
                  let body = try? JSONSerialization.jsonObject(with: sent) as? [String: Any] else { break }
            var named = Self.refused(status: status, data: data)
            // Only Mac tools requests carry the token limit and temperature this adjusts.
            if provider != .tools { named = named.intersection(.noEffort) }
            var present: ChatFieldAdjustment = []
            if body["max_tokens"] != nil { present.insert(.completionTokens) }
            if body["temperature"] != nil { present.insert(.noTemperature) }
            if body["reasoning_effort"] != nil || body["output_config"] != nil { present.insert(.noEffort) }
            guard !named.intersection(present).isEmpty else { break }
            remember(named, for: url, model: body["model"] as? String ?? "")
            request.httpBody = try JSONSerialization.data(withJSONObject: adjusted(body, named))
            try Task.checkCancellation()
            (data, response) = try await session.data(for: request, delegate: delegate)
        }
        guard provider == .tools else { return (data, response) }
        if requireComplete, (response as? HTTPURLResponse)?.statusCode == 200,
           let root = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
           let choices = root["choices"] as? [[String: Any]], choices.first?["finish_reason"] as? String == "length" {
            throw UserIssue("The model’s reply was cut off at its length limit. Try again or choose another model.")
        }
        return (data, response)
    }
}
