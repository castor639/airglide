import Foundation

/// A key or keyboard shortcut from a fixed list. Models and spoken commands can press only these,
/// always in the front app and after the same review as other input.
struct KeyShortcut: Equatable, Sendable {
    /// How models write it, such as "cmd+w".
    let text: String
    /// What pressing it does, for the review.
    let name: String
    /// The key, by the name DesktopKeyCode knows.
    let key: String
    let command: Bool
    let shift: Bool
    /// Control, for switching tabs with ⌃⇥.
    let control: Bool
    /// Closing, quitting and saving change an app or a file, so their review is a file or app action.
    let changesFilesOrApps: Bool

    private init(_ text: String, _ name: String, key: String, command: Bool = true, shift: Bool = false,
                 control: Bool = false, changesFilesOrApps: Bool = false) {
        self.text = text
        self.name = name
        self.key = key
        self.command = command
        self.shift = shift
        self.control = control
        self.changesFilesOrApps = changesFilesOrApps
    }

    static let all: [KeyShortcut] = [
        KeyShortcut("cmd+w", "Close tab or window", key: "w", changesFilesOrApps: true),
        KeyShortcut("cmd+shift+w", "Close window", key: "w", shift: true, changesFilesOrApps: true),
        KeyShortcut("cmd+q", "Quit app", key: "q", changesFilesOrApps: true),
        KeyShortcut("cmd+s", "Save", key: "s", changesFilesOrApps: true),
        KeyShortcut("cmd+t", "New tab", key: "t"),
        KeyShortcut("cmd+n", "New window", key: "n"),
        KeyShortcut("cmd+c", "Copy", key: "c"),
        KeyShortcut("cmd+v", "Paste", key: "v"),
        KeyShortcut("cmd+x", "Cut", key: "x"),
        KeyShortcut("cmd+z", "Undo", key: "z"),
        KeyShortcut("cmd+shift+z", "Redo", key: "z", shift: true),
        KeyShortcut("cmd+a", "Select all", key: "a"),
        KeyShortcut("cmd+f", "Find", key: "f"),
        KeyShortcut("cmd+r", "Reload", key: "r"),
        KeyShortcut("cmd+[", "Back", key: "leftbracket"),
        KeyShortcut("cmd+]", "Forward", key: "rightbracket"),
        KeyShortcut("cmd+=", "Zoom in", key: "equal"),
        KeyShortcut("cmd+-", "Zoom out", key: "minus"),
        KeyShortcut("cmd+0", "Actual size", key: "0"),
        KeyShortcut("cmd+l", "Address bar", key: "l"),
        KeyShortcut("ctrl+tab", "Next tab", key: "tab", command: false, control: true),
        KeyShortcut("ctrl+shift+tab", "Previous tab", key: "tab", command: false, shift: true, control: true),
        KeyShortcut("pagedown", "page down", key: "pagedown", command: false),
        KeyShortcut("pageup", "page up", key: "pageup", command: false),
        KeyShortcut("home", "home", key: "home", command: false),
        KeyShortcut("end", "end", key: "end", command: false)
    ] + Action.keys.map { KeyShortcut($0, $0, key: $0, command: false) }

    /// The list as models read it, such as "cmd+w (close tab or window), cmd+t (new tab)".
    static let menu = all.filter(\.combination).map { "\($0.text) (\($0.name.lowercased()))" }.joined(separator: ", ")
        + ", " + all.filter { !$0.combination }.map(\.text).joined(separator: ", ")

    /// True when a modifier key is held with the key, as in ⌘W or ⌃⇥.
    var combination: Bool { command || control }

    /// The keys as macOS menus show them, such as ⇧⌘W or ⌃⇥.
    var symbols: String {
        let glyphs = ["leftbracket": "[", "rightbracket": "]", "equal": "=", "minus": "-", "tab": "⇥"]
        return (control ? "⌃" : "") + (shift ? "⇧" : "") + (command ? "⌘" : "") + (glyphs[key] ?? key.uppercased())
    }

    /// The words the review shows. Plain keys read as before, as in “Press return”.
    var label: String { combination ? "Press \(symbols) · \(name)" : "Press \(name)" }

    private static let keyNames = [
        "[": "leftbracket", "]": "rightbracket", "=": "equal", "plus": "equal", "equals": "equal",
        "-": "minus", "enter": "return", "esc": "escape", "backspace": "delete",
        "uparrow": "up", "downarrow": "down", "leftarrow": "left", "rightarrow": "right",
        "pgdn": "pagedown", "pgup": "pageup", "zero": "0", "⇥": "tab"
    ]

    /// The shortcut a model or a person names, as in "cmd+w", "Command-W", "⇧⌘Z" or "ctrl+tab", or nil when it is not
    /// on the list.
    static func named(_ raw: String) -> KeyShortcut? {
        var text = raw.lowercased()
            .replacingOccurrences(of: "⌘", with: "cmd+")
            .replacingOccurrences(of: "⇧", with: "shift+")
            .replacingOccurrences(of: "⌃", with: "ctrl+")
            .replacingOccurrences(of: "command", with: "cmd")
            .replacingOccurrences(of: "control", with: "ctrl")
            .filter { !$0.isWhitespace }
        text = text.replacingOccurrences(of: #"(cmd|shift|ctrl)-(?=.)"#, with: "$1+", options: .regularExpression)
        var parts = text.split(separator: "+", omittingEmptySubsequences: false).map(String.init)
        guard let last = parts.popLast(), !last.isEmpty else { return nil }
        var command = false
        var shift = false
        var control = false
        for part in parts {
            switch part {
            case "cmd": command = true
            case "shift": shift = true
            case "ctrl": control = true
            default: return nil
            }
        }
        let key = keyNames[last] ?? last
        return all.first { $0.key == key && $0.command == command && $0.shift == shift && $0.control == control }
    }
}

/// What a shortcut visibly does that Airglide can check after pressing it.
enum ShortcutEffect: Equatable {
    case newTab, closed, newWindow, otherTab, pageMoved
    /// A text field took the keyboard, as a browser's address bar does for ⌘L.
    case addressBar

    /// Whether the app's windows show the effect. True only when a reading shows it happened.
    func seen(from before: WindowShape, to after: WindowShape?) -> Bool {
        if case .happened = judge(from: before, to: after) { return true }
        return false
    }

    /// What the app's windows before and after the key say about the effect, and which reading says it. An effect is
    /// said not to have happened only where a reading that would show it was read both times and stayed:
    /// - a new tab: the counted tabs did not grow, and neither did the windows nor the title change;
    /// - a closed tab or window: the counted tabs did not shrink, and neither did the windows nor the title change;
    /// - another tab: the tab in front, by its place, stayed, or the window has one tab, and the title stayed;
    /// - a new window: the windows did not grow and the title stayed;
    /// - the address bar: Accessibility names a focused element, and it is no text field.
    /// A new tab opened from a Start Page is titled Start Page too, so a title that stayed proves nothing without the
    /// tab count. A window with no tab bar, found by a walk that looked at all its controls, counts as one tab next to
    /// a count on the other side; two such windows prove nothing. Windows that cannot be read after the key cannot tell.
    func judge(from before: WindowShape, to after: WindowShape?) -> EffectJudgment {
        guard let after else { return .cannotTell("Accessibility gave no windows after the key") }
        let titled = after.title != before.title
        let titles = "the title went from “\(before.title ?? "")” to “\(after.title ?? "")”"
        let tabs = (before: before.tabs ?? (before.noTabBar ? 1 : nil), after: after.tabs ?? (after.noTabBar ? 1 : nil))
        let counted = before.tabs != nil && after.tabs != nil
        let comparable = tabs.before != nil && tabs.after != nil && (before.tabs != nil || after.tabs != nil)
        let stayed = "the windows stayed at \(after.windows) and the title at “\(after.title ?? "")”"
        let uncounted = "the tabs were not counted (before: \(before.tabsText); after: \(after.tabsText))"
        switch self {
        case .newTab:
            if after.windows > before.windows { return .happened("the windows went from \(before.windows) to \(after.windows)") }
            if comparable, let start = tabs.before, let end = tabs.after, end > start {
                return .happened("the tabs went from \(start) to \(end)")
            }
            if titled { return .happened(titles) }
            if counted { return .didNotHappen("the tabs stayed at \(after.tabs ?? 0), \(stayed)") }
            return .cannotTell("\(stayed), and \(uncounted)")
        case .closed:
            if after.windows < before.windows { return .happened("the windows went from \(before.windows) to \(after.windows)") }
            if comparable, let start = tabs.before, let end = tabs.after, end < start {
                return .happened("the tabs went from \(start) to \(end)")
            }
            if titled { return .happened(titles) }
            if counted { return .didNotHappen("the tabs stayed at \(after.tabs ?? 0), \(stayed)") }
            return .cannotTell("\(stayed), and \(uncounted)")
        case .newWindow:
            if after.windows > before.windows { return .happened("the windows went from \(before.windows) to \(after.windows)") }
            if titled { return .happened(titles) }
            return .didNotHappen(stayed)
        case .otherTab:
            if titled { return .happened(titles) }
            if let start = before.selectedTab, let end = after.selectedTab {
                if start != end { return .happened("the tab in front went from tab \(start + 1) to tab \(end + 1)") }
                return .didNotHappen("tab \(start + 1) stayed in front and the title at “\(after.title ?? "")”")
            }
            if before.tabs == 1 && after.tabs == 1 { return .didNotHappen("the window has one tab") }
            return .cannotTell("the title stayed at “\(after.title ?? "")” and which tab is in front was not read")
        case .pageMoved:
            return .cannotTell("the page is checked by its position and the screen, not its windows")
        case .addressBar:
            switch after.typing {
            case true?: return .happened("a text field took the keyboard")
            case false?: return .didNotHappen("the element with the keyboard is no text field")
            case nil: return .cannotTell("Accessibility gave no focused element after the key")
            }
        }
    }

    /// Whether the window as it was before the press can show the effect at all. Where Accessibility gives no
    /// focused element, nothing can tell whether the address bar took the keyboard.
    func checkable(_ before: WindowShape) -> Bool {
        self != .addressBar || before.typing != nil
    }

    /// The end of "Sent ⌘T to Safari. Couldn’t check whether …" when no check could tell.
    var unchecked: String {
        switch self {
        case .newTab: return "a new tab opened"
        case .closed: return "anything closed"
        case .newWindow: return "a new window opened"
        case .otherTab: return "the tab changed"
        case .pageMoved: return "the page moved"
        case .addressBar: return "the address bar took the keyboard"
        }
    }

    /// The end of "Sent ⌘T to Safari, but …" when the check saw nothing happen.
    var unseen: String {
        switch self {
        case .newTab: return "no new tab opened"
        case .closed: return "nothing closed"
        case .newWindow: return "no new window opened"
        case .otherTab: return "the tab didn’t change"
        case .pageMoved: return "the page didn’t move"
        case .addressBar: return "the address bar didn’t take the keyboard"
        }
    }
}

/// What one reading of an app's windows says about a shortcut's effect, with the reading that says it.
enum EffectJudgment: Equatable {
    case happened(String)
    case didNotHappen(String)
    case cannotTell(String)
}

/// What Airglide saw after pressing a shortcut.
enum KeyOutcome: Equatable {
    /// The shortcut did what it is for.
    case confirmed
    /// It could be checked, and nothing happened.
    case unseen
    /// Nothing cheap can tell whether it worked, or the check that exists could not tell this time.
    case unchecked
}

extension KeyShortcut {
    /// What pressing it visibly does, or nil when nothing can be checked cheaply, as for copy or undo.
    var effect: ShortcutEffect? {
        switch text {
        case "cmd+t": return .newTab
        case "cmd+w", "cmd+shift+w": return .closed
        case "cmd+n": return .newWindow
        case "ctrl+tab", "ctrl+shift+tab": return .otherTab
        case "pagedown", "pageup", "home", "end": return .pageMoved
        case "cmd+l": return .addressBar
        default: return nil
        }
    }

    /// True for a shortcut that means one thing only in a web browser: ⌘L, which focuses the address bar there and
    /// does something unrelated in other apps.
    var browsersOnly: Bool { text == "cmd+l" }

    /// The reply after pressing it in an app: "Pressed" only when the check saw it work, a plain "Sent" when nothing
    /// can check it, and a failure that says so when it was checked and nothing happened.
    func reply(in app: String, outcome: KeyOutcome) throws -> String {
        let keys = combination ? symbols : name
        switch outcome {
        case .confirmed: return "Pressed \(keys) in \(app)"
        case .unchecked:
            // A shortcut with a check that could not tell says so, so it never sounds like it worked.
            guard let effect else { return "Sent \(keys) to \(app)" }
            return "Sent \(keys) to \(app). Couldn’t check whether \(effect.unchecked)."
        case .unseen: throw UserIssue("Sent \(keys) to \(app), but \(effect?.unseen ?? "nothing changed").")
        }
    }
}

/// A short spoken request that one shortcut in the front app answers, such as “close this tab” or “copy that”.
/// Only the whole request counts, so “copy the chart into an email” or “save the diagram as png” stay as they were.
struct ShortcutRequest: Equatable {
    enum Intent: Equatable {
        /// The same keys in every app.
        case keys(KeyShortcut)
        /// ⌘W, which closes a tab for certain only in a web browser.
        case closeTab
        /// ⇧⌘W in a web browser, ⌘W elsewhere.
        case closeWindow
        /// Browsers only.
        case reload
        /// Browsers and Finder only.
        case back, forward
        /// ⌘Q.
        case quit
        /// ⌃⇥ and ⌃⇧⇥, which switch tabs for certain in a web browser or Finder.
        case nextTab, previousTab
    }

    /// What the request needs from the front app before anything is pressed.
    enum Need: Equatable {
        case nothing
        /// A window of the front app on this screen.
        case window
        /// A focused field or item to put the content in or take it from.
        case focus
    }

    let intent: Intent
    /// The app a “quit Safari” or “close the Chrome tab” names. It comes to the front first.
    let app: String?
    /// Words typed once the shortcut has run, as Find's search for “find invoice on this page”.
    private(set) var typing: String?

    private static func keys(_ text: String) -> Intent {
        guard let shortcut = KeyShortcut.named(text) else { preconditionFailure("Unknown shortcut \(text)") }
        return .keys(shortcut)
    }

    private static let phrases: [String: Intent] = {
        var table: [String: Intent] = [:]
        func add(_ intent: Intent, _ list: [String]) { for phrase in list { table[phrase] = intent } }
        func keys(_ text: String) -> Intent { ShortcutRequest.keys(text) }
        add(.closeTab, ["close this tab", "close the tab", "close tab", "close current tab", "close the current tab",
                        "close that tab"])
        add(.closeWindow, ["close this window", "close the window", "close window", "close current window",
                           "close the current window", "close that window"])
        add(keys("cmd+t"), ["new tab", "newtab", "a new tab", "open a new tab", "open new tab", "open another tab",
                            "open a tab", "make a new tab", "create a new tab"])
        add(.nextTab, ["next tab", "the next tab", "switch to the next tab", "switch to next tab", "go to the next tab",
                       "go to next tab", "move to the next tab", "move to next tab", "show the next tab", "show next tab"])
        add(.previousTab, ["previous tab", "the previous tab", "switch to the previous tab", "switch to previous tab",
                           "go to the previous tab", "go to previous tab", "move to the previous tab", "move to previous tab",
                           "show the previous tab", "show previous tab", "go back a tab", "go back one tab"])
        add(keys("cmd+n"), ["new window", "a new window", "open a new window", "open new window", "open another window",
                            "make a new window", "create a new window"])
        add(.quit, ["quit this app", "quit the app", "quit app", "quit this application", "quit the application",
                    "quit the current app"])
        add(keys("cmd+s"), ["save", "save this", "save it", "save that", "save the file", "save this file",
                            "save the document", "save this document", "save my work", "save changes", "save the changes",
                            "save my changes"])
        add(keys("cmd+c"), ["copy", "copy this", "copy that", "copy it", "copy the selection", "copy selection",
                            "copy the selected text", "copy selected text"])
        add(keys("cmd+v"), ["paste", "paste this", "paste that", "paste it", "paste here", "paste it here", "paste that here"])
        add(keys("cmd+x"), ["cut", "cut this", "cut that", "cut it", "cut the selection", "cut selection",
                            "cut the selected text"])
        add(keys("cmd+z"), ["undo", "undo that", "undo this", "undo it", "undo the last change"])
        add(keys("cmd+shift+z"), ["redo", "redo that", "redo this", "redo it"])
        add(keys("cmd+a"), ["select all", "select everything", "select all text", "select all the text", "select it all"])
        add(keys("cmd+f"), ["find", "find on page", "find on this page", "find in page", "find in this page",
                            "search this page", "search the page", "search on this page", "search in this page", "open find"])
        add(.reload, ["reload", "reload the page", "reload this page", "reload page", "refresh", "refresh the page",
                      "refresh this page", "refresh page"])
        add(.back, ["go back", "go back a page", "go back one page", "back one page", "go to the previous page"])
        add(.forward, ["go forward", "go forward a page", "go forward one page", "forward one page"])
        add(keys("cmd+="), ["zoom in"])
        add(keys("cmd+-"), ["zoom out"])
        add(keys("cmd+0"), ["actual size", "reset zoom", "reset the zoom"])
        add(keys("pagedown"), ["scroll down", "page down", "scroll down a page", "scroll down one page", "scroll a page down"])
        add(keys("pageup"), ["scroll up", "page up", "scroll up a page", "scroll up one page", "scroll a page up"])
        add(keys("home"), ["scroll to the top", "scroll to top", "go to the top", "go to top", "back to the top",
                           "scroll all the way up"])
        add(keys("end"), ["scroll to the bottom", "scroll to bottom", "go to the bottom", "go to bottom",
                          "scroll all the way down"])
        // "press return", "hit the escape key", "press the up arrow".
        let named = ["return": "return", "enter": "return", "escape": "escape", "esc": "escape", "tab": "tab",
                     "delete": "delete", "backspace": "delete", "up": "up", "down": "down", "left": "left", "right": "right",
                     "up arrow": "up", "down arrow": "down", "left arrow": "left", "right arrow": "right",
                     "page up": "pageup", "page down": "pagedown", "home": "home", "end": "end"]
        for verb in ["press", "hit", "push", "tap"] {
            for (spoken, key) in named {
                for article in ["", "the "] {
                    for suffix in ["", " key", " button"] { table["\(verb) \(article)\(spoken)\(suffix)"] = keys(key) }
                }
            }
        }
        return table
    }()

    private static let leadIns = [
        "hey airglide ", "ok airglide ", "airglide ", "please ", "can you please ", "could you please ",
        "would you please ", "can you ", "could you ", "would you ", "will you ", "go ahead and ", "now ", "just ",
        "ok ", "okay ", "um ", "uh "
    ]
    private static let tails = [" please", " now", " for me", " thanks", " thank you"]
    private static let notApps: Set<String> = ["it", "this", "that", "the", "current", "everything", "all", "now"]

    /// The words as compared: the command normalisation the other built-in commands use, inner punctuation
    /// read as spaces, and polite lead-ins and endings dropped. A recognizer writes "new tab" as "newtab" too.
    static func comparable(_ prompt: String) -> String {
        var text = CommandPhrase.normalized(prompt)
            .replacingOccurrences(of: "’", with: "'")
            .replacingOccurrences(of: #"[,.!?;:+\-]"#, with: " ", options: .regularExpression)
            .replacingOccurrences(of: #"\bnewtab\b"#, with: "new tab", options: .regularExpression)
            .split(whereSeparator: \.isWhitespace).joined(separator: " ")
        var changed = true
        while changed {
            changed = false
            for lead in leadIns where text.hasPrefix(lead) {
                text.removeFirst(lead.count)
                changed = true
            }
            for tail in tails where text.hasSuffix(tail) {
                text.removeLast(tail.count)
                changed = true
            }
        }
        return text
    }

    /// A shortcut a model chose from the list, pressed in the front app.
    init(_ shortcut: KeyShortcut) {
        intent = .keys(shortcut)
        app = nil
    }

    /// - Parameter isApp: true when the words name an app, for “quit Safari” and “close the Chrome tab”.
    ///   It runs only once the rest of the phrase matched.
    init?(_ prompt: String, isApp: (String) -> Bool = { _ in false }) {
        let text = Self.comparable(prompt)
        guard !text.isEmpty, text.count <= 60 else { return nil }
        if let intent = Self.phrases[text] {
            self.intent = intent
            app = nil
            return
        }
        if let words = Self.findWords(prompt) {
            intent = Self.keys("cmd+f")
            app = nil
            typing = words
            return
        }
        // "press command w", "hit command shift z": only shortcuts on the list.
        if let match = Self.groups(text, #"^(?:press|hit|push) (?:the )?((?:command|cmd|shift)(?: (?:command|cmd|shift))*) (\w+)(?: key)?$"#) {
            let modifiers = match[0].split(separator: " ").joined(separator: "+")
            guard let shortcut = KeyShortcut.named(modifiers + "+" + match[1]), shortcut.command else { return nil }
            intent = .keys(shortcut)
            app = nil
            return
        }
        // "quit Safari", "close the Chrome tab", "close the tab in Chrome": the app it names comes forward first.
        let named: [(String, Intent)] = [
            (#"^quit (?:the )?(.+?)(?: app| application)?$"#, .quit),
            (#"^close (?:the |this |that )?(.+?) tab$"#, .closeTab),
            (#"^close (?:the |this |that )?(?:current )?tab (?:in|on) (?:the )?(.+?)(?: app)?$"#, .closeTab),
            (#"^close (?:the |this |that )?(.+?) window$"#, .closeWindow),
            (#"^close (?:the |this |that )?(?:current )?window (?:in|on|of) (?:the )?(.+?)(?: app)?$"#, .closeWindow)
        ]
        for (pattern, intent) in named {
            guard let match = Self.groups(text, pattern) else { continue }
            let name = match[0]
            guard !Self.notApps.contains(name), name.split(separator: " ").count <= 4, isApp(name) else { return nil }
            self.intent = intent
            app = name
            return
        }
        return nil
    }

    /// Last words that name a control, as in “find the Subscribe button on this page”, which asks where it is.
    private static let controlWords: Set<String> = ["button", "buttons", "control", "controls", "link", "links", "field",
                                                    "fields", "icon", "icons", "menu", "menus", "tab", "tabs", "checkbox",
                                                    "checkboxes", "toggle", "toggles"]

    /// The words “find invoice on this page” or “search this page for invoice” looks for, as said. Words such as
    /// “it”, two searches joined by “and”, or a control such as “the Subscribe button” are no search.
    private static func findWords(_ prompt: String) -> String? {
        let request = CommandPhrase.droppingClosers(prompt).trimmingCharacters(in: .whitespacesAndNewlines)
        let lead = #"(?i)^(?:(?:please|can you|could you) +)?"#
        let patterns = [
            lead + #"(?:find|search for|look for|search) +(?:the words? +)?(.+?) +(?:on|in) +(?:this|the) +(?:web +)?page[.!?]*$"#,
            lead + #"(?:search|find on) +(?:this|the) +page +for +(?:the words? +)?(.+?)[.!?]*$"#
        ]
        for pattern in patterns {
            guard let match = groups(request, pattern)?.first else { continue }
            let words = match.trimmingCharacters(in: CharacterSet(charactersIn: "\"“”'‘’ "))
            let lower = words.lowercased()
            guard !words.isEmpty, words.count <= 60, !lower.contains(" and "),
                  !["it", "this", "that", "them", "something", "text", "words", "find", "on", "in"].contains(lower),
                  let last = lower.split(whereSeparator: { !$0.isLetter }).last, !controlWords.contains(String(last))
            else { return nil }
            return words
        }
        return nil
    }

    private static func groups(_ text: String, _ pattern: String) -> [String]? {
        guard let regex = try? NSRegularExpression(pattern: pattern),
              let match = regex.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)) else { return nil }
        return (1..<match.numberOfRanges).map { index in
            Range(match.range(at: index), in: text).map { String(text[$0]) } ?? ""
        }
    }

    private static let browsers: Set<String> = [
        "com.apple.safari", "com.apple.safaritechnologypreview", "com.google.chrome", "com.google.chrome.canary",
        "org.chromium.chromium", "org.mozilla.firefox", "com.microsoft.edgemac", "com.brave.browser"
    ]

    /// Apps other than browsers where ⌘T opens a tab for certain.
    private static let opensTabs: Set<String> = ["com.apple.finder", "com.apple.terminal"]

    /// True for the web browsers whose tab, window and page shortcuts are known for certain.
    static func isBrowser(_ bundle: String?) -> Bool {
        browsers.contains(bundle?.lowercased() ?? "")
    }

    var need: Need {
        switch intent {
        case .keys(let shortcut) where ["v", "x"].contains(shortcut.key) && shortcut.command && !shortcut.shift:
            return .focus
        case .keys(let shortcut) where ["t", "n"].contains(shortcut.key) && shortcut.command:
            return .nothing
        case .quit: return .nothing
        default: return .window
        }
    }

    /// The shortcut for this request in the front app, and a question to ask first when that app may not do what
    /// was asked. Throws when the request does not fit the front app at all.
    func plan(frontBundle: String?, frontName: String) throws -> (shortcut: KeyShortcut, question: String?) {
        let browser = Self.isBrowser(frontBundle)
        func named(_ text: String) -> KeyShortcut { KeyShortcut.named(text)! }
        if let typing {
            // In Finder ⌘F searches files, not a page.
            guard frontBundle?.lowercased() != "com.apple.finder" else {
                throw UserIssue("Finder has no page to search. Bring a browser or document to the front, then try again.")
            }
            return (named("cmd+f"), "Find “\(typing)” in \(frontName)?")
        }
        switch intent {
        case .keys(let shortcut):
            guard !shortcut.browsersOnly || browser else { throw UserIssue(Self.needsBrowser) }
            // ⌘T opens a tab for certain only in a browser, Finder or Terminal; elsewhere it may do something else, as
            // TextEdit's fonts, so ask first.
            if shortcut.text == "cmd+t", !browser, !Self.opensTabs.contains(frontBundle?.lowercased() ?? "") {
                return (shortcut, "\(shortcut.name) in \(frontName)? (\(shortcut.symbols))")
            }
            return (shortcut, nil)
        case .quit: return (named("cmd+q"), nil)
        case .closeTab:
            // Outside a browser ⌘W may close the whole window, so ask first.
            return (named("cmd+w"), browser ? nil : "Close this \(frontName) window? (⌘W)")
        case .closeWindow: return (named(browser ? "cmd+shift+w" : "cmd+w"), nil)
        case .reload:
            guard browser else { throw UserIssue("Reload works in a web browser. Bring one to the front, then try again.") }
            return (named("cmd+r"), nil)
        case .back, .forward:
            guard browser || frontBundle?.lowercased() == "com.apple.finder" else {
                throw UserIssue("Back and forward work in a web browser or Finder. Bring one to the front, then try again.")
            }
            return (named(intent == .back ? "cmd+[" : "cmd+]"), nil)
        case .nextTab, .previousTab:
            let shortcut = named(intent == .nextTab ? "ctrl+tab" : "ctrl+shift+tab")
            // Elsewhere ⌃⇥ may move between fields instead, so ask first.
            let tabs = browser || frontBundle?.lowercased() == "com.apple.finder"
            return (shortcut, tabs ? nil : "\(shortcut.name) in \(frontName)? (\(shortcut.symbols))")
        }
    }

    static let needsAccessibility = "Airglide needs Accessibility to press keys. Enable it in Airglide → Permissions."
    static let needsBrowser = "The address bar is in a web browser. Bring one to the front, then try again."
    static let needsFrontApp = "Bring the app you want to the front, then try again."
    static func needsWindow(_ app: String) -> String { "There’s no \(app) window on this screen. Open one, then try again." }
    static let needsFocus = "Click the text or item first, then try again."
}
