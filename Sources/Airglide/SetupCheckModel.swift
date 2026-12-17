import AVFoundation
import Foundation
import Speech
import os

extension Notification.Name {
    /// Opens the setup view after a spoken or typed setup check found something to fix.
    static let openSetupCheck = Notification.Name("AirglideOpenSetupCheck")
}

extension Settings {
    /// The local Mac tools model that --local starts with.
    static let localLaunch = Settings(provider: .tools, endpoint: Provider.tools.endpoint, model: "local")
}

extension SetupFacts {
    /// Reads what macOS reports now, whether the model has a key and whether Dictation is on.
    /// A model chosen with launch options has the key from its key file. Nothing is sent over the network.
    @MainActor
    static func current(settings: Settings, launch: LaunchModel? = nil,
                        defaults: UserDefaults = .standard) async -> SetupFacts {
        let permissions = LivePermissionClient().snapshot(
            requestedScreen: defaults.bool(forKey: PermissionsCoordinator.requestedScreenKey),
            requestedControl: defaults.bool(forKey: PermissionsCoordinator.requestedControlKey)
        )
        let stored: Bool
        if let launchKey = SetupCheck.launchHasKey(settings, launch: launch) {
            stored = launchKey
        } else {
            // Keychain lookups can block, so they stay off the interface thread.
            stored = await Task.detached { SetupCheck.keyStored(for: settings) }.value
        }
        let appleSpeech = CommandLine.value("--whisper") == nil
        var dictation = DictationStatus.unknown
        if appleSpeech {
            dictation = await SetupCheck.dictationStatus(memory: DictationMemory(defaults: defaults))
        }
        return SetupFacts(permissions: permissions, settings: settings, keyStored: stored,
                          appleSpeech: appleSpeech, dictation: dictation,
                          serverRecognition: VoiceSettings.load(from: defaults).serverRecognition,
                          keyFromFile: SetupCheck.launchHasKey(settings, launch: launch) == true)
    }
}

/// Remembers that Apple's on-device recognizer refused the mic because Dictation is off, so the setup
/// check can say so before the next try. Recognition on this Mac, or a check that finds Dictation on,
/// forgets it.
struct DictationMemory {
    static let key = "dictationOffLastTime"
    var defaults: UserDefaults = .standard

    var wasOff: Bool { defaults.bool(forKey: Self.key) }

    func recordOff() {
        defaults.set(true, forKey: Self.key)
    }

    func recordWorked() {
        if wasOff { defaults.removeObject(forKey: Self.key) }
    }

    /// What the mic shows about Dictation from the start of listening until it stops. While it listens,
    /// the check leaves the recognizer alone rather than run a second request beside the mic's.
    static let mic = OSAllocatedUnfairLock<MicDictation>(initialState: .idle)
}

/// What a listening session shows about Dictation, whichever recognizer it uses.
enum MicDictation: Equatable, Sendable {
    /// The mic is not listening.
    case idle
    /// Listening, with nothing recognized on this Mac yet, or speech going to Apple's servers.
    case listening
    /// Speech was recognized on this Mac, so Dictation is on.
    case heardOnDevice
    /// The on-device recognizer refused this session because Dictation is off.
    case refused
}

/// Asks Apple's on-device recognizer to recognize half a second of silence made here. With Siri and
/// Dictation off it refuses with the same error the mic gets, which none of its availability flags show.
/// The request requires on-device recognition, so no audio leaves the Mac. It runs only when Airglide
/// already has the Microphone and Speech Recognition permissions the mic needs, and it gives up after
/// the timeout.
enum DictationProbe {
    static func check(timeout: Duration = .seconds(3)) async -> DictationStatus {
        guard AVCaptureDevice.authorizationStatus(for: .audio) == .authorized,
              SFSpeechRecognizer.authorizationStatus() == .authorized else { return .unknown }
        return await Task.detached(priority: .utility) {
            await DictationProbe.recognizeSilence(timeout: timeout)
        }.value
    }

    /// Only the recognizer's own answers count: its Dictation error, or no speech heard in the silence.
    static func status(for error: Error) -> DictationStatus {
        if SpeechErrorPolicy.isDictationOff(error) { return .off }
        if SpeechErrorPolicy.classify(error) == .idleNoSpeech { return .on }
        return .unknown
    }

    private static func recognizeSilence(timeout: Duration) async -> DictationStatus {
        let supported = SFSpeechRecognizer.supportedLocales()
        guard let locale = SpeechLocale.resolve(nil, supported: supported, onDeviceSupported: { candidate in
                  guard let recognizer = SFSpeechRecognizer(locale: candidate) else { return false }
                  return recognizer.isAvailable && recognizer.supportsOnDeviceRecognition
              }),
              let recognizer = SFSpeechRecognizer(locale: locale),
              let format = AVAudioFormat(standardFormatWithSampleRate: 16000, channels: 1),
              let silence = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 8000),
              let samples = silence.floatChannelData?[0] else { return .unknown }
        silence.frameLength = silence.frameCapacity
        samples.update(repeating: 0, count: Int(silence.frameLength))
        let request = SFSpeechAudioBufferRecognitionRequest()
        request.requiresOnDeviceRecognition = true
        request.shouldReportPartialResults = false
        request.append(silence)
        request.endAudio()
        // The answer arrives on a queue of its own, so the check never waits for the main thread.
        recognizer.queue = OperationQueue()
        let parts = timeout.components
        let seconds = Double(parts.seconds) + Double(parts.attoseconds) / 1e18
        return await withCheckedContinuation { continuation in
            let answer = ProbeAnswer(continuation)
            let task = recognizer.recognitionTask(with: request) { result, error in
                if let error {
                    answer.give(DictationProbe.status(for: error))
                } else if result?.isFinal == true {
                    answer.give(.on)
                }
            }
            DispatchQueue.global(qos: .utility).asyncAfter(deadline: .now() + seconds) {
                withExtendedLifetime((recognizer, request)) {
                    task.cancel()
                    answer.give(.unknown)
                }
            }
        }
    }
}

/// Hands the probe's first answer to the waiting check and drops any later one.
private final class ProbeAnswer: @unchecked Sendable {
    private let lock = NSLock()
    private var continuation: CheckedContinuation<DictationStatus, Never>?

    init(_ continuation: CheckedContinuation<DictationStatus, Never>) {
        self.continuation = continuation
    }

    func give(_ status: DictationStatus) {
        lock.lock()
        let waiting = continuation
        continuation = nil
        lock.unlock()
        waiting?.resume(returning: status)
    }
}

extension SetupCheck {
    /// What the recognizer says about Dictation now. When it can't tell, what the mic found last time.
    /// While the mic listens, the probe never runs: the live session answers instead.
    static func dictationStatus(probe: () async -> DictationStatus = { await DictationProbe.check() },
                                memory: DictationMemory = DictationMemory(),
                                mic: MicDictation = DictationMemory.mic.withLock { $0 }) async -> DictationStatus {
        switch mic {
        case .heardOnDevice:
            memory.recordWorked()
            return .on
        case .refused:
            return .off
        case .listening:
            return memory.wasOff ? .offLastTime : .unknown
        case .idle:
            break
        }
        switch await probe() {
        case .off:
            memory.recordOff()
            return .off
        case .on:
            memory.recordWorked()
            return .on
        case .unknown, .offLastTime:
            return memory.wasOff ? .offLastTime : .unknown
        }
    }

    /// Whether a key is saved for the model, found without reading the key.
    static func keyStored(for settings: Settings) -> Bool {
        guard needsKey(settings), let account = try? settings.account() else { return false }
        return Vault.contains(account: account)
    }

    /// The launch model of the running session. The setup view is made without the session, so the app
    /// sets this once it has one. It gives the model, never the key on its own.
    @MainActor static var launch: @MainActor () -> LaunchModel? = { nil }

    /// For the model chosen with launch options, whether its key file gave a key; nil for any other
    /// model, whose key is the one saved for it. Requests use the same key, and only the answer leaves here.
    static func launchHasKey(_ settings: Settings, launch: LaunchModel?) -> Bool? {
        guard let key = launch?.key(for: settings) else { return nil }
        return !key.isEmpty
    }

    /// The client the test request uses: the launch model's key and effort for the launch model,
    /// as its requests have, and the saved key for any other model.
    static func client(for settings: Settings, launch: LaunchModel?) async throws -> Client {
        let launchKey = launch?.key(for: settings)
        var client = try await launchKey == nil ? Client.load(settings) : Client(settings, key: launchKey)
        client.effort = launch?.effort(for: settings)
        return client
    }

    /// Sends the same text-only test request as Manage Models, with its timeout. It throws only when
    /// cancelled, and gives nil when the request could not be made, as when the key can't be read.
    static func test(_ settings: Settings, launch: LaunchModel? = nil) async throws -> ProbeResult? {
        do {
            let tester = try await SetupCheck.client(for: settings, launch: launch)
            return try await tester.probe()
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            try Task.checkCancellation()
            return nil
        }
    }

    /// The spoken or typed check: what macOS and the model settings say, then a test request
    /// when a model is chosen, since the person asked for the check.
    @MainActor
    static func run(settings: Settings, launch: LaunchModel? = nil,
                    progress: (String) -> Void) async throws -> [SetupFinding] {
        var facts = await SetupFacts.current(settings: settings, launch: launch)
        if canTest(facts) {
            progress("Testing your model")
            facts.probe = try await test(settings, launch: launch)
        }
        return findings(facts)
    }

    /// Prints the check for --check-setup and quits. The connection is tested only with --test-connection.
    /// Launch options choose the model here as they do for the app, with the key from the key file.
    @MainActor
    static func printReportAndExit(settings: Settings, testConnection: Bool,
                                   arguments: [String] = CommandLine.arguments) {
        let choice = LaunchModel.parse(arguments)
        if let line = choice.warning ?? choice.issue {
            FileHandle.standardError.write(Data(("Airglide: " + line + "\n").utf8))
        }
        let launch = choice.model
        let chosen = launch?.settings ?? settings
        Task {
            var facts = await SetupFacts.current(settings: chosen, launch: launch)
            if testConnection && canTest(facts) {
                facts.probe = try? await test(chosen, launch: launch)
            }
            // An app opened by Launch Services is a child of launchd. From a shell, macOS
            // may answer permission questions for the shell app instead.
            let lines = report(facts, testRequested: testConnection, fromShell: getppid() != 1)
            print(lines.joined(separator: "\n"))
            fflush(stdout)
            exit(0)
        }
    }
}

enum SetupTestState: Equatable {
    case idle
    case testing
    case finished(ProbeResult)
    case cancelled
    case couldNotStart
}

/// The setup view's check: the chosen model, whether its key is saved, whether Dictation is on,
/// and a test request that runs only when the person clicks Test Connection.
@MainActor
final class SetupCheckModel: ObservableObject {
    typealias KeyLookup = (Settings) -> Bool
    typealias TestAction = (Settings) async throws -> ProbeResult?
    typealias DictationCheck = () async -> DictationStatus
    typealias ServerSetting = () -> Bool

    @Published private(set) var settings: Settings
    @Published private(set) var keyStored: Bool
    @Published private(set) var test: SetupTestState = .idle
    @Published private(set) var dictation: DictationStatus = .unknown
    @Published private(set) var serverRecognition: Bool

    private let current: @MainActor () -> Settings
    private let launch: @MainActor () -> LaunchModel?
    private let keyLookup: KeyLookup
    /// Nil for the real test request, which uses the launch model's key for the launch model.
    private let testAction: TestAction?
    private let dictationCheck: DictationCheck
    private let serverSetting: ServerSetting
    private let appleSpeech: Bool
    private var testTask: Task<Void, Never>?
    private var dictationTask: Task<Void, Never>?
    /// Whether the mic's permissions were granted when the view last read the facts.
    private var voiceGranted: Bool?
    /// Whether the key is the launch model's, from its key file.
    private var keyFromFile = false
    private var generation = 0

    init(settings: @escaping @MainActor () -> Settings,
         launch: @escaping @MainActor () -> LaunchModel? = { SetupCheck.launch() },
         keyLookup: @escaping KeyLookup = SetupCheck.keyStored(for:),
         testAction: TestAction? = nil,
         appleSpeech: Bool = CommandLine.value("--whisper") == nil,
         dictationCheck: @escaping DictationCheck = { await SetupCheck.dictationStatus() },
         serverSetting: @escaping ServerSetting = { VoiceSettings.load().serverRecognition }) {
        current = settings
        self.launch = launch
        self.keyLookup = keyLookup
        self.testAction = testAction
        self.dictationCheck = dictationCheck
        self.serverSetting = serverSetting
        self.appleSpeech = appleSpeech
        let chosen = settings()
        self.settings = chosen
        let launchKey = SetupCheck.launchHasKey(chosen, launch: launch())
        keyStored = launchKey ?? keyLookup(chosen)
        keyFromFile = launchKey == true
        serverRecognition = serverSetting()
        checkDictation()
    }

    var probe: ProbeResult? {
        if case .finished(let result) = test { return result }
        return nil
    }

    func facts(permissions: PermissionSnapshot) -> SetupFacts {
        noteVoicePermissions(permissions.canUseVoice)
        return SetupFacts(permissions: permissions, settings: settings, keyStored: keyStored,
                          appleSpeech: appleSpeech, probe: probe, dictation: dictation, serverRecognition: serverRecognition,
                          keyFromFile: keyFromFile)
    }

    /// Asks about Dictation again once the Microphone and Speech Recognition permissions are granted,
    /// as after Set up all, since the check needs them. The facts are read while the view draws, so
    /// the check starts after that.
    private func noteVoicePermissions(_ granted: Bool) {
        defer { voiceGranted = granted }
        guard let before = voiceGranted, !before, granted else { return }
        Task { [weak self] in self?.checkDictation() }
    }

    /// The line beside Test Connection.
    var note: String {
        switch test {
        case .idle: return "Sends a text-only check without screenshots or desktop actions."
        case .testing: return "Testing your model…"
        case .finished(let result): return result.status == .verified ? "Your model answered the test." : ""
        case .cancelled: return "Test cancelled."
        case .couldNotStart: return "The test couldn’t start. Check the model in Manage Models."
        }
    }

    /// Reads the chosen model and its key again, and asks about Dictation again, as when the person
    /// comes back from System Settings. A test of another model no longer counts.
    func refresh() {
        let chosen = current()
        if chosen != settings {
            cancelTest(markCancelled: false)
            test = .idle
            settings = chosen
        }
        let launchKey = SetupCheck.launchHasKey(chosen, launch: launch())
        keyStored = launchKey ?? keyLookup(chosen)
        keyFromFile = launchKey == true
        serverRecognition = serverSetting()
        checkDictation()
    }

    /// The check runs off the main thread and ends by its own timeout. A newer check replaces it.
    private func checkDictation() {
        guard appleSpeech else { return }
        dictationTask?.cancel()
        let check = dictationCheck
        dictationTask = Task { [weak self] in
            let status = await check()
            guard !Task.isCancelled, let self else { return }
            self.dictation = status
        }
    }

    func startTest() {
        cancelTest(markCancelled: false)
        generation += 1
        let run = generation
        let settings = self.settings
        let model = launch()
        let action: TestAction = testAction ?? { try await SetupCheck.test($0, launch: model) }
        test = .testing
        testTask = Task { [weak self] in
            let outcome: SetupTestState
            do {
                if let result = try await action(settings) {
                    outcome = result.status == .cancelled ? .cancelled : .finished(result)
                } else {
                    outcome = .couldNotStart
                }
            } catch {
                outcome = .cancelled
            }
            guard let self, self.generation == run else { return }
            self.test = outcome
            self.testTask = nil
        }
    }

    func cancelTest(markCancelled: Bool = true) {
        generation += 1
        testTask?.cancel()
        testTask = nil
        if test == .testing { test = markCancelled ? .cancelled : .idle }
    }
}
