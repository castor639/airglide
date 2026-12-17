import Foundation

enum CapabilityProvenance: String, Codable, Equatable, Hashable, Sendable {
    case apiMetadata = "API metadata"
    case verifiedProbe = "Verified probe"
    case inferred = "Inferred from model family"
    case userConfigured = "User configured"
    case unknown = "Unknown"
}

struct CapabilityValue: Codable, Equatable, Hashable, Sendable {
    let supported: Bool?
    let provenance: CapabilityProvenance
    let detail: String?

    init(_ supported: Bool?, provenance: CapabilityProvenance, detail: String? = nil) {
        self.supported = supported
        self.provenance = provenance
        self.detail = detail
    }

    var isSupported: Bool { supported == true }
}

enum ModelPace: String, Codable, Equatable, Hashable, CaseIterable, Sendable {
    case standard = "Default"
    case fastest = "Fastest"
    case unavailable = "Unavailable"
}

struct PaceCapability: Codable, Equatable, Hashable, Sendable {
    let available: [ModelPace]
    let recommended: ModelPace
    let provenance: CapabilityProvenance
    let note: String?
}

struct ModelCapabilities: Codable, Equatable, Hashable, Sendable {
    let text: CapabilityValue
    let vision: CapabilityValue
    let structuredJSON: CapabilityValue
    let tools: CapabilityValue
    let desktopActions: CapabilityValue
    let pace: PaceCapability
}

enum ModelAvailability: String, Codable, Equatable, Hashable, Sendable {
    case available
    case limited
    case unverified
    case unavailable
}

struct ModelCandidate: Codable, Equatable, Hashable, Identifiable, Sendable {
    let id: String
    let displayName: String
    let provider: Provider
    let availability: ModelAvailability
    let capabilities: ModelCapabilities
    let provenance: CapabilityProvenance
    let contextWindow: Int?
    let notes: [String]
    let rankScore: Int
}

enum ToolKind: String, Codable, Equatable, Hashable, Sendable {
    case textAssistant
    case screenContext
    case desktopActions
    case macTools
    case customAdapter
}

struct DiscoveredTool: Codable, Equatable, Hashable, Identifiable, Sendable {
    let id: String
    let kind: ToolKind
    let title: String
    let available: Bool
    let provenance: CapabilityProvenance
    let detail: String
}

enum CatalogDiscoveryStatus: String, Codable, Equatable, Hashable, Sendable {
    case listed
    case emptyCatalog
    case noListingAPI
    case accessDenied
    case rateLimited
    case connectionFailed
    case invalidConfiguration
}

struct ModelRecommendation: Codable, Equatable, Hashable, Sendable {
    let modelID: String
    let provider: Provider
    let screenContext: Bool
    let allowActions: Bool
    let reason: String
    let gaps: [String]
    let provenance: CapabilityProvenance
    /// The reasoning effort suggested with the model, or nil for the provider's default.
    var effort: String? = nil

    /// The settings with this model. A suggested effort fills only an effort not chosen yet.
    func applied(to settings: Settings) -> Settings {
        var updated = settings
        updated.provider = provider
        updated.model = modelID
        updated.screenContext = screenContext
        updated.allowActions = allowActions
        if updated.effort == nil { updated.effort = effort }
        return updated
    }
}

enum ProbeStatus: String, Codable, Equatable, Hashable, Sendable {
    case verified
    case reachableTextOnly
    case accessDenied
    case modelUnavailable
    case rateLimited
    case invalidResponse
    case connectionFailed
    case cancelled
}

struct ProbeResult: Codable, Equatable, Hashable, Sendable {
    let status: ProbeStatus
    let provider: Provider
    let endpoint: String
    let model: String
    let httpStatus: Int?
    let latencyMs: Int?
    let message: String
    let verifiedStructuredAction: Bool
    let provenance: CapabilityProvenance

    var isUsable: Bool {
        status == .verified || status == .reachableTextOnly
    }
}

struct ModelCatalog: Codable, Equatable, Sendable {
    let requestToken: UUID
    let provider: Provider
    let endpoint: String
    let catalogEndpoint: String?
    let status: CatalogDiscoveryStatus
    let candidates: [ModelCandidate]
    let tools: [DiscoveredTool]
    let recommendation: ModelRecommendation?
    let probe: ProbeResult?
    let summary: String
    let gaps: [String]
    let fetchedAt: Date
    let retryable: Bool

    var hasModels: Bool { !candidates.isEmpty }

    var recommendedCandidate: ModelCandidate? {
        guard let id = recommendation?.modelID else { return nil }
        return candidates.first { $0.id == id }
    }

    var error: UserIssue? {
        switch status {
        case .listed, .emptyCatalog, .noListingAPI:
            return nil
        case .accessDenied, .rateLimited, .connectionFailed, .invalidConfiguration:
            return UserIssue(summary)
        }
    }

    func candidate(id: String) -> ModelCandidate? {
        candidates.first { $0.id == id }
    }
}

enum ProviderCatalog {
    static let network = URLSession(configuration: .ephemeral, delegate: RedirectPolicy(), delegateQueue: nil)
    private static let maxPages = 5

    static func discover(settings: Settings, key: String) async throws -> ModelCatalog {
        try await discover(
            settings: settings,
            key: key,
            probeIfUnlisted: false,
            session: network,
            maxRetries: 1,
            retryDelay: .milliseconds(250)
        )
    }

    static func discover(
        settings: Settings,
        key: String,
        probeIfUnlisted: Bool = false,
        session: URLSession = ProviderCatalog.network,
        maxRetries: Int = 1,
        retryDelay: Duration = .milliseconds(250)
    ) async throws -> ModelCatalog {
        try Task.checkCancellation()
        let token = UUID()
        let endpoint = settings.endpoint.trimmingCharacters(in: .whitespacesAndNewlines)

        if settings.provider == .demo {
            let tools = buildTools(provider: .demo, selected: nil, probe: nil)
            return ModelCatalog(
                requestToken: token,
                provider: .demo,
                endpoint: endpoint,
                catalogEndpoint: nil,
                status: .noListingAPI,
                candidates: [],
                tools: tools,
                recommendation: nil,
                probe: nil,
                summary: "Offline preview runs locally with no remote model catalog.",
                gaps: ["Select a cloud or local model provider to discover remote models."],
                fetchedAt: Date(),
                retryable: false
            )
        }

        // Validate endpoint and auth headers before any network call.
        let listURL = try catalogURL(for: settings)
        let headers = try Client.authHeaders(for: settings, key: key)

        guard let listURL else {
            return try await buildUnlistedCatalog(
                token: token,
                settings: settings,
                key: key,
                catalogEndpoint: nil,
                reason: settings.provider == .custom
                    ? "Custom JSON endpoints do not expose a standard model listing API."
                    : "This provider does not expose a model listing API.",
                probeIfUnlisted: probeIfUnlisted,
                session: session
            )
        }

        let fetchOutcome = try await fetchAllPages(
            provider: settings.provider,
            baseURL: listURL,
            headers: headers,
            session: session,
            maxRetries: max(0, maxRetries),
            retryDelay: retryDelay
        )
        try Task.checkCancellation()

        switch fetchOutcome {
        case .listed(let rawCandidates, let totalReturned):
            let sorted = rawCandidates.sorted {
                if $0.rankScore != $1.rankScore { return $0.rankScore > $1.rankScore }
                return $0.id.localizedCaseInsensitiveCompare($1.id) == .orderedAscending
            }
            if sorted.isEmpty {
                let gap = totalReturned > 0
                    ? "The provider returned \(totalReturned) model(s), but none are compatible with Airglide chat or tool planning."
                    : "This API key returned no available models from \(listURL.host ?? "the endpoint")."
                let tools = buildTools(provider: settings.provider, selected: nil, probe: nil)
                return ModelCatalog(
                    requestToken: token,
                    provider: settings.provider,
                    endpoint: endpoint,
                    catalogEndpoint: listURL.absoluteString,
                    status: .emptyCatalog,
                    candidates: [],
                    tools: tools,
                    recommendation: nil,
                    probe: nil,
                    summary: "No compatible models available for this key.",
                    gaps: [gap],
                    fetchedAt: Date(),
                    retryable: false
                )
            }

            let recommendation = makeRecommendation(provider: settings.provider, candidates: sorted, currentModel: settings.model,
                                                    host: listURL.host)
            let recommended = recommendation.flatMap { rec in sorted.first { $0.id == rec.modelID } }
            var gaps = recommendation?.gaps ?? []
            if !settings.model.isEmpty, sorted.first(where: { $0.id == settings.model }) == nil {
                gaps.append("Configured model “\(settings.model)” was not listed for this key.")
            }
            let tools = buildTools(provider: settings.provider, selected: recommended, probe: nil)
            let summary = "Found \(sorted.count) compatible model\(sorted.count == 1 ? "" : "s")."
            return ModelCatalog(
                requestToken: token,
                provider: settings.provider,
                endpoint: endpoint,
                catalogEndpoint: listURL.absoluteString,
                status: .listed,
                candidates: sorted,
                tools: tools,
                recommendation: recommendation,
                probe: nil,
                summary: summary,
                gaps: gaps,
                fetchedAt: Date(),
                retryable: false
            )

        case .noListingAPI(let statusCode):
            return try await buildUnlistedCatalog(
                token: token,
                settings: settings,
                key: key,
                catalogEndpoint: listURL.absoluteString,
                reason: "Endpoint does not expose a model listing API (HTTP \(statusCode)). Enter a model ID and run a text probe to verify.",
                probeIfUnlisted: probeIfUnlisted,
                session: session
            )

        case .accessDenied(let statusCode):
            let tools = buildTools(provider: settings.provider, selected: nil, probe: nil)
            return ModelCatalog(
                requestToken: token,
                provider: settings.provider,
                endpoint: endpoint,
                catalogEndpoint: listURL.absoluteString,
                status: .accessDenied,
                candidates: [],
                tools: tools,
                recommendation: nil,
                probe: nil,
                summary: "Access denied (HTTP \(statusCode)). Check your API key and account entitlement.",
                gaps: ["Provider rejected credentials (HTTP \(statusCode)); verify the key and workspace access."],
                fetchedAt: Date(),
                retryable: false
            )

        case .rateLimited:
            let tools = buildTools(provider: settings.provider, selected: nil, probe: nil)
            return ModelCatalog(
                requestToken: token,
                provider: settings.provider,
                endpoint: endpoint,
                catalogEndpoint: listURL.absoluteString,
                status: .rateLimited,
                candidates: [],
                tools: tools,
                recommendation: nil,
                probe: nil,
                summary: "Provider rate limit reached (HTTP 429). Retry shortly.",
                gaps: ["Model listing was rate limited; retry or enter a known model ID."],
                fetchedAt: Date(),
                retryable: true
            )

        case .connectionFailed(let message):
            let tools = buildTools(provider: settings.provider, selected: nil, probe: nil)
            return ModelCatalog(
                requestToken: token,
                provider: settings.provider,
                endpoint: endpoint,
                catalogEndpoint: listURL.absoluteString,
                status: .connectionFailed,
                candidates: [],
                tools: tools,
                recommendation: nil,
                probe: nil,
                summary: message,
                gaps: ["Could not reach the model listing endpoint. Check network access and endpoint URL, or enter a model ID manually."],
                fetchedAt: Date(),
                retryable: true
            )
        }
    }

    static func probe(
        settings: Settings,
        key: String,
        session: URLSession = ProviderCatalog.network,
        timeout: TimeInterval = 15
    ) async throws -> ProbeResult {
        try Task.checkCancellation()
        let client = try Client(settings, key: key, session: session)
        return try await client.probe(timeout: timeout)
    }

    static func catalogURL(for settings: Settings) throws -> URL? {
        switch settings.provider {
        case .demo:
            return nil
        case .custom:
            _ = try settings.validatedEndpointURL()
            return nil
        case .chat, .tools:
            let url = try settings.validatedEndpointURL()
            guard var components = URLComponents(url: url, resolvingAgainstBaseURL: false) else {
                throw UserIssue("Use an HTTPS endpoint or HTTP on localhost.")
            }
            components.query = nil
            let path = components.path
            if path.hasSuffix("/chat/completions") {
                components.path = String(path.dropLast("/chat/completions".count)) + "/models"
            } else if path.hasSuffix("/completions") {
                components.path = String(path.dropLast("/completions".count)) + "/models"
            } else if path.hasSuffix("/responses") {
                components.path = String(path.dropLast("/responses".count)) + "/models"
            } else if path.hasSuffix("/models") {
                components.path = path
            } else if path.hasSuffix("/v1") || path.hasSuffix("/v1/") {
                components.path = path.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
                components.path = "/" + components.path + "/models"
            } else if path.isEmpty || path == "/" {
                components.path = "/v1/models"
            } else {
                let ns = path as NSString
                let parent = ns.deletingLastPathComponent
                components.path = parent == "/" ? "/models" : parent + "/models"
            }
            guard let derived = components.url else {
                throw UserIssue("Use an HTTPS endpoint or HTTP on localhost.")
            }
            return derived
        case .anthropic:
            let url = try settings.validatedEndpointURL()
            guard var components = URLComponents(url: url, resolvingAgainstBaseURL: false) else {
                throw UserIssue("Use an HTTPS endpoint or HTTP on localhost.")
            }
            components.query = nil
            let path = components.path
            if path.hasSuffix("/messages") {
                components.path = String(path.dropLast("/messages".count)) + "/models"
            } else if path.hasSuffix("/models") {
                components.path = path
            } else if path.isEmpty || path == "/" {
                components.path = "/v1/models"
            } else {
                components.path = path.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
                components.path = "/" + components.path + "/models"
            }
            guard let derived = components.url else {
                throw UserIssue("Use an HTTPS endpoint or HTTP on localhost.")
            }
            return derived
        case .gemini:
            let url = try settings.validatedEndpointURL()
            guard var components = URLComponents(url: url, resolvingAgainstBaseURL: false) else {
                throw UserIssue("Use an HTTPS endpoint or HTTP on localhost.")
            }
            components.query = nil
            let path = components.path
            if let range = path.range(of: "/models/", options: .backwards) {
                components.path = String(path[..<range.lowerBound]) + "/models"
            } else if path.hasSuffix("/models") {
                components.path = path
            } else if path.isEmpty || path == "/" {
                components.path = "/v1beta/models"
            } else {
                components.path = path.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
                components.path = "/" + components.path + "/models"
            }
            guard let derived = components.url else {
                throw UserIssue("Use an HTTPS endpoint or HTTP on localhost.")
            }
            return derived
        }
    }

    // MARK: - Unlisted Fallback

    private static func buildUnlistedCatalog(
        token: UUID,
        settings: Settings,
        key: String,
        catalogEndpoint: String?,
        reason: String,
        probeIfUnlisted: Bool,
        session: URLSession
    ) async throws -> ModelCatalog {
        let endpoint = settings.endpoint.trimmingCharacters(in: .whitespacesAndNewlines)
        let configuredModel = settings.model.trimmingCharacters(in: .whitespacesAndNewlines)
        var probeResult: ProbeResult?
        if probeIfUnlisted, (!configuredModel.isEmpty || settings.provider == .custom) {
            probeResult = try await probe(settings: settings, key: key, session: session)
        }

        var candidates: [ModelCandidate] = []
        if !configuredModel.isEmpty || settings.provider == .custom {
            let id = configuredModel.isEmpty ? "custom-endpoint" : configuredModel
            let candidate = makeUnlistedCandidate(id: id, provider: settings.provider, probe: probeResult)
            candidates.append(candidate)
        }

        let recommendation: ModelRecommendation?
        if let only = candidates.first, only.availability != .unavailable {
            let screen = settings.provider == .tools ? false : (settings.provider == .custom ? settings.usesScreen : only.capabilities.vision.isSupported)
            let actions = settings.provider == .tools ? false
                : screen ? only.capabilities.desktopActions.isSupported
                : only.capabilities.vision.supported == nil && (probeResult?.verifiedStructuredAction ?? true)
            var gaps = only.notes
            gaps.insert(reason, at: 0)
            recommendation = ModelRecommendation(
                modelID: only.id,
                provider: settings.provider,
                screenContext: screen,
                allowActions: actions,
                reason: probeResult?.isUsable == true
                    ? "Verified configured endpoint with a safe text probe."
                    : "Using configured model ID without remote catalog listing.",
                gaps: gaps,
                provenance: probeResult?.isUsable == true ? .verifiedProbe : .userConfigured
            )
        } else {
            recommendation = nil
        }

        var gaps = [reason]
        if let probeResult, !probeResult.isUsable {
            gaps.append(probeResult.message)
        }
        let tools = buildTools(provider: settings.provider, selected: candidates.first, probe: probeResult)
        return ModelCatalog(
            requestToken: token,
            provider: settings.provider,
            endpoint: endpoint,
            catalogEndpoint: catalogEndpoint,
            status: .noListingAPI,
            candidates: candidates,
            tools: tools,
            recommendation: recommendation,
            probe: probeResult,
            summary: reason,
            gaps: gaps,
            fetchedAt: Date(),
            retryable: false
        )
    }

    // MARK: - Network & Pagination

    private enum FetchOutcome {
        case listed([ModelCandidate], totalReturned: Int)
        case noListingAPI(Int)
        case accessDenied(Int)
        case rateLimited
        case connectionFailed(String)
    }

    private struct PageParse {
        let candidates: [ModelCandidate]
        let rawCount: Int
        let nextCursor: String?
    }

    private static func fetchAllPages(
        provider: Provider,
        baseURL: URL,
        headers: [String: String],
        session: URLSession,
        maxRetries: Int,
        retryDelay: Duration
    ) async throws -> FetchOutcome {
        var collected: [ModelCandidate] = []
        var seenIDs = Set<String>()
        var seenCursors = Set<String>()
        var totalRaw = 0
        var cursor: String?

        for pageIndex in 0..<maxPages {
            try Task.checkCancellation()
            let pageURL = paginatedURL(for: provider, baseURL: baseURL, cursor: cursor)
            var request = URLRequest(url: pageURL, timeoutInterval: 15)
            request.httpMethod = "GET"
            request.setValue("application/json", forHTTPHeaderField: "Accept")
            for (field, value) in headers {
                request.setValue(value, forHTTPHeaderField: field)
            }

            let (data, http) = try await sendWithRetries(
                request,
                session: session,
                maxRetries: maxRetries,
                retryDelay: retryDelay
            )

            switch http {
            case .response(let statusCode):
                switch statusCode {
                case 200...299:
                    guard let parsed = parsePage(provider: provider, data: data) else {
                        if pageIndex == 0 {
                            return .connectionFailed("Model listing returned unreadable JSON (HTTP \(statusCode)).")
                        }
                        return .listed(collected, totalReturned: totalRaw)
                    }
                    totalRaw += parsed.rawCount
                    for candidate in parsed.candidates where seenIDs.insert(candidate.id).inserted {
                        collected.append(candidate)
                    }
                    guard let next = parsed.nextCursor, !next.isEmpty, seenCursors.insert(next).inserted else {
                        return .listed(collected, totalReturned: totalRaw)
                    }
                    cursor = next
                case 401, 403:
                    return .accessDenied(statusCode)
                case 404, 405, 501:
                    return .noListingAPI(statusCode)
                case 429:
                    return .rateLimited
                default:
                    return .connectionFailed("Model listing failed with HTTP \(statusCode).")
                }
            case .failed(let message):
                return .connectionFailed(message)
            }
        }
        return .listed(collected, totalReturned: totalRaw)
    }

    private enum SendStatus {
        case response(Int)
        case failed(String)
    }

    private static func sendWithRetries(
        _ request: URLRequest,
        session: URLSession,
        maxRetries: Int,
        retryDelay: Duration
    ) async throws -> (Data, SendStatus) {
        var attempt = 0
        while true {
            try Task.checkCancellation()
            do {
                let (data, response) = try await session.data(for: request)
                try Task.checkCancellation()
                guard let http = response as? HTTPURLResponse else {
                    if attempt < maxRetries {
                        attempt += 1
                        try await Task.sleep(for: retryDelay)
                        continue
                    }
                    return (Data(), .failed("No HTTP response from model listing endpoint."))
                }
                let transientHTTP = http.statusCode == 429 || (500...599).contains(http.statusCode)
                if transientHTTP && attempt < maxRetries {
                    attempt += 1
                    try await Task.sleep(for: retryDelay)
                    continue
                }
                return (data, .response(http.statusCode))
            } catch is CancellationError {
                throw CancellationError()
            } catch let error as URLError where error.code == .cancelled {
                throw CancellationError()
            } catch let error as URLError where isTransient(error) && attempt < maxRetries {
                attempt += 1
                try await Task.sleep(for: retryDelay)
                continue
            } catch {
                try Task.checkCancellation()
                return (Data(), .failed("Could not reach model listing endpoint: \(error.localizedDescription)"))
            }
        }
    }

    private static func isTransient(_ error: URLError) -> Bool {
        switch error.code {
        case .timedOut, .cannotConnectToHost, .networkConnectionLost, .dnsLookupFailed, .notConnectedToInternet:
            return true
        default:
            return false
        }
    }

    private static func paginatedURL(for provider: Provider, baseURL: URL, cursor: String?) -> URL {
        guard var components = URLComponents(url: baseURL, resolvingAgainstBaseURL: false) else { return baseURL }
        var items = components.queryItems ?? []
        switch provider {
        case .anthropic:
            items.append(URLQueryItem(name: "limit", value: "100"))
            if let cursor { items.append(URLQueryItem(name: "after_id", value: cursor)) }
        case .gemini:
            items.append(URLQueryItem(name: "pageSize", value: "100"))
            if let cursor { items.append(URLQueryItem(name: "pageToken", value: cursor)) }
        case .chat, .tools, .custom, .demo:
            if let cursor { items.append(URLQueryItem(name: "after", value: cursor)) }
        }
        components.queryItems = items.isEmpty ? nil : items
        return components.url ?? baseURL
    }

    // MARK: - Response Parsing

    private static func parsePage(provider: Provider, data: Data) -> PageParse? {
        guard let root = try? JSONSerialization.jsonObject(with: data, options: .fragmentsAllowed) else {
            return nil
        }
        switch provider {
        case .chat, .tools:
            return parseOpenAICompatible(provider: provider, root: root)
        case .anthropic:
            return parseAnthropic(root: root)
        case .gemini:
            return parseGemini(root: root)
        case .custom, .demo:
            return nil
        }
    }

    private static func parseOpenAICompatible(provider: Provider, root: Any) -> PageParse? {
        let rawItems: [[String: Any]]
        let nextCursor: String?
        if let dict = root as? [String: Any] {
            if let data = dict["data"] as? [[String: Any]] {
                rawItems = data
            } else if let models = dict["models"] as? [[String: Any]] {
                rawItems = models
            } else {
                return nil
            }
            if (dict["has_more"] as? Bool) == true, let last = dict["last_id"] as? String {
                nextCursor = last
            } else {
                nextCursor = nil
            }
        } else if let array = root as? [[String: Any]] {
            rawItems = array
            nextCursor = nil
        } else {
            return nil
        }

        var candidates: [ModelCandidate] = []
        for item in rawItems {
            guard let rawID = (item["id"] as? String) ?? (item["name"] as? String),
                  !rawID.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { continue }
            let id = rawID.trimmingCharacters(in: .whitespacesAndNewlines)
            if isNonChatUtilityModel(id) { continue }
            let displayName = (item["display_name"] as? String)
                ?? (item["name"] as? String).flatMap({ $0 != id ? $0 : nil })
                ?? id
            let contextWindow = (item["context_window"] as? Int)
                ?? (item["context_length"] as? Int)
                ?? (item["max_input_tokens"] as? Int)
            let caps = extractOpenAICapabilities(id: id, provider: provider, item: item)
            let candidate = buildCandidate(
                id: id,
                displayName: displayName,
                provider: provider,
                capabilities: caps,
                provenance: .apiMetadata,
                contextWindow: contextWindow
            )
            candidates.append(candidate)
        }
        return PageParse(candidates: candidates, rawCount: rawItems.count, nextCursor: nextCursor)
    }

    private static func parseAnthropic(root: Any) -> PageParse? {
        guard let dict = root as? [String: Any],
              let data = dict["data"] as? [[String: Any]] else { return nil }
        let nextCursor = (dict["has_more"] as? Bool) == true ? (dict["last_id"] as? String) : nil
        var candidates: [ModelCandidate] = []
        for item in data {
            guard let id = item["id"] as? String, !id.isEmpty else { continue }
            let displayName = (item["display_name"] as? String) ?? id
            let contextWindow = (item["max_input_tokens"] as? Int) ?? (item["context_window"] as? Int)
            let caps = extractAnthropicCapabilities(id: id, item: item)
            candidates.append(buildCandidate(
                id: id,
                displayName: displayName,
                provider: .anthropic,
                capabilities: caps,
                provenance: .apiMetadata,
                contextWindow: contextWindow
            ))
        }
        return PageParse(candidates: candidates, rawCount: data.count, nextCursor: nextCursor)
    }

    private static func parseGemini(root: Any) -> PageParse? {
        guard let dict = root as? [String: Any],
              let models = dict["models"] as? [[String: Any]] else { return nil }
        let nextCursor = dict["nextPageToken"] as? String
        var candidates: [ModelCandidate] = []
        for item in models {
            guard let rawName = item["name"] as? String, !rawName.isEmpty else { continue }
            let id = rawName.hasPrefix("models/") ? String(rawName.dropFirst("models/".count)) : rawName
            let methods = item["supportedGenerationMethods"] as? [String] ?? []
            if !methods.isEmpty && !methods.contains("generateContent") { continue }
            if isNonChatUtilityModel(id) { continue }
            let displayName = (item["displayName"] as? String) ?? id
            let contextWindow = item["inputTokenLimit"] as? Int
            let caps = extractGeminiCapabilities(id: id, item: item, methods: methods)
            candidates.append(buildCandidate(
                id: id,
                displayName: displayName,
                provider: .gemini,
                capabilities: caps,
                provenance: .apiMetadata,
                contextWindow: contextWindow
            ))
        }
        return PageParse(candidates: candidates, rawCount: models.count, nextCursor: nextCursor)
    }

    // MARK: - Capabilities & Provenance

    private static func isNonChatUtilityModel(_ id: String) -> Bool {
        let lower = id.lowercased()
        let blocked = [
            "embedding", "whisper", "tts-", "dall-e", "moderation",
            "sora", "transcribe", "imagen", "veo", "aqa", "babbage", "davinci-002",
            "gpt-image", "text-search", "code-search"
        ]
        return blocked.contains { lower.contains($0) }
    }

    private static func extractOpenAICapabilities(id: String, provider: Provider, item: [String: Any]) -> ModelCapabilities {
        let lower = id.lowercased()
        let apiCaps = item["capabilities"] as? [String: Any]
        let arch = item["architecture"] as? [String: Any]
        let inputModalities = (arch?["input_modalities"] as? [String])
            ?? (item["modalities"] as? [String])
            ?? (item["input_modalities"] as? [String])

        let text = CapabilityValue(true, provenance: .apiMetadata, detail: "Listed on chat completions endpoint.")

        let vision: CapabilityValue
        if provider == .tools {
            vision = CapabilityValue(false, provenance: .apiMetadata, detail: "Mac tools planner uses text and recent output only.")
        } else if let explicitVision = (apiCaps?["vision"] as? Bool) ?? (item["vision"] as? Bool) {
            vision = CapabilityValue(explicitVision, provenance: .apiMetadata, detail: explicitVision ? "Reported as vision-capable by provider." : "Reported as text-only by provider.")
        } else if let inputModalities {
            let hasImage = inputModalities.contains { $0.lowercased().contains("image") || $0.lowercased().contains("vision") }
            vision = CapabilityValue(hasImage, provenance: .apiMetadata, detail: hasImage ? "Image input reported in model modalities." : "Only non-image modalities reported.")
        } else if let inferred = inferOpenAIVision(lower) {
            vision = CapabilityValue(inferred, provenance: .inferred, detail: inferred ? "Inferred vision support from model family." : "Inferred text-only model family.")
        } else {
            vision = CapabilityValue(nil, provenance: .unknown, detail: "Provider did not report vision metadata; verify with screen context or probe.")
        }

        let json: CapabilityValue
        if let explicitJSON = (apiCaps?["structured_outputs"] as? Bool) ?? (apiCaps?["json_mode"] as? Bool) {
            json = CapabilityValue(explicitJSON, provenance: .apiMetadata)
        } else {
            json = CapabilityValue(true, provenance: .inferred, detail: "Chat completions models support JSON replies.")
        }

        let toolsCap: CapabilityValue
        if provider == .tools {
            toolsCap = CapabilityValue(true, provenance: .apiMetadata, detail: "Mac tools planner endpoint.")
        } else if let explicitTools = (apiCaps?["tools"] as? Bool) ?? (apiCaps?["function_calling"] as? Bool) {
            toolsCap = CapabilityValue(explicitTools, provenance: .apiMetadata)
        } else {
            toolsCap = CapabilityValue(true, provenance: .inferred, detail: "Inferred tool/JSON planning compatibility.")
        }

        let actions: CapabilityValue
        if provider == .tools {
            actions = CapabilityValue(false, provenance: .apiMetadata, detail: "Uses Mac tools planner instead of vision desktop actions.")
        } else if vision.isSupported && json.isSupported {
            actions = CapabilityValue(true, provenance: vision.provenance, detail: "Supports screen context and JSON actions when macOS permissions are granted.")
        } else if vision.supported == false {
            actions = CapabilityValue(false, provenance: vision.provenance, detail: "Text-only model; vision-guided desktop actions are unavailable.")
        } else {
            actions = CapabilityValue(nil, provenance: .unknown, detail: "Vision support unverified; test before enabling desktop actions.")
        }

        let pace = extractPace(item: item)
        return ModelCapabilities(text: text, vision: vision, structuredJSON: json, tools: toolsCap, desktopActions: actions, pace: pace)
    }

    private static func extractAnthropicCapabilities(id: String, item: [String: Any]) -> ModelCapabilities {
        let text = CapabilityValue(true, provenance: .apiMetadata, detail: "Listed on Anthropic Messages API.")
        // The Models API reports each ability as {"supported": Bool}, e.g. capabilities.image_input.supported.
        // An older flat "vision" Bool still counts.
        let reported = item["capabilities"] as? [String: Any]
        func supported(_ key: String) -> Bool? {
            (reported?[key] as? Bool) ?? ((reported?[key] as? [String: Any])?["supported"] as? Bool)
        }
        let vision: CapabilityValue
        if let explicit = supported("image_input") ?? supported("vision") {
            vision = CapabilityValue(explicit, provenance: .apiMetadata)
        } else {
            // Every model this API lists takes image input, whatever its version number, unless it says otherwise.
            vision = CapabilityValue(true, provenance: .inferred, detail: "Models listed by this API take image input.")
        }
        let json = CapabilityValue(true, provenance: .inferred, detail: "Anthropic Messages models support structured JSON responses.")
        let tools = CapabilityValue(true, provenance: .inferred, detail: "Anthropic Messages models support tool workflows.")
        let actions = CapabilityValue(vision.supported, provenance: vision.provenance,
                                      detail: vision.isSupported ? "Supports screen context and JSON desktop actions." : "Vision capability unverified.")
        let structured = supported("structured_outputs").map { CapabilityValue($0, provenance: .apiMetadata) } ?? json
        return ModelCapabilities(text: text, vision: vision, structuredJSON: structured, tools: tools, desktopActions: actions,
                                 pace: extractPace(item: item))
    }

    private static func extractGeminiCapabilities(id: String, item: [String: Any], methods: [String]) -> ModelCapabilities {
        let lower = id.lowercased()
        let hasGenerate = methods.contains("generateContent")
        let text = CapabilityValue(true, provenance: hasGenerate ? .apiMetadata : .inferred,
                                   detail: hasGenerate ? "generateContent reported by Gemini API." : "Listed on Gemini models endpoint.")
        let vision: CapabilityValue
        if let modalities = (item["supportedInputModalities"] as? [String]) ?? (item["inputModalities"] as? [String]) {
            let hasImage = modalities.contains { $0.lowercased().contains("image") }
            vision = CapabilityValue(hasImage, provenance: .apiMetadata)
        } else if lower.hasPrefix("gemini-") || lower.contains("vision") {
            vision = CapabilityValue(true, provenance: .inferred, detail: "Multimodal Gemini family supports inline image input.")
        } else {
            vision = CapabilityValue(nil, provenance: .unknown, detail: "Vision capability not reported by API.")
        }
        let json = CapabilityValue(true, provenance: .inferred, detail: "Gemini generateContent supports JSON output.")
        let tools = CapabilityValue(true, provenance: .inferred, detail: "Gemini supports tool planning.")
        let actions = CapabilityValue(vision.supported, provenance: vision.provenance,
                                      detail: vision.isSupported ? "Supports screen context and JSON desktop actions." : "Vision capability unverified.")
        return ModelCapabilities(text: text, vision: vision, structuredJSON: json, tools: tools, desktopActions: actions, pace: extractPace(item: item))
    }

    private static func extractPace(item: [String: Any]) -> PaceCapability {
        if let tiers = item["speed_tiers"] as? [String], !tiers.isEmpty {
            let lower = tiers.map { $0.lowercased() }
            var paces: [ModelPace] = [.standard]
            if lower.contains(where: { $0.contains("fast") || $0.contains("priority") }) {
                paces.append(.fastest)
            }
            return PaceCapability(
                available: paces,
                recommended: .standard,
                provenance: .apiMetadata,
                note: "Model speed tiers reported by provider; action pace is configured separately."
            )
        }
        return PaceCapability(
            available: [.unavailable],
            recommended: .unavailable,
            provenance: .unknown,
            note: "Provider does not expose model speed tiers; action speed is independent."
        )
    }

    private static func inferOpenAIVision(_ lower: String) -> Bool? {
        if lower.contains("gpt-4o") || lower.contains("gpt-4.1") || lower.contains("gpt-5") || lower.contains("gpt-6")
            || lower.range(of: #"(^|[^a-z0-9])(o3|o4)([^0-9]|$)|(^|[^a-z])(vision|vl)([^a-z]|$)"#, options: .regularExpression) != nil
            || lower.contains("pixtral") || lower.contains("llava") || lower.contains("qwen2.5-vl") || lower.contains("qwen2-vl")
            || lower.contains("claude-3") || lower.contains("claude-4") || lower.contains("gemini-2") || lower.contains("gemini-1.5") {
            return true
        }
        if lower.contains("gpt-3.5") || lower.contains("o1-mini") || lower.contains("o1-preview")
            || lower.contains("llama-3.1") || lower.contains("mistral-7b") || lower.contains("deepseek-r1") {
            return false
        }
        return nil
    }

    private static func makeUnlistedCandidate(id: String, provider: Provider, probe: ProbeResult?) -> ModelCandidate {
        let availability: ModelAvailability
        let provenance: CapabilityProvenance
        var notes: [String] = []
        if let probe {
            provenance = .verifiedProbe
            switch probe.status {
            case .verified:
                availability = .available
            case .reachableTextOnly:
                availability = .limited
                notes.append("Probe succeeded with text, but did not return a strict Airglide JSON action.")
            case .accessDenied, .modelUnavailable:
                availability = .unavailable
                notes.append(probe.message)
            case .rateLimited, .invalidResponse, .connectionFailed, .cancelled:
                availability = .unverified
                notes.append(probe.message)
            }
        } else {
            availability = .unverified
            provenance = .userConfigured
            notes.append("Run a safe text probe to verify endpoint connectivity.")
        }

        let text = CapabilityValue(probe?.isUsable, provenance: provenance)
        let vision: CapabilityValue
        if provider == .tools {
            vision = CapabilityValue(false, provenance: .userConfigured, detail: "Mac tools planner uses text only.")
        } else {
            vision = CapabilityValue(nil, provenance: .unknown, detail: "Vision capability is unverified without a listing API.")
        }
        let json = CapabilityValue(probe?.verifiedStructuredAction, provenance: provenance)
        let tools = CapabilityValue(provider == .tools ? true : probe?.isUsable, provenance: provenance)
        let actions = CapabilityValue(provider == .tools ? false : nil, provenance: provider == .tools ? .userConfigured : .unknown)
        let pace = PaceCapability(
            available: [.unavailable],
            recommended: .unavailable,
            provenance: .unknown,
            note: "Model speed tiers unavailable for unlisted endpoints."
        )
        let capabilities = ModelCapabilities(text: text, vision: vision, structuredJSON: json, tools: tools, desktopActions: actions, pace: pace)
        return ModelCandidate(
            id: id,
            displayName: id,
            provider: provider,
            availability: availability,
            capabilities: capabilities,
            provenance: provenance,
            contextWindow: nil,
            notes: notes,
            rankScore: score(id: id, provider: provider, capabilities: capabilities, contextWindow: nil, availability: availability)
        )
    }

    private static func buildCandidate(
        id: String,
        displayName: String,
        provider: Provider,
        capabilities: ModelCapabilities,
        provenance: CapabilityProvenance,
        contextWindow: Int?
    ) -> ModelCandidate {
        let availability: ModelAvailability = (provider != .tools && capabilities.vision.supported == false) ? .limited : .available
        var notes: [String] = []
        if provider != .tools && capabilities.vision.supported == false {
            notes.append("Text-only model; screen context and vision desktop actions are unavailable.")
        } else if provider != .tools && capabilities.vision.supported == nil {
            notes.append("Vision support was not reported by the provider; test screen context if needed.")
        }
        let rank = score(id: id, provider: provider, capabilities: capabilities, contextWindow: contextWindow, availability: availability)
        return ModelCandidate(
            id: id,
            displayName: displayName,
            provider: provider,
            availability: availability,
            capabilities: capabilities,
            provenance: provenance,
            contextWindow: contextWindow,
            notes: notes,
            rankScore: rank
        )
    }

    // MARK: - Ranking & Recommendation

    private static func score(
        id: String,
        provider: Provider,
        capabilities: ModelCapabilities,
        contextWindow: Int?,
        availability: ModelAvailability
    ) -> Int {
        var total = 0
        switch availability {
        case .available: total += 400
        case .limited: total += 200
        case .unverified: total += 100
        case .unavailable: total -= 500
        }

        if provider == .tools {
            if capabilities.tools.isSupported { total += 150 }
            if capabilities.structuredJSON.isSupported { total += 100 }
        } else {
            if capabilities.vision.isSupported { total += 250 }
            if capabilities.desktopActions.isSupported { total += 150 }
            if capabilities.structuredJSON.isSupported { total += 80 }
        }

        let lower = id.lowercased()
        if lower.contains("gpt-6") || lower.contains("gpt-5") { total += 140 }
        else if lower.contains("gpt-4.1") || lower.contains("gpt-4o") { total += 120 }
        else if lower.contains("claude-opus-4") || lower.contains("claude-sonnet-4") || lower.contains("claude-4") { total += 135 }
        else if lower.contains("claude-3-7") || lower.contains("claude-3-5") { total += 120 }
        else if lower.contains("gemini-2.5") || lower.contains("gemini-3") || lower.contains("gemini-4") { total += 130 }
        else if lower.contains("gemini-2.0") || lower.contains("gemini-1.5-pro") { total += 110 }
        else if lower.contains("o4") || lower.contains("o3") { total += 115 }

        if lower.contains("mini") || lower.contains("nano") || lower.contains("haiku") || lower.contains("flash-lite") {
            total -= 15
        }
        if lower.contains("preview") || lower.contains("exp") || lower.contains("beta") {
            total -= 5
        }
        if let ctx = contextWindow, ctx >= 128_000 {
            total += 20
        }
        return total
    }

    /// The model suggested on OpenAI's own endpoint when the key lists it, with low reasoning effort,
    /// which answers sooner than its default. Other endpoints, local servers included, keep the provider default.
    static let openAISuggestion = (host: "api.openai.com", model: "gpt-6-luna", effort: "low")

    private static func makeRecommendation(
        provider: Provider,
        candidates: [ModelCandidate],
        currentModel: String,
        host: String? = nil
    ) -> ModelRecommendation? {
        let suggested = (provider == .chat || provider == .tools) && host?.lowercased() == openAISuggestion.host
            ? candidates.first(where: { $0.id == openAISuggestion.model && $0.availability != .unavailable }) : nil
        guard let best = suggested ?? candidates.first(where: { $0.availability != .unavailable }) else { return nil }
        let screenContext = provider != .tools && best.capabilities.vision.isSupported
        // Sight unknown is not "cannot act": actions run through Accessibility without screen context.
        let allowActions = provider != .tools && (screenContext ? best.capabilities.desktopActions.isSupported
                                                                : best.capabilities.vision.supported == nil)
        var gaps = best.notes
        if provider != .tools && !screenContext {
            gaps.append("Recommended for text-only use because no vision-capable model was available for this key.")
        }
        let reason: String
        if provider == .tools {
            reason = "Recommended for Mac tools JSON planning."
        } else if screenContext && allowActions {
            reason = "Recommended for screen context and desktop guidance."
        } else if allowActions {
            reason = "Best available model for this key. It can act through Accessibility without screen context."
        } else {
            reason = "Best available model for this key (text assistant)."
        }
        return ModelRecommendation(
            modelID: best.id,
            provider: provider,
            screenContext: screenContext,
            allowActions: allowActions,
            reason: reason,
            gaps: gaps,
            provenance: best.capabilities.vision.provenance == .apiMetadata ? .apiMetadata : best.provenance,
            effort: suggested == nil ? nil : openAISuggestion.effort
        )
    }

    private static func buildTools(
        provider: Provider,
        selected: ModelCandidate?,
        probe: ProbeResult?
    ) -> [DiscoveredTool] {
        switch provider {
        case .demo:
            return [
                DiscoveredTool(
                    id: "text-assistant",
                    kind: .textAssistant,
                    title: "Offline Preview",
                    available: true,
                    provenance: .userConfigured,
                    detail: "Runs local simulated preview without remote inference."
                )
            ]
        case .tools:
            let available = selected?.availability != .unavailable && (probe?.isUsable ?? true)
            return [
                DiscoveredTool(
                    id: "mac-tools",
                    kind: .macTools,
                    title: "Mac Tools Planner",
                    available: available,
                    provenance: selected?.provenance ?? .userConfigured,
                    detail: "Plans local Mac commands from text and recent tool output."
                ),
                DiscoveredTool(
                    id: "screen-context",
                    kind: .screenContext,
                    title: "Screen Context",
                    available: false,
                    provenance: .apiMetadata,
                    detail: "Not used by the text-only Mac tools planner."
                )
            ]
        case .custom:
            let verified = probe?.isUsable == true
            return [
                DiscoveredTool(
                    id: "custom-adapter",
                    kind: .customAdapter,
                    title: "Custom JSON Adapter",
                    available: probe == nil ? true : verified,
                    provenance: probe != nil ? .verifiedProbe : .userConfigured,
                    detail: verified ? "Custom endpoint verified with safe text probe." : "Uses user-defined JSON request template and response path."
                ),
                DiscoveredTool(
                    id: "screen-context",
                    kind: .screenContext,
                    title: "Screen Context",
                    available: true,
                    provenance: .userConfigured,
                    detail: "Sends $jpeg or $dataURL when enabled in your JSON template and Screen Recording is granted."
                )
            ]
        case .chat, .anthropic, .gemini:
            let hasVision = selected?.capabilities.vision.isSupported == true
            let hasActions = selected?.capabilities.desktopActions.isSupported == true
            let visionProvenance = selected?.capabilities.vision.provenance ?? .unknown
            return [
                DiscoveredTool(
                    id: "text-assistant",
                    kind: .textAssistant,
                    title: "Text Assistant",
                    available: selected != nil && selected?.availability != .unavailable,
                    provenance: selected?.provenance ?? .unknown,
                    detail: selected != nil ? "Ready for text replies and styled bubbles." : "Select or discover a compatible model."
                ),
                DiscoveredTool(
                    id: "screen-context",
                    kind: .screenContext,
                    title: "Screen Context",
                    available: hasVision,
                    provenance: visionProvenance,
                    detail: hasVision
                        ? "Model supports image input; requires macOS Screen Recording permission."
                        : "Selected model is text-only or vision support is unverified."
                ),
                DiscoveredTool(
                    id: "desktop-actions",
                    kind: .desktopActions,
                    title: "Desktop Actions",
                    available: hasActions,
                    provenance: selected?.capabilities.desktopActions.provenance ?? .unknown,
                    detail: hasActions
                        ? "Supports guided and approved clicks, scrolling and typing with Accessibility permission."
                        : "Requires a vision-capable model with structured JSON support."
                )
            ]
        }
    }
}

/// Coordinates async provider discovery and probing for UI views (N02), canceling stale requests
/// whenever the user switches providers, endpoints, or keys during a slow request.
@MainActor
final class ProviderDiscoveryController: ObservableObject {
    @Published private(set) var isDiscovering = false
    @Published private(set) var catalog: ModelCatalog?
    @Published private(set) var lastError: String?
    @Published private(set) var isProbing = false
    @Published private(set) var probeResult: ProbeResult?

    private let session: URLSession
    private let maxRetries: Int
    private let retryDelay: Duration
    private var discoveryGeneration: UInt64 = 0
    private var probeGeneration: UInt64 = 0
    private var discoveryTask: Task<ModelCatalog?, Never>?
    private var probeTask: Task<ProbeResult?, Never>?

    init(
        session: URLSession = ProviderCatalog.network,
        maxRetries: Int = 1,
        retryDelay: Duration = .milliseconds(250)
    ) {
        self.session = session
        self.maxRetries = maxRetries
        self.retryDelay = retryDelay
    }

    @discardableResult
    func startDiscovery(
        settings: Settings,
        key: String,
        probeIfUnlisted: Bool = false
    ) -> Task<ModelCatalog?, Never> {
        discoveryTask?.cancel()
        discoveryGeneration &+= 1
        let generation = discoveryGeneration
        isDiscovering = true
        lastError = nil

        let session = self.session
        let maxRetries = self.maxRetries
        let retryDelay = self.retryDelay

        let task = Task<ModelCatalog?, Never> { [weak self] in
            do {
                let result = try await ProviderCatalog.discover(
                    settings: settings,
                    key: key,
                    probeIfUnlisted: probeIfUnlisted,
                    session: session,
                    maxRetries: maxRetries,
                    retryDelay: retryDelay
                )
                guard let self, self.discoveryGeneration == generation, !Task.isCancelled else {
                    return nil
                }
                self.catalog = result
                self.lastError = result.error?.localizedDescription
                self.isDiscovering = false
                return result
            } catch is CancellationError {
                if let self, self.discoveryGeneration == generation {
                    self.isDiscovering = false
                }
                return nil
            } catch {
                guard let self, self.discoveryGeneration == generation else { return nil }
                self.lastError = error.localizedDescription
                self.isDiscovering = false
                return nil
            }
        }
        discoveryTask = task
        return task
    }

    @discardableResult
    func startProbe(
        settings: Settings,
        key: String,
        timeout: TimeInterval = 15
    ) -> Task<ProbeResult?, Never> {
        probeTask?.cancel()
        probeGeneration &+= 1
        let generation = probeGeneration
        isProbing = true

        let session = self.session
        let task = Task<ProbeResult?, Never> { [weak self] in
            do {
                let result = try await ProviderCatalog.probe(
                    settings: settings,
                    key: key,
                    session: session,
                    timeout: timeout
                )
                guard let self, self.probeGeneration == generation, !Task.isCancelled else {
                    return nil
                }
                self.probeResult = result
                self.isProbing = false
                return result
            } catch is CancellationError {
                if let self, self.probeGeneration == generation {
                    self.isProbing = false
                }
                return nil
            } catch {
                guard let self, self.probeGeneration == generation else { return nil }
                self.probeResult = ProbeResult(
                    status: .connectionFailed,
                    provider: settings.provider,
                    endpoint: settings.endpoint,
                    model: settings.model,
                    httpStatus: nil,
                    latencyMs: nil,
                    message: error.localizedDescription,
                    verifiedStructuredAction: false,
                    provenance: .verifiedProbe
                )
                self.isProbing = false
                return self.probeResult
            }
        }
        probeTask = task
        return task
    }

    func cancel() {
        discoveryGeneration &+= 1
        probeGeneration &+= 1
        discoveryTask?.cancel()
        probeTask?.cancel()
        discoveryTask = nil
        probeTask = nil
        isDiscovering = false
        isProbing = false
    }
}
