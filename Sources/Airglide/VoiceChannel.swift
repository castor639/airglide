import Foundation

enum VoiceInputChannel: Equatable, Sendable {
    case voice
    case typing
}

enum PlaybackSource: Equatable, Sendable {
    case none
    case assistantSpeech
    case hostReadAloud(app: String?)
    case mediaPlayback(app: String?)
}

struct HostPlaybackState: Equatable, Sendable {
    var active: Bool
    var source: PlaybackSource
    var spokenText: String?

    static let inactive = HostPlaybackState(active: false, source: .none, spokenText: nil)

    static func assistant(text: String?) -> HostPlaybackState {
        HostPlaybackState(active: true, source: .assistantSpeech, spokenText: text)
    }

    static func hostReadAloud(app: String? = nil, text: String? = nil) -> HostPlaybackState {
        HostPlaybackState(active: true, source: .hostReadAloud(app: app), spokenText: text)
    }

    static func media(app: String? = nil, text: String? = nil) -> HostPlaybackState {
        HostPlaybackState(active: true, source: .mediaPlayback(app: app), spokenText: text)
    }
}

enum VoiceChannelState: Equatable, Sendable {
    case idle
    case listening
    case mutedForTyping
    case pausedForPlayback(PlaybackSource)
    case recovering(attempt: Int)
    case failed(String)
}

enum SpeechLocale {
    private static let trimCharacters: CharacterSet = {
        var set = CharacterSet.whitespacesAndNewlines
        set.formUnion(.punctuationCharacters)
        set.insert(charactersIn: "。，？！、；：“”‘’「」『』（）【】《》〈〉…—–·")
        return set
    }()

    private static let bargeInCommands: Set<String> = [
        "stop", "stop listening", "disconnect", "cancel", "pause", "be quiet", "quiet",
        "停止", "停", "停下", "停止监听", "断开", "取消", "别说了", "闭嘴", "暂停", "静音"
    ]

    static func whisperLanguageCode(for locale: Locale?) -> String? {
        guard let locale else { return "auto" }
        let raw = locale.identifier.replacingOccurrences(of: "_", with: "-").lowercased()
        if raw.isEmpty || raw == "auto" { return "auto" }
        if raw.hasPrefix("zh") { return "zh" }
        if let code = locale.language.languageCode?.identifier.lowercased(), !code.isEmpty {
            return code
        }
        return raw.split(separator: "-").first.map(String.init)
    }

    static func candidateIdentifiers(for locale: Locale) -> [String] {
        let normalized = locale.identifier.replacingOccurrences(of: "_", with: "-")
        let lower = normalized.lowercased()
        var candidates: [String] = [normalized]
        if lower == "zh-cn" || lower == "zh-hans" || lower == "zh-hans-cn" || lower == "zh" {
            candidates.append(contentsOf: ["zh-Hans-CN", "zh-Hans", "zh-CN"])
        } else if lower == "zh-tw" || lower == "zh-hant" || lower == "zh-hant-tw" {
            candidates.append(contentsOf: ["zh-Hant-TW", "zh-Hant", "zh-TW"])
        } else if lower == "zh-hk" || lower == "zh-hant-hk" {
            candidates.append(contentsOf: ["zh-Hant-HK", "zh-HK", "zh-Hant"])
        } else if let lang = locale.language.languageCode?.identifier, !lang.isEmpty {
            candidates.append(lang)
        }
        var seen = Set<String>()
        return candidates.filter { seen.insert($0.lowercased()).inserted }
    }

    static func resolve(_ requested: Locale?,
                        supported: Set<Locale>,
                        onDeviceSupported: (Locale) -> Bool,
                        fallback: Locale = .current) -> Locale? {
        let byLower = Dictionary(
            supported.map { ($0.identifier.replacingOccurrences(of: "_", with: "-").lowercased(), $0) },
            uniquingKeysWith: { first, _ in first }
        )

        func match(_ locale: Locale) -> Locale? {
            for id in candidateIdentifiers(for: locale) {
                let key = id.lowercased()
                if let exact = byLower[key], onDeviceSupported(exact) {
                    return exact
                }
            }
            if let lang = locale.language.languageCode?.identifier.lowercased() {
                let sameLanguage = supported
                    .filter { $0.language.languageCode?.identifier.lowercased() == lang }
                    .sorted { $0.identifier < $1.identifier }
                if let match = sameLanguage.first(where: onDeviceSupported) {
                    return match
                }
            }
            return onDeviceSupported(locale) ? locale : nil
        }

        if let requested {
            return match(requested)
        }
        if let resolved = match(fallback) {
            return resolved
        }
        return supported
            .sorted { $0.identifier < $1.identifier }
            .first(where: onDeviceSupported)
    }

    static func normalizeTranscript(_ text: String) -> String {
        let trimmed = text.trimmingCharacters(in: trimCharacters)
        guard !trimmed.isEmpty else { return "" }
        let scalars = Array(trimmed.lowercased().unicodeScalars)
        var result = ""
        result.reserveCapacity(trimmed.count)
        var pendingSpace = false
        var lastWasCJK = false

        for scalar in scalars {
            if trimCharacters.contains(scalar) {
                if !result.isEmpty { pendingSpace = true }
                continue
            }
            let cjk = isCJK(scalar)
            if pendingSpace {
                if !(lastWasCJK && cjk) {
                    result.append(" ")
                }
                pendingSpace = false
            }
            result.unicodeScalars.append(scalar)
            lastWasCJK = cjk
        }
        return result.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    static func isBargeInControlCommand(_ text: String) -> Bool {
        let normalized = normalizeTranscript(text)
        return !normalized.isEmpty && bargeInCommands.contains(normalized)
    }

    static func playbackOverlap(candidate: String, reference: String) -> Double {
        let cand = normalizeTranscript(candidate)
        let ref = normalizeTranscript(reference)
        guard !cand.isEmpty, !ref.isEmpty else { return 0 }
        if cand == ref { return 1.0 }
        if ref.contains(cand) && cand.count >= 4 { return 1.0 }
        if cand.contains(ref) && ref.count >= 4 {
            return Double(ref.count) / Double(cand.count)
        }

        let candTokens = similarityUnits(cand)
        let refTokens = Set(similarityUnits(ref))
        guard !candTokens.isEmpty, !refTokens.isEmpty else { return 0 }
        let hits = candTokens.filter { refTokens.contains($0) }.count
        return Double(hits) / Double(candTokens.count)
    }

    private static func similarityUnits(_ normalized: String) -> [String] {
        var units: [String] = []
        var latinBuffer = ""

        func flushLatin() {
            if !latinBuffer.isEmpty {
                units.append(latinBuffer)
                latinBuffer = ""
            }
        }

        var cjkChars: [Character] = []
        func flushCJK() {
            guard !cjkChars.isEmpty else { return }
            if cjkChars.count == 1 {
                units.append(String(cjkChars[0]))
            } else {
                for index in 0..<(cjkChars.count - 1) {
                    units.append(String([cjkChars[index], cjkChars[index + 1]]))
                }
            }
            cjkChars.removeAll(keepingCapacity: true)
        }

        for char in normalized {
            if char.isWhitespace {
                flushLatin()
                flushCJK()
            } else if char.unicodeScalars.allSatisfy(isCJK) {
                flushLatin()
                cjkChars.append(char)
            } else {
                flushCJK()
                latinBuffer.append(char)
            }
        }
        flushLatin()
        flushCJK()
        return units
    }

    private static func isCJK(_ scalar: UnicodeScalar) -> Bool {
        switch scalar.value {
        case 0x4E00...0x9FFF, // CJK Unified Ideographs
             0x3400...0x4DBF, // CJK Extension A
             0x3040...0x30FF, // Hiragana & Katakana
             0xAC00...0xD7AF: // Hangul
            return true
        default:
            return false
        }
    }
}

enum TranscriptDecision: Equatable, Sendable {
    case emit(String, final: Bool)
    case ignore
}

struct TranscriptDeduplicator {
    var window: Duration = .milliseconds(1200)
    private var lastPartial = ""
    private var lastFinalNormalized: String?
    private var lastFinalAt: ContinuousClock.Instant?
    private var taskFinalized = false

    init(window: Duration = .milliseconds(1200)) {
        self.window = window
    }

    var isTaskFinalized: Bool { taskFinalized }

    mutating func beginTurn() {
        lastPartial = ""
        taskFinalized = false
    }

    mutating func discardPartial() {
        lastPartial = ""
        taskFinalized = false
    }

    mutating func reset() {
        lastPartial = ""
        lastFinalNormalized = nil
        lastFinalAt = nil
        taskFinalized = false
    }

    mutating func accept(_ rawText: String,
                         final: Bool,
                         now: ContinuousClock.Instant = .now) -> TranscriptDecision {
        let trimmed = rawText.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty {
            guard final, !taskFinalized else { return .ignore }
            taskFinalized = true
            lastPartial = ""
            return .emit("", final: true)
        }

        if !final {
            guard !taskFinalized else { return .ignore }
            if trimmed == lastPartial { return .ignore }
            lastPartial = trimmed
            return .emit(trimmed, final: false)
        }

        guard !taskFinalized else { return .ignore }
        taskFinalized = true
        lastPartial = ""

        let normalized = SpeechLocale.normalizeTranscript(trimmed)
        if normalized.isEmpty {
            return .emit("", final: true)
        }
        if let prev = lastFinalNormalized,
           let prevTime = lastFinalAt,
           now - prevTime < window,
           prev == normalized {
            return .ignore
        }
        lastFinalNormalized = normalized
        lastFinalAt = now
        return .emit(trimmed, final: true)
    }
}

enum PlaybackDecision: Equatable, Sendable {
    case allow
    case allowBargeIn
    case suppressHostPlayback
    case suppressEcho
}

struct HostPlaybackGate {
    var tailGuard: Duration = .milliseconds(450)
    var echoWindow: Duration = .seconds(4)
    var overlapThreshold: Double = 0.60
    var suppressUnknownHostAudio: Bool = true

    private(set) var state: HostPlaybackState = .inactive
    private var lastEndedAt: ContinuousClock.Instant?
    private var recentPlaybackTexts: [(normalized: String, recordedAt: ContinuousClock.Instant)] = []

    init(tailGuard: Duration = .milliseconds(450),
         echoWindow: Duration = .seconds(4),
         overlapThreshold: Double = 0.60,
         suppressUnknownHostAudio: Bool = true) {
        self.tailGuard = tailGuard
        self.echoWindow = echoWindow
        self.overlapThreshold = overlapThreshold
        self.suppressUnknownHostAudio = suppressUnknownHostAudio
    }

    mutating func update(_ newState: HostPlaybackState, now: ContinuousClock.Instant = .now) {
        if newState.active, let spoken = newState.spokenText {
            let normalized = SpeechLocale.normalizeTranscript(spoken)
            if !normalized.isEmpty {
                recentPlaybackTexts.append((normalized, now))
                if recentPlaybackTexts.count > 8 {
                    recentPlaybackTexts.removeFirst(recentPlaybackTexts.count - 8)
                }
            }
        }
        if state.active && !newState.active {
            lastEndedAt = now
        }
        state = newState
        prune(now: now)
    }

    mutating func reset() {
        state = .inactive
        lastEndedAt = nil
        recentPlaybackTexts.removeAll()
    }

    func isAudioGated(now: ContinuousClock.Instant = .now) -> Bool {
        if state.active {
            if state.source == .assistantSpeech { return true }
            let hasReferenceText = !(state.spokenText?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ?? true)
            if suppressUnknownHostAudio && !hasReferenceText { return true }
            return false
        }
        if let ended = lastEndedAt, now - ended < tailGuard {
            return true
        }
        return false
    }

    mutating func evaluate(transcript: String, now: ContinuousClock.Instant = .now) -> PlaybackDecision {
        prune(now: now)
        if SpeechLocale.isBargeInControlCommand(transcript) {
            return state.active ? .allowBargeIn : .allow
        }
        if matchesRecentPlayback(transcript) {
            return .suppressEcho
        }
        if state.active {
            if state.source == .assistantSpeech {
                return .suppressHostPlayback
            }
            let hasReferenceText = !(state.spokenText?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ?? true)
            if suppressUnknownHostAudio && !hasReferenceText {
                return .suppressHostPlayback
            }
        }
        if let ended = lastEndedAt, now - ended < tailGuard, recentPlaybackTexts.isEmpty {
            return .suppressHostPlayback
        }
        return .allow
    }

    private func matchesRecentPlayback(_ transcript: String) -> Bool {
        if state.active, let current = state.spokenText,
           SpeechLocale.playbackOverlap(candidate: transcript, reference: current) >= overlapThreshold {
            return true
        }
        for item in recentPlaybackTexts {
            if SpeechLocale.playbackOverlap(candidate: transcript, reference: item.normalized) >= overlapThreshold {
                return true
            }
        }
        return false
    }

    private mutating func prune(now: ContinuousClock.Instant) {
        recentPlaybackTexts.removeAll { now - $0.recordedAt > echoWindow }
    }
}

enum SpeechErrorClass: Equatable, Sendable {
    case idleNoSpeech
    case cancelled
    case transient
    case fatal(String)
}

struct SpeechErrorPolicy {
    var maxRetries: Int = 3
    var backoffDurations: [Duration] = [
        .milliseconds(150),
        .milliseconds(400),
        .milliseconds(900)
    ]
    private(set) var consecutiveFailures: Int = 0

    init(maxRetries: Int = 3,
         backoffDurations: [Duration] = [
            .milliseconds(150),
            .milliseconds(400),
            .milliseconds(900)
         ]) {
        self.maxRetries = maxRetries
        self.backoffDurations = backoffDurations
    }

    /// What to do when Apple's on-device recognizer refuses because Dictation is off.
    static let dictationOffMessage = "Dictation is off. Turn it on in System Settings, under Keyboard, then tap the mic."

    /// Apple's on-device recognizer answers "Siri and Dictation are disabled" with this domain and code,
    /// while its availability flags still say it is ready.
    static func isDictationOff(_ error: Error) -> Bool {
        let nsError = error as NSError
        return nsError.domain == "kLSRErrorDomain" && nsError.code == 201
    }

    /// An error with no known cause, named by its domain and code so it can be reported.
    static func unknownErrorMessage(_ error: Error) -> String {
        let nsError = error as NSError
        return "Speech recognition stopped (\(nsError.domain) \(nsError.code)). Tap the mic to retry."
    }

    static func classify(_ error: Error) -> SpeechErrorClass {
        if error is CancellationError { return .cancelled }
        if let issue = error as? UserIssue {
            return .fatal(issue.localizedDescription)
        }
        let nsError = error as NSError
        if nsError.domain == "kAFAssistantErrorDomain" {
            switch nsError.code {
            case 1110:
                return .idleNoSpeech
            case 209, 216, 301:
                return .cancelled
            case 203, 1101, 1107:
                return .transient
            default:
                break
            }
        }
        if nsError.domain == NSCocoaErrorDomain && nsError.code == NSUserCancelledError {
            return .cancelled
        }
        if nsError.domain == "SFSpeechErrorDomain" || nsError.domain == "com.apple.Speech" {
            return .transient
        }
        if isDictationOff(error) {
            return .fatal(dictationOffMessage)
        }
        return .fatal(unknownErrorMessage(error))
    }

    mutating func recordSuccess() {
        consecutiveFailures = 0
    }

    mutating func reset() {
        consecutiveFailures = 0
    }

    mutating func nextRetryDelay() -> Duration? {
        guard consecutiveFailures < maxRetries else { return nil }
        let index = min(consecutiveFailures, max(0, backoffDurations.count - 1))
        consecutiveFailures += 1
        return backoffDurations.isEmpty ? .milliseconds(200) : backoffDurations[index]
    }
}
