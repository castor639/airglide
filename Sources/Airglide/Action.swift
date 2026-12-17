import Foundation

enum ActionPace: String, CaseIterable {
    case responsive = "Responsive"
    case normal = "Standard"
    case guided = "Slow · follow pointer"

    static var current: Self {
        get { Self(rawValue: UserDefaults.standard.string(forKey: "actionPace") ?? "") ?? .normal }
        set { UserDefaults.standard.set(newValue.rawValue, forKey: "actionPace") }
    }

    func beforeInput() async throws {
        if self == .guided { try await Task.sleep(for: .milliseconds(750)) }
        try Task.checkCancellation()
    }

    func observationDelay(for step: Action) -> Duration {
        switch self {
        case .responsive: return .milliseconds(step.action == .type ? 100 : 200)
        case .normal: return .milliseconds(step.action == .type ? 160 : 440)
        case .guided: return .milliseconds(800)
        }
    }
}

struct UserIssue: LocalizedError {
    let errorDescription: String?
    init(_ message: String) { errorDescription = message }
}

struct Action: Codable, Equatable {
    enum Kind: String, Codable {
        case point, highlight, click, scroll, type, key, done
        /// Switches to an app, or opens it, by its name. Only an app: no file, link or command.
        case open
    }

    let action: Kind
    var x: Double?
    var y: Double?
    var width: Double?
    var height: Double?
    var text: String?
    var pixels: Int?
    var message: String?
    var style: ReplyStyle?
    var restyle: Bool?
    var dismiss: Bool?
    var control: Int?
    /// The model's mark that this one action completes the request. See LastStep for when it counts.
    var last: LastMark?

    static let keys = ["return", "tab", "escape", "left", "right", "up", "down", "delete"]
    var needsInput: Bool { [.click, .scroll, .type, .key].contains(action) }

    var label: String {
        switch action {
        case .click: return "Click at the pointer"
        case .scroll: return "Scroll \(pixels ?? 0) px"
        case .type: return "Type “\(text ?? "")”"
        case .key: return text.flatMap(KeyShortcut.named)?.label ?? "Press \(text ?? "")"
        case .done: return message ?? "Done"
        case .open: return "Open \(text ?? "")"
        default: return message ?? "Here"
        }
    }

    func validated() throws -> Action {
        let malformed = UserIssue("Invalid action from model. Try again.")
        if let message, message.count > 2048 { throw malformed }
        if let control {
            guard action == .click, (1...48).contains(control), x == nil, y == nil else { throw malformed }
            return self
        }
        switch action {
        case .point, .highlight, .click, .scroll:
            guard let x, let y, (0...1).contains(x), (0...1).contains(y) else { throw malformed }
            if action == .highlight {
                guard let width, let height, width > 0, height > 0,
                      x + width <= 1, y + height <= 1 else { throw malformed }
            }
            if action == .scroll {
                guard let pixels, pixels != 0, (-1200...1200).contains(pixels) else { throw malformed }
            }
        case .key:
            // A key or shortcut from the fixed list, written the one way the rest of the app reads it.
            guard let text, let shortcut = KeyShortcut.named(text) else { throw malformed }
            var listed = self
            listed.text = shortcut.text
            return listed
        case .type:
            guard let text, !text.isEmpty, text.utf16.count <= 240,
                  text.rangeOfCharacter(from: .controlCharacters) == nil else { throw malformed }
        case .done: break
        case .open:
            guard let text, (1...60).contains(text.count),
                  text.range(of: #"[/\\:;&~$`|<>]|\.\.|https?|www\."#, options: [.regularExpression, .caseInsensitive]) == nil,
                  text.rangeOfCharacter(from: .controlCharacters) == nil else { throw malformed }
        }
        return self
    }

    func position(in size: CGSize) -> CGPoint {
        CGPoint(x: min(size.width - 1, (x ?? 0) * size.width),
                y: min(size.height - 1, (y ?? 0) * size.height))
    }
}

/// A model's mark that an action completes its request. Only a JSON true sets it: any other value reads as unset,
/// so a mark written some other way never costs the action it is on.
struct LastMark: Codable, Equatable {
    let isSet: Bool

    init(_ isSet: Bool) {
        self.isSet = isSet
    }

    init(from decoder: Decoder) throws {
        isSet = (try? decoder.singleValueContainer().decode(Bool.self)) ?? false
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(isSet)
    }
}
