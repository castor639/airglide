import AVFoundation

enum SpeechSelectionMode: String, Codable, Equatable, CaseIterable {
    case allReplies
    case selectedOnly

    var title: String {
        switch self {
        case .allReplies: return "All final replies"
        case .selectedOnly: return "Selected content only"
        }
    }
}

struct VoiceSettings: Codable, Equatable {
    static let account = "ElevenLabs speech output"
    static let storageKey = "spokenReplies"
    var enabled = false
    var voiceID = "JBFqnCBsd6RMkjVDRZzb"
    var model = "eleven_flash_v2_5"
    var mode: SpeechSelectionMode = .allReplies
    var voiceName = ""
    var fallbackToLocalSpeech = false
    /// Lets Apple's servers recognize spoken commands when this Mac can't: Dictation is off, or the
    /// language has no on-device model. Off unless the person turns it on, so audio stays on the Mac.
    var serverRecognition = false

    static func load(from defaults: UserDefaults = .standard) -> Self {
        guard let data = defaults.data(forKey: storageKey),
              let stored = try? JSONDecoder().decode(Self.self, from: data) else { return Self() }
        return stored
    }

    func save(to defaults: UserDefaults = .standard) throws {
        defaults.set(try JSONEncoder().encode(self), forKey: Self.storageKey)
    }

    var hasValidVoiceID: Bool {
        let id = voiceID.trimmingCharacters(in: .whitespacesAndNewlines)
        return !id.isEmpty && id.count <= 128 &&
            id.allSatisfy { $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "-" || $0 == "_") }
    }

    /// What turning on serverRecognition sends, and when.
    static let serverRecognitionNote = "Off by default. With this on, what you say is sent to Apple for recognition whenever Dictation is off or your language can’t be recognized on this Mac."

    func normalized() -> VoiceSettings {
        var copy = self
        copy.voiceID = voiceID.trimmingCharacters(in: .whitespacesAndNewlines)
        copy.model = model.trimmingCharacters(in: .whitespacesAndNewlines)
        copy.voiceName = voiceName.trimmingCharacters(in: .whitespacesAndNewlines)
        return copy
    }
}

extension VoiceSettings {
    private enum CodingKeys: String, CodingKey {
        case enabled, voiceID, model, mode, voiceName, fallbackToLocalSpeech, serverRecognition
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        let defaults = VoiceSettings()
        enabled = try container.decodeIfPresent(Bool.self, forKey: .enabled) ?? defaults.enabled
        voiceID = try container.decodeIfPresent(String.self, forKey: .voiceID) ?? defaults.voiceID
        model = try container.decodeIfPresent(String.self, forKey: .model) ?? defaults.model
        mode = try container.decodeIfPresent(SpeechSelectionMode.self, forKey: .mode) ?? defaults.mode
        voiceName = try container.decodeIfPresent(String.self, forKey: .voiceName) ?? defaults.voiceName
        fallbackToLocalSpeech = try container.decodeIfPresent(Bool.self, forKey: .fallbackToLocalSpeech) ?? defaults.fallbackToLocalSpeech
        serverRecognition = try container.decodeIfPresent(Bool.self, forKey: .serverRecognition) ?? defaults.serverRecognition
    }
}

protocol SpeechSynthesizing: Sendable {
    func audio(_ text: String, settings: VoiceSettings) async throws -> Data
}

@MainActor
protocol AudioPlaying {
    func play(_ data: Data, onLevel: @escaping (Double) -> Void) async throws
}

@MainActor
protocol LocalSpeechPlaying {
    func speak(_ text: String, onLevel: @escaping (Double) -> Void) async throws
    func stop()
}

struct ElevenLabs: SpeechSynthesizing, Sendable {
    /// The saved key is read once and then kept in memory, like a model's key.
    static func load(keys: KeyMemory = .shared) async throws -> ElevenLabs {
        try ElevenLabs(key: keys.read(account: VoiceSettings.account))
    }

    struct Voice: Decodable, Identifiable, Equatable, Sendable {
        let voice_id: String
        let name: String
        var id: String { voice_id }
    }

    private struct Page: Decodable {
        let voices: [Voice]
        let next_page_token: String?
    }

    private struct TransportError: Error {
        let issue: UserIssue
        let retryable: Bool
    }

    private static let network = URLSession(configuration: .ephemeral, delegate: RedirectPolicy(), delegateQueue: nil)
    private let key: String
    private let session: URLSession

    init(key: String, session: URLSession = ElevenLabs.network) throws {
        guard !key.isEmpty, key.allSatisfy({ $0.isASCII && !$0.isWhitespace && !$0.isNewline }) else {
            throw UserIssue("Enter your ElevenLabs API key in Voice settings.")
        }
        self.key = key
        self.session = session
    }

    func speechRequest(_ text: String, settings: VoiceSettings) throws -> URLRequest {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            throw UserIssue("There is no text selected to speak.")
        }
        let normalized = settings.normalized()
        let id = normalized.voiceID
        guard normalized.hasValidVoiceID,
              let url = URL(string: "https://api.elevenlabs.io/v1/text-to-speech/\(id)?output_format=mp3_44100_128")
        else { throw UserIssue("Enter an ElevenLabs voice ID.") }
        let model = normalized.model
        guard !model.isEmpty, model.allSatisfy({ $0.isASCII && !$0.isWhitespace && !$0.isNewline }) else {
            throw UserIssue("Select an ElevenLabs speech model.")
        }
        var request = URLRequest(url: url, timeoutInterval: 30)
        request.httpMethod = "POST"
        request.setValue(key, forHTTPHeaderField: "xi-api-key")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.setValue("audio/mpeg", forHTTPHeaderField: "Accept")
        request.httpBody = try JSONEncoder().encode(["text": trimmed, "model_id": model])
        return request
    }

    func voices() async throws -> [Voice] {
        var url = URL(string: "https://api.elevenlabs.io/v2/voices")!
        url.append(queryItems: [URLQueryItem(name: "page_size", value: "100")])
        var voices: [Voice] = []
        var tokens = Set<String>()
        var next: String?
        repeat {
            var page = url
            if let next { page.append(queryItems: [URLQueryItem(name: "next_page_token", value: next)]) }
            var request = URLRequest(url: page, timeoutInterval: 20)
            request.setValue(key, forHTTPHeaderField: "xi-api-key")
            let result = try JSONDecoder().decode(Page.self, from: await fetch(request, retries: 0, retryDelay: .zero))
            voices += result.voices
            guard let token = result.next_page_token, !token.isEmpty, tokens.insert(token).inserted else { break }
            next = token
        } while true
        return voices.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    func audio(_ text: String, settings: VoiceSettings) async throws -> Data {
        try await audio(text, settings: settings, retries: 0, retryDelay: .milliseconds(250))
    }

    func audio(_ text: String, settings: VoiceSettings, retries: Int,
               retryDelay: Duration = .milliseconds(250)) async throws -> Data {
        try await fetch(speechRequest(text, settings: settings), retries: max(0, retries), retryDelay: retryDelay)
    }

    private func fetch(_ request: URLRequest, retries: Int, retryDelay: Duration) async throws -> Data {
        var attempt = 0
        while true {
            try Task.checkCancellation()
            do {
                return try await fetchOnce(request)
            } catch let error as TransportError where error.retryable && attempt < retries {
                attempt += 1
                if retryDelay > .zero {
                    try await Task.sleep(for: retryDelay)
                }
            } catch let error as TransportError {
                throw error.issue
            } catch is CancellationError {
                throw CancellationError()
            } catch let error as URLError where error.code == .cancelled {
                throw CancellationError()
            } catch let error as URLError where attempt < retries && isTransient(error) {
                attempt += 1
                if retryDelay > .zero {
                    try await Task.sleep(for: retryDelay)
                }
            }
        }
    }

    private func fetchOnce(_ request: URLRequest) async throws -> Data {
        try Task.checkCancellation()
        let (data, response) = try await session.data(for: request)
        try Task.checkCancellation()
        switch (response as? HTTPURLResponse)?.statusCode {
        case 200:
            guard !data.isEmpty else {
                throw TransportError(issue: UserIssue("ElevenLabs returned empty audio."), retryable: true)
            }
            return data
        case 401, 403:
            throw TransportError(issue: UserIssue("Check the ElevenLabs key, permissions and available credits."), retryable: false)
        case 404, 422:
            throw TransportError(issue: UserIssue("Check the ElevenLabs voice ID and speech model."), retryable: false)
        case 429:
            throw TransportError(issue: UserIssue("ElevenLabs rate limit reached. Try again shortly."), retryable: true)
        case let code? where (500...599).contains(code):
            throw TransportError(issue: UserIssue("ElevenLabs is temporarily unavailable. Try again shortly."), retryable: true)
        default:
            throw TransportError(issue: UserIssue("ElevenLabs couldn’t complete the request."), retryable: false)
        }
    }

    private func isTransient(_ error: URLError) -> Bool {
        switch error.code {
        case .timedOut, .networkConnectionLost, .cannotConnectToHost, .notConnectedToInternet:
            return true
        default:
            return false
        }
    }
}

@MainActor
enum Speaker {
    static func play(_ data: Data, onLevel: (Double) -> Void = { _ in }) async throws {
        try Task.checkCancellation()
        let player = try AVAudioPlayer(data: data)
        player.isMeteringEnabled = true
        guard player.play() else { throw UserIssue("Select an audio output in macOS Sound settings.") }
        defer {
            player.stop()
            onLevel(0)
        }
        while player.isPlaying {
            try Task.checkCancellation()
            player.updateMeters()
            onLevel(min(1, pow(10, Double(player.averagePower(forChannel: 0)) / 30)))
            try await Task.sleep(for: .milliseconds(32))
        }
    }
}

@MainActor
struct SystemAudioPlayer: AudioPlaying {
    func play(_ data: Data, onLevel: @escaping (Double) -> Void) async throws {
        try await Speaker.play(data, onLevel: onLevel)
    }
}

@MainActor
final class SystemLocalSpeech: NSObject, LocalSpeechPlaying, AVSpeechSynthesizerDelegate {
    private let synthesizer = AVSpeechSynthesizer()
    private var continuation: CheckedContinuation<Void, Error>?
    private var activeGeneration: UInt64 = 0
    private var activeUtterance: AVSpeechUtterance?

    override init() {
        super.init()
        synthesizer.delegate = self
    }

    func speak(_ text: String, onLevel: @escaping (Double) -> Void) async throws {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { throw UserIssue("There is no text selected to speak.") }
        try Task.checkCancellation()
        stop()
        activeGeneration &+= 1
        let token = activeGeneration
        let utterance = AVSpeechUtterance(string: trimmed)
        activeUtterance = utterance
        onLevel(0.35)
        defer {
            if activeGeneration == token {
                stop(matching: token)
                onLevel(0)
            }
        }
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
                guard self.activeGeneration == token else {
                    cont.resume(throwing: CancellationError())
                    return
                }
                self.continuation = cont
                self.synthesizer.speak(utterance)
            }
        } onCancel: {
            Task { @MainActor in
                self.stop(matching: token)
            }
        }
    }

    func stop() {
        stop(matching: nil)
    }

    private func stop(matching token: UInt64?) {
        if let token, token != activeGeneration { return }
        activeGeneration &+= 1
        activeUtterance = nil
        if synthesizer.isSpeaking {
            synthesizer.stopSpeaking(at: .immediate)
        }
        if let cont = continuation {
            continuation = nil
            cont.resume(throwing: CancellationError())
        }
    }

    nonisolated func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didFinish utterance: AVSpeechUtterance) {
        let id = ObjectIdentifier(utterance)
        Task { @MainActor in
            guard let active = self.activeUtterance, ObjectIdentifier(active) == id else { return }
            self.activeUtterance = nil
            guard let cont = self.continuation else { return }
            self.continuation = nil
            cont.resume()
        }
    }

    nonisolated func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didCancel utterance: AVSpeechUtterance) {
        let id = ObjectIdentifier(utterance)
        Task { @MainActor in
            guard let active = self.activeUtterance, ObjectIdentifier(active) == id else { return }
            self.activeUtterance = nil
            guard let cont = self.continuation else { return }
            self.continuation = nil
            cont.resume(throwing: CancellationError())
        }
    }
}
