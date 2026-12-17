import Foundation

enum AllowanceBucket: String, Codable, Equatable, Sendable, CaseIterable {
    case fiveHour = "5-hour allowance"
    case weekly = "Weekly allowance"
    case requests = "Request limit"
    case tokens = "Token limit"
}

enum CreditState: String, Codable, Equatable, Sendable {
    case unknown
    case none
    case available
    case usingCredits
    case exhausted
}

enum ProviderMetadataProvenance: String, Codable, Equatable, Sendable {
    case providerHeaders
    case providerErrorBody
    case usageEndpoint
    case localEstimate
}

struct TransportFailure: Equatable, Sendable, Codable {
    enum Kind: String, Equatable, Sendable, Codable {
        case offline
        case timeout
        case tlsOrHost
        case cancelled
        case authentication
        case serverError
        case malformedResponse
        case unknown
    }

    let kind: Kind
    let statusCode: Int?
    let message: String
    let retryable: Bool
}

struct ProviderLimitMetadata: Equatable, Sendable, Codable {
    let provider: Provider
    let statusCode: Int
    let retryAfterSeconds: TimeInterval?
    let requestsLimit: Int?
    let requestsRemaining: Int?
    let requestsReset: String?
    let tokensLimit: Int?
    let tokensRemaining: Int?
    let tokensReset: String?
    let errorCode: String?
    let sanitizedMessage: String
    let provenance: ProviderMetadataProvenance

    var requestUsagePercent: Int? {
        guard let limit = requestsLimit, limit > 0, let remaining = requestsRemaining else { return nil }
        let used = limit - min(limit, max(0, remaining))
        return Int((Double(used) / Double(limit) * 100.0).rounded(.down))
    }

    var tokenUsagePercent: Int? {
        guard let limit = tokensLimit, limit > 0, let remaining = tokensRemaining else { return nil }
        let used = limit - min(limit, max(0, remaining))
        return Int((Double(used) / Double(limit) * 100.0).rounded(.down))
    }

    var highestReportedUsage: (bucket: AllowanceBucket, percent: Int)? {
        let candidates: [(AllowanceBucket, Int)] = [
            requestUsagePercent.map { (.requests, $0) },
            tokenUsagePercent.map { (.tokens, $0) }
        ].compactMap { $0 }
        return candidates.max { $0.1 < $1.1 }
    }

    var isQuotaExhaustedCode: Bool {
        guard let code = errorCode?.lowercased() else { return false }
        return [
            "insufficient_quota",
            "billing_hard_limit_reached",
            "quota_exceeded",
            "out_of_usage",
            "credit_balance_too_low"
        ].contains(code)
    }

    var isRateLimitCode: Bool {
        guard let code = errorCode?.lowercased() else { return false }
        return [
            "rate_limit_exceeded",
            "rate_limit_error",
            "resource_exhausted",
            "too_many_requests",
            "tokens_exceeded"
        ].contains(code)
    }
}

struct ProviderLimitState: Equatable, Sendable, Codable {
    enum Kind: String, Equatable, Sendable, Codable {
        case rateLimited
        case quotaExhausted
        case thresholdPaused
        case usingCreditsWarning
    }

    let kind: Kind
    let bucket: AllowanceBucket?
    let usagePercent: Int?
    let creditState: CreditState
    let retryAfterSeconds: TimeInterval?
    let message: String
    let metadata: ProviderLimitMetadata?
    let canResumeWithContinue: Bool
}

enum ProviderLimitSanitizer {
    private static let redactionPatterns: [(String, String)] = [
        (#"(?i)\bbearer\s+[A-Za-z0-9._\-~+/]+=*"#, "Bearer [redacted]"),
        (#"\bsk-(?:proj-|ant-|live-|test-)?[A-Za-z0-9_\-]{12,}"#, "[redacted-key]"),
        (#"\bAIza[0-9A-Za-z\-_]{20,}"#, "[redacted-key]"),
        (#"(?i)\b(?:api[_-]?key|x-api-key|x-goog-api-key|authorization|token|secret)\s*[:=]\s*[^\s,;\"']+"#, "[redacted-credential]"),
        (#"(?i)https?://[^/\s:@]+:[^/\s@]+@"#, "https://[redacted]@"),
        (#"\b[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}\b"#, "[redacted-email]")
    ]

    static func sanitize(_ raw: String, maxLength: Int = 220) -> String {
        var text = raw.replacingOccurrences(of: #"[\r\n\t]+"#, with: " ", options: .regularExpression)
        text = text.unicodeScalars
            .filter { !CharacterSet.controlCharacters.contains($0) }
            .map(String.init)
            .joined()
        for (pattern, replacement) in redactionPatterns {
            text = text.replacingOccurrences(of: pattern, with: replacement, options: .regularExpression)
        }
        text = text.replacingOccurrences(of: #"\s+"#, with: " ", options: .regularExpression)
            .trimmingCharacters(in: .whitespacesAndNewlines)
        if text.count > maxLength {
            let index = text.index(text.startIndex, offsetBy: maxLength)
            text = String(text[..<index]).trimmingCharacters(in: .whitespacesAndNewlines) + "…"
        }
        return text
    }
}

enum ProviderLimitParser {
    static func extractMetadata(response: HTTPURLResponse,
                                data: Data,
                                provider: Provider,
                                now: Date = Date()) -> ProviderLimitMetadata {
        let headers = lowercaseHeaders(response)
        let retryAfter = parseRetryAfter(headers["retry-after"], now: now)

        let requestsLimit = intHeader(headers, keys: [
            "x-ratelimit-limit-requests",
            "anthropic-ratelimit-requests-limit",
            "x-ratelimit-limit"
        ])
        let requestsRemaining = intHeader(headers, keys: [
            "x-ratelimit-remaining-requests",
            "anthropic-ratelimit-requests-remaining",
            "x-ratelimit-remaining"
        ])
        let requestsReset = stringHeader(headers, keys: [
            "x-ratelimit-reset-requests",
            "anthropic-ratelimit-requests-reset",
            "x-ratelimit-reset"
        ])

        let tokensLimit = intHeader(headers, keys: [
            "x-ratelimit-limit-tokens",
            "anthropic-ratelimit-tokens-limit"
        ])
        let tokensRemaining = intHeader(headers, keys: [
            "x-ratelimit-remaining-tokens",
            "anthropic-ratelimit-tokens-remaining"
        ])
        let tokensReset = stringHeader(headers, keys: [
            "x-ratelimit-reset-tokens",
            "anthropic-ratelimit-tokens-reset"
        ])

        let parsedBody = parseErrorBody(data)
        let hasRateHeaders = requestsLimit != nil || requestsRemaining != nil ||
            tokensLimit != nil || tokensRemaining != nil || retryAfter != nil

        let provenance: ProviderMetadataProvenance = hasRateHeaders ? .providerHeaders : .providerErrorBody
        let message = ProviderLimitSanitizer.sanitize(parsedBody.message ?? "")

        return ProviderLimitMetadata(
            provider: provider,
            statusCode: response.statusCode,
            retryAfterSeconds: retryAfter,
            requestsLimit: requestsLimit,
            requestsRemaining: requestsRemaining,
            requestsReset: requestsReset,
            tokensLimit: tokensLimit,
            tokensRemaining: tokensRemaining,
            tokensReset: tokensReset,
            errorCode: parsedBody.code.map { ProviderLimitSanitizer.sanitize($0, maxLength: 64) },
            sanitizedMessage: message,
            provenance: provenance
        )
    }

    static func classify(response: HTTPURLResponse,
                         data: Data,
                         provider: Provider,
                         now: Date = Date()) -> ExecutionOutcome {
        let status = response.statusCode
        if (200...299).contains(status) {
            return .success("HTTP \(status)")
        }

        let metadata = extractMetadata(response: response, data: data, provider: provider, now: now)

        if status == 402 || metadata.isQuotaExhaustedCode {
            let detail = metadata.sanitizedMessage.isEmpty
                ? "\(provider.rawValue) quota exhausted. Add credits or wait for reset."
                : "\(provider.rawValue) quota exhausted: \(metadata.sanitizedMessage)"
            return .providerQuota(ProviderLimitState(
                kind: .quotaExhausted,
                bucket: metadata.highestReportedUsage?.bucket,
                usagePercent: 100,
                creditState: .exhausted,
                retryAfterSeconds: metadata.retryAfterSeconds,
                message: detail,
                metadata: metadata,
                canResumeWithContinue: false
            ))
        }

        if status == 429 || metadata.isRateLimitCode {
            let retryHint: String
            if let wait = metadata.retryAfterSeconds, wait > 0 {
                retryHint = " Retry after \(Int(ceil(wait)))s."
            } else if let reset = metadata.requestsReset ?? metadata.tokensReset, !reset.isEmpty {
                retryHint = " Resets in \(ProviderLimitSanitizer.sanitize(reset, maxLength: 40))."
            } else {
                retryHint = " Wait briefly before retrying."
            }
            let detail = metadata.sanitizedMessage.isEmpty
                ? "\(provider.rawValue) rate limit reached (HTTP \(status)).\(retryHint)"
                : "\(provider.rawValue) rate limit reached: \(metadata.sanitizedMessage).\(retryHint)"
            return .providerQuota(ProviderLimitState(
                kind: .rateLimited,
                bucket: metadata.highestReportedUsage?.bucket ?? .requests,
                usagePercent: metadata.highestReportedUsage?.percent,
                creditState: .unknown,
                retryAfterSeconds: metadata.retryAfterSeconds,
                message: detail,
                metadata: metadata,
                canResumeWithContinue: true
            ))
        }

        if status == 401 || status == 403 {
            return .transportFailure(TransportFailure(
                kind: .authentication,
                statusCode: status,
                message: "\(provider.rawValue) rejected credentials (HTTP \(status)). Check your API key and permissions in Manage Models.",
                retryable: false
            ))
        }

        if (500...599).contains(status) {
            let detail = metadata.sanitizedMessage.isEmpty
                ? "\(provider.rawValue) server error (HTTP \(status)). Try again shortly."
                : "\(provider.rawValue) server error (HTTP \(status)): \(metadata.sanitizedMessage)"
            return .transportFailure(TransportFailure(
                kind: .serverError,
                statusCode: status,
                message: detail,
                retryable: true
            ))
        }

        // A bad request is about what it asked for, such as an option the model does not take, not about the key.
        let fallback = metadata.sanitizedMessage.isEmpty
            ? "\(provider.rawValue) returned HTTP \(status). " + (status == 400 ? "Check endpoint and model." : "Check endpoint, model and key.")
            : "\(provider.rawValue) returned HTTP \(status): \(metadata.sanitizedMessage)"
        return .transportFailure(TransportFailure(
            kind: .unknown,
            statusCode: status,
            message: fallback,
            retryable: false
        ))
    }

    static func classify(error: Error, provider: Provider) -> ExecutionOutcome {
        if error is CancellationError {
            return .transportFailure(TransportFailure(
                kind: .cancelled,
                statusCode: nil,
                message: "Request cancelled.",
                retryable: true
            ))
        }

        if let urlError = error as? URLError {
            switch urlError.code {
            case .cancelled:
                return .transportFailure(TransportFailure(
                    kind: .cancelled,
                    statusCode: nil,
                    message: "Request cancelled.",
                    retryable: true
                ))
            case .timedOut:
                // Requests wait 60 seconds for an answer. A local server can still be loading its model.
                return .transportFailure(TransportFailure(
                    kind: .timeout,
                    statusCode: nil,
                    message: "\(provider.rawValue) took longer than a minute to answer. Try a faster model, or try again once a local model has loaded.",
                    retryable: true
                ))
            case .notConnectedToInternet, .networkConnectionLost, .dataNotAllowed:
                return .transportFailure(TransportFailure(
                    kind: .offline,
                    statusCode: nil,
                    message: "No network connection while contacting \(provider.rawValue).",
                    retryable: true
                ))
            case .cannotFindHost, .dnsLookupFailed:
                return .transportFailure(TransportFailure(
                    kind: .tlsOrHost,
                    statusCode: nil,
                    message: "Could not reach \(provider.rawValue). Check the endpoint URL.",
                    retryable: false
                ))
            case .cannotConnectToHost:
                return .transportFailure(TransportFailure(
                    kind: .tlsOrHost,
                    statusCode: nil,
                    message: "Could not reach \(provider.rawValue). Check that its server is running and the endpoint URL is right.",
                    retryable: false
                ))
            case .secureConnectionFailed, .serverCertificateUntrusted, .serverCertificateHasBadDate,
                 .serverCertificateNotYetValid:
                return .transportFailure(TransportFailure(
                    kind: .tlsOrHost,
                    statusCode: nil,
                    message: "Could not reach \(provider.rawValue) securely. Check the endpoint URL.",
                    retryable: false
                ))
            default:
                return .transportFailure(TransportFailure(
                    kind: .unknown,
                    statusCode: nil,
                    message: ProviderLimitSanitizer.sanitize(urlError.localizedDescription),
                    retryable: true
                ))
            }
        }

        return .transportFailure(TransportFailure(
            kind: .unknown,
            statusCode: nil,
            message: ProviderLimitSanitizer.sanitize(error.localizedDescription),
            retryable: false
        ))
    }

    static func userIssue(from outcome: ExecutionOutcome) -> UserIssue? {
        switch outcome {
        case .success:
            return nil
        case .missingConsent(_, let detail):
            return UserIssue(detail)
        case .automaticBlock(_, let detail, _):
            return UserIssue(detail)
        case .reviewPending(let request):
            return UserIssue("Review pending: \(request.title)")
        case .providerQuota(let state):
            return UserIssue(state.message)
        case .transportFailure(let failure):
            return UserIssue(failure.message)
        }
    }

    private static func lowercaseHeaders(_ response: HTTPURLResponse) -> [String: String] {
        var result: [String: String] = [:]
        for (key, value) in response.allHeaderFields {
            result[String(describing: key).lowercased()] = String(describing: value)
        }
        return result
    }

    private static func intHeader(_ headers: [String: String], keys: [String]) -> Int? {
        for key in keys {
            if let value = headers[key]?.trimmingCharacters(in: .whitespacesAndNewlines),
               let parsed = Int(value) {
                return parsed
            }
        }
        return nil
    }

    private static func stringHeader(_ headers: [String: String], keys: [String]) -> String? {
        for key in keys {
            if let value = headers[key]?.trimmingCharacters(in: .whitespacesAndNewlines), !value.isEmpty {
                return value
            }
        }
        return nil
    }

    private static func parseRetryAfter(_ raw: String?, now: Date) -> TimeInterval? {
        guard let value = raw?.trimmingCharacters(in: .whitespacesAndNewlines), !value.isEmpty else {
            return nil
        }
        if let seconds = TimeInterval(value) {
            return max(0, seconds)
        }
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = TimeZone(secondsFromGMT: 0)
        formatter.dateFormat = "EEE, dd MMM yyyy HH:mm:ss zzz"
        if let date = formatter.date(from: value) {
            return max(0, date.timeIntervalSince(now))
        }
        return nil
    }

    private static func parseErrorBody(_ data: Data) -> (code: String?, message: String?) {
        guard !data.isEmpty,
              let root = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return (nil, nil)
        }
        if let errorObj = root["error"] as? [String: Any] {
            let code = (errorObj["code"] as? String)
                ?? (errorObj["type"] as? String)
                ?? (errorObj["status"] as? String)
            let message = errorObj["message"] as? String
            return (code, message)
        }
        let code = (root["code"] as? String) ?? (root["type"] as? String)
        let message = (root["message"] as? String) ?? (root["detail"] as? String)
        return (code, message)
    }
}

struct AllowanceSnapshot: Equatable, Sendable, Codable {
    let bucket: AllowanceBucket
    let usagePercent: Int
    let creditState: CreditState
    let resetAt: Date?
    let provenance: ProviderMetadataProvenance

    init(bucket: AllowanceBucket,
         usagePercent: Int,
         creditState: CreditState = .unknown,
         resetAt: Date? = nil,
         provenance: ProviderMetadataProvenance = .providerHeaders) {
        self.bucket = bucket
        self.usagePercent = max(0, min(100, usagePercent))
        self.creditState = creditState
        self.resetAt = resetAt
        self.provenance = provenance
    }
}

struct UsageNotice: Identifiable, Equatable, Sendable {
    let id: UUID
    let bucket: AllowanceBucket
    let thresholdPercent: Int
    let message: String
    let fadeAfterSeconds: TimeInterval
    let isWarning: Bool

    init(id: UUID = UUID(),
         bucket: AllowanceBucket,
         thresholdPercent: Int,
         message: String,
         fadeAfterSeconds: TimeInterval = 20,
         isWarning: Bool = false) {
        self.id = id
        self.bucket = bucket
        self.thresholdPercent = thresholdPercent
        self.message = message
        self.fadeAfterSeconds = fadeAfterSeconds
        self.isWarning = isWarning
    }
}

struct PausedWorkState: Equatable, Sendable {
    let bucket: AllowanceBucket
    let usagePercent: Int
    let creditState: CreditState
    let preservedDraft: String
    let wasListening: Bool
    let message: String
}

enum UsageRecoveryAction: Equatable, Sendable {
    case continueWork
    case resumeVoice
}

enum UsageRecoveryOutcome: Equatable, Sendable {
    case resumed(draft: String, resumeListening: Bool)
    case blockedOutOfUsage(message: String)
    case notPaused
}

@MainActor
final class UsageAllowanceTracker: ObservableObject {
    static let prePauseThresholds = [10, 20, 30, 40]
    static let postPauseThresholds = [60, 70, 80, 90]
    static let noticeFadeSeconds: TimeInterval = 20

    @Published private(set) var activePause: PausedWorkState?
    @Published private(set) var activeNotice: UsageNotice?
    @Published private(set) var lastMetadata: ProviderLimitMetadata?
    @Published private(set) var snapshots: [AllowanceBucket: AllowanceSnapshot] = [:]
    @Published private(set) var sessionEndedOutOfUsage = false

    private var promptedBuckets: Set<AllowanceBucket> = []
    private var notifiedThresholds: [AllowanceBucket: Set<Int>] = [:]

    @discardableResult
    func ingest(metadata: ProviderLimitMetadata,
                currentDraft: String,
                isListening: Bool,
                creditState: CreditState = .unknown) -> ProviderLimitState? {
        lastMetadata = metadata
        if metadata.isQuotaExhaustedCode || metadata.statusCode == 402 {
            let bucket = metadata.highestReportedUsage?.bucket ?? .requests
            return record(
                AllowanceSnapshot(
                    bucket: bucket,
                    usagePercent: 100,
                    creditState: .exhausted,
                    provenance: metadata.provenance
                ),
                currentDraft: currentDraft,
                isListening: isListening
            )
        }
        guard let reported = metadata.highestReportedUsage else { return nil }
        return record(
            AllowanceSnapshot(
                bucket: reported.bucket,
                usagePercent: reported.percent,
                creditState: creditState,
                provenance: metadata.provenance
            ),
            currentDraft: currentDraft,
            isListening: isListening
        )
    }

    @discardableResult
    func record(_ snapshot: AllowanceSnapshot,
                currentDraft: String,
                isListening: Bool) -> ProviderLimitState? {
        snapshots[snapshot.bucket] = snapshot
        let percent = snapshot.usagePercent
        let bucket = snapshot.bucket

        // 100% reached: differentiate credit availability vs out-of-usage (SD-39).
        if percent >= 100 {
            switch snapshot.creditState {
            case .none, .exhausted:
                sessionEndedOutOfUsage = true
                activePause = nil
                let message = "Out of usage for \(bucket.rawValue). Retry after reset or add credits."
                activeNotice = UsageNotice(
                    bucket: bucket,
                    thresholdPercent: 100,
                    message: message,
                    fadeAfterSeconds: Self.noticeFadeSeconds,
                    isWarning: true
                )
                return ProviderLimitState(
                    kind: .quotaExhausted,
                    bucket: bucket,
                    usagePercent: 100,
                    creditState: snapshot.creditState,
                    retryAfterSeconds: nil,
                    message: message,
                    metadata: lastMetadata,
                    canResumeWithContinue: false
                )

            case .available, .usingCredits:
                let warningMessage = "Limit reached for \(bucket.rawValue) · Using credits."
                activeNotice = UsageNotice(
                    bucket: bucket,
                    thresholdPercent: 100,
                    message: warningMessage,
                    fadeAfterSeconds: Self.noticeFadeSeconds,
                    isWarning: true
                )
                // With credits, a jump straight to 100% can still prompt once if >=50% was not yet prompted.
                if !promptedBuckets.contains(bucket) {
                    promptedBuckets.insert(bucket)
                    let pause = PausedWorkState(
                        bucket: bucket,
                        usagePercent: 100,
                        creditState: .usingCredits,
                        preservedDraft: currentDraft,
                        wasListening: isListening,
                        message: "\(warningMessage) Choose Continue or press Return to keep working, or Command+D for voice."
                    )
                    activePause = pause
                    return ProviderLimitState(
                        kind: .thresholdPaused,
                        bucket: bucket,
                        usagePercent: 100,
                        creditState: .usingCredits,
                        retryAfterSeconds: nil,
                        message: pause.message,
                        metadata: lastMetadata,
                        canResumeWithContinue: true
                    )
                }
                return ProviderLimitState(
                    kind: .usingCreditsWarning,
                    bucket: bucket,
                    usagePercent: 100,
                    creditState: .usingCredits,
                    retryAfterSeconds: nil,
                    message: warningMessage,
                    metadata: lastMetadata,
                    canResumeWithContinue: true
                )

            case .unknown:
                let message = "\(bucket.rawValue) reached 100%. Wait for reset or check provider credits."
                activeNotice = UsageNotice(
                    bucket: bucket,
                    thresholdPercent: 100,
                    message: message,
                    fadeAfterSeconds: Self.noticeFadeSeconds,
                    isWarning: true
                )
                return ProviderLimitState(
                    kind: .quotaExhausted,
                    bucket: bucket,
                    usagePercent: 100,
                    creditState: .unknown,
                    retryAfterSeconds: nil,
                    message: message,
                    metadata: lastMetadata,
                    canResumeWithContinue: false
                )
            }
        }

        // First detected >= 50% threshold for each bucket pauses work and listening once until reset.
        if percent >= 50 && !promptedBuckets.contains(bucket) {
            promptedBuckets.insert(bucket)
            let message = "\(bucket.rawValue) reached \(percent)%. Work and listening paused. Press Continue or Return to resume with your draft, or Command+D for voice."
            let pause = PausedWorkState(
                bucket: bucket,
                usagePercent: percent,
                creditState: snapshot.creditState,
                preservedDraft: currentDraft,
                wasListening: isListening,
                message: message
            )
            activePause = pause
            return ProviderLimitState(
                kind: .thresholdPaused,
                bucket: bucket,
                usagePercent: percent,
                creditState: snapshot.creditState,
                retryAfterSeconds: nil,
                message: message,
                metadata: lastMetadata,
                canResumeWithContinue: true
            )
        }

        // Step notices: 10/20/30/40% before pause; 60/70/80/90% after continuing.
        let applicableThresholds = promptedBuckets.contains(bucket)
            ? Self.postPauseThresholds
            : Self.prePauseThresholds
        if let highestHit = applicableThresholds.last(where: { percent >= $0 }) {
            var seen = notifiedThresholds[bucket] ?? []
            if !seen.contains(highestHit) {
                seen.insert(highestHit)
                notifiedThresholds[bucket] = seen
                activeNotice = UsageNotice(
                    bucket: bucket,
                    thresholdPercent: highestHit,
                    message: "\(bucket.rawValue) at \(highestHit)%.",
                    fadeAfterSeconds: Self.noticeFadeSeconds,
                    isWarning: false
                )
            }
        }

        return nil
    }

    func recover(via action: UsageRecoveryAction) -> UsageRecoveryOutcome {
        if sessionEndedOutOfUsage {
            return .blockedOutOfUsage(message: "Out of usage. Retry after allowance resets or add credits.")
        }
        guard let pause = activePause else {
            return .notPaused
        }
        activePause = nil
        switch action {
        case .continueWork:
            return .resumed(draft: pause.preservedDraft, resumeListening: false)
        case .resumeVoice:
            return .resumed(draft: pause.preservedDraft, resumeListening: true)
        }
    }

    func recordReset(for bucket: AllowanceBucket) {
        promptedBuckets.remove(bucket)
        notifiedThresholds[bucket] = []
        if activePause?.bucket == bucket {
            activePause = nil
        }
        if snapshots[bucket]?.usagePercent == 100 {
            sessionEndedOutOfUsage = false
        }
        snapshots[bucket] = AllowanceSnapshot(
            bucket: bucket,
            usagePercent: 0,
            creditState: snapshots[bucket]?.creditState ?? .unknown,
            resetAt: nil,
            provenance: .usageEndpoint
        )
    }

    func clearNotice() {
        activeNotice = nil
    }
}
