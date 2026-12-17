import Foundation

/// Request timings for the `--timings` launch option.
///
/// Each request gets one record: when its words were complete, when the app chose what to do, when it first acted,
/// when it finished, and what every model call sent, received and reported in tokens. Each record is one JSON line
/// in timings.jsonl in the Airglide folder, repeated on standard error with a one-line summary.
/// Without the option no recorder exists, nothing is written and every hook returns at once.
enum Timings {
    /// `--timings`: a debug option that writes one JSON line per request, including the request text,
    /// to timings.jsonl in the Airglide folder and to standard error.
    static let recorder: TimingRecorder? = CommandLine.arguments.contains("--timings") ? TimingRecorder() : nil

    /// The request whose task runs here. Model calls, desktop input and replies inside that task count for it.
    @TaskLocal static var current: RequestTiming?

    /// The current request while it runs. Work started inside a request inherits it, but no longer counts
    /// for it once that request has ended.
    private static var live: RequestTiming? {
        current.flatMap { $0.isEnded ? nil : $0 }
    }

    /// The request a reply or failure belongs to: the current one while it runs, otherwise the one submitted
    /// in this turn that has not started a task yet, such as a hearing check.
    private static var answering: RequestTiming? {
        live ?? (current?.recorder ?? recorder)?.openTiming
    }

    /// With `--whisper`, Whisper's own pause detector ends speech, so the transcript endpointer's marks are not used.
    private static let whisper = CommandLine.value("--whisper") != nil

    /// Says on standard error where the lines go.
    static func announce() {
        recorder?.announce()
    }

    /// A request typed or spoken in full. A spoken one takes the speech marks waiting for it.
    /// One that starts no task in this turn, such as a built-in command, is written at the end of the turn
    /// with the status it left.
    @MainActor
    static func submitted(_ text: String, spoken: Bool, status: @escaping @MainActor () -> String) {
        recorder?.submitted(text, spoken: spoken, status: status)
    }

    /// The request a task is about to run: the one just submitted or taken from the queue,
    /// or a new one for a rule that fired by itself.
    @MainActor
    static func start(_ text: String, spoken: Bool, rule: Bool, queued: Bool,
                      route: @autoclosure () -> String) -> RequestTiming? {
        recorder?.start(text, spoken: spoken, rule: rule, queued: queued, route: route(),
                        automatic: UserDefaults.standard.bool(forKey: AccessSetup.automaticKey))
    }

    /// Starts a request's task with its timing bound, and writes the record when the task ends.
    @MainActor
    static func task(_ timing: RequestTiming?, _ operation: @escaping @MainActor () async -> Void) -> Task<Void, Never> {
        guard let timing else { return Task(priority: .userInitiated) { await operation() } }
        return $current.withValue(timing) {
            Task(priority: .userInitiated) {
                await operation()
                timing.ended()
            }
        }
    }

    /// The record a request carries while it waits behind a busy assistant.
    static func queued() -> RequestTiming? {
        recorder?.queued()
    }

    /// A queued request is about to run: its record is the one the next task takes.
    @MainActor
    static func resume(_ timing: RequestTiming?) {
        recorder?.resume(timing)
    }

    /// The current request read a key from the keychain.
    static func keyRead(since start: ContinuousClock.Instant) {
        live?.keyRead(ContinuousClock.now - start)
    }

    /// The current request is building a model request around an instruction of this many characters.
    static func instruction(_ characters: @autoclosure () -> Int) {
        live?.instruction(characters())
    }

    /// The current request captured the screen.
    static func captured(_ shot: (jpeg: Data, pixels: [UInt8]),
                         since start: ContinuousClock.Instant) -> (jpeg: Data, pixels: [UInt8]) {
        live?.captured(shot.jpeg, duration: ContinuousClock.now - start)
        return shot
    }

    /// The current request read the front window's controls over Accessibility.
    static func scanned(_ controls: Int, since start: ContinuousClock.Instant) {
        live?.scanned(controls, duration: ContinuousClock.now - start)
    }

    /// A model call of the current request, leaving now.
    static func modelCall(_ request: URLRequest, provider: Provider, model: String) -> ModelCallTiming? {
        live?.call(request.httpBody ?? Data(), provider: provider, model: model, host: request.url?.host)
    }

    /// The current request's pointer flies to a place on the screen.
    static func pointerShown() {
        live?.pointerShown()
    }

    /// The current request does something on the desktop.
    static func acted(_ effect: DesktopEffect) {
        live?.acted(effect)
    }

    /// The current request's reply is on screen, or it finished without one.
    static func replied(_ text: String?) {
        answering?.replied(text)
    }

    /// The current request failed with the message the person sees.
    static func failed(_ message: String) {
        answering?.failed(message)
    }

    /// The current request waits for the person to approve an action.
    static func reviewStarted() {
        live?.review(waiting: true)
    }

    static func reviewEnded() {
        live?.review(waiting: false)
    }

    /// The current request's reply is handed to the speech output.
    static func speechRequested() {
        live?.speech(started: false)
    }

    /// The current request's reply starts to play. A finished request still waits for this mark.
    static func speechStarted() {
        current?.speech(started: true)
    }

    /// The transcript endpointer decided the words are a whole request. It ends speech now.
    static func speechEnded(_ marks: @autoclosure () -> VoiceMarks) {
        guard let recorder, !whisper else { return }
        var heard = marks()
        heard.end = .now
        recorder.heard(heard)
    }

    /// The recognizer finished a piece of text, which may repeat the words it had already sent.
    static func recognizerFinal(changed: @autoclosure () -> Bool, at instant: ContinuousClock.Instant) {
        guard let recorder, !whisper else { return }
        recorder.final(RecognizerFinal(at: instant, changed: changed()))
    }

    /// The words are judged: do they make a whole request?
    static func judgeStarted() {
        recorder?.judge(started: true)
    }

    static func judgeEnded() {
        recorder?.judge(started: false)
    }

    /// The list of installed apps was read from disk again.
    static func catalogScanned(since start: ContinuousClock.Instant) {
        let duration = ContinuousClock.now - start
        guard let owner = current?.recorder ?? recorder, !owner.scannedWhileJudging(duration) else { return }
        (live ?? owner.openTiming)?.catalogScanned(duration)
    }

    /// Whisper's pause detector ended an utterance of this much audio, which keeps a lead-in before the speech
    /// and ends with this much quiet.
    static func whisperEnded(audioSeconds: Double, leadInSeconds: Double, pauseSeconds: Double) {
        guard let recorder else { return }
        let now = ContinuousClock.now
        recorder.heard(VoiceMarks(start: now - .seconds(max(0, audioSeconds - leadInSeconds)),
                                  lastWords: now - .seconds(pauseSeconds), end: now, audio: .seconds(max(0, audioSeconds))))
    }

    /// Whisper starts and ends writing down an utterance.
    static func decodeStarted() {
        recorder?.decode(started: true)
    }

    static func decodeEnded() {
        recorder?.decode(started: false)
    }

    /// The path a request takes, from the facts runRequest uses, in the order it uses them.
    /// "model" becomes "vision" or "text_answer" once the record knows whether a screenshot was sent.
    static func route(secondary: Bool, tool: Any?, edit: Bool, click: Bool, open: Bool, locate: Bool,
                      calculate: Bool, direct: Bool, local: Bool, native: Bool, movie: Bool) -> String {
        if secondary { return "other_screen" }
        if let tool { return "tool:" + String(String(describing: tool).prefix { $0.isLetter || $0.isNumber }) }
        if edit { return "focused_edit" }
        if click { return "named_click" }
        if open { return "open_app" }
        if locate { return "locate_control" }
        if !local && calculate { return "calculator" }
        if local { return movie ? "movie_edit" : direct ? "mac_command" : "tools_planner" }
        if direct && native { return "mac_command" }
        return "model"
    }

    /// The pixel size in a JPEG's frame header.
    static func jpegSize(_ data: Data) -> (width: Int, height: Int)? {
        data.withUnsafeBytes { raw -> (width: Int, height: Int)? in
            let bytes = raw.bindMemory(to: UInt8.self)
            guard bytes.count > 4, bytes[0] == 0xFF, bytes[1] == 0xD8 else { return nil }
            var index = 2
            while index + 8 < bytes.count {
                guard bytes[index] == 0xFF else { return nil }
                let marker = bytes[index + 1]
                if marker == 0xFF {
                    index += 1
                } else if (0xC0...0xCF).contains(marker) && ![0xC4, 0xC8, 0xCC].contains(marker) {
                    return (Int(bytes[index + 7]) << 8 | Int(bytes[index + 8]), Int(bytes[index + 5]) << 8 | Int(bytes[index + 6]))
                } else if marker == 0x01 || (0xD0...0xD8).contains(marker) {
                    index += 2
                } else {
                    let length = Int(bytes[index + 2]) << 8 | Int(bytes[index + 3])
                    guard length >= 2 else { return nil }
                    index += 2 + length
                }
            }
            return nil
        }
    }

    /// The bytes of a request body taken by base64 JPEG images, and how many images there are.
    /// A JPEG's base64 text starts with "/9j/", written "\/9j\/" where JSON escapes slashes.
    static func screenshots(in body: Data) -> (bytes: Int, count: Int) {
        var bytes = 0
        var count = 0
        body.withUnsafeBytes { raw in
            let data = raw.bindMemory(to: UInt8.self)
            func isBase64(_ byte: UInt8) -> Bool {
                (65...90).contains(byte) || (97...122).contains(byte) || (48...57).contains(byte)
                    || byte == 43 || byte == 47 || byte == 61 || byte == 92
            }
            var index = 1
            while index + 2 < data.count {
                guard data[index] == 47, data[index + 1] == 57, data[index + 2] == 106 else {
                    index += 1
                    continue
                }
                var start = index
                if data[start - 1] == 92 { start -= 1 }
                var end = index
                while end < data.count, isBase64(data[end]) { end += 1 }
                // A JPEG string value starts after a quote, or after the comma of a data URL.
                if start > 0, data[start - 1] == 34 || data[start - 1] == 44, end - start >= 256 {
                    bytes += end - start
                    count += 1
                }
                index = end + 1
            }
        }
        return (bytes, count)
    }
}

/// What a request did on the desktop: synthetic input or a press posted, or a change it finished and checked.
enum DesktopEffect: Sendable {
    case input
    case desktopChange
}

/// When the person started talking, when the words last changed, the last sound, the deadline in force and
/// when the app decided they had finished, with the recognizer's finals, the judgement and Whisper's decoding.
struct VoiceMarks: Sendable, Equatable {
    var start: ContinuousClock.Instant?
    var lastWords: ContinuousClock.Instant?
    var lastSound: ContinuousClock.Instant?
    var deadline: ContinuousClock.Instant?
    var end: ContinuousClock.Instant?
    var finals: [RecognizerFinal] = []
    /// Whisper: the audio of the utterance, its lead-in and closing quiet included.
    var audio: Duration?
    var judge: Span?
    /// How long the list of installed apps took to read while the words were judged.
    var judgeCatalogScan: Duration?
    var decode: Span?
    /// The quiet the words needed before they were judged, and whether it was the shorter command pause.
    var pause: Duration?
    var commandPause = false
}

/// A recognizer final: when it arrived and whether its words differed from the hypothesis before it.
struct RecognizerFinal: Sendable, Equatable {
    var at: ContinuousClock.Instant
    var changed: Bool
}

/// A stretch of time that may still be going on.
struct Span: Sendable, Equatable {
    var start: ContinuousClock.Instant
    var end: ContinuousClock.Instant?
}

/// A screen capture: how long it took, its pixel size and its JPEG bytes.
struct CaptureMarks: Sendable, Equatable {
    var duration: Duration
    var width: Int?
    var height: Int?
    var jpegBytes: Int
}

/// An Accessibility read of the front window: how long it took and how many controls it found.
/// The read stops at its 700 ms cap.
struct ScanMarks: Sendable, Equatable {
    var duration: Duration
    var controls: Int
}

/// What URLSession measured for one model call, in milliseconds.
struct NetworkMarks: Sendable, Equatable {
    var firstByte: Int?
    var total: Int?
    var dns: Int?
    var connect: Int?
    var tls: Int?
    var reusedConnection: Bool?
    var protocolName: String?
}

/// One model call, as it left and came back.
struct ModelCallMarks: Sendable {
    var provider: String
    var model: String
    var sent: ContinuousClock.Instant
    var received: ContinuousClock.Instant?
    var status: Int?
    var bytesSent: Int
    var screenshotBytes: Int
    var screenshots: Int
    var bytesReceived: Int?
    /// The body of a successful response, read for its token counts when the record is written.
    var response: Data?
    /// The host only, never the path or query.
    var host: String?
    var instructionCharacters: Int?
    /// When the request around the instruction started to be built.
    var built: ContinuousClock.Instant?
    /// Keychain reads since the call before.
    var keyRead: Duration?
    /// The capture sent with this call.
    var capture: CaptureMarks?
    var scan: ScanMarks?
    var network: NetworkMarks?
}

/// The moments one request passed through, on the monotonic clock, and what it did.
struct TimingMarks: Sendable {
    enum Source: String, Sendable {
        case typed, spoken, rule, queue
    }

    enum Outcome: String, Sendable {
        case done, failed, cancelled, dropped
    }

    var request: Int
    /// The wall-clock time at `transcript`.
    var wallClock: Date
    var text: String
    var source: Source
    var route = "built_in"
    var outcome: Outcome?
    var message: String?
    var replyCharacters: Int?
    var speechStart: ContinuousClock.Instant?
    var lastWords: ContinuousClock.Instant?
    var lastSound: ContinuousClock.Instant?
    var deadline: ContinuousClock.Instant?
    var endOfSpeech: ContinuousClock.Instant?
    var finals: [RecognizerFinal] = []
    var audio: Duration?
    var judgeStart: ContinuousClock.Instant?
    var judgeEnd: ContinuousClock.Instant?
    var judgeCatalogScan: Duration?
    var decodeStart: ContinuousClock.Instant?
    var decodeEnd: ContinuousClock.Instant?
    var pause: Duration?
    var commandPause = false
    /// The request was complete and submitted: typed and sent, or the transcript of what was said.
    var transcript: ContinuousClock.Instant
    var started: ContinuousClock.Instant?
    var firstInput: ContinuousClock.Instant?
    var firstChange: ContinuousClock.Instant?
    var replyShown: ContinuousClock.Instant?
    var pointerShown: ContinuousClock.Instant?
    var speechRequested: ContinuousClock.Instant?
    var speechStarted: ContinuousClock.Instant?
    var finished: ContinuousClock.Instant?
    /// Each wait for the person to approve an action.
    var reviews: [ClosedRange<ContinuousClock.Instant>] = []
    var queued = false
    /// The Action pace setting when the task started. The slow pace waits before every input.
    var actionPace: String?
    /// Whether desktop actions ran without asking each time when the task started.
    var automaticActions: Bool?
    var captures = 0
    var scans = 0
    var keyReads = 0
    var keyRead: Duration = .zero
    /// Reads of the installed apps list while the request was routed or ran.
    var catalogScan: Duration = .zero
    var calls: [ModelCallMarks] = []
}

/// The launch the records come from.
struct TimingLaunch: Sendable {
    var id: String
    var appVersion: String?
    var macOS: String
    var hardware: String?
    var chip: String?
    /// "apple", "whisper", or "whisper_file" with `--voice-file`.
    var speechEngine = "apple"
    /// The launch options of features that are off by default and on for this launch, so a run can be compared
    /// with one without them.
    var options: [String] = []
    static let optionalFeatures = ["--warm-connection", "--last-step"]

    static func current() -> TimingLaunch {
        let engine = CommandLine.value("--whisper") == nil ? "apple"
            : CommandLine.value("--voice-file") == nil ? "whisper" : "whisper_file"
        return TimingLaunch(id: String(UUID().uuidString.prefix(8)).lowercased(),
                            appVersion: Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String,
                            macOS: ProcessInfo.processInfo.operatingSystemVersionString,
                            hardware: system("hw.model"), chip: system("machdep.cpu.brand_string"), speechEngine: engine,
                            options: optionalFeatures.filter { CommandLine.arguments.contains($0) })
    }

    private static func system(_ name: String) -> String? {
        #if canImport(Darwin)
        var size = 0
        guard sysctlbyname(name, nil, &size, nil, 0) == 0, size > 0 else { return nil }
        var bytes = [CChar](repeating: 0, count: size)
        guard sysctlbyname(name, &bytes, &size, nil, 0) == 0 else { return nil }
        let text = String(decoding: bytes.prefix { $0 != 0 }.map { UInt8(bitPattern: $0) }, as: UTF8.self)
        return text.isEmpty ? nil : text
        #else
        return nil
        #endif
    }
}

/// Keeps the requests of one launch and writes each finished one.
final class TimingRecorder: @unchecked Sendable {
    /// Takes each finished record: its JSON line and its summary. Runs on the recorder's own queue.
    typealias Output = @Sendable (_ line: String, _ summary: String) -> Void

    let launch: TimingLaunch
    /// How long a finished request waits for its reply to start speaking before it is written without that mark.
    let speechWait: TimeInterval
    private let output: Output
    private let queue = DispatchQueue(label: "Airglide timings", qos: .utility)
    private let lock = NSLock()
    private var count = 0
    private var open: RequestTiming?
    private var voice: VoiceMarks?
    private var finals: [RecognizerFinal] = []
    private var judging: Span?
    private var judgingCatalog: Duration?
    private var decoding: Span?

    init(launch: TimingLaunch = .current(), speechWait: TimeInterval = 10, output: Output? = nil) {
        self.launch = launch
        self.speechWait = speechWait
        self.output = output ?? TimingFile.output()
    }

    private func locked<T>(_ body: () -> T) -> T {
        lock.lock()
        defer { lock.unlock() }
        return body()
    }

    func announce() {
        queue.async { TimingFile.standardError("timings: on. One line per request goes to ~/Airglide/\(TimingFile.name) and here.") }
    }

    /// The request submitted in this turn that no task or queue has taken yet.
    var openTiming: RequestTiming? { locked { open } }

    @MainActor
    func submitted(_ text: String, spoken: Bool, status: @escaping @MainActor () -> String,
                   at now: ContinuousClock.Instant = .now) {
        var heard: VoiceMarks?
        if spoken {
            heard = locked { () -> VoiceMarks? in
                defer { voice = nil }
                guard var marks = voice else { return nil }
                // The judgement and decoding of these words, not of words heard before them.
                if let judge = judging, let from = marks.start ?? marks.end, judge.start >= from {
                    marks.judge = judge
                    marks.judgeCatalogScan = judgingCatalog
                }
                if let decode = decoding, let end = marks.end, decode.start >= end { marks.decode = decode }
                return marks
            }
        }
        let timing = RequestTiming(recorder: self, number: nextNumber(), text: text, source: spoken ? .spoken : .typed,
                                   voice: heard, at: now)
        timing.status = status
        reopen(timing)
    }

    func start(_ text: String, spoken: Bool, rule: Bool, queued: Bool, route: String, automatic: Bool? = nil,
               at now: ContinuousClock.Instant = .now) -> RequestTiming {
        let taken = locked { () -> RequestTiming? in
            defer { open = nil }
            return open
        }
        let timing = taken ?? RequestTiming(recorder: self, number: nextNumber(), text: text,
                                            source: rule ? .rule : queued ? .queue : spoken ? .spoken : .typed, at: now)
        timing.run(route: route, pace: ActionPace.current.rawValue, automatic: automatic, at: now)
        return timing
    }

    func queued() -> RequestTiming? {
        let taken = locked { () -> RequestTiming? in
            defer { open = nil }
            return open
        }
        taken?.park()
        return taken
    }

    @MainActor
    func resume(_ timing: RequestTiming?) {
        guard let timing else {
            locked { open = nil }
            return
        }
        timing.reopen()
        reopen(timing)
    }

    /// Writes a request that started no task in the turn that submitted it.
    @MainActor
    func settle(_ timing: RequestTiming) {
        locked {
            if open === timing { open = nil }
        }
        guard timing.isOpen else { return }
        timing.settle(message: timing.status?())
    }

    /// Speech marks for the next spoken request, with the recognizer finals of the same words.
    func heard(_ marks: VoiceMarks) {
        locked {
            var heard = marks
            if let from = heard.start ?? heard.end {
                heard.finals = finals.filter { $0.at >= from }
            }
            finals = []
            voice = heard
        }
    }

    func final(_ item: RecognizerFinal) {
        locked {
            finals.append(item)
            if finals.count > 32 { finals.removeFirst() }
        }
    }

    func judge(started: Bool, at now: ContinuousClock.Instant = .now) {
        locked {
            if started {
                judging = Span(start: now)
                judgingCatalog = nil
            } else {
                judging?.end = now
            }
        }
    }

    /// Counts a read of the installed apps list against the judgement under way, if there is one.
    func scannedWhileJudging(_ duration: Duration) -> Bool {
        locked {
            guard judging != nil, judging?.end == nil else { return false }
            judgingCatalog = (judgingCatalog ?? .zero) + duration
            return true
        }
    }

    func decode(started: Bool, at now: ContinuousClock.Instant = .now) {
        locked {
            if started {
                decoding = Span(start: now)
            } else {
                decoding?.end = now
            }
        }
    }

    func write(_ marks: TimingMarks) {
        let launch = self.launch
        let output = self.output
        queue.async {
            let record = TimingRecord(marks, launch: launch)
            output(record.line, record.summary)
        }
    }

    func later(_ seconds: TimeInterval, _ work: @escaping @Sendable () -> Void) {
        queue.asyncAfter(deadline: .now() + seconds, execute: work)
    }

    /// Waits until every record handed over so far is written.
    func flush() {
        queue.sync {}
    }

    @MainActor
    private func reopen(_ timing: RequestTiming) {
        locked { open = timing }
        Task { @MainActor in self.settle(timing) }
    }

    private func nextNumber() -> Int {
        locked { () -> Int in
            count += 1
            return count
        }
    }
}

/// One request's marks while it runs. Marked from any task, written once.
final class RequestTiming: @unchecked Sendable {
    private enum Phase {
        case open, queued, running, ended
    }

    let recorder: TimingRecorder
    private let lock = NSLock()
    private var marks: TimingMarks
    private var phase = Phase.open
    private var written = false
    private var reviewSince: ContinuousClock.Instant?
    /// What the next model call takes with it: the instruction built for it, keychain reads,
    /// the latest capture and Accessibility read.
    private var instruction: (characters: Int, at: ContinuousClock.Instant)?
    private var keyReadSinceCall: Duration?
    private var capture: CaptureMarks?
    private var scan: ScanMarks?
    /// The status a request left when it started no task. Set and read on the main actor.
    var status: (@MainActor () -> String)?

    init(recorder: TimingRecorder, number: Int, text: String, source: TimingMarks.Source, voice: VoiceMarks? = nil,
         at now: ContinuousClock.Instant = .now, wallClock: Date = Date()) {
        self.recorder = recorder
        marks = TimingMarks(request: number, wallClock: wallClock, text: text, source: source, transcript: now)
        guard let voice else { return }
        marks.speechStart = voice.start
        marks.lastWords = voice.lastWords
        // The endpointer keeps the last sound across requests; one from before these words says nothing.
        if let sound = voice.lastSound, voice.start.map({ sound >= $0 }) ?? true { marks.lastSound = sound }
        marks.deadline = voice.deadline
        marks.endOfSpeech = voice.end
        marks.finals = voice.finals
        marks.audio = voice.audio
        marks.judgeStart = voice.judge?.start
        marks.judgeEnd = voice.judge?.end
        marks.judgeCatalogScan = voice.judgeCatalogScan
        marks.decodeStart = voice.decode?.start
        marks.decodeEnd = voice.decode?.end
        marks.pause = voice.pause
        marks.commandPause = voice.commandPause
    }

    /// A request let go before it ended, such as one dropped from a queue, is written as dropped.
    deinit {
        guard !written else { return }
        var last = marks
        if last.outcome == nil { last.outcome = .dropped }
        if last.finished == nil { last.finished = .now }
        if let since = reviewSince, let end = last.finished, since <= end { last.reviews.append(since...end) }
        recorder.write(last)
    }

    private func locked<T>(_ body: () -> T) -> T {
        lock.lock()
        defer { lock.unlock() }
        return body()
    }

    /// A copy of the marks so far.
    var snapshot: TimingMarks { locked { marks } }

    var isOpen: Bool { locked { phase == .open } }

    var isEnded: Bool { locked { phase == .ended } }

    func run(route: String, pace: String? = nil, automatic: Bool? = nil, at now: ContinuousClock.Instant = .now) {
        locked {
            phase = .running
            marks.route = route
            marks.actionPace = pace
            marks.automaticActions = automatic
            marks.started = now
        }
    }

    func keyRead(_ duration: Duration) {
        locked {
            marks.keyReads += 1
            marks.keyRead += duration
            keyReadSinceCall = (keyReadSinceCall ?? .zero) + duration
        }
    }

    func instruction(_ characters: Int, at now: ContinuousClock.Instant = .now) {
        locked { instruction = (characters, now) }
    }

    func captured(_ jpeg: Data, duration: Duration) {
        let size = Timings.jpegSize(jpeg)
        locked {
            marks.captures += 1
            capture = CaptureMarks(duration: duration, width: size?.width, height: size?.height, jpegBytes: jpeg.count)
        }
    }

    func scanned(_ controls: Int, duration: Duration) {
        locked {
            marks.scans += 1
            scan = ScanMarks(duration: duration, controls: controls)
        }
    }

    func catalogScanned(_ duration: Duration) {
        locked { marks.catalogScan += duration }
    }

    func pointerShown(at now: ContinuousClock.Instant = .now) {
        locked {
            if marks.pointerShown == nil { marks.pointerShown = now }
        }
    }

    func park() {
        locked {
            phase = .queued
            marks.queued = true
        }
    }

    func reopen() {
        locked {
            if phase == .queued { phase = .open }
        }
    }

    func acted(_ effect: DesktopEffect, at now: ContinuousClock.Instant = .now) {
        locked {
            switch effect {
            case .input: if marks.firstInput == nil { marks.firstInput = now }
            case .desktopChange: if marks.firstChange == nil { marks.firstChange = now }
            }
        }
    }

    func replied(_ text: String?, at now: ContinuousClock.Instant = .now) {
        locked {
            if let text, marks.replyShown == nil {
                marks.replyShown = now
                marks.replyCharacters = text.count
            }
            if marks.outcome == nil {
                marks.outcome = .done
                marks.finished = now
            }
        }
    }

    func failed(_ message: String, at now: ContinuousClock.Instant = .now) {
        locked {
            guard marks.outcome == nil else { return }
            marks.outcome = .failed
            marks.message = message
            marks.finished = now
        }
    }

    func review(waiting: Bool, at now: ContinuousClock.Instant = .now) {
        locked {
            if waiting {
                reviewSince = now
            } else if let since = reviewSince {
                marks.reviews.append(since...max(since, now))
                reviewSince = nil
            }
        }
    }

    func speech(started: Bool, at now: ContinuousClock.Instant = .now) {
        let ready = locked { () -> Bool in
            guard started else {
                if marks.speechRequested == nil { marks.speechRequested = now }
                return false
            }
            if marks.speechStarted == nil { marks.speechStarted = now }
            return phase == .ended
        }
        if ready { emit() }
    }

    func call(_ body: Data, provider: Provider, model: String, host: String? = nil) -> ModelCallTiming {
        let image = Timings.screenshots(in: body)
        let index = locked { () -> Int in
            var call = ModelCallMarks(provider: String(describing: provider), model: model, sent: .now,
                                      bytesSent: body.count, screenshotBytes: image.bytes, screenshots: image.count)
            call.host = host
            call.instructionCharacters = instruction?.characters
            call.built = instruction?.at
            call.keyRead = keyReadSinceCall
            call.scan = scan
            if image.count > 0 {
                call.capture = capture
                capture = nil
            }
            instruction = nil
            keyReadSinceCall = nil
            scan = nil
            marks.calls.append(call)
            return marks.calls.count - 1
        }
        return ModelCallTiming(timing: self, index: index, metrics: ModelCallMetrics(timing: self, index: index))
    }

    func measured(_ index: Int, _ network: NetworkMarks) {
        locked {
            if marks.calls.indices.contains(index) { marks.calls[index].network = network }
        }
    }

    func received(_ index: Int, data: Data, response: URLResponse, at now: ContinuousClock.Instant = .now) {
        let status = (response as? HTTPURLResponse)?.statusCode
        locked {
            guard marks.calls.indices.contains(index) else { return }
            marks.calls[index].received = now
            marks.calls[index].status = status
            marks.calls[index].bytesReceived = data.count
            if let status, (200...299).contains(status) { marks.calls[index].response = data }
        }
    }

    /// The request's task returned. Without a reply or a failure it was stopped. A reply being read aloud
    /// is waited for, so the record can say when it started to play.
    func ended(at now: ContinuousClock.Instant = .now) {
        let waitForSpeech = locked { () -> Bool in
            phase = .ended
            if marks.outcome == nil {
                marks.outcome = .cancelled
                marks.finished = now
            }
            closeReview(at: now)
            return marks.speechRequested != nil && marks.speechStarted == nil
        }
        if waitForSpeech {
            recorder.later(recorder.speechWait) { [self] in emit() }
        } else {
            emit()
        }
    }

    /// Ends a request that started no task, such as a built-in command, with the status it left.
    func settle(message: String?, at now: ContinuousClock.Instant = .now) {
        let settled = locked { () -> Bool in
            guard phase == .open else { return false }
            phase = .ended
            if marks.started == nil { marks.started = now }
            if marks.outcome == nil {
                marks.outcome = .done
                marks.finished = now
            }
            if let message, !message.isEmpty, marks.message == nil { marks.message = message }
            closeReview(at: now)
            return true
        }
        if settled { emit() }
    }

    /// A review still waiting when the request ends counts up to the end. Called inside the lock.
    private func closeReview(at now: ContinuousClock.Instant) {
        guard let since = reviewSince else { return }
        marks.reviews.append(since...max(since, now))
        reviewSince = nil
    }

    func emit() {
        let last = locked { () -> TimingMarks? in
            guard !written else { return nil }
            written = true
            return marks
        }
        if let last { recorder.write(last) }
    }
}

/// One model call of a timed request, until its response arrives.
struct ModelCallTiming: Sendable {
    let timing: RequestTiming
    let index: Int
    /// Given to URLSession for this call only, to read its connection and first-byte times.
    let metrics: ModelCallMetrics

    func received(_ data: Data, response: URLResponse) {
        timing.received(index, data: data, response: response)
    }
}

/// Reads what URLSession measured for one model call. It handles nothing else, so redirects and the rest
/// still go to the session's own delegate.
final class ModelCallMetrics: NSObject, URLSessionTaskDelegate, @unchecked Sendable {
    private let timing: RequestTiming
    private let index: Int

    init(timing: RequestTiming, index: Int) {
        self.timing = timing
        self.index = index
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didFinishCollecting metrics: URLSessionTaskMetrics) {
        guard let first = metrics.transactionMetrics.first, let last = metrics.transactionMetrics.last else { return }
        timing.measured(index, Self.network(first: first, last: last))
    }

    static func network(first: URLSessionTaskTransactionMetrics, last: URLSessionTaskTransactionMetrics) -> NetworkMarks {
        func ms(_ start: Date?, _ end: Date?) -> Int? {
            guard let start, let end else { return nil }
            return Int((end.timeIntervalSince(start) * 1000).rounded())
        }
        return NetworkMarks(firstByte: ms(first.fetchStartDate, last.responseStartDate),
                            total: ms(first.fetchStartDate, last.responseEndDate),
                            dns: ms(last.domainLookupStartDate, last.domainLookupEndDate),
                            connect: ms(last.connectStartDate, last.connectEndDate),
                            tls: ms(last.secureConnectionStartDate, last.secureConnectionEndDate),
                            reusedConnection: last.isReusedConnection, protocolName: last.networkProtocolName)
    }
}

/// Token counts as a provider reports them. A count the provider leaves out, or sends as anything but a whole
/// number, stays nil: it is never guessed or set to zero. Every response is read for each shape below,
/// so a proxy or a compatible local server is read the same way as the provider it imitates.
///
/// - Chat Completions, `usage.prompt_tokens`: `input` includes `cachedInput`; `reasoning` is part of `output`.
/// - Messages, `usage.input_tokens`: `input` excludes `cachedInput` (cache reads) and `cacheWrite`; no total.
/// - generateContent, `usageMetadata`: `input` includes `cachedInput`; `reasoning` (thoughts) is not in `output`.
struct TokenUsage: Equatable, Sendable {
    var input: Int?
    var output: Int?
    var cachedInput: Int?
    var cacheWrite: Int?
    var reasoning: Int?
    var total: Int?

    init(input: Int? = nil, output: Int? = nil, cachedInput: Int? = nil, cacheWrite: Int? = nil,
         reasoning: Int? = nil, total: Int? = nil) {
        self.input = input
        self.output = output
        self.cachedInput = cachedInput
        self.cacheWrite = cacheWrite
        self.reasoning = reasoning
        self.total = total
    }

    /// The counts in a model response, or nil when it reports none.
    init?(_ data: Data) {
        guard let tree = try? JSONDecoder().decode(CountTree.self, from: data) else { return nil }
        let usage = tree.children["usage"]
        let chat = usage.map {
            TokenUsage(input: $0.counts["prompt_tokens"], output: $0.counts["completion_tokens"],
                       cachedInput: $0.children["prompt_tokens_details"]?.counts["cached_tokens"],
                       reasoning: $0.children["completion_tokens_details"]?.counts["reasoning_tokens"],
                       total: $0.counts["total_tokens"])
        }
        let messages = usage.map {
            TokenUsage(input: $0.counts["input_tokens"], output: $0.counts["output_tokens"],
                       cachedInput: $0.counts["cache_read_input_tokens"],
                       cacheWrite: $0.counts["cache_creation_input_tokens"])
        }
        let content = tree.children["usageMetadata"].map {
            TokenUsage(input: $0.counts["promptTokenCount"], output: $0.counts["candidatesTokenCount"],
                       cachedInput: $0.counts["cachedContentTokenCount"],
                       reasoning: $0.counts["thoughtsTokenCount"], total: $0.counts["totalTokenCount"])
        }
        guard let found = Self.reported(chat) ?? Self.reported(messages) ?? Self.reported(content) else { return nil }
        self = found
    }

    private static func reported(_ usage: TokenUsage?) -> TokenUsage? {
        guard let usage, usage.input != nil || usage.output != nil || usage.total != nil else { return nil }
        return usage
    }

    /// Each count summed over the calls that reported it, or nil when none did.
    static func sum(_ items: [TokenUsage]) -> TokenUsage {
        func add(_ path: KeyPath<TokenUsage, Int?>) -> Int? {
            let values = items.compactMap { $0[keyPath: path] }
            return values.isEmpty ? nil : values.reduce(0, +)
        }
        return TokenUsage(input: add(\.input), output: add(\.output), cachedInput: add(\.cachedInput),
                          cacheWrite: add(\.cacheWrite), reasoning: add(\.reasoning), total: add(\.total))
    }
}

/// A JSON object read only for its whole, non-negative numbers and the objects inside it.
private struct CountTree: Decodable {
    var counts: [String: Int] = [:]
    var children: [String: CountTree] = [:]

    private struct Key: CodingKey {
        var stringValue: String
        var intValue: Int? { nil }
        init?(stringValue: String) { self.stringValue = stringValue }
        init?(intValue: Int) { return nil }
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: Key.self)
        for key in container.allKeys {
            if let count = try? container.decode(Int.self, forKey: key) {
                if count >= 0 { counts[key.stringValue] = count }
            } else if let child = try? container.decode(CountTree.self, forKey: key) {
                children[key.stringValue] = child
            }
        }
    }
}

/// A JSON value written with its keys in the order given, so every line lists them the same way.
enum TimingValue {
    case null
    case bool(Bool)
    case int(Int)
    case string(String)
    case array([TimingValue])
    case object([(String, TimingValue)])

    static func text(_ value: String?) -> TimingValue { value.map { .string($0) } ?? .null }
    static func number(_ value: Int?) -> TimingValue { value.map { .int($0) } ?? .null }
    static func flag(_ value: Bool?) -> TimingValue { value.map { .bool($0) } ?? .null }

    var encoded: String {
        var out = ""
        write(to: &out)
        return out
    }

    private func write(to out: inout String) {
        switch self {
        case .null: out += "null"
        case .bool(let value): out += value ? "true" : "false"
        case .int(let value): out += String(value)
        case .string(let value): Self.quote(value, to: &out)
        case .array(let items):
            out += "["
            for (index, item) in items.enumerated() {
                if index > 0 { out += "," }
                item.write(to: &out)
            }
            out += "]"
        case .object(let fields):
            out += "{"
            for (index, field) in fields.enumerated() {
                if index > 0 { out += "," }
                Self.quote(field.0, to: &out)
                out += ":"
                field.1.write(to: &out)
            }
            out += "}"
        }
    }

    private static func quote(_ text: String, to out: inout String) {
        out += "\""
        for scalar in text.unicodeScalars {
            switch scalar {
            case "\"": out += "\\\""
            case "\\": out += "\\\\"
            case "\n": out += "\\n"
            case "\r": out += "\\r"
            case "\t": out += "\\t"
            default:
                if scalar.value < 0x20 || scalar.value == 0x2028 || scalar.value == 0x2029 {
                    let hex = String(scalar.value, radix: 16)
                    out += "\\u" + String(repeating: "0", count: 4 - hex.count) + hex
                } else {
                    out.unicodeScalars.append(scalar)
                }
            }
        }
        out += "\""
    }
}

/// One finished request as written: its marks in milliseconds after its first mark, the durations between them,
/// and what its model calls sent, received and reported in tokens. The reply is recorded by its length only.
struct TimingRecord {
    struct Marks: Equatable {
        var speechStart: Int?
        var lastWords: Int?
        var lastSound: Int?
        var deadline: Int?
        var judgeStart: Int?
        var judgeEnd: Int?
        var endOfSpeech: Int?
        var decodeStart: Int?
        var decodeEnd: Int?
        var transcript: Int
        var started: Int?
        var plan: Int?
        var pointerShown: Int?
        var reviewShown: Int?
        var reviewResolved: Int?
        var firstAction: Int?
        var replyShown: Int?
        var speechStarted: Int?
        var finished: Int?
    }

    struct Durations: Equatable {
        var lastWordsToEndOfSpeech: Int?
        var lastWordsToDeadline: Int?
        var deadlineToTranscript: Int?
        var judge: Int?
        var decode: Int?
        var endOfSpeechToTranscript: Int?
        var lastSoundToTranscript: Int?
        var transcriptToStarted: Int?
        var transcriptToPlan: Int?
        var planToFirstAction: Int?
        var planToFirstActionWithoutReview: Int?
        var endOfSpeechToFirstAction: Int?
        var endOfSpeechToFirstActionWithoutReview: Int?
        var lastSoundToFirstAction: Int?
        var lastSoundToFirstActionWithoutReview: Int?
        var transcriptToFirstAction: Int?
        var replyToSpeech: Int?
        var total: Int?
        var totalWithoutReview: Int?
        /// Screen capture, control scan and building the request, before the first model call left.
        var startedToFirstCall: Int?
        var modelWait: Int?
        var reviewWait: Int
        var queueWait: Int?
        var keyRead: Int
        var catalogScan: Int
    }

    struct Call: Equatable {
        var sent: Int
        var received: Int?
        var duration: Int?
        var status: Int?
        var bytesSent: Int
        var screenshotBytes: Int
        var bytesReceived: Int?
        var usage: TokenUsage?
        var instructionCharacters: Int?
        /// From building the request around the instruction to sending it.
        var build: Int?
        var keyRead: Int?
        var capture: Int?
        var captureWidth: Int?
        var captureHeight: Int?
        var captureJPEGBytes: Int?
        var scan: Int?
        var scanControls: Int?
        var network: NetworkMarks?
    }

    var request: Int
    var launch: TimingLaunch
    /// The wall-clock time of the first mark.
    var time: Date
    var source: String
    var text: String
    var route: String
    var outcome: String
    var message: String?
    var replyCharacters: Int?
    var firstActionKind: String?
    var marks: Marks
    var durations: Durations
    /// Each recognizer final of the words, in milliseconds after the first mark, and whether its words changed.
    var finals: [(at: Int, changed: Bool)]
    var audio: Int?
    var catalogScannedWhileJudging: Bool
    var reviews: Int
    var provider: String?
    var model: String?
    var host: String?
    var calls: [Call]
    var screenshots: Int
    var captures: Int
    var scans: Int
    var keyReads: Int
    var actionPace: String?
    var automaticActions: Bool?
    var tokens: TokenUsage
    /// "reported" when every answered call reported tokens, "partly reported", "not reported",
    /// or "none" when no model call was answered.
    var usage: String
    /// For spoken requests, "command" when the shorter command pause applied and "normal" otherwise, and its length.
    var pause: String?
    var pauseMs: Int?

    init(_ m: TimingMarks, launch: TimingLaunch) {
        typealias Instant = ContinuousClock.Instant
        let origin = [m.speechStart, m.lastWords, m.lastSound, m.endOfSpeech].compactMap { $0 }
            .reduce(m.transcript) { min($0, $1) }
        func at(_ instant: Instant?) -> Int? { instant.map { Self.milliseconds(from: origin, to: $0) } }
        func span(_ from: Instant?, _ to: Instant?) -> Int? {
            guard let from, let to else { return nil }
            return Self.milliseconds(from: from, to: to)
        }
        // A person's approval is not the app's time, so these leave out any review wait between the two marks.
        func unreviewed(_ from: Instant?, _ to: Instant?) -> Int? {
            guard let from, let to else { return nil }
            let waited = m.reviews.reduce(Duration.zero) { sum, review in
                let start = max(review.lowerBound, from)
                let end = min(review.upperBound, to)
                return start < end ? sum + (end - start) : sum
            }
            return Self.milliseconds(to - from - waited)
        }
        let effects: [(Instant?, String)] = [(m.firstInput, "input"), (m.firstChange, "desktop_change"),
                                             (m.replyShown, "reply")]
        let first = effects.compactMap { instant, kind in instant.map { ($0, kind) } }.min { $0.0 < $1.0 }
        // The plan is the last answer that arrived before the first action, or before the end without one.
        // A request without a model call plans when it starts.
        let limit = first?.0 ?? m.finished
        let answers = m.calls.compactMap { call -> Instant? in
            guard let status = call.status, (200...299).contains(status), let received = call.received else { return nil }
            if let limit, received > limit { return nil }
            return received
        }
        let plan = m.calls.isEmpty ? m.started : answers.max()
        let usages = m.calls.map { call in call.response.flatMap { TokenUsage($0) } }
        let answered = m.calls.filter { $0.response != nil }.count
        let reported = usages.compactMap { $0 }

        request = m.request
        self.launch = launch
        pause = m.pause.map { _ in m.commandPause ? "command" : "normal" }
        pauseMs = m.pause.map { Self.milliseconds($0) }
        time = m.wallClock.addingTimeInterval(-Double(Self.milliseconds(from: origin, to: m.transcript)) / 1000)
        source = m.source.rawValue
        text = Self.redacted(m.text)
        screenshots = m.calls.reduce(0) { $0 + $1.screenshots }
        route = m.route == "model" ? (screenshots > 0 ? "vision" : "text_answer") : m.route
        outcome = (m.outcome ?? .cancelled).rawValue
        message = m.message.map(Self.redacted)
        replyCharacters = m.replyCharacters
        firstActionKind = first?.1
        marks = Marks(speechStart: at(m.speechStart), lastWords: at(m.lastWords), lastSound: at(m.lastSound),
                      deadline: at(m.deadline), judgeStart: at(m.judgeStart), judgeEnd: at(m.judgeEnd),
                      endOfSpeech: at(m.endOfSpeech), decodeStart: at(m.decodeStart), decodeEnd: at(m.decodeEnd),
                      transcript: Self.milliseconds(from: origin, to: m.transcript), started: at(m.started),
                      plan: at(plan), pointerShown: at(m.pointerShown), reviewShown: at(m.reviews.first?.lowerBound),
                      reviewResolved: at(m.reviews.last?.upperBound), firstAction: at(first?.0),
                      replyShown: at(m.replyShown), speechStarted: at(m.speechStarted), finished: at(m.finished))
        durations = Durations(
            lastWordsToEndOfSpeech: span(m.lastWords, m.endOfSpeech),
            lastWordsToDeadline: span(m.lastWords, m.deadline),
            deadlineToTranscript: span(m.deadline, m.transcript),
            judge: span(m.judgeStart, m.judgeEnd),
            decode: span(m.decodeStart, m.decodeEnd),
            endOfSpeechToTranscript: span(m.endOfSpeech, m.transcript),
            lastSoundToTranscript: span(m.lastSound, m.transcript),
            transcriptToStarted: span(m.transcript, m.started),
            transcriptToPlan: span(m.transcript, plan),
            planToFirstAction: span(plan, first?.0),
            planToFirstActionWithoutReview: unreviewed(plan, first?.0),
            endOfSpeechToFirstAction: span(m.endOfSpeech, first?.0),
            endOfSpeechToFirstActionWithoutReview: unreviewed(m.endOfSpeech, first?.0),
            lastSoundToFirstAction: span(m.lastSound, first?.0),
            lastSoundToFirstActionWithoutReview: unreviewed(m.lastSound, first?.0),
            transcriptToFirstAction: span(m.transcript, first?.0),
            replyToSpeech: span(m.replyShown, m.speechStarted),
            total: span(m.endOfSpeech ?? m.transcript, m.finished),
            totalWithoutReview: unreviewed(m.endOfSpeech ?? m.transcript, m.finished),
            startedToFirstCall: span(m.started, m.calls.first?.sent),
            modelWait: m.calls.isEmpty ? nil : m.calls.compactMap { span($0.sent, $0.received) }.reduce(0, +),
            reviewWait: Self.milliseconds(m.reviews.reduce(Duration.zero) { $0 + ($1.upperBound - $1.lowerBound) }),
            queueWait: m.queued ? span(m.transcript, m.started) : nil,
            keyRead: Self.milliseconds(m.keyRead),
            catalogScan: Self.milliseconds(m.catalogScan + (m.judgeCatalogScan ?? .zero)))
        finals = m.finals.map { (at: Self.milliseconds(from: origin, to: $0.at), changed: $0.changed) }
        audio = m.audio.map { Self.milliseconds($0) }
        catalogScannedWhileJudging = m.judgeCatalogScan != nil
        reviews = m.reviews.count
        provider = m.calls.first?.provider
        model = m.calls.first?.model
        host = m.calls.first?.host
        captures = m.captures
        scans = m.scans
        keyReads = m.keyReads
        actionPace = m.actionPace
        automaticActions = m.automaticActions
        calls = zip(m.calls, usages).map { call, usage in
            Call(sent: Self.milliseconds(from: origin, to: call.sent), received: at(call.received),
                 duration: span(call.sent, call.received), status: call.status, bytesSent: call.bytesSent,
                 screenshotBytes: call.screenshotBytes, bytesReceived: call.bytesReceived, usage: usage,
                 instructionCharacters: call.instructionCharacters, build: span(call.built, call.sent),
                 keyRead: call.keyRead.map { Self.milliseconds($0) }, capture: call.capture.map { Self.milliseconds($0.duration) },
                 captureWidth: call.capture?.width, captureHeight: call.capture?.height,
                 captureJPEGBytes: call.capture?.jpegBytes, scan: call.scan.map { Self.milliseconds($0.duration) },
                 scanControls: call.scan?.controls, network: call.network)
        }
        tokens = TokenUsage.sum(reported)
        usage = answered == 0 ? "none" : reported.count == answered ? "reported"
            : reported.isEmpty ? "not reported" : "partly reported"
    }

    var json: TimingValue {
        .object([
            ("request", .int(request)),
            ("launch", .string(launch.id)),
            ("time", .string(Self.stamp(time))),
            ("source", .string(source)),
            ("text", .string(text)),
            ("route", .string(route)),
            ("outcome", .string(outcome)),
            ("message", .text(message)),
            ("reply_characters", .number(replyCharacters)),
            ("first_action_kind", .text(firstActionKind)),
            ("marks_ms", .object([
                ("speech_start", .number(marks.speechStart)),
                ("last_words", .number(marks.lastWords)),
                ("last_sound", .number(marks.lastSound)),
                ("deadline", .number(marks.deadline)),
                ("judge_start", .number(marks.judgeStart)),
                ("judge_end", .number(marks.judgeEnd)),
                ("end_of_speech", .number(marks.endOfSpeech)),
                ("decode_start", .number(marks.decodeStart)),
                ("decode_end", .number(marks.decodeEnd)),
                ("transcript", .int(marks.transcript)),
                ("started", .number(marks.started)),
                ("plan", .number(marks.plan)),
                ("pointer_shown", .number(marks.pointerShown)),
                ("review_shown", .number(marks.reviewShown)),
                ("review_resolved", .number(marks.reviewResolved)),
                ("first_action", .number(marks.firstAction)),
                ("reply_shown", .number(marks.replyShown)),
                ("speech_started", .number(marks.speechStarted)),
                ("finished", .number(marks.finished))
            ])),
            ("durations_ms", .object([
                ("last_words_to_end_of_speech", .number(durations.lastWordsToEndOfSpeech)),
                ("last_words_to_deadline", .number(durations.lastWordsToDeadline)),
                ("deadline_to_transcript", .number(durations.deadlineToTranscript)),
                ("judge", .number(durations.judge)),
                ("decode", .number(durations.decode)),
                ("end_of_speech_to_transcript", .number(durations.endOfSpeechToTranscript)),
                ("last_sound_to_transcript", .number(durations.lastSoundToTranscript)),
                ("transcript_to_started", .number(durations.transcriptToStarted)),
                ("transcript_to_plan", .number(durations.transcriptToPlan)),
                ("plan_to_first_action", .number(durations.planToFirstAction)),
                ("plan_to_first_action_without_review", .number(durations.planToFirstActionWithoutReview)),
                ("end_of_speech_to_first_action", .number(durations.endOfSpeechToFirstAction)),
                ("end_of_speech_to_first_action_without_review",
                 .number(durations.endOfSpeechToFirstActionWithoutReview)),
                ("last_sound_to_first_action", .number(durations.lastSoundToFirstAction)),
                ("last_sound_to_first_action_without_review", .number(durations.lastSoundToFirstActionWithoutReview)),
                ("transcript_to_first_action", .number(durations.transcriptToFirstAction)),
                ("reply_to_speech", .number(durations.replyToSpeech)),
                ("total", .number(durations.total)),
                ("total_without_review", .number(durations.totalWithoutReview)),
                ("started_to_first_call", .number(durations.startedToFirstCall)),
                ("model_wait", .number(durations.modelWait)),
                ("review_wait", .int(durations.reviewWait)),
                ("queue_wait", .number(durations.queueWait)),
                ("key_read", .int(durations.keyRead)),
                ("catalog_scan", .int(durations.catalogScan))
            ])),
            ("finals", .array(finals.map { TimingValue.object([("at_ms", .int($0.at)), ("text_changed", .bool($0.changed))]) })),
            ("audio_ms", .number(audio)),
            ("catalog_scanned_while_judging", .bool(catalogScannedWhileJudging)),
            ("reviews", .int(reviews)),
            ("provider", .text(provider)),
            ("model", .text(model)),
            ("host", .text(host)),
            ("model_calls", .int(calls.count)),
            ("screenshots", .int(screenshots)),
            ("captures", .int(captures)),
            ("ax_scans", .int(scans)),
            ("key_reads", .int(keyReads)),
            ("bytes_sent", .int(calls.reduce(0) { $0 + $1.bytesSent })),
            ("screenshot_bytes_sent", .int(calls.reduce(0) { $0 + $1.screenshotBytes })),
            ("bytes_received", .int(calls.reduce(0) { $0 + ($1.bytesReceived ?? 0) })),
            ("tokens", .object([
                ("usage", .string(usage)),
                ("input", .number(tokens.input)),
                ("output", .number(tokens.output)),
                ("cached_input", .number(tokens.cachedInput)),
                ("cache_write", .number(tokens.cacheWrite)),
                ("reasoning", .number(tokens.reasoning)),
                ("total", .number(tokens.total))
            ])),
            ("calls", .array(calls.map(Self.callJSON))),
            ("action_pace", .text(actionPace)),
            ("automatic_actions", .flag(automaticActions)),
            ("speech_engine", .string(launch.speechEngine)),
            ("pause", .text(pause)),
            ("pause_ms", .number(pauseMs)),
            ("options", .array(launch.options.map { TimingValue.string($0) })),
            ("app_version", .text(launch.appVersion)),
            ("macos", .string(launch.macOS)),
            ("hardware", .text(launch.hardware)),
            ("chip", .text(launch.chip))
        ])
    }

    private static func callJSON(_ call: Call) -> TimingValue {
        let answered = call.status.map { (200...299).contains($0) } ?? false
        let usage = answered ? (call.usage == nil ? "not reported" : "reported") : "no answer"
        return .object([
            ("sent_ms", .int(call.sent)),
            ("received_ms", .number(call.received)),
            ("duration_ms", .number(call.duration)),
            ("status", .number(call.status)),
            ("bytes_sent", .int(call.bytesSent)),
            ("screenshot_bytes_sent", .int(call.screenshotBytes)),
            ("bytes_received", .number(call.bytesReceived)),
            ("instruction_characters", .number(call.instructionCharacters)),
            ("build_ms", .number(call.build)),
            ("key_read_ms", .number(call.keyRead)),
            ("capture_ms", .number(call.capture)),
            ("capture_width", .number(call.captureWidth)),
            ("capture_height", .number(call.captureHeight)),
            ("capture_jpeg_bytes", .number(call.captureJPEGBytes)),
            ("scan_ms", .number(call.scan)),
            ("scan_controls", .number(call.scanControls)),
            ("first_byte_ms", .number(call.network?.firstByte)),
            ("http_ms", .number(call.network?.total)),
            ("dns_ms", .number(call.network?.dns)),
            ("connect_ms", .number(call.network?.connect)),
            ("tls_ms", .number(call.network?.tls)),
            ("reused_connection", .flag(call.network?.reusedConnection)),
            ("protocol", .text(call.network?.protocolName)),
            ("usage", .string(usage)),
            ("input_tokens", .number(call.usage?.input)),
            ("output_tokens", .number(call.usage?.output)),
            ("cached_input_tokens", .number(call.usage?.cachedInput)),
            ("cache_write_tokens", .number(call.usage?.cacheWrite)),
            ("reasoning_tokens", .number(call.usage?.reasoning)),
            ("total_tokens", .number(call.usage?.total))
        ])
    }

    var line: String { json.encoded }

    /// One line for a person watching standard error.
    var summary: String {
        func ms(_ value: Int?) -> String { value.map { "\($0) ms" } ?? "n/a" }
        func count(_ value: Int?) -> String { value.map(String.init) ?? "n/a" }
        var text = "timings: request \(request) route=\(route) \(outcome)"
        text += " · speech→transcript \(ms(durations.endOfSpeechToTranscript))"
        text += ", transcript→plan \(ms(durations.transcriptToPlan))"
        text += ", plan→first action \(ms(durations.planToFirstAction))"
        text += ", total \(ms(durations.total))"
        text += " · calls \(calls.count)"
        if screenshots > 0 { text += ", screenshots \(screenshots)" }
        switch usage {
        case "reported": text += ", tokens in \(count(tokens.input)) out \(count(tokens.output))"
        case "partly reported": text += ", tokens in \(count(tokens.input)) out \(count(tokens.output)) (partly reported)"
        case "not reported": text += ", tokens not reported"
        default: break
        }
        return text
    }

    static func milliseconds(_ duration: Duration) -> Int {
        let parts = duration.components
        return Int((Double(parts.seconds) * 1000 + Double(parts.attoseconds) / 1e15).rounded())
    }

    static func milliseconds(from start: ContinuousClock.Instant, to end: ContinuousClock.Instant) -> Int {
        milliseconds(end - start)
    }

    /// Replaces home folders in words the person said or in a message, so no record names one.
    /// Other people's home folders sit in the same folder as this one.
    static func redacted(_ text: String) -> String {
        let home = NSHomeDirectory()
        guard home.count > 1 else { return text }
        let shortened = text.replacingOccurrences(of: home, with: "~")
        let homes = (home as NSString).deletingLastPathComponent
        guard homes.count > 1 else { return shortened }
        return shortened.replacingOccurrences(of: NSRegularExpression.escapedPattern(for: homes) + #"/[^/\s"'“”‘’]+"#,
                                              with: "~", options: .regularExpression)
    }

    static func stamp(_ date: Date) -> String {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return formatter.string(from: date)
    }
}

/// Appends records to timings.jsonl in the Airglide folder and copies them, with their summaries, to standard error.
/// Used only on the recorder's queue.
final class TimingFile: @unchecked Sendable {
    static let name = "timings.jsonl"
    private var handle: FileHandle?
    private var failed = false

    static func output() -> TimingRecorder.Output {
        let file = TimingFile()
        return { line, summary in file.append(line, summary: summary) }
    }

    func append(_ line: String, summary: String) {
        if handle == nil && !failed { open() }
        try? handle?.write(contentsOf: Data((line + "\n").utf8))
        Self.standardError(line + "\n" + summary)
    }

    private func open() {
        do {
            let url = try FileManager.default.airglideOutputFolder().appendingPathComponent(Self.name)
            if !FileManager.default.fileExists(atPath: url.path) {
                _ = FileManager.default.createFile(atPath: url.path, contents: nil)
            }
            let file = try FileHandle(forWritingTo: url)
            _ = try file.seekToEnd()
            handle = file
        } catch {
            failed = true
            Self.standardError("timings: Couldn’t write ~/Airglide/\(Self.name). The lines appear here only.")
        }
    }

    static func standardError(_ text: String) {
        FileHandle.standardError.write(Data((text + "\n").utf8))
    }
}
