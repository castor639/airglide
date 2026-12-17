import AppKit
import AVFoundation
import Speech
import XCTest
import os
@testable import Airglide

/// Apple speech without a microphone: each recognition task waits for the test to answer it.
@MainActor
private final class RecognizerStandIn: SpeechBackend {
    var onDeviceLocales: Set<String> = ["en-US"]
    var serverLocales: Set<String> = ["en-US", "fr-FR"]
    private(set) var starts: [Locale] = []
    /// For each recognition task, whether its request required recognition on this Mac.
    private(set) var onDevice: [Bool] = []
    private(set) var cancels = 0
    private var handler: (@Sendable (SpeechRecognitionEvent) -> Void)?

    func checkPermissions() throws {}
    func hasMicrophone() -> Bool { true }
    func supportedLocales() -> Set<Locale> { [Locale(identifier: "en-US"), Locale(identifier: "fr-FR")] }

    func supportsOnDeviceRecognition(for locale: Locale) -> Bool {
        onDeviceLocales.contains(locale.identifier.replacingOccurrences(of: "_", with: "-"))
    }

    func supportsServerRecognition(for locale: Locale) -> Bool {
        serverLocales.contains(locale.identifier.replacingOccurrences(of: "_", with: "-"))
    }

    func startRecognition(locale: Locale, onDevice: Bool,
                          onEvent: @escaping @Sendable (SpeechRecognitionEvent) -> Void) throws {
        starts.append(locale)
        self.onDevice.append(onDevice)
        handler = onEvent
    }

    func cancelRecognition() {
        cancels += 1
        handler = nil
    }
    func setAudioMuted(_ muted: Bool) {}
    func ensureEngineRunning(sounds: SoundMonitor, onLevel: @escaping @MainActor (Double) -> Void,
                             onConfigurationChange: @escaping @MainActor () -> Void) throws {}
    func restartEngine(sounds: SoundMonitor, onLevel: @escaping @MainActor (Double) -> Void,
                       onConfigurationChange: @escaping @MainActor () -> Void) throws {}
    func stopAll() { handler = nil }

    func answer(_ event: SpeechRecognitionEvent) { handler?(event) }
}

/// Permissions that are all granted, and a record of the settings panes opened.
private final class GrantedPermissions: PermissionClient {
    var keyboardOpened = 0

    func snapshot(requestedScreen: Bool, requestedControl: Bool) -> PermissionSnapshot {
        PermissionSnapshot(screenRecording: true, accessibility: true, microphone: .granted, speechRecognition: .granted,
                           requestedScreen: requestedScreen, requestedControl: requestedControl)
    }

    func requestMicrophone() async {}
    func requestRecognition() async {}
    func requestAccessibility() -> Bool { true }
    func requestScreenRecording() -> Bool { true }
    func openSettings(pane: String) {}
    func openKeyboardSettings() { keyboardOpened += 1 }
    func revealAppInFinder() {}
    func relaunchApp() {}
}

/// What the injected Dictation check answers, and how often it was asked.
@MainActor
private final class DictationAnswers {
    var status: DictationStatus = .off
    var checks = 0
}

final class DictationTests: XCTestCase {
    /// What Apple's on-device recognizer reports when Siri and Dictation are off in System Settings.
    private let dictationOff = NSError(domain: "kLSRErrorDomain", code: 201,
                                       userInfo: [NSLocalizedDescriptionKey: "Siri and Dictation are disabled"])

    /// A remote model with a saved key, screen context and desktop actions, and every permission granted.
    private let ready = Settings(provider: .gemini, endpoint: Provider.gemini.endpoint, model: "gemini-2.5-flash",
                                 allowActions: true, screenContext: true, keyScope: UUID())
    private let granted = PermissionSnapshot(screenRecording: true, accessibility: true, microphone: .granted,
                                             speechRecognition: .granted, requestedScreen: true, requestedControl: true)

    private func facts(_ dictation: DictationStatus, microphone: PermissionGrant = .granted,
                       appleSpeech: Bool = true) -> SetupFacts {
        var permissions = granted
        permissions.microphone = microphone
        return SetupFacts(permissions: permissions, settings: ready, keyStored: true, appleSpeech: appleSpeech,
                          dictation: dictation)
    }

    /// A defaults domain of its own, so nothing the tests remember reaches the app's.
    private func scratchDefaults() -> UserDefaults {
        let name = "DictationTests-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: name)!
        addTeardownBlock { defaults.removePersistentDomain(forName: name) }
        return defaults
    }

    func testDictationOffSaysWhatToTurnOnAndWhere() {
        XCTAssertTrue(SpeechErrorPolicy.isDictationOff(dictationOff))
        XCTAssertEqual(SpeechErrorPolicy.classify(dictationOff),
                       .fatal("Dictation is off. Turn it on in System Settings, under Keyboard, then tap the mic."))
        XCTAssertEqual(SpeechErrorPolicy.dictationOffMessage,
                       "Dictation is off. Turn it on in System Settings, under Keyboard, then tap the mic.")
        // Only that domain and code mean Dictation is off.
        XCTAssertFalse(SpeechErrorPolicy.isDictationOff(NSError(domain: "kLSRErrorDomain", code: 300)))
        XCTAssertFalse(SpeechErrorPolicy.isDictationOff(NSError(domain: "kAFAssistantErrorDomain", code: 201)))
    }

    func testUnknownErrorsNameTheirDomainAndCode() {
        let unknown: [(NSError, String)] = [
            (NSError(domain: "kLSRErrorDomain", code: 300),
             "Speech recognition stopped (kLSRErrorDomain 300). Tap the mic to retry."),
            (NSError(domain: "kAFAssistantErrorDomain", code: 1700),
             "Speech recognition stopped (kAFAssistantErrorDomain 1700). Tap the mic to retry."),
            (NSError(domain: NSURLErrorDomain, code: -1009),
             "Speech recognition stopped (NSURLErrorDomain -1009). Tap the mic to retry."),
            (NSError(domain: NSCocoaErrorDomain, code: 4),
             "Speech recognition stopped (NSCocoaErrorDomain 4). Tap the mic to retry.")
        ]
        for (error, message) in unknown {
            XCTAssertEqual(SpeechErrorPolicy.classify(error), .fatal(message), message)
        }
    }

    func testKnownSpeechErrorsKeepTheirClasses() {
        XCTAssertEqual(SpeechErrorPolicy.classify(CancellationError()), .cancelled)
        XCTAssertEqual(SpeechErrorPolicy.classify(UserIssue("No microphone available.")), .fatal("No microphone available."))
        XCTAssertEqual(SpeechErrorPolicy.classify(NSError(domain: "kAFAssistantErrorDomain", code: 1110)), .idleNoSpeech)
        for code in [209, 216, 301] {
            XCTAssertEqual(SpeechErrorPolicy.classify(NSError(domain: "kAFAssistantErrorDomain", code: code)), .cancelled, "\(code)")
        }
        for code in [203, 1101, 1107] {
            XCTAssertEqual(SpeechErrorPolicy.classify(NSError(domain: "kAFAssistantErrorDomain", code: code)), .transient, "\(code)")
        }
        XCTAssertEqual(SpeechErrorPolicy.classify(NSError(domain: NSCocoaErrorDomain, code: NSUserCancelledError)), .cancelled)
        XCTAssertEqual(SpeechErrorPolicy.classify(NSError(domain: "SFSpeechErrorDomain", code: 1)), .transient)
        XCTAssertEqual(SpeechErrorPolicy.classify(NSError(domain: "com.apple.Speech", code: 2)), .transient)
    }

    @MainActor
    func testMicShowsTheDictationMessageInsteadOfRetrying() async throws {
        let recognizer = RecognizerStandIn()
        let speech = Speech(sounds: SoundMonitor(), backend: recognizer, locale: Locale(identifier: "en-US"),
                            dictation: DictationMemory(defaults: scratchDefaults()))
        var errors: [String] = []
        try await speech.start(onText: { _, _ in }, onLevel: { _ in }, onError: { errors.append($0) })
        XCTAssertEqual(recognizer.starts.count, 1)

        recognizer.answer(.error(dictationOff))
        try await waitUntil { !errors.isEmpty }
        XCTAssertEqual(errors, ["Dictation is off. Turn it on in System Settings, under Keyboard, then tap the mic."])
        XCTAssertEqual(speech.state, .failed("Dictation is off. Turn it on in System Settings, under Keyboard, then tap the mic."))
        XCTAssertEqual(recognizer.starts.count, 1)
        speech.stop()
    }

    // MARK: - The setup check names Dictation off

    func testDictationFindingAppearsOnlyWhenTheRecognizerSaysItIsOff() {
        let off = SetupFinding(kind: .dictation, title: "Dictation is off",
                               effect: "Airglide can’t hear you while it’s off. Typing still works. Turn it on in System Settings, under Keyboard. Or let Apple’s servers recognize your speech, in Airglide’s Voice settings.",
                               fix: .dictationSettings)
        XCTAssertEqual(SetupCheck.findings(facts(.off)), [off])
        XCTAssertEqual(SetupCheck.summary([off]),
                       "Dictation is off. Airglide can’t hear you while it’s off. Typing still works. Turn it on in System Settings, under Keyboard. Or let Apple’s servers recognize your speech, in Airglide’s Voice settings.")
        XCTAssertEqual(SetupCheck.findings(facts(.offLastTime)), [
            SetupFinding(kind: .dictation, title: "Dictation was off the last time you used the mic",
                         effect: "Airglide can’t hear you while it’s off. Typing still works. Turn it on in System Settings, under Keyboard. Or let Apple’s servers recognize your speech, in Airglide’s Voice settings.",
                         fix: .dictationSettings)
        ])
        XCTAssertEqual(SetupCheck.findings(facts(.on)), [])
        XCTAssertEqual(SetupCheck.findings(facts(.unknown)), [])
        // Whisper does not use Apple speech, so Dictation does not matter to it.
        XCTAssertEqual(SetupCheck.findings(facts(.off, appleSpeech: false)), [])
        // Voice comes last, after the microphone it also needs.
        XCTAssertEqual(SetupCheck.findings(facts(.off, microphone: .denied)).map(\.kind), [.microphone, .dictation])

        XCTAssertEqual(SetupFix.dictationSettings.button, "Open Settings")
        XCTAssertEqual(SetupFix.dictationSettings.place, "System Settings → Keyboard → Dictation")
        XCTAssertEqual(LivePermissionClient.keyboardSettingsURL, "x-apple.systempreferences:com.apple.Keyboard-Settings.extension")
    }

    func testReportNamesDictationOnlyWhenItIsKnown() {
        XCTAssertEqual(SetupCheck.report(facts(.off), testRequested: false, fromShell: false), [
            "Airglide setup check",
            "Accessibility: Enabled",
            "Screen Recording: Enabled",
            "Microphone: Enabled",
            "Speech Recognition: Enabled",
            "Dictation: off",
            "Model: Gemini",
            "API key: saved",
            "Screen context: on",
            "Desktop actions: on",
            "Connection: not tested (add --test-connection to test it)",
            "To fix, most important first:",
            "1. Dictation is off. Airglide can’t hear you while it’s off. Typing still works. Turn it on in System Settings, under Keyboard. Or let Apple’s servers recognize your speech, in Airglide’s Voice settings.",
            "   Fix: System Settings → Keyboard → Dictation"
        ])
        XCTAssertTrue(SetupCheck.report(facts(.offLastTime), testRequested: false, fromShell: false)
            .contains("Dictation: off the last time the mic was used"))
        let on = SetupCheck.report(facts(.on), testRequested: false, fromShell: false)
        XCTAssertTrue(on.contains("Dictation: on"))
        XCTAssertEqual(on.last, "Everything is set up.")
        XCTAssertFalse(SetupCheck.report(facts(.unknown), testRequested: false, fromShell: false)
            .contains(where: { $0.hasPrefix("Dictation") }))
        XCTAssertFalse(SetupCheck.report(facts(.off, appleSpeech: false), testRequested: false, fromShell: false)
            .contains(where: { $0.hasPrefix("Dictation") }))
    }

    func testCheckRemembersWhatTheMicFoundWhenTheRecognizerCannotTell() async {
        let memory = DictationMemory(defaults: scratchDefaults())
        XCTAssertFalse(memory.wasOff)
        let unknown = await SetupCheck.dictationStatus(probe: { .unknown }, memory: memory, mic: .idle)
        XCTAssertEqual(unknown, .unknown)

        let off = await SetupCheck.dictationStatus(probe: { .off }, memory: memory, mic: .idle)
        XCTAssertEqual(off, .off)
        XCTAssertTrue(memory.wasOff)
        let remembered = await SetupCheck.dictationStatus(probe: { .unknown }, memory: memory, mic: .idle)
        XCTAssertEqual(remembered, .offLastTime)

        // Once the recognizer works, the finding goes and stays gone.
        let on = await SetupCheck.dictationStatus(probe: { .on }, memory: memory, mic: .idle)
        XCTAssertEqual(on, .on)
        XCTAssertFalse(memory.wasOff)
        let after = await SetupCheck.dictationStatus(probe: { .unknown }, memory: memory, mic: .idle)
        XCTAssertEqual(after, .unknown)
    }

    func testCheckLeavesTheRecognizerAloneWhileTheMicListens() async {
        let memory = DictationMemory(defaults: scratchDefaults())
        let noProbe: () async -> DictationStatus = {
            XCTFail("No second request beside the mic's")
            return .on
        }
        // Listening before any words, or on Apple's servers for its language: what the mic found last time.
        let unknown = await SetupCheck.dictationStatus(probe: noProbe, memory: memory, mic: .listening)
        XCTAssertEqual(unknown, .unknown)
        memory.recordOff()
        let remembered = await SetupCheck.dictationStatus(probe: noProbe, memory: memory, mic: .listening)
        XCTAssertEqual(remembered, .offLastTime)
        // Refused for Dictation in this session, as on the server path.
        let refused = await SetupCheck.dictationStatus(probe: noProbe, memory: memory, mic: .refused)
        XCTAssertEqual(refused, .off)
        XCTAssertTrue(memory.wasOff)
        // Heard on this Mac: Dictation is on.
        let heard = await SetupCheck.dictationStatus(probe: noProbe, memory: memory, mic: .heardOnDevice)
        XCTAssertEqual(heard, .on)
        XCTAssertFalse(memory.wasOff)
    }

    @MainActor
    func testProbeWaitsUntilTheMicStops() async throws {
        let memory = DictationMemory(defaults: scratchDefaults())
        let probes = OSAllocatedUnfairLock(initialState: 0)
        let probe: () async -> DictationStatus = {
            probes.withLock { $0 += 1 }
            return .on
        }
        let recognizer = RecognizerStandIn()
        let speech = Speech(sounds: SoundMonitor(), backend: recognizer, locale: Locale(identifier: "en-US"),
                            dictation: memory)
        speech.setServerRecognition(true)

        // Listening, before any words.
        try await speech.start(onText: { _, _ in }, onLevel: { _ in }, onError: { _ in })
        XCTAssertEqual(DictationMemory.mic.withLock { $0 }, .listening)
        let early = await SetupCheck.dictationStatus(probe: probe, memory: memory)
        XCTAssertEqual(early, .unknown)
        XCTAssertEqual(probes.withLock { $0 }, 0)

        // Refused for Dictation, then listening on Apple's servers.
        recognizer.answer(.error(dictationOff))
        try await waitUntil { recognizer.onDevice == [true, false] }
        XCTAssertEqual(DictationMemory.mic.withLock { $0 }, .refused)
        let onServers = await SetupCheck.dictationStatus(probe: probe, memory: memory)
        XCTAssertEqual(onServers, .off)
        XCTAssertEqual(probes.withLock { $0 }, 0)

        // Once listening stops, the check asks the recognizer again.
        speech.stop()
        XCTAssertEqual(DictationMemory.mic.withLock { $0 }, .idle)
        let after = await SetupCheck.dictationStatus(probe: probe, memory: memory)
        XCTAssertEqual(after, .on)
        XCTAssertEqual(probes.withLock { $0 }, 1)
        XCTAssertFalse(memory.wasOff)
    }

    func testProbeTrustsOnlyTheRecognizersOwnAnswers() {
        XCTAssertEqual(DictationProbe.status(for: dictationOff), .off)
        XCTAssertEqual(DictationProbe.status(for: NSError(domain: "kAFAssistantErrorDomain", code: 1110)), .on)
        XCTAssertEqual(DictationProbe.status(for: NSError(domain: "kLSRErrorDomain", code: 300)), .unknown)
        XCTAssertEqual(DictationProbe.status(for: NSError(domain: "kAFAssistantErrorDomain", code: 203)), .unknown)
        XCTAssertEqual(DictationProbe.status(for: CancellationError()), .unknown)
    }

    @MainActor
    func testSetupViewFindingComesAndGoesWithTheCheck() async throws {
        let answers = DictationAnswers()
        let model = SetupCheckModel(settings: { self.ready }, keyLookup: { _ in true },
                                    testAction: { _ in XCTFail("No test request"); return nil }, appleSpeech: true,
                                    dictationCheck: {
                                        answers.checks += 1
                                        return answers.status
                                    })
        try await waitUntil { model.dictation == .off }
        XCTAssertEqual(SetupCheck.findings(model.facts(permissions: granted)).map(\.kind), [.dictation])

        // Back from System Settings with Dictation on, the check runs again and the finding goes.
        answers.status = .on
        model.refresh()
        try await waitUntil { model.dictation == .on }
        XCTAssertEqual(SetupCheck.findings(model.facts(permissions: granted)), [])
        XCTAssertEqual(answers.checks, 2)

        // With Whisper the check never runs.
        let whisper = SetupCheckModel(settings: { self.ready }, keyLookup: { _ in true }, testAction: { _ in nil },
                                      appleSpeech: false, dictationCheck: {
                                          answers.checks += 1
                                          return .off
                                      })
        whisper.refresh()
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(whisper.dictation, .unknown)
        XCTAssertEqual(answers.checks, 2)
    }

    @MainActor
    func testSetupViewChecksAgainOnceTheMicPermissionsAreGranted() async throws {
        let answers = DictationAnswers()
        answers.status = .unknown
        let model = SetupCheckModel(settings: { self.ready }, keyLookup: { _ in true }, testAction: { _ in nil },
                                    appleSpeech: true, dictationCheck: {
                                        answers.checks += 1
                                        return answers.status
                                    })
        try await waitUntil { answers.checks == 1 }
        var notYet = granted
        notYet.speechRecognition = .notDetermined
        _ = model.facts(permissions: notYet)
        _ = model.facts(permissions: notYet)
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(answers.checks, 1)

        answers.status = .off
        XCTAssertEqual(SetupCheck.findings(model.facts(permissions: granted)).map(\.kind), [])
        try await waitUntil { model.dictation == .off }
        XCTAssertEqual(answers.checks, 2)
        XCTAssertEqual(SetupCheck.findings(model.facts(permissions: granted)).map(\.kind), [.dictation])
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(answers.checks, 2)
    }

    @MainActor
    func testOpenSettingsGoesToKeyboard() {
        let client = GrantedPermissions()
        let coordinator = PermissionsCoordinator(client: client, defaults: scratchDefaults())
        coordinator.openDictationSettings()
        XCTAssertEqual(client.keyboardOpened, 1)
        XCTAssertEqual(coordinator.statusMessage,
                       "Opened System Settings for Keyboard. Turn on Dictation, then return here or click Refresh.")
    }

    @MainActor
    func testMicRemembersDictationOffUntilRecognitionWorks() async throws {
        let memory = DictationMemory(defaults: scratchDefaults())
        let recognizer = RecognizerStandIn()
        let speech = Speech(sounds: SoundMonitor(), backend: recognizer, locale: Locale(identifier: "en-US"),
                            dictation: memory)
        var errors: [String] = []
        try await speech.start(onText: { _, _ in }, onLevel: { _ in }, onError: { errors.append($0) })
        recognizer.answer(.error(dictationOff))
        try await waitUntil { !errors.isEmpty }
        XCTAssertTrue(memory.wasOff)
        speech.stop()

        // Other errors leave it as it is.
        try await speech.start(onText: { _, _ in }, onLevel: { _ in }, onError: { errors.append($0) })
        recognizer.answer(.error(NSError(domain: "kLSRErrorDomain", code: 300)))
        try await waitUntil { errors.count == 2 }
        XCTAssertEqual(errors.last, "Speech recognition stopped (kLSRErrorDomain 300). Tap the mic to retry.")
        XCTAssertTrue(memory.wasOff)
        speech.stop()

        var heard: [String] = []
        try await speech.start(onText: { text, final in if final { heard.append(text) } }, onLevel: { _ in },
                               onError: { errors.append($0) })
        recognizer.answer(.result("Open calculator", isFinal: true))
        try await waitUntil { !heard.isEmpty }
        XCTAssertEqual(heard, ["Open calculator"])
        XCTAssertFalse(memory.wasOff)
        XCTAssertEqual(DictationMemory.mic.withLock { $0 }, .heardOnDevice)
        speech.stop()
        XCTAssertEqual(DictationMemory.mic.withLock { $0 }, .idle)
    }

    // MARK: - Apple's servers, only with the switch on

    func testServerRecognitionIsOffByDefaultAndSavedWithTheVoiceSettings() throws {
        XCTAssertFalse(VoiceSettings().serverRecognition)
        let legacy = try JSONDecoder().decode(VoiceSettings.self,
                                              from: Data(#"{"enabled":true,"fallbackToLocalSpeech":true}"#.utf8))
        XCTAssertFalse(legacy.serverRecognition)
        XCTAssertTrue(legacy.fallbackToLocalSpeech)

        let defaults = scratchDefaults()
        XCTAssertFalse(VoiceSettings.load(from: defaults).serverRecognition)
        var settings = VoiceSettings()
        settings.serverRecognition = true
        try settings.save(to: defaults)
        XCTAssertTrue(VoiceSettings.load(from: defaults).serverRecognition)
        XCTAssertEqual(VoiceSettings.load(from: defaults), settings)
        XCTAssertEqual(VoiceSettings.serverRecognitionNote,
                       "Off by default. With this on, what you say is sent to Apple for recognition whenever Dictation is off or your language can’t be recognized on this Mac.")
    }

    @MainActor
    func testRequestRequiresOnDeviceRecognitionUnlessTheSwitchAllowsServers() {
        XCTAssertTrue(AppleSpeechBackend.request(onDevice: true).requiresOnDeviceRecognition)
        XCTAssertFalse(AppleSpeechBackend.request(onDevice: false).requiresOnDeviceRecognition)
        XCTAssertTrue(AppleSpeechBackend.request(onDevice: true).shouldReportPartialResults)

        let speech = Speech(sounds: SoundMonitor(), backend: RecognizerStandIn(), locale: Locale(identifier: "en-US"),
                            dictation: DictationMemory(defaults: scratchDefaults()))
        XCTAssertFalse(speech.serverRecognition)
        XCTAssertTrue(speech.recognizesOnDevice)
        // The switch alone sends nothing: this Mac is always tried first.
        speech.setServerRecognition(true)
        XCTAssertTrue(speech.recognizesOnDevice)
    }

    @MainActor
    func testWithTheSwitchOffEveryRequestStaysOnThisMac() async throws {
        let recognizer = RecognizerStandIn()
        let speech = Speech(sounds: SoundMonitor(), backend: recognizer, locale: Locale(identifier: "en-US"),
                            dictation: DictationMemory(defaults: scratchDefaults()))
        var errors: [String] = []
        try await speech.start(onText: { _, _ in }, onLevel: { _ in }, onError: { errors.append($0) })
        recognizer.answer(.error(dictationOff))
        try await waitUntil { !errors.isEmpty }
        XCTAssertEqual(errors, [SpeechErrorPolicy.dictationOffMessage])
        XCTAssertEqual(recognizer.onDevice, [true])
        speech.stop()

        // A language without an on-device model is refused, as before.
        recognizer.onDeviceLocales = []
        do {
            try await speech.start(onText: { _, _ in }, onLevel: { _ in }, onError: { errors.append($0) })
            XCTFail("Expected on-device speech to be unavailable")
        } catch {
            XCTAssertTrue(error.localizedDescription.hasPrefix("On-device speech is unavailable for en-US."))
        }
        XCTAssertEqual(recognizer.onDevice, [true])
    }

    @MainActor
    func testWithTheSwitchOnTheSameTurnRetriesOnAppleServersWhenDictationIsOff() async throws {
        let memory = DictationMemory(defaults: scratchDefaults())
        let recognizer = RecognizerStandIn()
        let speech = Speech(sounds: SoundMonitor(), backend: recognizer, locale: Locale(identifier: "en-US"),
                            dictation: memory)
        speech.setServerRecognition(true)
        var heard: [String] = []
        var errors: [String] = []
        try await speech.start(onText: { text, final in if final { heard.append(text) } }, onLevel: { _ in },
                               onError: { errors.append($0) })
        XCTAssertEqual(recognizer.onDevice, [true])

        recognizer.answer(.error(dictationOff))
        try await waitUntil { recognizer.onDevice.count == 2 }
        XCTAssertEqual(recognizer.onDevice, [true, false])
        XCTAssertEqual(speech.state, .listening)
        XCTAssertFalse(speech.recognizesOnDevice)
        XCTAssertTrue(memory.wasOff)

        recognizer.answer(.result("Open calculator", isFinal: true))
        try await waitUntil { !heard.isEmpty }
        XCTAssertEqual(heard, ["Open calculator"])
        XCTAssertEqual(errors, [])
        // Speech recognized by Apple's servers says nothing about Dictation, so it stays remembered off.
        XCTAssertTrue(memory.wasOff)
        XCTAssertEqual(DictationMemory.mic.withLock { $0 }, .refused)

        // The next turn of the same listening stays on the servers rather than fail again first.
        try await speech.start(onText: { text, final in if final { heard.append(text) } }, onLevel: { _ in },
                               onError: { errors.append($0) })
        XCTAssertEqual(recognizer.onDevice, [true, false, false])

        // After listening stops, this Mac is tried first again.
        speech.stop()
        try await speech.start(onText: { _, _ in }, onLevel: { _ in }, onError: { errors.append($0) })
        XCTAssertEqual(recognizer.onDevice, [true, false, false, true])
        speech.stop()
    }

    @MainActor
    func testWithTheSwitchOnOnlyDictationOffGoesToTheServers() async throws {
        let recognizer = RecognizerStandIn()
        let speech = Speech(sounds: SoundMonitor(), backend: recognizer, locale: Locale(identifier: "en-US"),
                            dictation: DictationMemory(defaults: scratchDefaults()))
        speech.setServerRecognition(true)
        var errors: [String] = []
        try await speech.start(onText: { _, _ in }, onLevel: { _ in }, onError: { errors.append($0) })
        recognizer.answer(.error(NSError(domain: "kLSRErrorDomain", code: 300)))
        try await waitUntil { !errors.isEmpty }
        XCTAssertEqual(errors, ["Speech recognition stopped (kLSRErrorDomain 300). Tap the mic to retry."])
        XCTAssertEqual(recognizer.onDevice, [true])
        speech.stop()

        // A second refusal on the servers stops with the Dictation message instead of trying again.
        try await speech.start(onText: { _, _ in }, onLevel: { _ in }, onError: { errors.append($0) })
        recognizer.answer(.error(dictationOff))
        try await waitUntil { recognizer.onDevice.count == 3 }
        recognizer.answer(.error(dictationOff))
        try await waitUntil { errors.count == 2 }
        XCTAssertEqual(errors.last, SpeechErrorPolicy.dictationOffMessage)
        XCTAssertEqual(recognizer.onDevice, [true, true, false])
        speech.stop()
    }

    @MainActor
    func testWithTheSwitchOnALanguageWithoutAnOnDeviceModelUsesTheServers() async throws {
        let recognizer = RecognizerStandIn()
        let speech = Speech(sounds: SoundMonitor(), backend: recognizer, locale: Locale(identifier: "fr-FR"),
                            dictation: DictationMemory(defaults: scratchDefaults()))
        speech.setServerRecognition(true)
        try await speech.start(onText: { _, _ in }, onLevel: { _ in }, onError: { _ in })
        XCTAssertEqual(recognizer.starts.map(\.identifier), ["fr-FR"])
        XCTAssertEqual(recognizer.onDevice, [false])

        // Turning the switch off ends the request to Apple at once.
        var errors: [String] = []
        speech.stop()
        try await speech.start(onText: { _, _ in }, onLevel: { _ in }, onError: { errors.append($0) })
        XCTAssertEqual(recognizer.onDevice, [false, false])
        let cancels = recognizer.cancels
        speech.setServerRecognition(false)
        XCTAssertEqual(recognizer.cancels, cancels + 1)
        XCTAssertEqual(errors.count, 1)
        XCTAssertTrue(errors[0].hasPrefix("On-device speech is unavailable for fr-FR."))
        XCTAssertEqual(recognizer.onDevice, [false, false])
        speech.stop()
    }

    @MainActor
    func testTurningTheSwitchOffMovesTheNextRequestBackToThisMac() async throws {
        let recognizer = RecognizerStandIn()
        let speech = Speech(sounds: SoundMonitor(), backend: recognizer, locale: Locale(identifier: "en-US"),
                            dictation: DictationMemory(defaults: scratchDefaults()))
        speech.setServerRecognition(true)
        try await speech.start(onText: { _, _ in }, onLevel: { _ in }, onError: { _ in })
        recognizer.answer(.error(dictationOff))
        try await waitUntil { recognizer.onDevice.count == 2 }
        speech.setServerRecognition(false)
        XCTAssertEqual(recognizer.onDevice, [true, false, true])
        XCTAssertTrue(speech.recognizesOnDevice)
        speech.stop()
    }

    @MainActor
    func testVoiceSettingsReachTheMic() throws {
        let saved = UserDefaults.standard.data(forKey: VoiceSettings.storageKey)
        addTeardownBlock {
            if let saved { UserDefaults.standard.set(saved, forKey: VoiceSettings.storageKey) }
            else { UserDefaults.standard.removeObject(forKey: VoiceSettings.storageKey) }
        }
        let speech = Speech(sounds: SoundMonitor(), backend: RecognizerStandIn(), locale: Locale(identifier: "en-US"),
                            dictation: DictationMemory(defaults: scratchDefaults()))
        let session = Session(desktop: Desktop(screen: try XCTUnwrap(NSScreen.main)), speech: speech)
        defer { session.stop() }
        var settings = session.output
        settings.serverRecognition = true
        try session.setOutput(settings)
        XCTAssertTrue(speech.serverRecognition)
        settings.serverRecognition = false
        try session.setOutput(settings)
        XCTAssertFalse(speech.serverRecognition)
    }

    func testDictationFindingNamesTheServerSwitchAsTheOtherWay() {
        XCTAssertEqual(SetupCheck.findings(facts(.off)).first?.effect,
                       "Airglide can’t hear you while it’s off. Typing still works. Turn it on in System Settings, under Keyboard. Or let Apple’s servers recognize your speech, in Airglide’s Voice settings.")
        var allowed = facts(.off)
        allowed.serverRecognition = true
        XCTAssertEqual(SetupCheck.findings(allowed), [
            SetupFinding(kind: .dictation, title: "Dictation is off",
                         effect: "While it’s off, what you say is sent to Apple to be recognized. To keep your speech on this Mac, turn it on in System Settings, under Keyboard.",
                         fix: .dictationSettings)
        ])
        allowed.dictation = .on
        XCTAssertEqual(SetupCheck.findings(allowed), [])
    }

    @MainActor
    func testSetupViewReadsTheServerSwitch() async throws {
        var allowed = true
        let model = SetupCheckModel(settings: { self.ready }, keyLookup: { _ in true }, testAction: { _ in nil },
                                    appleSpeech: true, dictationCheck: { .off }, serverSetting: { allowed })
        try await waitUntil { model.dictation == .off }
        XCTAssertTrue(model.facts(permissions: granted).serverRecognition)
        XCTAssertTrue(SetupCheck.findings(model.facts(permissions: granted)).first?.effect.hasPrefix("While it’s off") == true)
        allowed = false
        model.refresh()
        XCTAssertFalse(model.facts(permissions: granted).serverRecognition)
    }

    @MainActor
    private func waitUntil(timeout: Duration = .seconds(2), condition: @MainActor () -> Bool) async throws {
        let deadline = ContinuousClock.now + timeout
        while !condition() {
            if ContinuousClock.now >= deadline {
                XCTFail("Timed out waiting for condition")
                return
            }
            try await Task.sleep(for: .milliseconds(10))
        }
    }
}
