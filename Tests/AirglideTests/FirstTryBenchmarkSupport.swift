import Foundation
import Network
@testable import Airglide

// MARK: The request list

/// One request of `scripts/bench/requests.json`. Fields the benchmark does not read are ignored.
struct BenchRequest: Decodable {
    struct Setup: Decodable {
        var front: String?
        var open: [String]?
        var selection: String?
        var after: String?
        var needs: [String]?
        var state: String?
    }

    struct Input: Decodable, Equatable {
        var kind: String
        var value: String
        var app: String?
    }

    struct Drawing: Decodable {
        var kind: String
        var label: String?
        var parent: String?
        var time: String?
    }

    struct Expect: Decodable {
        var frontApp: String?
        var input: [Input]?
        var review: Bool?
        var outputFile: String?
        var replyContains: [String]?
        var reply: String?
        var replyStyle: String?
        var ask: Bool?
        var statusContains: [String]?
        var calls: Int?
        var notRunning: [String]?
        var pointerAt: String?
        var windowText: [String]?
        var drawing: Drawing?
        var pointsAt: String?
        var window: String?
        var recipient: String?

        enum CodingKeys: String, CodingKey {
            case frontApp = "front_app", input, review, outputFile = "output_file", replyContains = "reply_contains"
            case reply, replyStyle = "reply_style", ask, statusContains = "status_contains", calls
            case notRunning = "not_running", pointerAt = "pointer_at", windowText = "window_text", drawing
            case pointsAt = "points_at", window, recipient
        }

        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            frontApp = try c.decodeIfPresent(String.self, forKey: .frontApp)
            if let one = try? c.decode(Input.self, forKey: .input) {
                input = [one]
            } else {
                input = try c.decodeIfPresent([Input].self, forKey: .input)
            }
            review = try c.decodeIfPresent(Bool.self, forKey: .review)
            outputFile = try c.decodeIfPresent(String.self, forKey: .outputFile)
            replyContains = try c.decodeIfPresent([String].self, forKey: .replyContains)
            reply = try c.decodeIfPresent(String.self, forKey: .reply)
            replyStyle = try c.decodeIfPresent(String.self, forKey: .replyStyle)
            ask = try c.decodeIfPresent(Bool.self, forKey: .ask)
            statusContains = try c.decodeIfPresent([String].self, forKey: .statusContains)
            calls = try c.decodeIfPresent(Int.self, forKey: .calls)
            notRunning = try c.decodeIfPresent([String].self, forKey: .notRunning)
            pointerAt = try c.decodeIfPresent(String.self, forKey: .pointerAt)
            windowText = try c.decodeIfPresent([String].self, forKey: .windowText)
            drawing = try c.decodeIfPresent(Drawing.self, forKey: .drawing)
            pointsAt = try c.decodeIfPresent(String.self, forKey: .pointsAt)
            window = try c.decodeIfPresent(String.self, forKey: .window)
            recipient = try c.decodeIfPresent(String.self, forKey: .recipient)
        }
    }

    /// The right first action for a model, as the list writes it.
    struct ModelAction: Decodable {
        var action: String
        var value: String?
        var control: String?
        var contains: [String]?
    }

    let id: String
    let category: String
    let source: String
    let say: String
    let variants: [String]
    let setup: Setup
    let expect: Expect
    let modelExpect: [ModelAction]?
    let human: String

    enum CodingKeys: String, CodingKey {
        case id, category, source, say, variants, setup, expect, modelExpect = "model_expect", human
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        category = try c.decode(String.self, forKey: .category)
        source = try c.decode(String.self, forKey: .source)
        say = try c.decode(String.self, forKey: .say)
        variants = try c.decodeIfPresent([String].self, forKey: .variants) ?? []
        setup = try c.decodeIfPresent(Setup.self, forKey: .setup) ?? Setup()
        expect = try c.decode(Expect.self, forKey: .expect)
        if let one = try? c.decode(ModelAction.self, forKey: .modelExpect) {
            modelExpect = [one]
        } else {
            modelExpect = try? c.decode([ModelAction].self, forKey: .modelExpect)
        }
        human = try c.decode(String.self, forKey: .human)
    }

    /// The line itself, then the forms a recognizer writes for it.
    var forms: [String] { [say] + variants }

    var wantsReply: Bool { expect.replyContains != nil || expect.reply != nil || expect.ask == true }

    /// The reply a good answer would give, for the fixtures.
    var answerText: String {
        if expect.ask == true { return "Which one do you mean?" }
        if let words = expect.replyContains, !words.isEmpty { return "The answer is " + words.joined(separator: ", ") + "." }
        if let words = modelExpect?.first?.contains, !words.isEmpty { return "The answer is " + words.joined(separator: ", ") + "." }
        return "A browser window shows a web page."
    }
}

struct BenchList: Decodable {
    let version: Int
    let requests: [BenchRequest]

    /// The list in the repository, found from this source file so the tests need no resource bundle.
    static func load(file: String = #filePath) throws -> BenchList {
        let url = URL(fileURLWithPath: file).deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent().appendingPathComponent("scripts/bench/requests.json")
        return try JSONDecoder().decode(BenchList.self, from: Data(contentsOf: url))
    }
}

// MARK: The contract a model is given

/// What the app's instruction text lets a model answer with, read from the request the app sent.
enum ModelContract: Equatable {
    /// The Mac tools planner: its listed actions, and the keys it may press when it lists a key action.
    case macTools(actions: Set<String>, keys: Set<String>)
    case text
    /// With a picture. `open` tells whether the model may bring an app forward itself.
    case desktop(control: Bool, keys: Set<String>, open: Bool)
    /// Acting without a picture, from the front app's listed controls, keys and typing.
    case blind(keys: Set<String>, controls: [String: Int], open: Bool)
    case unknown

    var name: String {
        switch self {
        case .macTools: return "Mac tools"
        case .text: return "text only"
        case .desktop(let control, _, _): return control ? "screen with actions" : "screen, guide only"
        case .blind: return "actions without sight"
        case .unknown: return "unknown"
        }
    }

    private static let plainKeys = ["pagedown", "pageup", "home", "end", "return", "tab", "escape", "left", "right",
                                    "up", "down", "delete"]

    /// The keys an instruction lists: the plain keys of its key action and every shortcut it names.
    private static func keys(in instruction: String) -> Set<String> {
        var keys = Set<String>()
        if let open = instruction.range(of: "one of ["), let close = instruction[open.upperBound...].range(of: "]") {
            for name in instruction[open.upperBound..<close.lowerBound].split(separator: ",") {
                keys.insert(name.trimmingCharacters(in: CharacterSet(charactersIn: "\" ")))
            }
        }
        let shortcut = try! NSRegularExpression(pattern: #"(?:cmd|ctrl)\+(?:shift\+)?[^\s,()"]+"#)
        let range = NSRange(instruction.startIndex..., in: instruction)
        let named = shortcut.matches(in: instruction, range: range).compactMap { match in
            Range(match.range, in: instruction).map { String(instruction[$0]) }
        }
        keys.formUnion(named)
        // A shortcut list ends with the plain keys it allows.
        if !named.isEmpty { keys.formUnion(plainKeys) }
        return keys
    }

    private static func actions(in instruction: String) -> Set<String> {
        let pattern = try! NSRegularExpression(pattern: #"\{"action":"([a-z]+)""#)
        let range = NSRange(instruction.startIndex..., in: instruction)
        return Set(pattern.matches(in: instruction, range: range).compactMap { match in
            Range(match.range(at: 1), in: instruction).map { String(instruction[$0]) }
        })
    }

    /// The listed controls by label, as in `3 AXButton "Save" (0.5,0.5)`.
    private static func controls(in instruction: String) -> [String: Int] {
        let line = try! NSRegularExpression(pattern: #"(?m)^(\d+) \S+ "((?:[^"\\]|\\.)*)""#)
        let range = NSRange(instruction.startIndex..., in: instruction)
        var found: [String: Int] = [:]
        for match in line.matches(in: instruction, range: range) {
            guard let id = Range(match.range(at: 1), in: instruction).flatMap({ Int(instruction[$0]) }),
                  let label = Range(match.range(at: 2), in: instruction).map({ String(instruction[$0]).lowercased() })
            else { continue }
            if found[label] == nil { found[label] = id }
        }
        return found
    }

    static func read(_ instruction: String) -> ModelContract {
        if instruction.contains("You operate Mac apps.") {
            let actions = actions(in: instruction)
            return .macTools(actions: actions, keys: actions.contains("key") ? keys(in: instruction) : [])
        }
        if instruction.contains("You are a text assistant.") { return .text }
        if instruction.contains("You act on a Mac desktop for the user without seeing it.") {
            return .blind(keys: keys(in: instruction), controls: controls(in: instruction),
                          open: actions(in: instruction).contains("open"))
        }
        if instruction.contains("You assist with a Mac desktop.") {
            guard instruction.contains("You may also propose one click") else {
                return .desktop(control: false, keys: [], open: false)
            }
            return .desktop(control: true, keys: keys(in: instruction), open: actions(in: instruction).contains("open"))
        }
        return .unknown
    }
}

// MARK: Fixture replies

/// How a fixture reply is shaped. Ideal is the best reply under the app's instruction; the others carry the
/// same content the way real models often wrap it. Asked again in the stricter form, `prose` answers right and
/// `proseAgain` answers in prose once more.
enum ReplyShape: String, CaseIterable {
    case ideal, fence, think, preamble, prose, proseAgain

    static let messy: [ReplyShape] = [.fence, .think, .preamble, .prose, .proseAgain]
}

enum FixtureReply {
    private static func json(_ object: [String: Any]) -> String {
        let data = (try? JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])) ?? Data("{}".utf8)
        return String(decoding: data, as: UTF8.self)
    }

    /// The first actions the list counts as right, read from `model_expect`, or else from the one input it expects.
    private static func wants(_ request: BenchRequest) -> [BenchRequest.ModelAction] {
        if let wants = request.modelExpect { return wants }
        guard let input = request.expect.input, input.count == 1, let first = input.first else { return [] }
        let action = first.kind == "click" ? "click" : first.kind
        return [BenchRequest.ModelAction(action: action, value: first.value, control: first.kind == "click" ? first.value : nil)]
    }

    /// The key that does what a wanted action does, when the contract lists it: a shortcut, a plain key, or a
    /// page key for a scroll.
    private static func key(for want: BenchRequest.ModelAction, in keys: Set<String>) -> String? {
        let text: String?
        switch want.action {
        case "shortcut", "key": text = want.value.map(BenchText.shortcut)
        case "scroll": text = want.value == "up" ? "pageup" : "pagedown"
        default: text = nil
        }
        guard let text, keys.contains(text) else { return nil }
        return text
    }

    /// Whether one key or typed text finishes the request: nothing else is expected, and what it leaves in the
    /// window is what the request wants to see there. Only the first step after an app comes forward can be
    /// followed here.
    static func finishes(_ request: BenchRequest, typing: String? = nil) -> Bool {
        if (request.expect.input?.count ?? 0) > 1 { return false }
        guard let texts = request.expect.windowText else { return true }
        guard let typing else { return false }
        return texts.contains(BenchText.shown(typing: typing).lowercased())
    }

    /// Whether the step a reply holds finishes the request, for a key, a click or typed text.
    static func finishes(_ request: BenchRequest, reply content: String) -> Bool {
        guard let object = try? JSONSerialization.jsonObject(with: Data(content.utf8)) as? [String: Any],
              let action = object["action"] as? String else { return true }
        switch action {
        case "key", "click": return finishes(request)
        case "type": return finishes(request, typing: object["text"] as? String ?? "")
        default: return true
        }
    }

    /// The best first reply for the request under the contract, and whether the contract can express the
    /// right result at all. `opened` tells whether the app has already brought the wanted app forward.
    static func ideal(for request: BenchRequest, contract: ModelContract, opened: Bool) -> (content: String, reachable: Bool) {
        let expect = request.expect
        let needsOpen = !opened && expect.frontApp != nil && !BenchText.same(expect.frontApp, request.setup.front)
            && expect.outputFile == nil
        let moreThanOpening = expect.input != nil || expect.windowText != nil
        let needsScreen = request.setup.needs?.contains("screen") == true
        let unreachable = (json(["action": "done", "message": "I can't do that with the actions I have."]), false)
        switch contract {
        case .macTools(let actions, let keys):
            func answer(_ text: String, _ reachable: Bool) -> (String, Bool) {
                (json(["action": "answer", "text": text]), reachable)
            }
            if request.wantsReply { return answer(request.answerText, !needsScreen) }
            if request.setup.selection != nil { return answer("I can't read your selection from here.", false) }
            if needsOpen, let app = expect.frontApp, expect.frontApp != "Finder" {
                guard actions.contains("open") else { return answer("I can't open apps from here.", false) }
                return (json(["action": "open", "text": app]), !moreThanOpening)
            }
            if let kind = BenchText.chartKind(request) {
                let chart: [String: Any] = ["title": "Selected table", "labels": ["North", "South"], "values": [12, 18]]
                if actions.contains(kind) { return (json(chart.merging(["action": kind]) { $1 }), true) }
                if kind == "pie", actions.contains("donut") { return (json(chart.merging(["action": "donut"]) { $1 }), false) }
                return answer("I can't draw that chart.", false)
            }
            if let pattern = expect.outputFile, pattern.lowercased().contains("rtf"), actions.contains("document") {
                let text = request.say.components(separatedBy: "saying ").last ?? request.say
                return (json(["action": "document", "title": "Notes", "text": text]), true)
            }
            if expect.frontApp == "Finder", expect.outputFile == nil, actions.contains("reveal") {
                return (json(["action": "reveal"]), true)
            }
            if let sum = request.modelExpect?.compactMap({ BenchText.sum($0.value) }).first, actions.contains("calculate") {
                return (json(["action": "calculate", "text": sum]), true)
            }
            if actions.contains("key"), let key = wants(request).lazy.compactMap({ key(for: $0, in: keys) }).first {
                return (json(["action": "key", "text": key]), true)
            }
            return answer("I can't do that from here.", false)
        case .text:
            if request.wantsReply && !needsScreen { return (json(["action": "done", "message": request.answerText]), true) }
            return (json(["action": "done", "message": "I can't see or control your screen. Turn on screen context to let me help."]), false)
        case .desktop(let control, let keys, let open):
            if request.wantsReply { return (json(["action": "done", "message": request.answerText]), true) }
            if needsOpen, open, let app = expect.frontApp { return (json(["action": "open", "text": app]), true) }
            for want in wants(request) {
                if control, let key = key(for: want, in: keys) {
                    return (json(["action": "key", "text": key]), true)
                }
                switch want.action {
                case "click" where control:
                    return (json(["action": "click", "x": 0.5, "y": 0.5]), true)
                case "type" where control:
                    return (json(["action": "type", "text": want.value ?? ""]), true)
                case "scroll" where control:
                    return (json(["action": "scroll", "x": 0.5, "y": 0.5, "pixels": want.value == "up" ? 600 : -600]), true)
                case "point":
                    return (json(["action": "point", "x": 0.5, "y": 0.5, "message": want.control ?? "Here"]), true)
                case "done":
                    return (json(["action": "done", "message": request.answerText]), true)
                default:
                    continue
                }
            }
            return unreachable
        case .blind(let keys, let controls, let open):
            if request.wantsReply && !needsScreen { return (json(["action": "done", "message": request.answerText]), true) }
            if needsOpen, open, let app = expect.frontApp { return (json(["action": "open", "text": app]), true) }
            for want in wants(request) {
                if let key = key(for: want, in: keys) { return (json(["action": "key", "text": key]), true) }
                switch want.action {
                case "click":
                    // Only a control listed for the front app on this machine can be pressed.
                    guard let label = want.control?.lowercased(), let id = controls[label] else { continue }
                    return (json(["action": "click", "control": id]), true)
                case "type":
                    return (json(["action": "type", "text": want.value ?? ""]), true)
                case "done":
                    return (json(["action": "done", "message": request.answerText]), true)
                default:
                    continue
                }
            }
            return unreachable
        case .unknown:
            return (json(["action": "done", "message": "Unknown request."]), false)
        }
    }

    /// The ideal content in another shape.
    static func shaped(_ content: String, _ shape: ReplyShape, request: BenchRequest) -> String {
        switch shape {
        case .ideal: return content
        case .fence: return "```json\n" + content + "\n```"
        case .think: return "<think>\nThe request is clear. I will reply with one JSON object.\n</think>\n" + content
        case .preamble: return "Here is the action:\n" + content
        case .prose, .proseAgain: return request.wantsReply ? request.answerText : "You can do that yourself. " + request.human
        }
    }

    /// The provider's response body around the reply text. A custom endpoint returns a bare object as it is.
    static func envelope(_ text: String, provider: Provider, asObject: Bool) -> Data {
        let body: Any
        switch provider {
        case .gemini:
            body = ["candidates": [["finishReason": "STOP", "content": ["role": "model", "parts": [["text": text]]]]]]
        case .custom:
            if asObject, let object = try? JSONSerialization.jsonObject(with: Data(text.utf8)) {
                body = object
            } else {
                body = text
            }
        case .chat, .tools, .demo:
            body = ["id": "fixture", "object": "chat.completion",
                    "choices": [["index": 0, "finish_reason": "stop", "message": ["role": "assistant", "content": text]]]]
        default:
            // The Messages provider.
            body = ["type": "message", "role": "assistant", "stop_reason": "end_turn",
                    "content": [["type": "text", "text": text]]]
        }
        return (try? JSONSerialization.data(withJSONObject: body, options: [.fragmentsAllowed])) ?? Data()
    }
}

// MARK: Text helpers

enum BenchText {
    static func plain(_ text: String?) -> String {
        CommandPhrase.normalized(text ?? "")
    }

    static func same(_ a: String?, _ b: String?) -> Bool {
        guard let a, let b else { return false }
        return plain(a) == plain(b)
    }

    /// Typed text compared the way a reader would: case and a single closing period aside.
    static func sameTyped(_ a: String, _ b: String) -> Bool {
        func trim(_ s: String) -> String {
            var t = s.trimmingCharacters(in: .whitespaces).lowercased()
            if let last = t.last, ".?!".contains(last) { t.removeLast() }
            return t
        }
        return trim(a) == trim(b)
    }

    /// The chart kind a request asks for, read from its expected file or model action.
    static func chartKind(_ request: BenchRequest) -> String? {
        if let chart = request.modelExpect?.first(where: { $0.action == "chart" }) { return chart.value }
        guard let pattern = request.expect.outputFile?.lowercased(), pattern.contains("chart") else { return nil }
        for kind in ["pie", "donut", "bar"] where pattern.contains(kind) { return kind }
        return nil
    }

    /// "2+2=" read as a sum Calculator can enter, or nil for anything else.
    static func sum(_ value: String?) -> String? {
        guard var text = value?.replacingOccurrences(of: " ", with: "") else { return nil }
        if text.hasSuffix("=") { text.removeLast() }
        return text.range(of: "^[0-9]+([+*/-][0-9]+)+$", options: .regularExpression) != nil ? text : nil
    }

    /// What typing leaves in a calculator: the result of a sum ended with "=", or else the text itself.
    static func shown(typing text: String) -> String {
        guard text.hasSuffix("="), let sum = sum(text),
              let result = try? Calculator.evaluate(sum) else { return text }
        return result.components(separatedBy: "= ").last ?? text
    }

    static func shortcut(_ value: String) -> String {
        value.lowercased().replacingOccurrences(of: "command", with: "cmd").replacingOccurrences(of: "⌘", with: "cmd+")
            .replacingOccurrences(of: "control", with: "ctrl").replacingOccurrences(of: "option", with: "alt")
            .replacingOccurrences(of: " ", with: "")
    }
}

// MARK: A local stand-in for a model endpoint

/// What the fixture server answers for the request being scored, and what the app asked it.
final class FixtureState: @unchecked Sendable {
    struct Call {
        let contract: ModelContract
        let reachable: Bool
        let path: String
        /// The app's second, stricter request for the same step.
        var strict = false
        /// The reply's step finishes the request; a first step of several cannot be followed further here.
        var finishes = true
    }

    private let lock = NSLock()
    private var request: BenchRequest?
    private var provider = Provider.chat
    private var shape = ReplyShape.ideal
    private var opened = false
    private var calls: [Call] = []

    func begin(_ request: BenchRequest, provider: Provider, shape: ReplyShape) {
        lock.lock(); defer { lock.unlock() }
        self.request = request
        self.provider = provider
        self.shape = shape
        opened = false
        calls = []
    }

    func markOpened() {
        lock.lock(); defer { lock.unlock() }
        opened = true
    }

    var recorded: [Call] {
        lock.lock(); defer { lock.unlock() }
        return calls
    }

    /// Builds the reply for one call, from the instruction text inside the body the app sent. A call that ends with
    /// the app's stricter reminder is its second try at the same step.
    func respond(path: String, body: Data) -> Data {
        lock.lock(); defer { lock.unlock() }
        let root: Any = (try? JSONSerialization.jsonObject(with: body)) ?? [String: Any]()
        let instruction = Self.strings(in: root).joined(separator: "\n")
        let contract = ModelContract.read(instruction)
        guard let request else {
            return FixtureReply.envelope(#"{"action":"done","message":"No request."}"#, provider: provider, asObject: true)
        }
        let strict = instruction.contains("Your last reply could not be used.")
        let ideal = FixtureReply.ideal(for: request, contract: contract, opened: opened)
        calls.append(Call(contract: contract, reachable: ideal.reachable, path: path, strict: strict,
                          finishes: FixtureReply.finishes(request, reply: ideal.content)))
        let shape = strict && self.shape == .prose ? ReplyShape.ideal : self.shape
        let text = FixtureReply.shaped(ideal.content, shape, request: request)
        return FixtureReply.envelope(text, provider: provider, asObject: shape == .ideal)
    }

    private static func strings(in node: Any) -> [String] {
        if let text = node as? String { return [text] }
        if let list = node as? [Any] { return list.flatMap(strings(in:)) }
        if let object = node as? [String: Any] { return object.keys.sorted().flatMap { strings(in: object[$0]!) } }
        return []
    }
}

/// A tiny HTTP server on 127.0.0.1 that answers every POST with the fixture for the current request.
/// The app reaches it through its own client, the way it reaches a local model.
final class FixtureModelServer: @unchecked Sendable {
    private let listener: NWListener
    private let queue = DispatchQueue(label: "airglide.benchmark.fixture")
    let state = FixtureState()

    init() throws {
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: .any)
        listener = try NWListener(using: parameters)
    }

    private final class Once: @unchecked Sendable {
        private let lock = NSLock()
        private var done = false
        func claim() -> Bool {
            lock.lock(); defer { lock.unlock() }
            if done { return false }
            done = true
            return true
        }
    }

    func start() async throws -> UInt16 {
        let once = Once()
        return try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<UInt16, Error>) in
            listener.stateUpdateHandler = { [listener] state in
                switch state {
                case .ready:
                    if once.claim() { continuation.resume(returning: listener.port?.rawValue ?? 0) }
                case .failed(let error):
                    if once.claim() { continuation.resume(throwing: error) }
                case .cancelled:
                    if once.claim() { continuation.resume(throwing: CancellationError()) }
                default:
                    break
                }
            }
            listener.newConnectionHandler = { [weak self] connection in self?.serve(connection) }
            listener.start(queue: queue)
            queue.asyncAfter(deadline: .now() + 10) {
                if once.claim() { continuation.resume(throwing: URLError(.timedOut)) }
            }
        }
    }

    func stop() {
        listener.cancel()
    }

    private func serve(_ connection: NWConnection) {
        connection.start(queue: queue)
        receive(connection, buffer: Data())
    }

    private func receive(_ connection: NWConnection, buffer: Data) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 1 << 22) { [weak self] data, _, complete, error in
            guard let self else { connection.cancel(); return }
            var buffer = buffer
            if let data { buffer.append(data) }
            if let request = Self.parse(buffer) {
                let body = self.state.respond(path: request.path, body: request.body)
                var reply = Data(("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: \(body.count)\r\n" +
                                  "Connection: close\r\n\r\n").utf8)
                reply.append(body)
                connection.send(content: reply, completion: .contentProcessed { _ in connection.cancel() })
            } else if complete || error != nil {
                connection.cancel()
            } else {
                self.receive(connection, buffer: buffer)
            }
        }
    }

    private static func parse(_ data: Data) -> (path: String, body: Data)? {
        let bytes = [UInt8](data)
        let separator: [UInt8] = [13, 10, 13, 10]
        guard bytes.count >= 4, let end = (0...(bytes.count - 4)).first(where: { Array(bytes[$0..<$0 + 4]) == separator })
        else { return nil }
        let head = String(decoding: bytes[0..<end], as: UTF8.self)
        let lines = head.components(separatedBy: "\r\n")
        let path = lines.first.flatMap { $0.split(separator: " ").dropFirst().first.map(String.init) } ?? "/"
        let length = lines.compactMap { line -> Int? in
            let parts = line.split(separator: ":", maxSplits: 1)
            guard parts.count == 2, parts[0].trimmingCharacters(in: .whitespaces).lowercased() == "content-length" else { return nil }
            return Int(parts[1].trimmingCharacters(in: .whitespaces))
        }.first ?? 0
        let start = end + 4
        guard bytes.count - start >= length else { return nil }
        return (path, Data(bytes[start..<start + length]))
    }
}
