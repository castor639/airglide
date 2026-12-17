import AppKit
import AVFoundation
import XCTest
@testable import Airglide

@MainActor
private final class MockSpeechBackend: SpeechBackend {
    var permissionError: Error?
    var micAvailable = true
    var supported: Set<Locale> = [
        Locale(identifier: "en-US"),
        Locale(identifier: "zh-Hans-CN"),
        Locale(identifier: "zh-Hant-TW")
    ]
    var onDeviceUnsupported: Set<String> = []

    var engineStarts = 0
    var engineRestarts = 0
    var recognitionStarts = 0
    var recognitionCancels = 0
    var stopAllCalls = 0
    var startedLocales: [Locale] = []
    var audioMuted = false

    private var eventHandler: (@Sendable (SpeechRecognitionEvent) -> Void)?
    private var levelHandler: (@MainActor (Double) -> Void)?
    private var configChangeHandler: (@MainActor () -> Void)?

    func checkPermissions() throws {
        if let permissionError { throw permissionError }
        guard micAvailable else { throw UserIssue("No microphone available.") }
    }

    func hasMicrophone() -> Bool {
        micAvailable
    }

    func supportedLocales() -> Set<Locale> {
        supported
    }

    func supportsOnDeviceRecognition(for locale: Locale) -> Bool {
        let key = locale.identifier.replacingOccurrences(of: "_", with: "-").lowercased()
        return !onDeviceUnsupported.contains(key)
    }

    func supportsServerRecognition(for locale: Locale) -> Bool {
        true
    }

    func startRecognition(locale: Locale, onDevice: Bool,
                          onEvent: @escaping @Sendable (SpeechRecognitionEvent) -> Void) throws {
        guard !onDevice || supportsOnDeviceRecognition(for: locale) else {
            throw UserIssue("On-device speech is unavailable for \(locale.identifier).")
        }
        recognitionStarts += 1
        startedLocales.append(locale)
        eventHandler = onEvent
    }

    func cancelRecognition() {
        recognitionCancels += 1
        eventHandler = nil
    }

    func setAudioMuted(_ muted: Bool) {
        audioMuted = muted
    }

    func ensureEngineRunning(sounds: SoundMonitor,
                             onLevel: @escaping @MainActor (Double) -> Void,
                             onConfigurationChange: @escaping @MainActor () -> Void) throws {
        if engineStarts == 0 {
            engineStarts += 1
        }
        levelHandler = onLevel
        configChangeHandler = onConfigurationChange
    }

    func restartEngine(sounds: SoundMonitor,
                       onLevel: @escaping @MainActor (Double) -> Void,
                       onConfigurationChange: @escaping @MainActor () -> Void) throws {
        guard micAvailable else { throw UserIssue("No microphone available.") }
        engineRestarts += 1
        levelHandler = onLevel
        configChangeHandler = onConfigurationChange
    }

    func stopAll() {
        stopAllCalls += 1
        audioMuted = false
        eventHandler = nil
        levelHandler = nil
        configChangeHandler = nil
    }

    func emitResult(_ text: String, isFinal: Bool) {
        eventHandler?(.result(text, isFinal: isFinal))
    }

    func emitError(_ error: Error) {
        eventHandler?(.error(error))
    }

    func emitLevel(_ level: Double) {
        levelHandler?(level)
    }

    func triggerConfigurationChange() {
        configChangeHandler?()
    }
}

private enum AudioFixture {
    struct Segment {
        let durationSeconds: Double
        let amplitude: Float
    }

    static func writeWav(segments: [Segment], sampleRate: Double = 16000) throws -> URL {
        let url = FileManager.default.temporaryDirectory
            .appendingPathComponent("airglide-n06-\(UUID().uuidString).wav")
        guard let format = AVAudioFormat(standardFormatWithSampleRate: sampleRate, channels: 1) else {
            throw UserIssue("Unable to create audio format.")
        }
        let file = try AVAudioFile(forWriting: url, settings: format.settings)
        for segment in segments {
            let count = Int(sampleRate * segment.durationSeconds)
            guard count > 0,
                  let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(count)),
                  let channel = buffer.floatChannelData?[0] else { continue }
            buffer.frameLength = buffer.frameCapacity
            if segment.amplitude > 0 {
                for index in 0..<count {
                    let phase = 2.0 * Double.pi * 440.0 * Double(index) / sampleRate
                    channel[index] = Float(sin(phase)) * segment.amplitude
                }
            } else {
                for index in 0..<count {
                    channel[index] = 0
                }
            }
            try file.write(from: buffer)
        }
        return url
    }
}

final class ContinuousVoiceTests: XCTestCase {
    // MARK: - SD-05: Type, speak and switch channels

    @MainActor
    func testChannelSwitchMuteUnmuteKeepsAudioEngineAlive() async throws {
        let backend = MockSpeechBackend()
        let speech = Speech(sounds: SoundMonitor(), backend: backend, locale: Locale(identifier: "en-US"))
        var received: [(String, Bool)] = []
        var levels: [Double] = []
        var states: [VoiceChannelState] = []
        speech.onStateChange = { states.append($0) }

        try await speech.start(
            onText: { received.append(($0, $1)) },
            onLevel: { levels.append($0) },
            onError: { XCTFail("Unexpected error: \($0)") }
        )
        XCTAssertEqual(backend.engineStarts, 1)
        XCTAssertEqual(speech.state, .listening)

        backend.emitResult("Tell me how to", isFinal: false)
        await Task.yield()
        XCTAssertEqual(received.last?.0, "Tell me how to")
        XCTAssertEqual(received.last?.1, false)

        // Switch to typing channel: mutes audio without tearing down engine tap.
        speech.setMuted(true)
        XCTAssertTrue(backend.audioMuted)
        XCTAssertEqual(speech.inputChannel, .typing)
        XCTAssertEqual(speech.state, .mutedForTyping)
        XCTAssertEqual(backend.stopAllCalls, 0)

        backend.emitLevel(0.8)
        XCTAssertEqual(levels.last, 0)

        // Switch back to voice channel: rotates recognition on same engine.
        speech.setMuted(false)
        XCTAssertFalse(backend.audioMuted)
        XCTAssertEqual(speech.inputChannel, .voice)
        XCTAssertEqual(speech.state, .listening)
        XCTAssertEqual(backend.engineStarts, 1)
        XCTAssertEqual(backend.recognitionStarts, 2)

        backend.emitResult("write that in red", isFinal: true)
        await Task.yield()
        XCTAssertEqual(received.last?.0, "write that in red")
        XCTAssertEqual(received.last?.1, true)
        XCTAssertTrue(states.contains(.mutedForTyping))
    }

    @MainActor
    func testTypedCorrectionDiscardsInFlightPartialAndGuardsRace() async throws {
        let backend = MockSpeechBackend()
        let speech = Speech(sounds: SoundMonitor(), backend: backend, locale: Locale(identifier: "en-US"))
        speech.typedSwitchGuard = .milliseconds(80)
        var received: [(String, Bool)] = []

        try await speech.start(
            onText: { received.append(($0, $1)) },
            onLevel: { _ in },
            onError: { XCTFail("Unexpected error: \($0)") }
        )

        backend.emitResult("Tell me how to mask", isFinal: false)
        await Task.yield()
        XCTAssertEqual(received.count, 1)

        // User submits typed correction while mic is live.
        speech.notifyTypedInput("Tell me how to mask the branch")
        XCTAssertEqual(backend.recognitionStarts, 2)

        // Immediate trailing speech inside typed-switch guard is suppressed.
        backend.emitResult("mask the", isFinal: true)
        await Task.yield()
        XCTAssertEqual(received.count, 1)

        // After guard expires, spoken follow-up is accepted normally.
        try await Task.sleep(for: .milliseconds(100))
        backend.emitResult("write that in red", isFinal: true)
        await Task.yield()
        XCTAssertEqual(received.count, 2)
        XCTAssertEqual(received.last?.0, "write that in red")
        XCTAssertEqual(received.last?.1, true)
    }

    @MainActor
    func testSessionVoiceToTypedChannelSteering() async throws {
        let backend = MockSpeechBackend()
        let speech = Speech(sounds: SoundMonitor(), backend: backend, locale: Locale(identifier: "en-US"))
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)), speech: speech)
        session.launchSettings = Settings()

        session.toggleMic()
        let deadline = ContinuousClock.now + .seconds(2)
        while backend.recognitionStarts == 0 && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        XCTAssertTrue(session.listening)

        backend.emitResult("Can you hear me?", isFinal: true)
        let replyDeadline = ContinuousClock.now + .seconds(2)
        while session.reply == nil && ContinuousClock.now < replyDeadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        XCTAssertEqual(session.reply?.text, "Yes, I can hear you")
        XCTAssertTrue(session.listening)

        // Typed follow-up steers the ongoing voice task without turning off listening.
        session.submit("write that in red", spoken: false)
        XCTAssertEqual(session.reply?.text, "Yes, I can hear you")
        XCTAssertEqual(session.reply?.style.color, "red")
        XCTAssertTrue(session.listening)
        session.stop()
    }

    // MARK: - SD-06: Open microphone, deduplication, errors, permissions, cancellation

    @MainActor
    func testContinuousListeningAcrossPausesAndDedupeFinalizations() async throws {
        let backend = MockSpeechBackend()
        let speech = Speech(
            sounds: SoundMonitor(),
            backend: backend,
            locale: Locale(identifier: "en-US"),
            deduplicator: TranscriptDeduplicator(window: .milliseconds(120))
        )
        var received: [(String, Bool)] = []
        var errors: [String] = []

        try await speech.start(
            onText: { received.append(($0, $1)) },
            onLevel: { _ in },
            onError: { errors.append($0) }
        )

        // Partial results build across pauses; duplicate partial is ignored.
        backend.emitResult("Can you", isFinal: false)
        backend.emitResult("Can you", isFinal: false)
        backend.emitResult("Can you hear me?", isFinal: false)
        backend.emitResult("Can you hear me?", isFinal: true)
        // Duplicate final, stale partial, and trailing error on same task are all ignored.
        backend.emitResult("Can you hear me?", isFinal: true)
        backend.emitResult("Can you hear", isFinal: false)
        backend.emitError(NSError(domain: "kAFAssistantErrorDomain", code: 203))
        await Task.yield()

        XCTAssertEqual(errors, [])
        XCTAssertEqual(received.map(\.0), ["Can you", "Can you hear me?", "Can you hear me?"])
        XCTAssertEqual(received.map(\.1), [false, false, true])

        // Rapid rotation emitting the same finalized text with different punctuation is deduped.
        try await speech.start(
            onText: { received.append(($0, $1)) },
            onLevel: { _ in },
            onError: { errors.append($0) }
        )
        backend.emitResult("can you hear me", isFinal: true)
        await Task.yield()
        XCTAssertEqual(received.count, 3)

        // Idle no-speech (1110) emits empty final so Session renews without error.
        try await speech.start(
            onText: { received.append(($0, $1)) },
            onLevel: { _ in },
            onError: { errors.append($0) }
        )
        backend.emitError(NSError(domain: "kAFAssistantErrorDomain", code: 1110))
        await Task.yield()
        XCTAssertEqual(received.last?.0, "")
        XCTAssertEqual(received.last?.1, true)
        XCTAssertEqual(errors, [])

        // After dedup window elapses, an intentional repeated command is accepted.
        try await Task.sleep(for: .milliseconds(150))
        try await speech.start(
            onText: { received.append(($0, $1)) },
            onLevel: { _ in },
            onError: { errors.append($0) }
        )
        backend.emitResult("Can you hear me?", isFinal: true)
        await Task.yield()
        XCTAssertEqual(received.last?.0, "Can you hear me?")
        XCTAssertEqual(received.last?.1, true)
    }

    @MainActor
    func testDeniedPermissionsNoMicUnsupportedLocaleAndCancellation() async throws {
        // Denied microphone
        let deniedMic = MockSpeechBackend()
        deniedMic.permissionError = UserIssue("Enable Microphone in Airglide → Permissions.")
        let micSpeech = Speech(sounds: SoundMonitor(), backend: deniedMic)
        do {
            try await micSpeech.start(onText: { _, _ in }, onLevel: { _ in }, onError: { _ in })
            XCTFail("Expected denied microphone error")
        } catch {
            XCTAssertTrue(error.localizedDescription.contains("Enable Microphone"))
        }

        // Denied speech recognition
        let deniedRec = MockSpeechBackend()
        deniedRec.permissionError = UserIssue("Enable Speech Recognition in Airglide → Permissions.")
        let recSpeech = Speech(sounds: SoundMonitor(), backend: deniedRec)
        do {
            try await recSpeech.start(onText: { _, _ in }, onLevel: { _ in }, onError: { _ in })
            XCTFail("Expected denied speech recognition error")
        } catch {
            XCTAssertTrue(error.localizedDescription.contains("Enable Speech Recognition"))
        }

        // No microphone available
        let noMic = MockSpeechBackend()
        noMic.micAvailable = false
        let noMicSpeech = Speech(sounds: SoundMonitor(), backend: noMic)
        do {
            try await noMicSpeech.start(onText: { _, _ in }, onLevel: { _ in }, onError: { _ in })
            XCTFail("Expected no microphone error")
        } catch {
            XCTAssertTrue(error.localizedDescription.contains("No microphone"))
        }

        // Unsupported on-device locale
        let badLocale = MockSpeechBackend()
        badLocale.onDeviceUnsupported = ["fr-fr"]
        let localeSpeech = Speech(sounds: SoundMonitor(), backend: badLocale, locale: Locale(identifier: "fr-FR"))
        do {
            try await localeSpeech.start(onText: { _, _ in }, onLevel: { _ in }, onError: { _ in })
            XCTFail("Expected unsupported locale error")
        } catch {
            XCTAssertTrue(error.localizedDescription.contains("fr-FR"))
        }

        // Cancellation before start
        let cancelBackend = MockSpeechBackend()
        let cancelSpeech = Speech(sounds: SoundMonitor(), backend: cancelBackend)
        let cancelledTask = Task { @MainActor in
            try await cancelSpeech.start(onText: { _, _ in }, onLevel: { _ in }, onError: { _ in })
        }
        cancelledTask.cancel()
        do {
            try await cancelledTask.value
            XCTFail("Expected CancellationError")
        } catch is CancellationError {
            XCTAssertEqual(cancelBackend.engineStarts, 0)
        }
    }

    @MainActor
    func testTransientRecognitionErrorsRetryWithBackoffAndExhaustCleanly() async throws {
        let backend = MockSpeechBackend()
        let policy = SpeechErrorPolicy(
            maxRetries: 2,
            backoffDurations: [.milliseconds(20), .milliseconds(20)]
        )
        let speech = Speech(
            sounds: SoundMonitor(),
            backend: backend,
            locale: Locale(identifier: "en-US"),
            errorPolicy: policy
        )
        var received: [String] = []
        var errors: [String] = []
        var states: [VoiceChannelState] = []
        speech.onStateChange = { states.append($0) }

        try await speech.start(
            onText: { text, final in if final { received.append(text) } },
            onLevel: { _ in },
            onError: { errors.append($0) }
        )

        // First transient error retries automatically and recovers.
        backend.emitError(NSError(domain: "kAFAssistantErrorDomain", code: 203))
        let recovery = ContinuousClock.now + .seconds(2)
        while backend.recognitionStarts < 2 && ContinuousClock.now < recovery {
            try await Task.sleep(for: .milliseconds(5))
        }
        XCTAssertEqual(backend.recognitionStarts, 2)
        XCTAssertTrue(states.contains(.recovering(attempt: 1)))
        XCTAssertEqual(errors, [])

        backend.emitResult("write that in red", isFinal: true)
        await Task.yield()
        XCTAssertEqual(received, ["write that in red"])

        // Start next turn, then exhaust retries -> surfaces clean error.
        try await speech.start(
            onText: { text, final in if final { received.append(text) } },
            onLevel: { _ in },
            onError: { errors.append($0) }
        )
        for _ in 0..<3 {
            // Wait for each retry to start, however busy the machine is.
            let starts = backend.recognitionStarts
            backend.emitError(NSError(domain: "kAFAssistantErrorDomain", code: 1101))
            let deadline = ContinuousClock.now + .seconds(2)
            while backend.recognitionStarts == starts && errors.isEmpty && ContinuousClock.now < deadline {
                try await Task.sleep(for: .milliseconds(5))
            }
        }
        XCTAssertEqual(errors.count, 1)
        XCTAssertTrue(errors.first?.contains("repeated errors") == true)
    }

    @MainActor
    func testAudioConfigurationChangeRestartsOrReportsDisconnect() async throws {
        let backend = MockSpeechBackend()
        let speech = Speech(sounds: SoundMonitor(), backend: backend, locale: Locale(identifier: "en-US"))
        var errors: [String] = []

        try await speech.start(
            onText: { _, _ in },
            onLevel: { _ in },
            onError: { errors.append($0) }
        )

        // Route change with mic still present restarts engine and keeps listening.
        backend.triggerConfigurationChange()
        XCTAssertEqual(backend.engineRestarts, 1)
        XCTAssertEqual(speech.state, .listening)
        XCTAssertEqual(errors, [])

        // Mic unplugged reports disconnect and stops cleanly.
        backend.micAvailable = false
        backend.triggerConfigurationChange()
        XCTAssertEqual(errors.count, 1)
        XCTAssertTrue(errors[0].contains("Microphone disconnected"))
        XCTAssertEqual(backend.stopAllCalls, 1)
    }

    // MARK: - SD-46: Mandarin requests, locale changes, recorded fixtures & host playback

    @MainActor
    func testMandarinLocaleResolutionAndRuntimeSwitching() async throws {
        XCTAssertEqual(SpeechLocale.whisperLanguageCode(for: Locale(identifier: "zh-CN")), "zh")
        XCTAssertEqual(SpeechLocale.whisperLanguageCode(for: Locale(identifier: "zh-Hans")), "zh")
        XCTAssertEqual(SpeechLocale.whisperLanguageCode(for: Locale(identifier: "zh-Hant-TW")), "zh")
        XCTAssertEqual(SpeechLocale.whisperLanguageCode(for: Locale(identifier: "en-US")), "en")
        XCTAssertEqual(SpeechLocale.whisperLanguageCode(for: nil), "auto")

        let args = LocalSpeech.whisperArguments(model: "/tmp/model.bin", audioPath: "/tmp/clip.wav", context: 512, language: "zh")
        XCTAssertTrue(args.contains("-l"))
        if let idx = args.firstIndex(of: "-l") {
            XCTAssertEqual(args[idx + 1], "zh")
        }

        let backend = MockSpeechBackend()
        let speech = Speech(sounds: SoundMonitor(), backend: backend, locale: Locale(identifier: "en-US"))
        var localeChanges: [String] = []
        var received: [String] = []
        speech.onLocaleChange = { localeChanges.append($0.identifier) }

        try await speech.start(
            onText: { text, final in if final { received.append(text) } },
            onLevel: { _ in },
            onError: { XCTFail("Unexpected error: \($0)") }
        )
        XCTAssertEqual(speech.activeLocale.identifier, "en-US")

        // Switch runtime locale to Mandarin (zh-CN resolves to supported zh-Hans-CN).
        speech.setLocale(Locale(identifier: "zh-CN"))
        XCTAssertEqual(speech.activeLocale.identifier, "zh-Hans-CN")
        XCTAssertEqual(backend.engineStarts, 1)
        XCTAssertEqual(backend.recognitionStarts, 2)

        backend.emitResult("回车就可以了。", isFinal: true)
        await Task.yield()
        XCTAssertEqual(received, ["回车就可以了。"])

        // Switch back to English without dropping audio engine.
        speech.setLocale(Locale(identifier: "en-US"))
        XCTAssertEqual(speech.activeLocale.identifier, "en-US")
        XCTAssertEqual(backend.engineStarts, 1)
        XCTAssertTrue(localeChanges.contains("zh-Hans-CN"))
    }

    @MainActor
    func testLocalSpeechMandarinRecordedWavFixtureAndLocaleSwitch() async throws {
        // Real 16kHz PCM WAV fixture with 3 voiced utterances separated by silence.
        let wavURL = try AudioFixture.writeWav(segments: [
            .init(durationSeconds: 0.15, amplitude: 0),
            .init(durationSeconds: 0.35, amplitude: 0.35), // Utterance 1 (Mandarin)
            .init(durationSeconds: 0.9, amplitude: 0),
            .init(durationSeconds: 0.35, amplitude: 0.35), // Utterance 2 (Duplicate Mandarin -> deduped)
            .init(durationSeconds: 0.9, amplitude: 0),
            .init(durationSeconds: 0.35, amplitude: 0.35), // Utterance 3 (Revised Mandarin)
            .init(durationSeconds: 0.45, amplitude: 0)
        ])
        defer { try? FileManager.default.removeItem(at: wavURL) }

        actor Recorder {
            var calls = 0
            var languages: [String?] = []
            let script = ["回车就可以了", "回车就可以了。", "不是，把字改大一点"]
            func next(language: String?) -> String {
                languages.append(language)
                let index = min(calls, script.count - 1)
                calls += 1
                return script[index]
            }
        }
        let recorder = Recorder()

        let localSpeech = LocalSpeech(
            transcriber: { samples, rate, _, language in
                XCTAssertGreaterThan(samples.count, Int(rate * 0.2))
                return await recorder.next(language: language)
            },
            realtimeFilePlayback: false,
            locale: Locale(identifier: "zh-Hans"),
            deduplicator: TranscriptDeduplicator(window: .seconds(5))
        )

        var transcripts: [String] = []
        var ended = false
        try await localSpeech.start(
            model: "fixture.bin",
            file: wavURL.path,
            sounds: SoundMonitor(),
            onText: { transcripts.append($0) },
            onLevel: { _ in },
            onError: { XCTFail("Unexpected error: \($0)") },
            onEnd: { ended = true }
        )

        XCTAssertTrue(ended)
        // Utterance 2 ("回车就可以了。") deduped against Utterance 1 ("回车就可以了").
        XCTAssertEqual(transcripts, ["回车就可以了", "不是，把字改大一点"])
        let usedLanguages = await recorder.languages
        XCTAssertEqual(usedLanguages, ["zh", "zh", "zh"])
    }

    @MainActor
    func testLocalSpeechTransientRetryAndCancellation() async throws {
        let wavURL = try AudioFixture.writeWav(segments: [
            .init(durationSeconds: 0.1, amplitude: 0),
            .init(durationSeconds: 0.3, amplitude: 0.35),
            .init(durationSeconds: 0.45, amplitude: 0)
        ])
        defer { try? FileManager.default.removeItem(at: wavURL) }

        actor FlakyTranscriber {
            var attempts = 0
            func run() throws -> String {
                attempts += 1
                if attempts == 1 {
                    throw NSError(domain: "kAFAssistantErrorDomain", code: 203)
                }
                return "回车就可以了"
            }
        }
        let flaky = FlakyTranscriber()
        let localSpeech = LocalSpeech(
            transcriber: { _, _, _, _ in try await flaky.run() },
            realtimeFilePlayback: false,
            locale: Locale(identifier: "zh-CN"),
            errorPolicy: SpeechErrorPolicy(maxRetries: 2, backoffDurations: [.milliseconds(10), .milliseconds(10)])
        )

        var received: [String] = []
        try await localSpeech.start(
            model: "fixture.bin",
            file: wavURL.path,
            sounds: SoundMonitor(),
            onText: { received.append($0) },
            onLevel: { _ in },
            onError: { XCTFail("Unexpected error: \($0)") },
            onEnd: {}
        )
        XCTAssertEqual(received, ["回车就可以了"])
        let totalAttempts = await flaky.attempts
        XCTAssertEqual(totalAttempts, 2)

        // Stop cancels in-flight transcription and suppresses late callbacks.
        let slowSpeech = LocalSpeech(
            transcriber: { _, _, _, _ in
                try await Task.sleep(for: .seconds(2))
                return "late result"
            },
            realtimeFilePlayback: false
        )
        var lateText: [String] = []
        let task = Task { @MainActor in
            try await slowSpeech.start(
                model: "fixture.bin",
                file: wavURL.path,
                sounds: SoundMonitor(),
                onText: { lateText.append($0) },
                onLevel: { _ in },
                onError: { _ in },
                onEnd: {}
            )
        }
        try await Task.sleep(for: .milliseconds(30))
        slowSpeech.stop()
        task.cancel()
        _ = try? await task.value
        XCTAssertTrue(lateText.isEmpty)
        XCTAssertEqual(slowSpeech.state, .idle)
    }

    @MainActor
    func testHostPlaybackDistinguishedFromNewCommand() async throws {
        // 1. Unit tests on HostPlaybackGate for Mandarin and English read-aloud.
        var gate = HostPlaybackGate(tailGuard: .milliseconds(60), echoWindow: .seconds(4))
        gate.update(.hostReadAloud(app: "ChatGPT", text: "好的，我现在帮你按回车发送这条消息。"))
        XCTAssertEqual(gate.evaluate(transcript: "我现在帮你按回车发送"), .suppressEcho)
        XCTAssertEqual(gate.evaluate(transcript: "停止"), .allowBargeIn)
        XCTAssertEqual(gate.evaluate(transcript: "别说了"), .allowBargeIn)
        XCTAssertEqual(gate.evaluate(transcript: "回车就可以了"), .allow)

        gate.update(.hostReadAloud(app: "ChatGPT", text: "To mask the branch, add a layer mask and paint with black."))
        XCTAssertEqual(gate.evaluate(transcript: "add a layer mask and paint with black"), .suppressEcho)
        XCTAssertEqual(gate.evaluate(transcript: "stop"), .allowBargeIn)

        // Unknown host playback (no reference text) suppresses non-barge-in audio.
        gate.update(.hostReadAloud(app: "ChatGPT", text: nil))
        XCTAssertTrue(gate.isAudioGated())
        XCTAssertEqual(gate.evaluate(transcript: "some played audio"), .suppressHostPlayback)
        XCTAssertEqual(gate.evaluate(transcript: "stop listening"), .allowBargeIn)

        // After playback ends, tail guard protects acoustic reverb, then resumes.
        gate.update(.inactive)
        XCTAssertTrue(gate.isAudioGated())
        try await Task.sleep(for: .milliseconds(80))
        XCTAssertFalse(gate.isAudioGated())
        XCTAssertEqual(gate.evaluate(transcript: "write that in red"), .allow)

        // 2. End-to-end through Speech with host read-aloud active.
        let backend = MockSpeechBackend()
        let speech = Speech(
            sounds: SoundMonitor(),
            backend: backend,
            locale: Locale(identifier: "zh-CN"),
            playbackGate: HostPlaybackGate(tailGuard: .milliseconds(40), echoWindow: .seconds(4))
        )
        var received: [String] = []
        try await speech.start(
            onText: { text, final in if final && !text.isEmpty { received.append(text) } },
            onLevel: { _ in },
            onError: { XCTFail("Unexpected error: \($0)") }
        )

        speech.setHostPlayback(.hostReadAloud(app: "ChatGPT", text: "好的，我现在帮你按回车发送这条消息。"))
        backend.emitResult("我现在帮你按回车发送", isFinal: true)
        await Task.yield()
        XCTAssertEqual(received, [])

        // Explicit Mandarin barge-in command passes through during playback.
        backend.emitResult("停止", isFinal: true)
        await Task.yield()
        XCTAssertEqual(received, ["停止"])

        // Assistant's own ElevenLabs playback mutes backend audio and resumes after tail guard.
        speech.setHostPlayback(.assistant(text: "Yes, I can hear you"))
        XCTAssertTrue(backend.audioMuted)
        XCTAssertEqual(speech.state, .pausedForPlayback(.assistantSpeech))
        speech.setHostPlayback(.inactive)
        let resumed = ContinuousClock.now + .seconds(2)
        while speech.state != .listening && ContinuousClock.now < resumed {
            try await Task.sleep(for: .milliseconds(5))
        }
        XCTAssertFalse(backend.audioMuted)
        XCTAssertEqual(speech.state, .listening)

        // 3. End-to-end through LocalSpeech with a recorded WAV fixture during host read-aloud.
        let wavURL = try AudioFixture.writeWav(segments: [
            .init(durationSeconds: 0.1, amplitude: 0),
            .init(durationSeconds: 0.3, amplitude: 0.35), // Echo of host read-aloud -> suppressed
            .init(durationSeconds: 0.9, amplitude: 0),
            .init(durationSeconds: 0.3, amplitude: 0.35), // Distinct new Mandarin command -> allowed
            .init(durationSeconds: 0.45, amplitude: 0)
        ])
        defer { try? FileManager.default.removeItem(at: wavURL) }

        actor PlaybackScript {
            var index = 0
            let lines = ["我现在帮你按回车发送", "回车就可以了"]
            func next() -> String {
                let line = lines[min(index, lines.count - 1)]
                index += 1
                return line
            }
        }
        let script = PlaybackScript()
        let localSpeech = LocalSpeech(
            transcriber: { _, _, _, _ in await script.next() },
            realtimeFilePlayback: false,
            locale: Locale(identifier: "zh-Hans")
        )
        localSpeech.setHostPlayback(.hostReadAloud(app: "ChatGPT", text: "好的，我现在帮你按回车发送这条消息。"))

        var localReceived: [String] = []
        try await localSpeech.start(
            model: "fixture.bin",
            file: wavURL.path,
            sounds: SoundMonitor(),
            onText: { localReceived.append($0) },
            onLevel: { _ in },
            onError: { XCTFail("Unexpected error: \($0)") },
            onEnd: {}
        )
        XCTAssertEqual(localReceived, ["回车就可以了"])
    }

    // MARK: - What Whisper writes for audio that holds no request

    func testWhisperArtefactsAreDroppedAndRepeatedSentencesSaidOnce() {
        let rate = 16000.0
        func audio(_ parts: (seconds: Double, amplitude: Float)...) -> [Float] {
            var samples: [Float] = []
            for part in parts {
                for index in 0..<Int(rate * part.seconds) {
                    let phase = 2.0 * Double.pi * 440.0 * Double(index) / rate
                    samples.append(Float(sin(phase)) * part.amplitude)
                }
            }
            return samples
        }
        let threshold = Utterance().voiceThreshold
        let shortLoud = audio((0.18, 0), (0.2, 0.35), (0.8, 0))
        let longFaint = audio((0.18, 0), (1.0, 0.012), (0.8, 0))
        let longLoud = audio((0.18, 0), (0.8, 0.35), (0.8, 0))

        // A stock phrase in short or faint audio is Whisper's, not the speaker's, and so is the phrase written twice.
        for phrase in ["you", "You.", "Thank you.", "Thanks for watching!", "Bye.", "Thank you. Thank you.", "You. Thank you."] {
            XCTAssertNil(WhisperArtefact.clean(phrase, samples: shortLoud, rate: rate, threshold: threshold), phrase)
            XCTAssertNil(WhisperArtefact.clean(phrase, samples: longFaint, rate: rate, threshold: threshold), phrase)
        }
        // A loud, deliberate "thank you" stays.
        XCTAssertEqual(WhisperArtefact.clean("Thank you.", samples: longLoud, rate: rate, threshold: threshold), "Thank you.")
        XCTAssertEqual(WhisperArtefact.clean("Thank you. Thank you.", samples: longLoud, rate: rate, threshold: threshold),
                       "Thank you. Thank you.")
        XCTAssertTrue(WhisperArtefact.isFaint(longFaint, rate: rate, threshold: threshold))
        XCTAssertFalse(WhisperArtefact.isFaint(longLoud, rate: rate, threshold: threshold))
        // Punctuation alone and labels for sounds that are not speech are no words at all.
        for label in ["...", "?", "♪♪", "[BLANK_AUDIO]", "(music)", "[Music] [Music]", "[BLANK_AUDIO]\n (upbeat music)\n [BLANK_AUDIO]"] {
            XCTAssertNil(WhisperArtefact.clean(label, samples: longLoud, rate: rate, threshold: threshold), label)
        }
        // Words heard around a label are kept without it.
        for (heard, words) in [("[Music] Open Safari [Music]", "Open Safari"),
                               ("[BLANK_AUDIO]\n Stop listening.\n [BLANK_AUDIO]", "Stop listening."),
                               ("(upbeat music)\n Draw a clock.", "Draw a clock."),
                               ("Open [MUSIC PLAYING] Safari.", "Open Safari.")] {
            XCTAssertEqual(WhisperArtefact.clean(heard, samples: shortLoud, rate: rate, threshold: threshold), words, heard)
        }
        // Brackets and parentheses that belong to the words stay.
        for text in ["Type f(x) = 2", "Call me (maybe) later", "Set item[0] to 5", "(Maybe) later"] {
            XCTAssertEqual(WhisperArtefact.removingLabels(text), text)
            XCTAssertEqual(WhisperArtefact.clean(text, samples: shortLoud, rate: rate, threshold: threshold), text)
        }
        // Real words stay however short or faint the audio.
        XCTAssertEqual(WhisperArtefact.clean("Draw a clock.", samples: shortLoud, rate: rate, threshold: threshold), "Draw a clock.")
        XCTAssertEqual(WhisperArtefact.clean("Thank you for the chart", samples: longFaint, rate: rate, threshold: threshold),
                       "Thank you for the chart")

        XCTAssertEqual(WhisperArtefact.collapsingRepeats("Speech under voice control. Speech under voice control."),
                       "Speech under voice control.")
        XCTAssertEqual(WhisperArtefact.collapsingRepeats("Speech under voice control.\n speech under voice control!"),
                       "Speech under voice control.")
        XCTAssertEqual(WhisperArtefact.collapsingRepeats("Set the clock to 10.10. Set the clock to 10.10."), "Set the clock to 10.10.")
        XCTAssertEqual(WhisperArtefact.collapsingRepeats("回车就可以了。回车就可以了。"), "回车就可以了。")
        XCTAssertEqual(WhisperArtefact.collapsingRepeats("Open the chart. Open the chart. Done."), "Open the chart. Done.")
        // Text without a repeated sentence comes back exactly as written, and so do short sentences said again,
        // which may be meant.
        for text in ["Set the clock to 10.10 p.m.", "Stop. Stop listening.", "Add to the diagram, speech under voice control.",
                     "Speech under voice control, speech under voice control.", "Yes. Yes. Yes.", "No. No. No.",
                     "Next. Next. Done.", "Thank you. Thank you."] {
            XCTAssertEqual(WhisperArtefact.collapsingRepeats(text), text)
        }
    }

    @MainActor
    func testLocalSpeechDropsWhisperArtefactsBeforeTheyBecomeRequests() async throws {
        let wavURL = try AudioFixture.writeWav(segments: [
            .init(durationSeconds: 0.15, amplitude: 0),
            .init(durationSeconds: 0.2, amplitude: 0.35),   // A click as listening starts, written "you"
            .init(durationSeconds: 1.0, amplitude: 0),
            .init(durationSeconds: 1.0, amplitude: 0.012),  // Long but barely above the room, written "You."
            .init(durationSeconds: 1.0, amplitude: 0),
            .init(durationSeconds: 0.8, amplitude: 0.35),   // A loud, deliberate "Thank you."
            .init(durationSeconds: 1.0, amplitude: 0),
            .init(durationSeconds: 0.5, amplitude: 0.35),   // A sound that is no speech
            .init(durationSeconds: 1.0, amplitude: 0),
            .init(durationSeconds: 1.2, amplitude: 0.35),   // A sentence written twice
            .init(durationSeconds: 1.0, amplitude: 0),
            .init(durationSeconds: 0.9, amplitude: 0.35),   // A request heard over music
            .init(durationSeconds: 1.0, amplitude: 0)
        ])
        defer { try? FileManager.default.removeItem(at: wavURL) }

        actor Script {
            var index = 0
            let lines = ["you", "You.", "Thank you.", "[BLANK_AUDIO]",
                         "Speech under voice control. Speech under voice control.", "[Music]\n Open Safari.\n [Music]"]
            func next() -> String {
                let line = lines[min(index, lines.count - 1)]
                index += 1
                return line
            }
        }
        let script = Script()
        let localSpeech = LocalSpeech(transcriber: { _, _, _, _ in await script.next() }, realtimeFilePlayback: false)

        var heard: [String] = []
        try await localSpeech.start(
            model: "fixture.bin",
            file: wavURL.path,
            sounds: SoundMonitor(),
            onText: { heard.append($0) },
            onLevel: { _ in },
            onError: { XCTFail("Unexpected error: \($0)") },
            onEnd: {}
        )
        let decoded = await script.index
        XCTAssertEqual(decoded, 6)
        XCTAssertEqual(heard, ["Thank you.", "Speech under voice control.", "Open Safari."])
    }
}
