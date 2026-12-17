import AVFoundation

extension CommandLine {
    static func value(_ option: String) -> String? {
        guard let i = arguments.firstIndex(of: option), i + 1 < arguments.count else { return nil }
        return arguments[i + 1]
    }
}

// The mic and file reader feed the same detector, measured in samples, not UI ticks.
struct Utterance {
    var voiceThreshold: Double = 0.065
    // The same pause ends a sentence in both speech engines.
    var silenceSeconds: Double = VoiceEndpoint.Timing.launch.pause.inSeconds
    var maxSeconds: Double = 18
    var minVoicedSeconds: Double = 0.12
    var leadInSeconds: Double = 0.18

    private var samples: [Float] = []
    private var voiced = 0
    private var quiet = 0

    var isSpeaking: Bool { voiced > 0 }

    mutating func reset() {
        samples.removeAll(keepingCapacity: false)
        voiced = 0
        quiet = 0
    }

    mutating func flush(rate: Double) -> [Float]? {
        defer { reset() }
        return Double(voiced) > rate * minVoicedSeconds ? samples : nil
    }

    mutating func append(_ chunk: [Float], rate: Double, level: Double) -> [Float]? {
        samples.append(contentsOf: chunk)
        if level > voiceThreshold {
            voiced += chunk.count
            quiet = 0
        } else {
            quiet += chunk.count
        }
        if voiced == 0 {
            samples = Array(samples.suffix(Int(rate * leadInSeconds)))
            return nil
        }
        guard Double(quiet) >= rate * silenceSeconds || Double(samples.count) >= rate * maxSeconds else { return nil }
        defer { reset() }
        return Double(voiced) > rate * minVoicedSeconds ? samples : nil
    }
}

/// What Whisper writes for audio that holds no request. Near silence or a short noise often comes back as
/// a stock phrase such as "you" or "Thank you.", and Whisper sometimes writes a sentence twice.
enum WhisperArtefact {
    /// Whisper's stock phrases. Heard alone in short or faint audio, they are no request.
    static let stockPhrases: Set<String> = [
        "you", "thank you", "thanks for watching", "thank you for watching", "bye", "bye bye"
    ]
    /// Audio shorter than this, counting the pause that ended it, is short.
    static let shortSeconds = 1.5

    /// The words to pass on, or nil when the transcript holds nothing that was said.
    /// A loud, deliberate "thank you" is kept.
    /// - Parameter threshold: the input level that starts an utterance.
    static func clean(_ transcript: String, samples: [Float], rate: Double, threshold: Double) -> String? {
        let text = collapsingRepeats(removingLabels(transcript.trimmingCharacters(in: .whitespacesAndNewlines)))
        // Lone punctuation, or nothing but labels such as [BLANK_AUDIO] or (music), is no speech.
        guard text.contains(where: { $0.isLetter || $0.isNumber }) else { return nil }
        guard isStockPhrase(text) else { return text }
        let seconds = rate > 0 ? Double(samples.count) / rate : 0
        return seconds < shortSeconds || isFaint(samples, rate: rate, threshold: threshold) ? nil : text
    }

    /// True when every sentence is a stock phrase: "Thank you.", or "Thank you. Thank you." said twice.
    private static func isStockPhrase(_ text: String) -> Bool {
        let said = Set(sentences(in: text).map { SpeechLocale.normalizeTranscript(String($0)) }.filter { !$0.isEmpty })
        return !said.isEmpty && said.isSubset(of: stockPhrases)
    }

    /// The transcript without the labels Whisper writes for sounds that are not speech: a tag in square brackets,
    /// such as [BLANK_AUDIO] or [Music], that stands as a word of its own, and a line that holds only a tag in
    /// parentheses, such as (upbeat music). The words around a label stay, so "[Music] Open Safari [Music]" is
    /// "Open Safari", while "f(x) = 2" and "Call me (maybe) later" come back unchanged.
    static func removingLabels(_ text: String) -> String {
        let tag = #"(?<!\S)\[[^\[\]\n]*\](?!\w)"#
        let lines = text.components(separatedBy: "\n")
        let labelled = lines.contains { line in
            line.range(of: tag, options: .regularExpression) != nil || isParenthesizedLabel(line)
        }
        guard labelled else { return text }
        return lines
            .filter { !isParenthesizedLabel($0) }
            .map { line in
                line.replacingOccurrences(of: tag, with: " ", options: .regularExpression)
                    .split(whereSeparator: { $0 == " " || $0 == "\t" })
                    .joined(separator: " ")
            }
            .filter { $0.contains(where: { $0.isLetter || $0.isNumber }) }
            .joined(separator: "\n")
    }

    /// Keeps one of each run of identical sentences: "Speech under voice control. Speech under voice control."
    /// is said once. A short sentence such as "No." may be said again on purpose, so its repeats stay.
    /// Text without a repeated sentence comes back unchanged.
    static func collapsingRepeats(_ text: String) -> String {
        let pieces = sentences(in: text)
        var kept: [Substring] = []
        var previous = ""
        for piece in pieces {
            let words = SpeechLocale.normalizeTranscript(String(piece))
            if words == previous && isLong(words) { continue }
            kept.append(piece)
            if !words.isEmpty { previous = words }
        }
        guard kept.count < pieces.count else { return text }
        return kept.joined().trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// Three words or more, or three characters or more of writing without spaces, such as Chinese.
    private static func isLong(_ words: String) -> Bool {
        let count = words.split(separator: " ").count
        return count >= 3 || (count == 1 && words.count >= 3 && words.unicodeScalars.contains { $0.properties.isIdeographic })
    }

    /// True when the loudest moment stays near the room's noise: under twice the quietest moment of the
    /// same audio, or twice the level that starts an utterance when the room is quieter than that.
    static func isFaint(_ samples: [Float], rate: Double, threshold: Double) -> Bool {
        let window = max(1, Int(rate * 0.03))
        var loudest = 0.0
        var quietest = Double.infinity
        var start = 0
        while start + window <= samples.count {
            var sum = 0.0
            for index in start..<(start + window) {
                sum += Double(samples[index]) * Double(samples[index])
            }
            // The same 0...1 scale the utterance detector reads.
            let level = min(1, (sum / Double(window)).squareRoot() * 10)
            loudest = max(loudest, level)
            quietest = min(quietest, level)
            start += window
        }
        guard loudest > 0 else { return true }
        return loudest < max(quietest, threshold) * 2
    }

    private static func isParenthesizedLabel(_ line: String) -> Bool {
        line.range(of: #"^\s*\([^()]*\)\s*$"#, options: .regularExpression) != nil
    }

    /// The text cut after each sentence's end mark, each piece keeping the spaces after it.
    /// A mark ends a sentence only before a space or at the end, so "10.30" and "p.m." stay whole.
    private static func sentences(in text: String) -> [Substring] {
        let marks: Set<Character> = [".", "!", "?", "…", "。", "！", "？"]
        let wideMarks: Set<Character> = ["。", "！", "？"]
        var pieces: [Substring] = []
        var start = text.startIndex
        var index = text.startIndex
        while index < text.endIndex {
            guard marks.contains(text[index]) else {
                index = text.index(after: index)
                continue
            }
            var end = text.index(after: index)
            while end < text.endIndex, marks.contains(text[end]) { end = text.index(after: end) }
            if end == text.endIndex || text[end].isWhitespace || wideMarks.contains(text[index]) {
                while end < text.endIndex, text[end].isWhitespace { end = text.index(after: end) }
                pieces.append(text[start..<end])
                start = end
            }
            index = end
        }
        if start < text.endIndex { pieces.append(text[start...]) }
        return pieces
    }
}

@MainActor
final class LocalSpeech {
    typealias Transcriber = @Sendable ([Float], Double, String, String?) async throws -> String

    private var detector = Utterance()
    private var engine: AVAudioEngine?
    private var decode: Task<Void, Never>?
    private var generation = UUID()
    private var active = false
    private(set) var muted = false
    private(set) var inputChannel: VoiceInputChannel = .voice
    private(set) var locale: Locale?
    private(set) var state: VoiceChannelState = .idle {
        didSet {
            if state != oldValue { onStateChange?(state) }
        }
    }

    var onStateChange: ((VoiceChannelState) -> Void)?
    var typedSwitchGuard: Duration = .milliseconds(350)

    private let transcriber: Transcriber
    private let realtimeFilePlayback: Bool
    private var deduplicator: TranscriptDeduplicator
    private var playbackGate: HostPlaybackGate
    private var errorPolicy: SpeechErrorPolicy
    private var typedGuardUntil: ContinuousClock.Instant?

    var hostPlayback: HostPlaybackState { playbackGate.state }

    convenience init() {
        let cliLang = CommandLine.value("--whisper-lang")
        let initialLocale = cliLang.map { Locale(identifier: $0) }
        self.init(transcriber: nil, realtimeFilePlayback: true, locale: initialLocale)
    }

    init(transcriber: Transcriber? = nil,
         realtimeFilePlayback: Bool = true,
         locale: Locale? = nil,
         deduplicator: TranscriptDeduplicator = TranscriptDeduplicator(),
         playbackGate: HostPlaybackGate = HostPlaybackGate(),
         errorPolicy: SpeechErrorPolicy = SpeechErrorPolicy()) {
        self.transcriber = transcriber ?? { samples, rate, model, language in
            try await Self.transcribe(samples, rate: rate, model: model, language: language)
        }
        self.realtimeFilePlayback = realtimeFilePlayback
        self.locale = locale
        self.deduplicator = deduplicator
        self.playbackGate = playbackGate
        self.errorPolicy = errorPolicy
    }

    func muteMicrophone(_ value: Bool) {
        guard active || engine != nil else { return }
        muted = value
        inputChannel = value ? .typing : .voice
        detector.reset()
        if active {
            if muted {
                state = .mutedForTyping
            } else if playbackGate.isAudioGated() {
                state = .pausedForPlayback(playbackGate.state.source)
            } else {
                state = .listening
            }
        }
    }

    func setLocale(_ newLocale: Locale?) {
        locale = newLocale
    }

    func setHostPlayback(_ newState: HostPlaybackState) {
        playbackGate.update(newState)
        if playbackGate.isAudioGated() {
            detector.reset()
            if active && !muted {
                state = .pausedForPlayback(newState.active ? newState.source : .none)
            }
        } else if active && !muted {
            state = .listening
        }
    }

    func notifyTypedInput(_ text: String) {
        guard !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        typedGuardUntil = ContinuousClock.now + typedSwitchGuard
        discardPartial()
    }

    func discardPartial() {
        detector.reset()
        deduplicator.discardPartial()
    }

    func stop() {
        active = false
        muted = false
        inputChannel = .voice
        typedGuardUntil = nil
        generation = UUID()
        engine?.stop()
        engine?.inputNode.removeTap(onBus: 0)
        engine = nil
        decode?.cancel()
        decode = nil
        detector.reset()
        deduplicator.reset()
        errorPolicy.reset()
        state = .idle
    }

    func start(model: String, file: String?, sounds: SoundMonitor, onText: @escaping (String) -> Void,
               onLevel: @escaping (Double) -> Void, onError: @escaping (String) -> Void,
               onEnd: @escaping () -> Void) async throws {
        stop()
        try Task.checkCancellation()
        let token = generation
        active = true
        state = muted ? .mutedForTyping : (playbackGate.isAudioGated() ? .pausedForPlayback(playbackGate.state.source) : .listening)

        let consume: ([Float], Double) -> Void = { [weak self] chunk, rate in
            guard let self, token == self.generation, !chunk.isEmpty else { return }
            let now = ContinuousClock.now
            if self.muted || self.playbackGate.isAudioGated(now: now) {
                if self.detector.isSpeaking { self.detector.reset() }
                onLevel(0)
                return
            }
            if let guardUntil = self.typedGuardUntil, now < guardUntil {
                if self.detector.isSpeaking { self.detector.reset() }
                onLevel(0)
                return
            }
            sounds.append(rate: rate) { chunk }
            let rms = sqrt(chunk.reduce(0.0) { $0 + Double($1 * $1) } / Double(chunk.count))
            let level = min(1, rms * 10)
            onLevel(level)
            guard let samples = self.detector.append(chunk, rate: rate, level: level) else { return }
            Timings.whisperEnded(audioSeconds: Double(samples.count) / rate, leadInSeconds: self.detector.leadInSeconds,
                                 pauseSeconds: self.detector.silenceSeconds)
            let language = SpeechLocale.whisperLanguageCode(for: self.locale)
            let pending = self.decode
            self.decode = Task { [weak self] in
                await pending?.value
                guard let self, token == self.generation, !Task.isCancelled else { return }
                await self.decodeUtterance(samples, rate: rate, model: model, language: language,
                                           token: token, onText: onText, onError: onError)
            }
        }

        if let file {
            let audio = try AVAudioFile(forReading: URL(fileURLWithPath: file))
            let format = audio.processingFormat
            let frames = AVAudioFrameCount(format.sampleRate * 0.032)
            guard frames > 0, let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frames)
            else { throw UserIssue("Could not open audio.") }
            let start = ContinuousClock.now
            while audio.framePosition < audio.length {
                try Task.checkCancellation()
                try audio.read(into: buffer, frameCount: frames)
                guard let channel = buffer.floatChannelData?[0], buffer.frameLength > 0 else { break }
                consume(Array(UnsafeBufferPointer(start: channel, count: Int(buffer.frameLength))), format.sampleRate)
                if realtimeFilePlayback {
                    try await Task.sleep(until: start + .seconds(Double(audio.framePosition) / format.sampleRate), clock: .continuous)
                } else {
                    await Task.yield()
                }
            }
            consume(Array(repeating: 0, count: Int(format.sampleRate * (detector.silenceSeconds + 0.05))), format.sampleRate)
            await decode?.value
            if generation == token {
                active = false
                state = .idle
                onEnd()
            }
            return
        }

        guard AVCaptureDevice.authorizationStatus(for: .audio) == .authorized else {
            active = false
            state = .failed("Enable Microphone in Airglide → Permissions.")
            throw UserIssue("Enable Microphone in Airglide → Permissions.")
        }
        guard AVCaptureDevice.default(for: .audio) != nil else {
            active = false
            state = .failed("No microphone available.")
            throw UserIssue("No microphone available.")
        }
        try Task.checkCancellation()
        let device = AVAudioEngine()
        let input = device.inputNode
        let format = input.outputFormat(forBus: 0)
        guard format.sampleRate > 0, format.channelCount > 0 else {
            active = false
            state = .failed("No microphone available.")
            throw UserIssue("No microphone available.")
        }
        input.installTap(onBus: 0, bufferSize: 1024, format: format) { buffer, _ in
            guard let channel = buffer.floatChannelData?[0] else { return }
            let chunk = (0..<Int(buffer.frameLength)).map { channel[$0 * buffer.stride] }
            Task { @MainActor in consume(chunk, format.sampleRate) }
        }
        engine = device
        do {
            try device.start()
        } catch {
            stop()
            throw error
        }
    }

    private func decodeUtterance(_ samples: [Float],
                                 rate: Double,
                                 model: String,
                                 language: String?,
                                 token: UUID,
                                 onText: @escaping (String) -> Void,
                                 onError: @escaping (String) -> Void) async {
        while token == generation && !Task.isCancelled {
            do {
                Timings.decodeStarted()
                let raw = try await transcriber(samples, rate, model, language)
                Timings.decodeEnded()
                guard token == generation, !Task.isCancelled else { return }
                errorPolicy.recordSuccess()
                let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
                guard !trimmed.isEmpty,
                      let heard = WhisperArtefact.clean(trimmed, samples: samples, rate: rate,
                                                        threshold: detector.voiceThreshold) else { return }

                let now = ContinuousClock.now
                if let guardUntil = typedGuardUntil, now < guardUntil {
                    return
                }
                switch playbackGate.evaluate(transcript: heard, now: now) {
                case .suppressEcho, .suppressHostPlayback:
                    return
                case .allow, .allowBargeIn:
                    break
                }

                deduplicator.beginTurn()
                if case .emit(let text, _) = deduplicator.accept(heard, final: true, now: now),
                   !text.isEmpty {
                    if !muted && !playbackGate.isAudioGated(now: now) {
                        state = .listening
                    }
                    onText(text)
                }
                return
            } catch {
                guard token == generation, !Task.isCancelled else { return }
                switch SpeechErrorPolicy.classify(error) {
                case .cancelled, .idleNoSpeech:
                    return
                case .transient:
                    if let delay = errorPolicy.nextRetryDelay() {
                        state = .recovering(attempt: errorPolicy.consecutiveFailures)
                        try? await Task.sleep(for: delay)
                        continue
                    }
                    let message = error.localizedDescription
                    state = .failed(message)
                    onError(message)
                    return
                case .fatal(let message):
                    state = .failed(message)
                    onError(message)
                    return
                }
            }
        }
    }

    nonisolated static func whisperArguments(model: String,
                                             audioPath: String,
                                             context: Int,
                                             language: String? = nil) -> [String] {
        var args = ["-m", model, "-ng", "-np", "-nt", "-nf",
                    "-bs", "1", "-bo", "1", "-t", "8", "-ac", String(context)]
        if let language, !language.isEmpty {
            args.append(contentsOf: ["-l", language])
        }
        args.append(audioPath)
        return args
    }

    nonisolated static func transcribe(_ samples: [Float], rate: Double, model: String) async throws -> String {
        try await transcribe(samples, rate: rate, model: model, language: nil)
    }

    nonisolated static func transcribe(_ samples: [Float],
                                       rate: Double,
                                       model: String,
                                       language: String?) async throws -> String {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString + ".wav")
        defer { try? FileManager.default.removeItem(at: url) }
        guard let format = AVAudioFormat(standardFormatWithSampleRate: rate, channels: 1),
              let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(samples.count)),
              let channel = buffer.floatChannelData?[0] else { throw UserIssue("Unsupported sound format.") }
        buffer.frameLength = buffer.frameCapacity
        channel.update(from: samples, count: samples.count)
        do {
            let file = try AVAudioFile(forWriting: url, settings: format.settings)
            try file.write(from: buffer)
        }
        // Short utterances need only a fraction of Whisper's 30-second context.
        let context = min(1500, max(384, Int(Double(samples.count) / rate * 50) + 120))
        let args = whisperArguments(model: model, audioPath: url.path, context: context, language: language)
        let output = try await LocalProcess.whisper.run(args)
        return String(decoding: output, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
    }
}
