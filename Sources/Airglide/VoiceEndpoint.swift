import Foundation

/// Collects one spoken request until its words describe a task. Every listening timing lives here.
struct VoiceEndpoint {
    struct Timing: Equatable, Sendable {
        /// Quiet needed after the last transcript change and after the last sound before the words are judged.
        var pause: Duration = .milliseconds(800)
        /// A transcript unchanged for this long is judged even while the room stays loud.
        var stall: Duration = .seconds(2)
        /// Quiet after an unfinished request before its words move into the command field.
        var hold: Duration = .seconds(8)
        /// The longest single request.
        var ceiling: Duration = .seconds(60)
        /// Quiet that is enough after words that are a built-in command complete as said, such as "scroll down".
        /// Nil, or a value not shorter than the pause, gives every request the pause.
        var commandPause: Duration? = .milliseconds(400)
    }

    /// What the listener does with the words when they are judged.
    enum Outcome: Equatable {
        /// The words describe a task: run them as one command.
        case submit(String)
        /// Only fillers or the wake word: forget them and keep listening.
        case drop
        /// An unfinished request after the hold: keep it as a draft, run nothing.
        case draft(String)
    }

    var timing = Timing()
    /// Recognizer finals and transcripts the recognizer dropped when it started over.
    private var earlier = ""
    /// The recognizer's current hypothesis.
    private var segment = ""
    /// Words at the start of the recognizer's transcript that were already used.
    private var consumed: [String] = []
    private var startedAt: ContinuousClock.Instant?
    private var changedAt: ContinuousClock.Instant?
    /// The change that was last judged unfinished.
    private var judgedAt: ContinuousClock.Instant?
    /// Words judged unfinished: the start that the next words continue within the hold.
    private var held = ""
    /// The words so far are a built-in command complete as said, with nothing held before them.
    private var asSaid = false
    private(set) var lastSound: ContinuousClock.Instant?

    init(timing: Timing = Timing()) {
        self.timing = timing
    }

    var isOpen: Bool { startedAt != nil }

    /// Everything heard so far in this request.
    var text: String {
        [earlier, segment].filter { !$0.isEmpty }.joined(separator: " ")
    }

    mutating func heardSound(at now: ContinuousClock.Instant) {
        lastSound = now
    }

    func heardSound(within window: Duration, of now: ContinuousClock.Instant) -> Bool {
        guard let lastSound else { return false }
        return now < lastSound + window
    }

    /// A new recognition task starts its transcript from nothing.
    mutating func newTranscript() {
        consumed = []
    }

    /// Takes the recognizer's newest hypothesis. A final is kept and listening goes on.
    /// Returns false when nothing changed.
    /// - Parameter endsAsSaid: true for words that are a built-in command complete as said, which are judged after
    ///   the command pause.
    @discardableResult
    mutating func hear(_ words: String, at now: ContinuousClock.Instant, final: Bool = false,
                       endsAsSaid: (String) -> Bool = { _ in false }) -> Bool {
        var words = words.trimmingCharacters(in: .whitespacesAndNewlines)
        if !consumed.isEmpty {
            let parts = words.split(whereSeparator: \.isWhitespace)
            if parts.count >= consumed.count,
               zip(parts, consumed).allSatisfy({ Self.plain($0.0) == $0.1 }) {
                words = parts.dropFirst(consumed.count).joined(separator: " ")
            } else {
                consumed = []
            }
        }
        if words.isEmpty {
            if final {
                consumed = []
                segment = ""
            }
            return false
        }
        guard words != segment || final else { return false }
        if final { Timings.recognizerFinal(changed: words != segment, at: now) }
        let before = TaskCompleteness.words(text)
        // A recognizer can start its transcript over after a pause. Keep what it dropped.
        // Words already judged unfinished are settled, so new words that do not extend them follow them.
        let settled = judgedAt != nil && judgedAt == changedAt
        if Self.startsOver(from: segment, to: words) || (settled && !Self.extends(segment, with: words)) {
            earlier = Self.join(earlier, segment)
        }
        segment = words
        if final {
            // The recognizer is done with these words; its next transcript starts empty.
            earlier = Self.join(earlier, segment)
            segment = ""
            consumed = []
        }
        if startedAt == nil { startedAt = now }
        // A final or a revision that only confirms the words already heard is no new speech:
        // the pause keeps running from the last real change.
        if changedAt != nil && TaskCompleteness.words(text) == before { return false }
        changedAt = now
        asSaid = judgedAt == nil && endsAsSaid(text)
        return true
    }

    /// The next moment the words are judged, given what has been heard so far.
    var deadline: ContinuousClock.Instant? { deadline(after: pauseInForce) }

    /// The quiet the words need before they are judged: the command pause for a built-in command complete as said,
    /// otherwise the pause.
    var pauseInForce: Duration {
        if asSaid, let quick = timing.commandPause, quick < timing.pause { return quick }
        return timing.pause
    }

    private func deadline(after quiet: Duration) -> ContinuousClock.Instant? {
        guard let startedAt, let changedAt else { return nil }
        var due = changedAt + quiet
        if let lastSound {
            due = max(due, min(lastSound + quiet, changedAt + timing.stall))
        }
        // Unfinished words wait the hold from the same quiet moment.
        if judgedAt == changedAt { due = due - quiet + timing.hold }
        return min(due, startedAt + timing.ceiling)
    }

    /// True while unfinished words wait the hold for the rest of the request.
    var waitsForTheRest: Bool { judgedAt != nil && judgedAt == changedAt }

    /// The words said after unfinished ones, while the request still starts with those.
    var afterHeld: String? {
        let start = TaskCompleteness.words(held)
        let all = TaskCompleteness.words(text)
        guard !start.isEmpty, all.count > start.count, all.starts(with: start) else { return nil }
        var tokens = text.split(whereSeparator: \.isWhitespace)[...]
        var left = start.count
        while left > 0, let token = tokens.popFirst() {
            if !Self.plain(token).isEmpty { left -= 1 }
        }
        let rest = tokens.joined(separator: " ").trimmingCharacters(in: .punctuationCharacters.union(.whitespaces))
        return rest.isEmpty ? nil : rest
    }

    /// Judges the words once their deadline has passed. Returns nil while listening goes on.
    mutating func settle(at now: ContinuousClock.Instant, isCommand: (String) -> Bool) -> Outcome? {
        guard let startedAt, let changedAt, let due = deadline, now >= due else { return nil }
        let words = text
        let verdict = TaskCompleteness.verdict(words, isCommand: isCommand)
        // The command pause only ever runs a complete command. Anything else waits for the usual pause.
        if pauseInForce < timing.pause, let usual = deadline(after: timing.pause), now < usual,
           verdict.completeness != .complete || !isCommand(verdict.request) {
            asSaid = false
            return nil
        }
        // Small talk that waited, such as "thanks" or "yes", starts no request: a command said after it runs
        // on its own, unless the whole is a command too. Words that wait for their rest, such as "open Safari
        // and", always join what follows.
        // A negation or hold-off such as "no, not" or "wait" never falls away: "the next tab" after it is no request
        // of its own.
        if verdict.completeness != .filler, let after = afterHeld,
           TaskCompleteness.words(held).allSatisfy({ TaskCompleteness.notRequests.contains($0) }),
           !TaskCompleteness.words(held).contains(where: { TaskCompleteness.holdOff.contains($0) }),
           verdict.completeness != .complete || !isCommand(verdict.request) {
            let alone = TaskCompleteness.verdict(after, isCommand: isCommand)
            if alone.completeness == .complete && isCommand(alone.request) {
                _ = finish()
                return .submit(alone.request)
            }
        }
        switch verdict.completeness {
        case .filler:
            drop()
            return .drop
        case .complete:
            _ = finish()
            return .submit(verdict.request)
        case .incomplete:
            if now >= startedAt + timing.ceiling { return .submit(finish()) }
            if judgedAt == changedAt { return .draft(park()) }
            judgedAt = changedAt
            held = words
            return nil
        }
    }

    mutating func finish() -> String {
        Timings.speechEnded(VoiceMarks(start: startedAt, lastWords: changedAt, lastSound: lastSound, deadline: deadline,
                                       pause: pauseInForce, commandPause: pauseInForce < timing.pause))
        let spoken = text
        cancel()
        return spoken
    }

    mutating func cancel() {
        earlier = ""
        segment = ""
        consumed = []
        startedAt = nil
        changedAt = nil
        judgedAt = nil
        held = ""
        asSaid = false
    }

    /// Forgets the words but remembers that the recognizer's transcript already holds them.
    private mutating func drop() {
        let used = segment.split(whereSeparator: \.isWhitespace).map { Self.plain($0) }
        cancel()
        consumed = used
    }

    private mutating func park() -> String {
        let words = text
        drop()
        return words
    }

    /// A revision keeps its length or its opening word. A fresh start has neither.
    static func startsOver(from previous: String, to next: String) -> Bool {
        let before = previous.lowercased().split(whereSeparator: \.isWhitespace)
        let after = next.lowercased().split(whereSeparator: \.isWhitespace)
        guard before.count >= 3, let first = after.first, after.count * 2 <= before.count else { return false }
        return first != before[0]
    }

    /// True when the next hypothesis revises or extends the previous one rather than starting fresh.
    static func extends(_ previous: String, with next: String) -> Bool {
        let before = TaskCompleteness.words(previous)
        let after = TaskCompleteness.words(next)
        guard let first = before.first else { return true }
        return after.first == first
    }

    private static func join(_ first: String, _ second: String) -> String {
        first.isEmpty ? second : second.isEmpty ? first : first + " " + second
    }

    private static func plain<S: StringProtocol>(_ word: S) -> String {
        TaskCompleteness.plain(word)
    }
}

extension VoiceEndpoint.Timing {
    /// The pauses, in milliseconds, that a launch may ask for.
    static let pauseRange = 200...2000
    /// The holds, in milliseconds, that a launch may ask for.
    static let holdRange = 1000...30000
    /// The timings for this run. `--pause-ms <milliseconds>` sets the pause, `--hold-ms <milliseconds>` the hold and
    /// `--command-pause-ms <milliseconds>` the command pause for one run only, so testers can measure with real voices
    /// how short each can be.
    static let launch = withPause(CommandLine.value("--pause-ms")).withHold(CommandLine.value("--hold-ms"))
        .withCommandPause(CommandLine.value("--command-pause-ms"))

    /// The shortest command pause a launch may ask for, in milliseconds.
    static let shortestCommandPause = 300

    /// The usual timings with the pause given in milliseconds, kept within `pauseRange`.
    static func withPause(_ milliseconds: String?) -> Self {
        var timing = Self()
        if let value = duration(milliseconds, within: pauseRange) { timing.pause = value }
        return timing
    }

    /// These timings with the hold given in milliseconds, kept within `holdRange`.
    func withHold(_ milliseconds: String?) -> Self {
        var timing = self
        if let value = Self.duration(milliseconds, within: Self.holdRange) { timing.hold = value }
        return timing
    }

    /// These timings with the command pause given in milliseconds, no shorter than `shortestCommandPause`. A value not
    /// shorter than the pause turns the command pause off, so every request waits the pause as before.
    func withCommandPause(_ milliseconds: String?) -> Self {
        var timing = self
        if let value = Self.duration(milliseconds, within: Self.shortestCommandPause...Self.pauseRange.upperBound) {
            timing.commandPause = value < pause ? value : nil
        }
        return timing
    }

    private static func duration(_ milliseconds: String?, within range: ClosedRange<Int>) -> Duration? {
        guard let value = milliseconds.flatMap({ Int($0.trimmingCharacters(in: .whitespaces)) }) else { return nil }
        return .milliseconds(min(max(value, range.lowerBound), range.upperBound))
    }
}

/// Decides whether collected words describe a task. All word lists live here.
enum TaskCompleteness: Equatable {
    case complete
    case incomplete
    case filler

    /// Words that carry no request on their own, including greetings and the wake word.
    static let fillers: Set<String> = [
        "um", "uh", "hmm", "er", "okay", "ok", "so", "well", "like", "yeah", "hey", "hi", "airglide"
    ]

    /// A request does not end on one of these words.
    static let openEndings: Set<String> = [
        "and", "or", "but", "so", "then", "because", "if", "when", "while", "to",
        "the", "a", "an", "my", "your", "our", "their", "this", "these", "those",
        "with", "for", "of", "in", "on", "at", "from", "into", "about", "like",
        "um", "uh", "please", "also", "plus", "minus", "times", "x", "over", "by", "multiplied", "divided"
    ]

    /// An article or possessive leaves even a recognized command without its object.
    static let danglingArticles: Set<String> = ["the", "a", "an", "my", "your", "our", "their"]
    /// A connective or hesitation leaves even a recognized command without its rest: "type hello and" or
    /// "click Save then" is still being said, though a parser would take it whole.
    static let danglingConnectives: Set<String> = [
        "and", "or", "but", "so", "then", "because", "if", "when", "while", "also",
        "to", "with", "for", "of", "from", "into", "about", "like", "um", "uh"
    ]
    /// Arithmetic operator words. After a number they leave half a sum, even one a parser would take: "press 12
    /// times", "what is 84 multiplied by". After a key name, as in "press command plus", they name the key.
    static let operators: Set<String> = ["plus", "minus", "times", "x", "over", "by", "multiplied", "divided"]
    /// Operator signs. Words that end on one are half a sum: "press 7 +".
    private static let operatorSigns = CharacterSet(charactersIn: "+-−×÷*/")

    /// A request does not end on one of these lead-ins.
    static let leadIns: [[String]] = [
        "can you", "could you", "would you", "will you", "i want", "i want to", "i need", "i need to",
        "i'd like", "i'd like to", "let's", "go ahead and", "and then"
    ].map { $0.split(separator: " ").map(String.init) }

    /// Politeness and closers that end a request rather than leave it open. Words held back only because
    /// they end on one of these are judged by the words before it: "reply to this email please" is
    /// complete, "could you please" is not.
    static let closers: [[String]] = ["please", "thanks", "thank you", "now", "for me"]
        .map { $0.split(separator: " ").map(String.init) }

    /// Words that are no request alone or two together: hesitation, acknowledgements and small talk, the wake
    /// word, and function words. "Thanks", "yes please" and "and then" wait; "mute" and "next page" run.
    static let notRequests: Set<String> = fillers.union([
        "erm", "mm", "mhm", "ah", "oh", "yes", "yep", "yup", "no", "nope", "nah", "right", "sure", "alright", "fine",
        "good", "great", "cool", "nice", "perfect", "awesome", "sorry", "oops", "wow", "huh", "what", "wait", "hold",
        "done", "got", "see", "know", "mean", "mind", "never", "nevermind", "course", "problem", "second", "moment",
        "morning", "night", "sounds", "looks", "job", "bad", "worries", "thanks", "thank", "you", "cheers", "hello",
        "bye", "goodbye", "do", "don't", "dont", "doesn't", "didn't", "can't", "cannot", "won't", "isn't", "shouldn't",
        "instead", "rather",
        "and", "or", "but", "then", "because", "if", "the", "a", "an", "this", "that", "these", "those", "that's",
        "it", "it's", "its", "i", "i'm", "me", "my", "we", "us", "our", "your", "they", "them", "their", "he", "him",
        "his", "she", "her", "to", "of", "in", "on", "at", "for", "with", "from", "by", "about", "as", "just", "also",
        "plus", "please", "now", "actually", "maybe", "really", "very", "too", "not", "yet", "still", "here",
        "there", "all", "one",
        "嗯", "啊", "哦", "呃", "好", "好的", "对", "是", "是的", "不", "不是", "谢谢", "你好", "再见", "拜拜",
        "别", "不要", "停", "等等", "等一下"
    ])

    /// Negation and hold-off words. Words held with one of these never fall away in front of what follows, so
    /// "no, not … the next tab" and "wait … close this tab" stay one request and are never a command of their own.
    static let holdOff: Set<String> = [
        "no", "not", "never", "nope", "nah", "don't", "dont", "doesn't", "didn't", "can't", "cannot", "won't",
        "isn't", "shouldn't", "stop", "wait", "hold", "cancel", "actually", "instead", "rather", "maybe",
        "不", "不是", "别", "不要", "停", "等等", "等一下"
    ]

    /// Two words that begin with one of these name no task yet: "the window", "and Safari", "in Notes".
    static let fragmentStarts: Set<String> = [
        "the", "a", "an", "my", "your", "our", "their", "his", "her", "its", "this", "that", "these", "those",
        "and", "or", "but", "so", "then", "because", "if", "when", "while", "to", "of", "with", "for", "from",
        "in", "on", "at", "into", "about", "by", "as"
    ]

    /// Verbs that name no task without what they act on. Alone, or after only politeness or a lead-in, as in
    /// "open" or "can you show", the rest of the sentence is still coming.
    static let needsObject: Set<String> = [
        "open", "show", "switch", "click", "type", "go", "send", "write", "tell", "give", "take", "bring", "put",
        "move", "set", "turn", "make", "call", "email", "text", "message", "search", "launch", "start", "select",
        "press", "hit", "tap", "push", "add", "draw", "create", "change", "use", "look", "read", "scroll", "zoom",
        "打开", "开启", "启动", "切换到", "切到", "显示", "调出", "回到"
    ]

    /// Words after such a verb that still leave out what it acts on: "turn off", "show me".
    static let stillOpen: Set<String> = [
        "up", "down", "off", "on", "out", "in", "over", "back", "away", "me", "us", "him", "her", "them"
    ]

    /// Lead-ins and politeness at the start, longest first.
    private static let openings = (leadIns + [["i", "want", "you", "to"], ["i", "need", "you", "to"]])
        .sorted { $0.count > $1.count }

    /// - Parameter isCommand: true when the session would run the text as a command on its own.
    static func judge(_ text: String, isCommand: (String) -> Bool) -> TaskCompleteness {
        verdict(text, isCommand: isCommand).completeness
    }

    /// Judges the words and names the request to run when they are complete: the words as spoken, or a
    /// recognized command without the closers after it, so "stop please" runs "stop". Words are a request
    /// unless something says they are not: only fillers, small talk or function words, a fragment, a verb
    /// without its object, an open ending or a lead-in.
    static func verdict(_ text: String, isCommand: (String) -> Bool) -> (completeness: TaskCompleteness, request: String) {
        let spoken = text.trimmingCharacters(in: .whitespacesAndNewlines)
        let words = Self.words(spoken)
        guard let last = words.last, !words.allSatisfy({ fillers.contains($0) }) else { return (.filler, spoken) }
        // "press 7 +": a sign at the end, which the words leave out, is half a sum.
        let ending = spoken.trimmingCharacters(in: CharacterSet(charactersIn: ".,!?;: "))
        if let sign = ending.unicodeScalars.last, operatorSigns.contains(sign) { return (.incomplete, spoken) }
        // What Whisper writes for silence is no speech. Its one- and two-word phrases wait like other small talk.
        if words.count > 2 && WhisperArtefact.stockPhrases.contains(words.joined(separator: " ")) { return (.filler, spoken) }
        if isCommand(spoken) && !leavesCommandOpen(last) && !endsOnSum(words) { return (.complete, spoken) }
        // The words before closers at the end, when there are any besides fillers.
        var core = words
        while let closer = closers.first(where: { core.count >= $0.count && Array(core.suffix($0.count)) == $0 }) {
            core.removeLast(closer.count)
        }
        let polite = core.count < words.count && !core.allSatisfy({ fillers.contains($0) })
        if polite, let end = core.last, !leavesCommandOpen(end), !endsOnSum(core) {
            let command = dropping(words.count - core.count, from: spoken)
            if isCommand(command) { return (.complete, command) }
        }
        if endsClosed(words) && isRequest(words) { return (.complete, spoken) }
        // Closers only finish words that were held back, never hold back words that were finished.
        guard polite else { return (.incomplete, spoken) }
        return (endsClosed(core) && isRequest(core) ? .complete : .incomplete, spoken)
    }

    /// False for words that are no request however they end: one or two words of small talk, hesitation or
    /// function words, two words that begin with a function word, or a verb without what it acts on.
    private static func isRequest(_ words: [String]) -> Bool {
        if words.count <= 2 && words.allSatisfy({ notRequests.contains($0) }) { return false }
        if words.count == 2 && fragmentStarts.contains(words[0]) { return false }
        let rest = withoutLeadIns(words)
        guard let verb = rest.first, needsObject.contains(verb) else { return true }
        return !(rest.count == 1 || (rest.count == 2 && stillOpen.contains(rest[1])))
    }

    /// The words without hesitation, politeness and lead-ins at the start: "can you please open" is "open".
    private static func withoutLeadIns(_ words: [String]) -> [String] {
        var rest = words[...]
        while true {
            if let first = rest.first, fillers.contains(first) || ["please", "just", "now", "and", "then", "also"].contains(first) {
                rest = rest.dropFirst()
            } else if let lead = openings.first(where: { rest.starts(with: $0) }) {
                rest = rest.dropFirst(lead.count)
            } else {
                return Array(rest)
            }
        }
    }

    private static func leavesCommandOpen(_ word: String) -> Bool {
        danglingArticles.contains(word) || danglingConnectives.contains(word)
    }

    /// True when the words end on an operator after a number, as in "12 times" or "84 multiplied by".
    private static func endsOnSum(_ words: [String]) -> Bool {
        guard let last = words.last, operators.contains(last) else { return false }
        return words.dropLast().suffix(2).contains(where: SpokenNumbers.isNumberWord)
    }

    /// True when the words end neither on an open word nor on a lead-in.
    private static func endsClosed(_ words: [String]) -> Bool {
        guard let last = words.last, !openEndings.contains(last) else { return false }
        return !leadIns.contains(where: { words.count >= $0.count && Array(words.suffix($0.count)) == $0 })
    }

    /// The spoken text without its last words, written as they were spoken.
    private static func dropping(_ count: Int, from text: String) -> String {
        var tokens = text.split(whereSeparator: \.isWhitespace)
        var left = count
        while left > 0, let token = tokens.popLast() {
            if !plain(token).isEmpty { left -= 1 }
        }
        return tokens.joined(separator: " ").trimmingCharacters(in: .punctuationCharacters.union(.whitespaces))
    }

    /// Lowercased words without surrounding punctuation, the same in every locale.
    static func words(_ text: String) -> [String] {
        text.split(whereSeparator: \.isWhitespace).map { plain($0) }.filter { !$0.isEmpty }
    }

    static func plain<S: StringProtocol>(_ word: S) -> String {
        word.replacingOccurrences(of: "\u{2019}", with: "'")
            .lowercased(with: Locale(identifier: "en_US_POSIX"))
            .trimmingCharacters(in: .punctuationCharacters.union(.symbols).union(.whitespaces))
    }
}

/// Judges sound against the room's own noise floor, so a quiet microphone still counts.
struct SoundFloor {
    /// Sound is this many times the floor, plus a margin.
    var ratio = 2.5
    var margin = 0.004
    /// Seconds for the floor to follow a louder room, and a quieter one.
    var rise = 30.0
    var fall = 0.15
    var startCeiling = 0.05
    private(set) var floor: Double?

    mutating func reset() {
        floor = nil
    }

    /// Takes one input level and the seconds since the previous one. Returns true for sound.
    mutating func hears(_ level: Double, after elapsed: Double) -> Bool {
        // A muted or gated input reports exact silence and says nothing about the room.
        guard level > 0 else { return false }
        guard let current = floor else {
            let first = min(level, startCeiling)
            floor = first
            return level > first * ratio + margin
        }
        let seconds = min(max(elapsed, 0), 0.5)
        let step = 1 - exp(-seconds / (level < current ? fall : rise))
        let next = current + (level - current) * step
        floor = next
        return level > next * ratio + margin
    }
}

extension Duration {
    var inSeconds: Double {
        Double(components.seconds) + Double(components.attoseconds) / 1e18
    }
}
