import Foundation

/// A model reply that holds no action Airglide can use. Its message tells the user plainly what happened and what to pick instead.
struct ModelReplyIssue: LocalizedError, Equatable {
    enum Kind: Equatable {
        /// Prose: an explanation, instructions or a refusal written as text.
        case words
        /// Something shaped like an action that is malformed, unknown or outside the allowed list.
        case invalid
        /// The provider's own refusal field.
        case declined
        /// The reply stopped before it was complete.
        case cutOff
        /// The reply says something was opened, clicked or typed that Airglide did not do.
        case claimed
    }

    let kind: Kind

    static let advice = "Pick a model that passes Test request in Manage Models, or say a built-in command like “close this tab”."

    var errorDescription: String? {
        let first: String
        switch kind {
        case .words: first = "This model answered in words instead of an action, so Airglide can’t act on it."
        case .invalid: first = "This model’s reply wasn’t an action Airglide can run."
        case .declined: first = "This model declined to choose an action."
        case .cutOff: first = "This model’s reply was cut off before it chose an action."
        case .claimed: first = "This model said it did something, but Airglide did not do it, so nothing changed."
        }
        return first + " " + Self.advice
    }
}

/// Reads the one JSON object a model reply holds, the way reasoning and chat models wrap it.
enum ModelReply {
    /// The JSON object in a reply, recovered from a reasoning block, a code fence or a sentence before or after it.
    /// Prose that only describes an action holds no object and gives nil.
    static func object(in reply: String) -> String? {
        let text = withoutReasoning(reply).trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return nil }
        if isObject(text) { return text }
        for fenced in fences(in: text) where isObject(fenced) {
            return fenced
        }
        // A sentence before or after exactly one action object.
        let found = Set(objects(in: text).filter { isObject($0) && hasAction($0) })
        return found.count == 1 ? found.first : nil
    }

    /// True when the text is shaped like a JSON object, even a broken one, rather than prose.
    static func looksLikeObject(_ reply: String) -> Bool {
        let text = withoutReasoning(reply).trimmingCharacters(in: .whitespacesAndNewlines)
        if text.hasPrefix("{") || text.hasPrefix("```") || text.hasPrefix("~~~") { return true }
        return text.range(of: #""action"\s*:"#, options: .regularExpression) != nil
    }

    /// True when a model's answer refuses or explains how to do something instead of doing it,
    /// such as “I can’t control your computer” or “To close a tab, press Command+W”.
    static func declinesToAct(_ answer: String) -> Bool {
        let lower = answer.lowercased().replacingOccurrences(of: "’", with: "'")
        let refusals = [
            "i can't", "i cannot", "i can not", "i'm unable", "i am unable", "i'm not able", "i am not able",
            "i don't have the ability", "i do not have the ability", "i don't have access", "i do not have access",
            "as an ai", "as a text", "i'm just a", "i am just a", "i'm only able", "i am only able",
            "unable to control", "can't control", "cannot control", "can't interact", "cannot interact"
        ]
        if refusals.contains(where: { lower.contains($0) }) { return true }
        let instructions = [
            #"\bpress (?:the )?(?:command|cmd|⌘|control|ctrl|option|shift)\b"#,
            #"\byou can (?:press|click|use|select|go to)\b"#,
            #"\bkeyboard shortcut\b"#,
            #"^to [a-z].*?, (?:press|click|go to|use|select|open)\b"#
        ]
        return instructions.contains { lower.range(of: $0, options: .regularExpression) != nil }
    }

    private static let doneVerbs = "opened|launched|started|closed|quit|clicked|pressed|typed|entered|scrolled|saved|copied|pasted|deleted|moved|switched|sent|submitted"

    /// True when a reply says an action happened, as in “Calculator opened.” or “I’ve closed the tab”.
    /// Shown as an answer it would claim something Airglide never did.
    static func claimsAction(_ answer: String) -> Bool {
        let lower = answer.lowercased().replacingOccurrences(of: "’", with: "'")
        let patterns = [
            #"\bi(?:'ve| have| just| already)?\s+(?:just\s+|already\s+)?(?:\#(doneVerbs))\b"#,
            #"^(?:ok(?:ay)?|done|sure|alright)?[,.! ]*(?:\#(doneVerbs))\b"#,
            #"^[a-z0-9 .'-]{1,40}?\s(?:is now\s|has been\s|was\s|is\s)?(?:\#(doneVerbs))(?:[.!,]|$)"#
        ]
        return patterns.contains { lower.range(of: $0, options: .regularExpression) != nil }
    }

    /// The line put before an instruction when the first reply held no usable action.
    static func stricter(allowed: String) -> String {
        """
        Your last reply could not be used. Reply again with exactly one JSON object and nothing else: \
        no explanation, no markdown, no reasoning. Allowed actions: \(allowed). \
        Airglide performs the action itself, so do the request instead of explaining how. \
        If no allowed action fits, use the answer or done action with a short message.
        """
    }

    /// The reply without its reasoning blocks.
    static func withoutReasoning(_ reply: String) -> String {
        var text = reply
        for tag in ["think", "thinking", "reasoning"] {
            // A closed block goes. An unclosed one is reasoning cut short and holds no answer.
            text = text.replacingOccurrences(of: "(?is)<\(tag)>.*?</\(tag)>", with: " ", options: .regularExpression)
            text = text.replacingOccurrences(of: "(?is)<\(tag)>.*$", with: " ", options: .regularExpression)
            text = text.replacingOccurrences(of: "(?is)^.*?</\(tag)>", with: " ", options: .regularExpression)
        }
        return text
    }

    private static func fences(in text: String) -> [String] {
        guard let regex = try? NSRegularExpression(pattern: #"(?s)(?:```|~~~)[A-Za-z]*[ \t]*\n?(.*?)(?:```|~~~)"#) else { return [] }
        return regex.matches(in: text, range: NSRange(text.startIndex..., in: text)).compactMap {
            Range($0.range(at: 1), in: text).map { String(text[$0]).trimmingCharacters(in: .whitespacesAndNewlines) }
        }
    }

    /// Every balanced top-level {…} span, skipping braces inside strings.
    private static func objects(in text: String) -> [String] {
        var spans: [String] = []
        var depth = 0
        var start: String.Index?
        var inString = false
        var escaped = false
        var index = text.startIndex
        while index < text.endIndex {
            let character = text[index]
            if inString {
                if escaped { escaped = false }
                else if character == "\\" { escaped = true }
                else if character == "\"" { inString = false }
            } else if character == "\"" && depth > 0 {
                inString = true
            } else if character == "{" {
                if depth == 0 { start = index }
                depth += 1
            } else if character == "}" && depth > 0 {
                depth -= 1
                if depth == 0, let begin = start {
                    spans.append(String(text[begin...index]))
                    start = nil
                }
            }
            index = text.index(after: index)
        }
        return spans
    }

    private static func isObject(_ text: String) -> Bool {
        guard text.hasPrefix("{"), let data = text.data(using: .utf8) else { return false }
        return (try? JSONSerialization.jsonObject(with: data)) is [String: Any]
    }

    private static func hasAction(_ text: String) -> Bool {
        guard let data = text.data(using: .utf8),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return false }
        return object["action"] is String
    }
}

/// Words that ask Airglide to work the desktop itself, such as “click Save” or “close the Chrome tab”,
/// as opposed to a question. A plain question still gets an answer when Airglide cannot act.
enum DesktopRequest {
    private static let leadIns = [
        "hey airglide ", "ok airglide ", "airglide ", "please ", "can you please ", "could you please ",
        "would you please ", "can you ", "could you ", "would you ", "will you ", "can u ", "i want you to ",
        "i need you to ", "go ahead and ", "now ", "just ", "ok ", "okay "
    ]

    private static let verbs: Set<String> = [
        "click", "double-click", "right-click", "tap", "press", "hit", "type", "enter", "scroll", "swipe", "drag",
        "close", "quit", "minimize", "maximize", "select", "uncheck", "tick", "toggle", "submit", "fill",
        "reload", "refresh", "copy", "paste", "cut", "undo", "redo", "save", "delete", "zoom", "mute", "unmute",
        "search", "move", "switch", "interact", "control", "open", "go"
    ]

    static func asksToAct(_ prompt: String) -> Bool {
        var text = prompt.lowercased()
            .replacingOccurrences(of: "’", with: "'")
            .replacingOccurrences(of: #"[,.!?;:]"#, with: " ", options: .regularExpression)
            .split(whereSeparator: \.isWhitespace).joined(separator: " ")
        var stripped = true
        while stripped {
            stripped = false
            for lead in leadIns where text.hasPrefix(lead) {
                text.removeFirst(lead.count)
                stripped = true
            }
        }
        let words = text.split(separator: " ").map(String.init)
        guard let first = words.first else { return false }
        if first == "double" || first == "right", words.dropFirst().first == "click" { return true }
        if first == "move" {
            // "move the mouse to …" works the pointer; "move on" asks for nothing on screen.
            return words.contains { ["mouse", "cursor", "pointer", "window", "file", "it", "this", "that"].contains($0) }
        }
        if first == "go" {
            return words.dropFirst().first.map { ["back", "forward", "to"].contains($0) } ?? false
        }
        if first == "open" {
            // "open my eyes" is no request to work the screen, but tabs, windows, menus and files are.
            return words.contains { ["tab", "window", "menu", "file", "folder", "link", "page", "settings"].contains($0) }
        }
        return verbs.contains(first)
    }
}

extension DesktopRequest {
    /// The app a request names as the place to act, as in "scroll down in Chrome" or "search for cats on Safari".
    /// - Parameter isApp: true when the words name an app. It runs only on the words after the last "in" or "on".
    static func namedApp(in prompt: String, isApp: (String) -> Bool) -> String? {
        let text = prompt.trimmingCharacters(in: CharacterSet.whitespacesAndNewlines.union(.punctuationCharacters))
        guard let regex = try? NSRegularExpression(pattern: #"(?i)\s(?:in|on)\s+(?:the\s+)?([\w .-]{1,40}?)(?:\s+(?:app|application|window))?$"#),
              let match = regex.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)),
              let range = Range(match.range(at: 1), in: text) else { return nil }
        let name = String(text[range])
        return isApp(name) ? name : nil
    }
}

extension PlannerCapabilities {
    /// What stops Airglide from acting for this model, in one plain sentence, or nil when nothing does.
    /// Acting needs desktop actions turned on and Accessibility allowed. Screen context only adds sight.
    var actingBlocker: String? {
        switch (allowActions, accessibilityGranted) {
        case (true, true): return nil
        case (false, true):
            return "Turn on “Allow desktop actions” for this model in Manage Models so Airglide can act."
        case (true, false):
            return "Airglide needs Accessibility to act. Enable it in Airglide → Permissions."
        case (false, false):
            return "Turn on “Allow desktop actions” for this model in Manage Models and enable Accessibility in Airglide → Permissions so Airglide can act."
        }
    }

    /// A step chosen without a picture. A place on the screen would be a guess, so such a step is refused plainly.
    func blindStep(_ step: Action) throws -> Action {
        guard step.x == nil, step.y == nil else { throw UserIssue(sightBlocker ?? "That needs a place on the screen.") }
        return step
    }

    /// What stops Airglide from seeing the screen, for a step that needs a place on it, in one plain sentence.
    var sightBlocker: String? {
        switch (usesScreen, screenPermissionGranted) {
        case (true, true): return nil
        case (false, _):
            return "That needs a place on the screen. Turn on “Use screen context” in Manage Models for a model that can see images."
        case (true, false):
            return "That needs a place on the screen. Enable Screen Recording in Airglide → Permissions."
        }
    }
}
