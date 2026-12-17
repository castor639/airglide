import AVFoundation
import Speech
import os

@MainActor
protocol Dictation {
    func start(onText: @escaping (String, Bool) -> Void,
               onLevel: @escaping (Double) -> Void,
               onError: @escaping (String) -> Void) async throws
    func stop()
    /// Whether Apple's servers may recognize speech when this Mac can't.
    func setServerRecognition(_ allowed: Bool)
}

extension Dictation {
    func setServerRecognition(_ allowed: Bool) {}
    func setMuted(_ muted: Bool) {}
    func setLocale(_ locale: Locale?) {}
    func setHostPlayback(_ state: HostPlaybackState) {}
    func notifyTypedInput(_ text: String) {}
    func discardPartial() {}
}

enum SpeechRecognitionEvent: Sendable {
    case result(String, isFinal: Bool)
    case error(Error)
}

@MainActor
protocol SpeechBackend: AnyObject {
    func checkPermissions() throws
    func hasMicrophone() -> Bool
    func supportedLocales() -> Set<Locale>
    func supportsOnDeviceRecognition(for locale: Locale) -> Bool
    /// Whether Apple's servers can recognize this language now.
    func supportsServerRecognition(for locale: Locale) -> Bool
    /// Starts a recognition task. Unless `onDevice` is false, the request requires recognition on this Mac.
    func startRecognition(locale: Locale, onDevice: Bool,
                          onEvent: @escaping @Sendable (SpeechRecognitionEvent) -> Void) throws
    func cancelRecognition()
    func setAudioMuted(_ muted: Bool)
    func ensureEngineRunning(sounds: SoundMonitor,
                             onLevel: @escaping @MainActor (Double) -> Void,
                             onConfigurationChange: @escaping @MainActor () -> Void) throws
    func restartEngine(sounds: SoundMonitor,
                       onLevel: @escaping @MainActor (Double) -> Void,
                       onConfigurationChange: @escaping @MainActor () -> Void) throws
    func stopAll()
}

@MainActor
final class AppleSpeechBackend: SpeechBackend {
    private let engine = AVAudioEngine()
    // The audio tap stays installed across turns. Only the recognition request rotates.
    private let inputStream = OSAllocatedUnfairLock<SFSpeechAudioBufferRecognitionRequest?>(initialState: nil)
    private let audioMuted = OSAllocatedUnfairLock<Bool>(initialState: false)
    private var recognition: SFSpeechRecognitionTask?
    private var capture = UUID()
    private var installed = false
    private var configObserver: NSObjectProtocol?

    func checkPermissions() throws {
        guard AVCaptureDevice.authorizationStatus(for: .audio) == .authorized else {
            throw UserIssue("Enable Microphone in Airglide → Permissions.")
        }
        guard hasMicrophone() else {
            throw UserIssue("No microphone available.")
        }
        guard SFSpeechRecognizer.authorizationStatus() == .authorized else {
            throw UserIssue("Enable Speech Recognition in Airglide → Permissions.")
        }
    }

    func hasMicrophone() -> Bool {
        AVCaptureDevice.default(for: .audio) != nil
    }

    func supportedLocales() -> Set<Locale> {
        SFSpeechRecognizer.supportedLocales()
    }

    func supportsOnDeviceRecognition(for locale: Locale) -> Bool {
        guard let recognizer = SFSpeechRecognizer(locale: locale) else { return false }
        return recognizer.isAvailable && recognizer.supportsOnDeviceRecognition
    }

    func supportsServerRecognition(for locale: Locale) -> Bool {
        SFSpeechRecognizer(locale: locale)?.isAvailable ?? false
    }

    /// A request for the mic's audio. It requires recognition on this Mac unless `onDevice` is false,
    /// which only the server recognition setting allows.
    static func request(onDevice: Bool) -> SFSpeechAudioBufferRecognitionRequest {
        let stream = SFSpeechAudioBufferRecognitionRequest()
        stream.requiresOnDeviceRecognition = onDevice
        stream.shouldReportPartialResults = true
        return stream
    }

    func startRecognition(locale: Locale, onDevice: Bool,
                          onEvent: @escaping @Sendable (SpeechRecognitionEvent) -> Void) throws {
        guard let recognizer = SFSpeechRecognizer(locale: locale), recognizer.isAvailable else {
            throw UserIssue(onDevice
                ? "On-device speech is unavailable for \(locale.identifier). Check Speech Recognition access and your dictation language."
                : "Apple’s speech servers can’t be reached. Check your internet connection, then tap the mic.")
        }
        guard !onDevice || recognizer.supportsOnDeviceRecognition else {
            throw UserIssue("On-device speech is unavailable for \(locale.identifier). Check Speech Recognition access and your dictation language.")
        }
        let stream = Self.request(onDevice: onDevice)
        let previous = inputStream.withLock { request in
            defer { request = stream }
            return request
        }
        previous?.endAudio()
        recognition?.cancel()
        recognition = recognizer.recognitionTask(with: stream) { result, error in
            if let result {
                let transcript = result.bestTranscription.formattedString
                onEvent(.result(transcript, isFinal: result.isFinal))
            } else if let error {
                onEvent(.error(error))
            }
        }
    }

    func cancelRecognition() {
        inputStream.withLock { request in
            request?.endAudio()
            request = nil
        }
        recognition?.cancel()
        recognition = nil
    }

    func setAudioMuted(_ muted: Bool) {
        audioMuted.withLock { $0 = muted }
    }

    func ensureEngineRunning(sounds: SoundMonitor,
                             onLevel: @escaping @MainActor (Double) -> Void,
                             onConfigurationChange: @escaping @MainActor () -> Void) throws {
        if installed && engine.isRunning { return }
        try installAndStartEngine(sounds: sounds, onLevel: onLevel, onConfigurationChange: onConfigurationChange)
    }

    func restartEngine(sounds: SoundMonitor,
                       onLevel: @escaping @MainActor (Double) -> Void,
                       onConfigurationChange: @escaping @MainActor () -> Void) throws {
        if installed {
            engine.stop()
            engine.inputNode.removeTap(onBus: 0)
            installed = false
        }
        try installAndStartEngine(sounds: sounds, onLevel: onLevel, onConfigurationChange: onConfigurationChange)
    }

    private func installAndStartEngine(sounds: SoundMonitor,
                                       onLevel: @escaping @MainActor (Double) -> Void,
                                       onConfigurationChange: @escaping @MainActor () -> Void) throws {
        let input = engine.inputNode
        if installed {
            input.removeTap(onBus: 0)
            installed = false
        }
        let format = input.outputFormat(forBus: 0)
        guard format.sampleRate > 0, format.channelCount > 0 else {
            throw UserIssue("No microphone available.")
        }
        if let observer = configObserver {
            NotificationCenter.default.removeObserver(observer)
            configObserver = nil
        }
        let token = UUID()
        capture = token
        configObserver = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange,
            object: engine,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor in
                guard self?.capture == token else { return }
                onConfigurationChange()
            }
        }
        input.installTap(onBus: 0, bufferSize: 1024, format: format) { [weak self, inputStream, audioMuted, sounds] buffer, _ in
            if audioMuted.withLock({ $0 }) {
                Task { @MainActor in
                    if self?.capture == token { onLevel(0) }
                }
                return
            }
            inputStream.withLock { $0?.append(buffer) }
            guard let samples = buffer.floatChannelData?[0], buffer.frameLength > 0 else { return }
            let count = Int(buffer.frameLength)
            sounds.append(rate: buffer.format.sampleRate) {
                (0..<count).map { samples[$0 * buffer.stride] }
            }
            // The voice can be on any channel of the input device, so meter the loudest one.
            let channels = buffer.format.isInterleaved ? 1 : Int(buffer.format.channelCount)
            var loudest: Float = 0
            for channel in 0..<max(1, channels) {
                guard let data = buffer.floatChannelData?[channel] else { continue }
                var power: Float = 0
                for index in 0..<count {
                    let sample = data[index * buffer.stride]
                    power += sample * sample
                }
                loudest = max(loudest, power)
            }
            let level = min(1, Double(sqrt(loudest / Float(count))) * 10)
            Task { @MainActor in
                if self?.capture == token { onLevel(level) }
            }
        }
        installed = true
        engine.prepare()
        do {
            try engine.start()
        } catch {
            stopAll()
            throw error
        }
    }

    func stopAll() {
        capture = UUID()
        audioMuted.withLock { $0 = false }
        if let observer = configObserver {
            NotificationCenter.default.removeObserver(observer)
            configObserver = nil
        }
        if installed {
            engine.stop()
            engine.inputNode.removeTap(onBus: 0)
            installed = false
        }
        cancelRecognition()
    }
}

@MainActor
final class Speech: Dictation {
    private let sounds: SoundMonitor
    private let backend: any SpeechBackend
    private var requestedLocale: Locale?
    private(set) var activeLocale: Locale = .current
    private(set) var muted = false
    private(set) var inputChannel: VoiceInputChannel = .voice
    private(set) var state: VoiceChannelState = .idle {
        didSet {
            if state != oldValue { onStateChange?(state) }
        }
    }

    var onStateChange: ((VoiceChannelState) -> Void)?
    var onLocaleChange: ((Locale) -> Void)?

    private var deduplicator = TranscriptDeduplicator()
    private var playbackGate = HostPlaybackGate()
    private var errorPolicy = SpeechErrorPolicy()
    /// What the setup check reads to name Dictation off before the next try.
    private let dictation: DictationMemory
    /// Set once the recognizer has answered on this Mac since listening started, so Dictation is known to be on.
    private var answered = false
    /// Set when the on-device recognizer refused because Dictation is off since listening started.
    private var dictationOffSeen = false
    /// The server recognition setting. While it is off, every request requires recognition on this Mac.
    private(set) var serverRecognition = false
    /// Set when the on-device recognizer refused because Dictation is off and the setting let the same
    /// turn go to Apple's servers. Cleared when listening stops, so the next start tries this Mac first.
    private var dictationRefused = false
    /// False when the active language has no on-device model and the setting lets Apple's servers recognize it.
    private var localeOnDevice = true

    /// Whether the next request requires recognition on this Mac.
    var recognizesOnDevice: Bool {
        !serverRecognition || (localeOnDevice && !dictationRefused)
    }
    private var typedGuardUntil: ContinuousClock.Instant?
    var typedSwitchGuard: Duration = .milliseconds(350)

    private var generation = UUID()
    private var retryTask: Task<Void, Never>?
    private var callbacks: (onText: (String, Bool) -> Void, onLevel: (Double) -> Void, onError: (String) -> Void)?
    private var active = false

    convenience init(sounds: SoundMonitor) {
        self.init(sounds: sounds, backend: AppleSpeechBackend())
    }

    init(sounds: SoundMonitor,
         backend: any SpeechBackend,
         locale: Locale? = nil,
         errorPolicy: SpeechErrorPolicy = SpeechErrorPolicy(),
         deduplicator: TranscriptDeduplicator = TranscriptDeduplicator(),
         playbackGate: HostPlaybackGate = HostPlaybackGate(),
         dictation: DictationMemory = DictationMemory()) {
        self.sounds = sounds
        self.backend = backend
        self.requestedLocale = locale
        if let locale { self.activeLocale = locale }
        self.errorPolicy = errorPolicy
        self.deduplicator = deduplicator
        self.playbackGate = playbackGate
        self.dictation = dictation
    }

    var hostPlayback: HostPlaybackState { playbackGate.state }

    func start(onText: @escaping (String, Bool) -> Void,
               onLevel: @escaping (Double) -> Void,
               onError: @escaping (String) -> Void) async throws {
        try Task.checkCancellation()
        try backend.checkPermissions()
        try Task.checkCancellation()

        let resolved = try resolveActiveLocale()
        try Task.checkCancellation()

        callbacks = (onText, onLevel, onError)
        active = true
        shareMicState()
        retryTask?.cancel()
        retryTask = nil
        errorPolicy.reset()
        deduplicator.beginTurn()

        try backend.ensureEngineRunning(sounds: sounds, onLevel: { [weak self] level in
            guard let self, self.active else { return }
            self.callbacks?.onLevel(self.isAudioSuppressed ? 0 : level)
        }, onConfigurationChange: { [weak self] in
            self?.handleAudioConfigurationChange()
        })

        updateBackendMuteState()
        if muted {
            backend.cancelRecognition()
            state = .mutedForTyping
            return
        }
        if playbackGate.isAudioGated() {
            backend.cancelRecognition()
            state = .pausedForPlayback(playbackGate.state.source)
            return
        }

        try beginRecognitionTask(locale: resolved)
        state = .listening
    }

    func stop() {
        active = false
        muted = false
        inputChannel = .voice
        typedGuardUntil = nil
        generation = UUID()
        retryTask?.cancel()
        retryTask = nil
        callbacks = nil
        answered = false
        dictationOffSeen = false
        dictationRefused = false
        shareMicState()
        deduplicator.reset()
        errorPolicy.reset()
        backend.stopAll()
        state = .idle
    }

    /// Tells the setup check what this listening session shows about Dictation, from start() until
    /// stop(), so it never runs its own recognition beside the mic's.
    private func shareMicState() {
        let shown: MicDictation
        if !active { shown = .idle }
        else if dictationOffSeen { shown = .refused }
        else if answered { shown = .heardOnDevice }
        else { shown = .listening }
        DictationMemory.mic.withLock { $0 = shown }
    }

    func setServerRecognition(_ allowed: Bool) {
        guard serverRecognition != allowed else { return }
        let wasOnDevice = recognizesOnDevice
        serverRecognition = allowed
        dictationRefused = false
        // Turned off while a request was going to Apple's servers: that request ends at once, and the
        // next one requires recognition on this Mac again.
        guard active, !wasOnDevice, !muted, !playbackGate.isAudioGated() else { return }
        do {
            _ = try resolveActiveLocale()
            rotateRecognitionTask()
        } catch {
            let message = error.localizedDescription
            generation = UUID()
            backend.cancelRecognition()
            state = .failed(message)
            callbacks?.onError(message)
        }
    }

    func setMuted(_ muted: Bool) {
        guard self.muted != muted else { return }
        self.muted = muted
        inputChannel = muted ? .typing : .voice
        updateBackendMuteState()
        guard active else { return }
        retryTask?.cancel()
        retryTask = nil
        if muted {
            generation = UUID()
            deduplicator.discardPartial()
            backend.cancelRecognition()
            callbacks?.onLevel(0)
            state = .mutedForTyping
        } else {
            resumeRecognitionIfReady()
        }
    }

    func notifyTypedInput(_ text: String) {
        guard !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        typedGuardUntil = ContinuousClock.now + typedSwitchGuard
        discardPartial()
    }

    func discardPartial() {
        deduplicator.discardPartial()
        guard active, !muted, !playbackGate.isAudioGated() else { return }
        rotateRecognitionTask()
    }

    func setLocale(_ locale: Locale?) {
        requestedLocale = locale
        guard active else {
            if let locale { activeLocale = locale }
            return
        }
        do {
            let resolved = try resolveActiveLocale()
            if !muted && !playbackGate.isAudioGated() {
                deduplicator.beginTurn()
                try beginRecognitionTask(locale: resolved)
                state = .listening
            }
        } catch {
            let message = error.localizedDescription
            state = .failed(message)
            callbacks?.onError(message)
        }
    }

    func setHostPlayback(_ newState: HostPlaybackState) {
        let wasGated = playbackGate.isAudioGated()
        playbackGate.update(newState)
        let nowGated = playbackGate.isAudioGated()
        updateBackendMuteState()
        guard active, !muted else { return }
        if nowGated {
            generation = UUID()
            retryTask?.cancel()
            retryTask = nil
            deduplicator.discardPartial()
            backend.cancelRecognition()
            callbacks?.onLevel(0)
            state = .pausedForPlayback(newState.active ? newState.source : .none)
            if !newState.active {
                schedulePostPlaybackResume()
            }
        } else if wasGated {
            resumeRecognitionIfReady()
        }
    }

    private var isAudioSuppressed: Bool {
        muted || playbackGate.isAudioGated()
    }

    private func updateBackendMuteState() {
        backend.setAudioMuted(isAudioSuppressed)
    }

    private func resolveActiveLocale() throws -> Locale {
        let supported = backend.supportedLocales()
        let resolved: Locale
        if let onDevice = SpeechLocale.resolve(
            requestedLocale,
            supported: supported,
            onDeviceSupported: { backend.supportsOnDeviceRecognition(for: $0) }
        ) {
            resolved = onDevice
            localeOnDevice = true
        } else if serverRecognition, let remote = SpeechLocale.resolve(
            requestedLocale,
            supported: supported,
            onDeviceSupported: { backend.supportsServerRecognition(for: $0) }
        ) {
            // No on-device model for this language: the setting lets Apple's servers recognize it.
            resolved = remote
            localeOnDevice = false
        } else {
            let label = requestedLocale?.identifier ?? Locale.current.identifier
            throw UserIssue("On-device speech is unavailable for \(label). Check Speech Recognition access and your dictation language.")
        }
        if resolved != activeLocale {
            activeLocale = resolved
            onLocaleChange?(resolved)
        }
        return resolved
    }

    private func beginRecognitionTask(locale: Locale) throws {
        let current = UUID()
        generation = current
        try backend.startRecognition(locale: locale, onDevice: recognizesOnDevice) { [weak self] event in
            Task { @MainActor in
                self?.handle(event, generation: current)
            }
        }
    }

    private func rotateRecognitionTask() {
        guard active, !muted, !playbackGate.isAudioGated() else { return }
        do {
            deduplicator.beginTurn()
            try beginRecognitionTask(locale: activeLocale)
            state = .listening
        } catch {
            handleRecognitionError(error)
        }
    }

    private func resumeRecognitionIfReady() {
        guard active, !muted else { return }
        if playbackGate.isAudioGated() {
            state = .pausedForPlayback(playbackGate.state.source)
            if !playbackGate.state.active {
                schedulePostPlaybackResume()
            }
            return
        }
        updateBackendMuteState()
        rotateRecognitionTask()
    }

    private func schedulePostPlaybackResume() {
        let delay = playbackGate.tailGuard
        retryTask?.cancel()
        let token = generation
        retryTask = Task { [weak self] in
            do {
                try await Task.sleep(for: delay)
            } catch { return }
            guard let self, self.active, !self.muted, self.generation == token else { return }
            self.resumeRecognitionIfReady()
        }
    }

    private func handle(_ event: SpeechRecognitionEvent, generation token: UUID) {
        guard active, generation == token else { return }
        switch event {
        case .result(let transcript, let isFinal):
            handleTranscript(transcript, isFinal: isFinal)
        case .error(let error):
            handleRecognitionError(error)
        }
    }

    private func handleTranscript(_ transcript: String, isFinal: Bool) {
        guard !muted else { return }
        let now = ContinuousClock.now
        if let guardUntil = typedGuardUntil, now < guardUntil {
            if isFinal { deduplicator.discardPartial() }
            return
        }
        let trimmed = transcript.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty {
            let playbackDecision = playbackGate.evaluate(transcript: trimmed, now: now)
            switch playbackDecision {
            case .suppressEcho, .suppressHostPlayback:
                if isFinal {
                    deduplicator.discardPartial()
                }
                return
            case .allow, .allowBargeIn:
                break
            }
        }

        switch deduplicator.accept(transcript, final: isFinal, now: now) {
        case .ignore:
            return
        case .emit(let text, let final):
            errorPolicy.recordSuccess()
            if !answered && recognizesOnDevice {
                answered = true
                dictation.recordWorked()
                shareMicState()
            }
            if state != .listening { state = .listening }
            callbacks?.onText(text, final)
        }
    }

    private func handleRecognitionError(_ error: Error) {
        guard active, !muted, !deduplicator.isTaskFinalized else { return }
        if SpeechErrorPolicy.isDictationOff(error) {
            dictation.recordOff()
            dictationOffSeen = true
            shareMicState()
            if serverRecognition && !dictationRefused {
                // The setting lets Apple's servers recognize speech while Dictation is off, so this turn
                // starts again there without the on-device requirement.
                dictationRefused = true
                rotateRecognitionTask()
                return
            }
        }
        switch SpeechErrorPolicy.classify(error) {
        case .idleNoSpeech:
            switch deduplicator.accept("", final: true) {
            case .emit(let text, let final):
                callbacks?.onText(text, final)
            case .ignore:
                break
            }
        case .cancelled:
            return
        case .transient:
            if let delay = errorPolicy.nextRetryDelay() {
                let attempt = errorPolicy.consecutiveFailures
                state = .recovering(attempt: attempt)
                retryTask?.cancel()
                let token = UUID()
                generation = token
                backend.cancelRecognition()
                retryTask = Task { [weak self] in
                    do {
                        try await Task.sleep(for: delay)
                    } catch { return }
                    guard let self, self.active, !self.muted, self.generation == token else { return }
                    self.rotateRecognitionTask()
                }
            } else {
                let message = "Speech recognition paused after repeated errors. Tap the mic to retry."
                state = .failed(message)
                callbacks?.onError(message)
            }
        case .fatal(let message):
            state = .failed(message)
            callbacks?.onError(message)
        }
    }

    private func handleAudioConfigurationChange() {
        guard active else { return }
        guard backend.hasMicrophone() else {
            let message = "Microphone disconnected. Reconnect a mic and tap to retry."
            let reportError = callbacks?.onError
            stop()
            state = .failed(message)
            reportError?(message)
            return
        }
        do {
            try backend.restartEngine(sounds: sounds, onLevel: { [weak self] level in
                guard let self, self.active else { return }
                self.callbacks?.onLevel(self.isAudioSuppressed ? 0 : level)
            }, onConfigurationChange: { [weak self] in
                self?.handleAudioConfigurationChange()
            })
            if !muted && !playbackGate.isAudioGated() {
                rotateRecognitionTask()
            }
        } catch {
            let message = "Audio input changed. Tap the mic to retry."
            state = .failed(message)
            callbacks?.onError(message)
        }
    }
}
