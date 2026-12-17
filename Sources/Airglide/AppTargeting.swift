import AppKit
import Foundation

enum AppMatchKind: String, Equatable, Sendable {
    case bundleIdentifier
    case exactName
    case normalizedName
    case alias
    case tokenPrefix
}

struct WebDestination: Equatable, Sendable {
    let title: String
    let host: String
    let url: URL
    let expectedTitle: String
}

enum AppResolution: Equatable {
    case notAnAppRequest
    case resolved(AppTarget, matchKind: AppMatchKind)
    case ambiguous(query: String, candidates: [AppTarget])
    case missing(query: String, suggestions: [AppTarget])
    case webDestination(WebDestination)

    var target: AppTarget? {
        if case let .resolved(target, _) = self { return target }
        return nil
    }

    /// True when the answer names no single app outright: no app, several apps, or only part of a name.
    /// Apps installed since the catalog was read could change it.
    var isUncertain: Bool {
        switch self {
        case .missing, .ambiguous, .resolved(_, .tokenPrefix): return true
        default: return false
        }
    }

    var failureIssue: UserIssue? {
        switch self {
        case let .ambiguous(query, candidates):
            let names = candidates.map(\.name).joined(separator: ", ")
            return UserIssue("“\(query)” matches multiple apps: \(names). Say the full app name.")
        case let .missing(query, suggestions):
            if suggestions.isEmpty {
                return UserIssue("Couldn’t find an installed app named “\(query)”.")
            }
            let names = suggestions.prefix(3).map(\.name).joined(separator: ", ")
            return UserIssue("Couldn’t find “\(query)”. Installed similar apps: \(names).")
        default:
            return nil
        }
    }
}

struct AppEntry: Equatable, Sendable {
    let name: String
    let bundle: String
    let url: URL?
    let aliases: [String]
    let isInstalled: Bool
    let isRunning: Bool
    let pid: pid_t?

    init(name: String, bundle: String, url: URL? = nil, aliases: [String] = [],
         isInstalled: Bool = true, isRunning: Bool = false, pid: pid_t? = nil) {
        self.name = name
        self.bundle = bundle
        self.url = url
        self.aliases = aliases
        self.isInstalled = isInstalled
        self.isRunning = isRunning
        self.pid = pid
    }
}

enum WindowContentState: Equatable, Sendable {
    case usable(window: WindowState, menuTitle: String?, accessibilityVerified: Bool)
    case wrongApp(actualName: String, actualBundle: String?, actualWindowTitle: String?)
    case noVisibleWindow
    case loading(reason: String)
    case existingTabMismatch(actualTitle: String, expectedTitle: String)

    var isUsable: Bool {
        if case .usable = self { return true }
        return false
    }
}

enum LaunchEvent: Equatable, Sendable {
    case resolved(name: String, bundle: String, matchKind: AppMatchKind)
    case reusedExistingProcess(pid: pid_t, wasHidden: Bool, restoredMinimized: Bool)
    case launchedOrReopened(bundle: String, url: URL?)
    case wrongAppObserved(name: String, bundle: String?, pid: pid_t, windowTitle: String?)
    case repeatRequestObserved(prompt: String, whileInFlight: Bool)
    case waitingForLaunch(elapsedMs: Int, finishedLaunching: Bool, windowCount: Int)
    case contentStateObserved(WindowContentState)
    case recovered(fromBundle: String?, toBundle: String, pid: pid_t)
    case cancelled
    case failed(String)
}

struct AppLaunchPolicy: Equatable, Sendable {
    var timeout: Duration = .seconds(8)
    var pollInterval: Duration = .milliseconds(50)
    var unhideWait: Duration = .milliseconds(150)
    var recoveryCooldown: Duration = .milliseconds(250)
    var emptyWindowReopenDelay: Duration = .milliseconds(350)
    var maxRecoveryAttempts: Int = 2
    var minimumWindowSize: CGFloat = 40
    var expectedTitle: String? = nil

    static let `default` = AppLaunchPolicy()
}

struct RunningAppHandle: Equatable, Sendable {
    let pid: pid_t
    let bundle: String
    let localizedName: String
    let isActive: Bool
    let isHidden: Bool
    let isFinishedLaunching: Bool
}

struct AppLaunchOutcome: Equatable {
    let target: AppTarget
    let handle: RunningAppHandle
    let content: WindowContentState
    let events: [LaunchEvent]
    let reusedProcess: Bool
    let recoveredFromWrongApp: Bool

    /// The same outcome with more events after its own.
    func adding(_ more: [LaunchEvent]) -> AppLaunchOutcome {
        AppLaunchOutcome(target: target, handle: handle, content: content, events: events + more,
                         reusedProcess: reusedProcess, recoveredFromWrongApp: recoveredFromWrongApp)
    }
}

@MainActor
protocol WorkspaceDriver {
    func runningApps(bundle: String) -> [RunningAppHandle]
    func unhide(pid: pid_t) -> Bool
    func restoreMinimized(pid: pid_t) -> (restored: Bool, accessibilityAvailable: Bool)
    func activate(pid: pid_t) -> Bool
    func applicationURL(bundle: String, preferredURL: URL?) -> URL?
    func openApplication(at url: URL) async throws -> RunningAppHandle
    func snapshot(bounds: CGRect) -> Workspace
    func inspectContent(target: AppTarget, handle: RunningAppHandle, workspace: Workspace,
                        minimumWindowSize: CGFloat, expectedTitle: String?) -> WindowContentState
    func sleep(_ duration: Duration) async throws
    func now() -> ContinuousClock.Instant
}

enum AppPromptParser {
    struct Parsed {
        let verb: String
        let query: String
        let rawQuery: String
        let isNavigationVerb: Bool
    }

    private static let negationPrefixes = [
        "don't ", "do not ", "never ", "stop ", "close ", "quit ", "hide ", "kill ",
        "不要", "别", "关闭", "退出"
    ]

    private static let compoundMarkers = [
        " and ", " then ", " to search", " in order to ", "; ", " 然后", " 并且"
    ]

    private static let politenessPrefixes = [
        "hey airglide", "ok airglide", "airglide",
        "please can you", "can you please", "could you please", "would you please",
        "can you", "could you", "would you", "can u", "could u",
        "i want you to", "i need you to", "please",
        "请帮我", "帮我", "麻烦", "请", "能不能", "可以"
    ]

    private static let openVerbs: [(phrase: String, navigation: Bool)] = [
        ("switch back to", false),
        ("bring forward", false),
        ("take me to", true),
        ("navigate to", true),
        ("switch to", false),
        ("bring up", false),
        ("focus on", false),
        ("open up", false),
        ("pull up", false),
        ("pop open", false),
        ("show me", false),
        ("head to", true),
        ("go to", true),
        ("launch", false),
        ("activate", false),
        ("reopen", false),
        ("reuse", false),
        ("focus", false),
        ("start", false),
        ("open", false),
        ("show", false),
        ("切换到", false),
        ("打开", false),
        ("开启", false),
        ("启动", false),
        ("切到", false),
        ("显示", false),
        ("调出", false),
        ("回到", false)
    ]

    private static let trailingFillers = [
        "right now", "for me", "back up", "please", "again", "now", "too", "一下", "吧"
    ]

    private static let genericNonApps: Set<String> = [
        "it", "that", "this", "them", "there", "here", "one", "something",
        "file", "document", "folder", "link", "page", "tab", "window", "menu",
        "email", "video", "image", "picture", "screenshot", "chart", "project",
        "draft", "report", "note", "url", "website", "site"
    ]

    /// Last words that name a thing inside an app or on disk, never an app.
    private static let thingsInApps: Set<String> = [
        "tab", "tabs", "window", "windows", "menu", "menus", "file", "files", "folder", "folders", "link", "links",
        "page", "pages", "document", "documents", "button", "dialog", "sidebar", "panel", "downloads", "desktop"
    ]

    /// True when the words an "open" request names end with a tab, a window, a menu, a file or a link,
    /// as in "new tab" or "file menu". Used only when no app has that name.
    static func namesNoApp(_ query: String) -> Bool {
        guard let last = query.lowercased().split(whereSeparator: { !$0.isLetter }).last else { return false }
        return thingsInApps.contains(String(last))
    }

    private static let trimChars = CharacterSet.whitespacesAndNewlines
        .union(.punctuationCharacters)
        .union(CharacterSet(charactersIn: "。？！，；：“”‘’「」『』"))

    static func parse(_ prompt: String) -> Parsed? {
        let collapsed = prompt
            .trimmingCharacters(in: trimChars)
            .split(whereSeparator: \.isWhitespace)
            .joined(separator: " ")
        guard !collapsed.isEmpty else { return nil }
        let lowered = collapsed.lowercased()
        if negationPrefixes.contains(where: { lowered.hasPrefix($0) }) { return nil }
        if compoundMarkers.contains(where: { lowered.contains($0) }) { return nil }

        var remaining = collapsed
        var strippedPrefix = true
        while strippedPrefix {
            strippedPrefix = false
            let lower = remaining.lowercased()
            for prefix in politenessPrefixes {
                if lower.hasPrefix(prefix) {
                    let after = remaining.index(remaining.startIndex, offsetBy: prefix.count)
                    let rest = remaining[after...]
                    let needsBoundary = prefix.last?.isASCII == true
                    if !needsBoundary || rest.isEmpty || rest.first == " " || rest.first == "," {
                        remaining = String(rest).trimmingCharacters(in: trimChars)
                        strippedPrefix = true
                        break
                    }
                }
            }
        }

        let lowerRemaining = remaining.lowercased()
        var matchedVerb: (phrase: String, navigation: Bool)?
        var targetPart = ""
        for entry in openVerbs {
            if lowerRemaining.hasPrefix(entry.phrase) {
                let after = remaining.index(remaining.startIndex, offsetBy: entry.phrase.count)
                let rest = remaining[after...]
                let needsSpace = entry.phrase.last?.isASCII == true
                if needsSpace {
                    guard rest.first == " " else { continue }
                }
                matchedVerb = entry
                targetPart = String(rest).trimmingCharacters(in: trimChars)
                break
            }
        }
        guard let matchedVerb, !targetPart.isEmpty else { return nil }

        var cleaned = targetPart
        var strippedSuffix = true
        while strippedSuffix {
            strippedSuffix = false
            let lower = cleaned.lowercased()
            for suffix in trailingFillers {
                if lower.hasSuffix(suffix) {
                    let cut = cleaned.index(cleaned.endIndex, offsetBy: -suffix.count)
                    let prefix = cleaned[..<cut]
                    let needsBoundary = suffix.first?.isASCII == true
                    if !needsBoundary || prefix.last == " " {
                        let candidate = String(prefix).trimmingCharacters(in: trimChars)
                        if !candidate.isEmpty {
                            cleaned = candidate
                            strippedSuffix = true
                            break
                        }
                    }
                }
            }
        }

        let rawQuery = cleaned
        let lowerCleaned = cleaned.lowercased()
        let hadArticle = lowerCleaned.hasPrefix("the ") || lowerCleaned.hasPrefix("a ") || lowerCleaned.hasPrefix("an ")
        if lowerCleaned.hasPrefix("the ") {
            cleaned = String(cleaned.dropFirst(4)).trimmingCharacters(in: trimChars)
        } else if lowerCleaned.hasPrefix("a ") {
            cleaned = String(cleaned.dropFirst(2)).trimmingCharacters(in: trimChars)
        } else if lowerCleaned.hasPrefix("an ") {
            cleaned = String(cleaned.dropFirst(3)).trimmingCharacters(in: trimChars)
        }

        for appSuffix in [" application", " app"] {
            if cleaned.lowercased().hasSuffix(appSuffix) {
                let trimmed = String(cleaned.dropLast(appSuffix.count)).trimmingCharacters(in: trimChars)
                if !trimmed.isEmpty { cleaned = trimmed }
            }
        }

        guard !cleaned.isEmpty else { return nil }
        let normalizedGeneric = cleaned.lowercased()
        if genericNonApps.contains(normalizedGeneric) { return nil }
        if hadArticle && (normalizedGeneric == "photo" || normalizedGeneric == "photos") { return nil }

        return Parsed(verb: matchedVerb.phrase, query: cleaned, rawQuery: rawQuery,
                      isNavigationVerb: matchedVerb.navigation)
    }

    static let stepMarkers = [" and then ", ", then ", ", and ", " then ", " and "]

    /// Splits "open Calculator and add 2 and 2" at its first "and" or "then" when the words before it
    /// open an app on their own. The rest keeps its wording.
    static func leadingOpen(_ prompt: String) -> (open: String, rest: String)? {
        var first: Range<String.Index>?
        for marker in stepMarkers {
            guard let found = prompt.range(of: marker, options: .caseInsensitive) else { continue }
            if let current = first, found.lowerBound > current.lowerBound
                || (found.lowerBound == current.lowerBound && found.upperBound <= current.upperBound) { continue }
            first = found
        }
        guard let first else { return nil }
        let open = String(prompt[..<first.lowerBound]).trimmingCharacters(in: trimChars)
        let rest = String(prompt[first.upperBound...]).trimmingCharacters(in: .whitespacesAndNewlines)
        guard !rest.isEmpty, parse(open) != nil else { return nil }
        return (open, rest)
    }

    static func webDestination(for query: String, isNavigationVerb: Bool) -> WebDestination? {
        let trimmed = query.trimmingCharacters(in: trimChars)
        let lower = trimmed.lowercased()
        let knownWebApps: [String: (title: String, host: String, url: String)] = [
            "2048": ("2048", "play2048.co", "https://play2048.co"),
            "play2048": ("2048", "play2048.co", "https://play2048.co"),
            "play2048.co": ("2048", "play2048.co", "https://play2048.co"),
            "excalidraw": ("Excalidraw", "excalidraw.com", "https://excalidraw.com"),
            "gmail": ("Gmail", "mail.google.com", "https://mail.google.com"),
            "youtube": ("YouTube", "youtube.com", "https://www.youtube.com")
        ]
        if let known = knownWebApps[lower], let url = URL(string: known.url) {
            return WebDestination(title: known.title, host: known.host, url: url, expectedTitle: known.title)
        }
        if lower.hasPrefix("http://") || lower.hasPrefix("https://"),
           let url = URL(string: trimmed), let host = url.host, !host.isEmpty {
            return WebDestination(title: host, host: host, url: url, expectedTitle: host)
        }
        if isNavigationVerb || trimmed.contains(".") {
            let domainPattern = #"^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?(?:\.[a-z]{2,})(?:/[^\s]*)?$"#
            if lower.range(of: domainPattern, options: .regularExpression) != nil,
               !lower.hasPrefix("com.apple."), !lower.hasPrefix("com.google."),
               !lower.hasPrefix("com.microsoft."), !lower.hasPrefix("com.adobe."),
               !lower.hasPrefix("org.mozilla."),
               let url = URL(string: "https://" + trimmed), let host = url.host {
                return WebDestination(title: host, host: host, url: url, expectedTitle: host)
            }
        }
        return nil
    }
}

struct AppCatalog {
    let entries: [AppEntry]

    static let builtInKnown: [AppEntry] = [
        AppEntry(name: "Calculator", bundle: "com.apple.calculator", aliases: ["calc"], isInstalled: false),
        AppEntry(name: "Finder", bundle: "com.apple.finder", isInstalled: false),
        AppEntry(name: "Safari", bundle: "com.apple.Safari", isInstalled: false),
        AppEntry(name: "Preview", bundle: "com.apple.Preview", isInstalled: false),
        AppEntry(name: "TextEdit", bundle: "com.apple.TextEdit", aliases: ["text edit"], isInstalled: false),
        AppEntry(name: "Notes", bundle: "com.apple.Notes", aliases: ["apple notes"], isInstalled: false),
        AppEntry(name: "Mail", bundle: "com.apple.mail", aliases: ["apple mail"], isInstalled: false),
        AppEntry(name: "Calendar", bundle: "com.apple.iCal", aliases: ["ical"], isInstalled: false),
        AppEntry(name: "Google Chrome", bundle: "com.google.Chrome", aliases: ["chrome"], isInstalled: false),
        AppEntry(name: "Visual Studio Code", bundle: "com.microsoft.VSCode", aliases: ["vs code", "vscode", "code"], isInstalled: false),
        AppEntry(name: "Photo Booth", bundle: "com.apple.PhotoBooth", aliases: ["photobooth"], isInstalled: false),
        AppEntry(name: "Photos", bundle: "com.apple.Photos", aliases: ["apple photos"], isInstalled: false),
        AppEntry(name: "System Settings", bundle: "com.apple.systempreferences", aliases: ["settings", "system preferences", "preferences"], isInstalled: false),
        AppEntry(name: "Terminal", bundle: "com.apple.Terminal", aliases: ["term"], isInstalled: false),
        AppEntry(name: "Messages", bundle: "com.apple.MobileSMS", aliases: ["imessage"], isInstalled: false),
        AppEntry(name: "Music", bundle: "com.apple.Music", aliases: ["apple music", "itunes"], isInstalled: false),
        AppEntry(name: "FaceTime", bundle: "com.apple.FaceTime", isInstalled: false),
        AppEntry(name: "QuickTime Player", bundle: "com.apple.QuickTimePlayerX", aliases: ["quicktime"], isInstalled: false),
        AppEntry(name: "Shortcuts", bundle: "com.apple.shortcuts", isInstalled: false),
        AppEntry(name: "Reminders", bundle: "com.apple.reminders", isInstalled: false),
        AppEntry(name: "Maps", bundle: "com.apple.Maps", aliases: ["apple maps"], isInstalled: false),
        AppEntry(name: "Activity Monitor", bundle: "com.apple.ActivityMonitor", isInstalled: false),
        AppEntry(name: "Stickies", bundle: "com.apple.Stickies", isInstalled: false),
        AppEntry(name: "Voice Memos", bundle: "com.apple.VoiceMemos", aliases: ["voicememos"], isInstalled: false),
        AppEntry(name: "Freeform", bundle: "com.apple.freeform", isInstalled: false),
        AppEntry(name: "Clock", bundle: "com.apple.clock", isInstalled: false),
        AppEntry(name: "Weather", bundle: "com.apple.weather", isInstalled: false),
        AppEntry(name: "Contacts", bundle: "com.apple.AddressBook", isInstalled: false),
        AppEntry(name: "Pages", bundle: "com.apple.iWork.Pages", isInstalled: false),
        AppEntry(name: "Numbers", bundle: "com.apple.iWork.Numbers", isInstalled: false),
        AppEntry(name: "Keynote", bundle: "com.apple.iWork.Keynote", isInstalled: false),
        AppEntry(name: "Adobe Premiere Pro", bundle: "com.adobe.PremierePro", aliases: ["premiere", "premiere pro"], isInstalled: false),
        AppEntry(name: "Adobe Illustrator", bundle: "com.adobe.illustrator", aliases: ["illustrator"], isInstalled: false),
        AppEntry(name: "Slack", bundle: "com.tinyspeck.slackmacgap", isInstalled: false),
        AppEntry(name: "Discord", bundle: "com.hnc.Discord", isInstalled: false),
        AppEntry(name: "Spotify", bundle: "com.spotify.client", isInstalled: false),
        AppEntry(name: "Firefox", bundle: "org.mozilla.firefox", isInstalled: false),
        AppEntry(name: "Arc", bundle: "company.thebrowser.Browser", isInstalled: false),
        AppEntry(name: "Xcode", bundle: "com.apple.dt.Xcode", isInstalled: false)
    ]

    @MainActor private static var cachedInstalled: [AppEntry] = []
    /// When the kept apps were read, and the app folders' modification dates at that moment.
    @MainActor private static var cacheTime: ContinuousClock.Instant?
    @MainActor private static var cacheStamp: [String: Date] = [:]
    @MainActor private static var refreshing: Task<Void, Never>?
    /// Counts forgotten caches, so a read that started before one is not kept.
    @MainActor private static var generation = 0
    private static let cacheTTL: Duration = .seconds(30)
    /// Where the installed apps are read from. Tests replace it.
    @MainActor static var folders = AppFolders.disk

    @MainActor
    static func invalidateCache() {
        cachedInstalled = []
        cacheTime = nil
        cacheStamp = [:]
        refreshing = nil
        generation += 1
    }

    /// The kept apps with the running ones. Reads the folders first only when no read was kept yet,
    /// or when apps were added or removed since; an old read is refreshed off the main actor.
    @MainActor
    static var live: AppCatalog {
        if fixedApps != nil { return kept }
        let now = ContinuousClock.now
        if cacheTime == nil || folders.stamp(Array(cacheStamp.keys)) != cacheStamp { readFolders(at: now) }
        refreshIfStale(at: now)
        return kept
    }

    /// Installed and running apps that stand in for the ones on this Mac while set, so tests resolve app
    /// names the same on every Mac. The app leaves this nil.
    @MainActor static var fixedApps: (installed: [AppEntry], running: [AppEntry])?

    @MainActor
    private static var kept: AppCatalog {
        if let fixedApps { return AppCatalog.merged(installed: fixedApps.installed, running: fixedApps.running, known: builtInKnown) }
        return AppCatalog.merged(installed: cachedInstalled, running: runningApps(), known: builtInKnown)
    }

    /// Resolves an app request. Words that ask for no app never touch the catalog. The kept apps answer
    /// at once, after a check of the folders' modification dates. The folders are read once more before
    /// answering only when apps were added or removed since the kept read, or when the answer names no
    /// single app outright (no app, several, or only part of a name) and the kept read is older than the
    /// cache age, so an app installed a moment ago is found at the first try.
    @MainActor
    static func resolveLive(_ prompt: String, at now: ContinuousClock.Instant = .now) -> AppResolution {
        guard AppPromptParser.parse(prompt) != nil else { return .notAnAppRequest }
        if fixedApps != nil { return kept.resolve(prompt) }
        if cacheTime == nil || folders.stamp(Array(cacheStamp.keys)) != cacheStamp { readFolders(at: now) }
        var resolution = kept.resolve(prompt)
        if resolution.isUncertain, isStale(at: now) {
            readFolders(at: now)
            resolution = kept.resolve(prompt)
        }
        refreshIfStale(at: now)
        return resolution
    }

    /// Reads the folders again off the main actor when the kept read is older than the cache age or none
    /// was made. Lookups meanwhile answer from the apps already kept.
    @MainActor
    static func refreshIfStale(at now: ContinuousClock.Instant = .now) {
        guard refreshing == nil, isStale(at: now) else { return }
        let folders = self.folders
        let started = generation
        refreshing = Task { @MainActor in
            let scan = await Task.detached(priority: .utility) { folders.scan() }.value
            guard AppCatalog.generation == started else { return }
            AppCatalog.refreshing = nil
            AppCatalog.keep(scan, at: now)
        }
    }

    /// Waits for a refresh started off the main actor.
    @MainActor
    static func refreshed() async {
        await refreshing?.value
    }

    @MainActor
    private static func isStale(at now: ContinuousClock.Instant) -> Bool {
        guard let cacheTime else { return true }
        return now - cacheTime >= cacheTTL
    }

    @MainActor
    private static func readFolders(at now: ContinuousClock.Instant) {
        let started = ContinuousClock.now
        keep(folders.scan(), at: now)
        Timings.catalogScanned(since: started)
    }

    /// Keeps a read unless a later one was kept meanwhile.
    @MainActor
    private static func keep(_ scan: AppFolders.Scan, at time: ContinuousClock.Instant) {
        if let cacheTime, cacheTime > time { return }
        cachedInstalled = scan.apps
        cacheStamp = scan.stamp
        cacheTime = time
    }

    /// The known apps and the regular apps running now. Apps that are only installed are left out, and so is
    /// any app from CoreServices but Finder, which is a known app: CoreServices holds the system's own agents,
    /// such as Dock and Siri, whose names end System Settings panes like "Desktop & Dock".
    @MainActor
    static var knownOrRunning: AppCatalog {
        let running = (fixedApps?.running ?? runningApps()).filter { !($0.url?.path.hasPrefix("/System/Library/CoreServices/") ?? false) }
        return AppCatalog.merged(installed: [], running: running, known: builtInKnown)
    }

    @MainActor
    private static func runningApps() -> [AppEntry] {
        NSWorkspace.shared.runningApplications.compactMap { app in
            guard app.activationPolicy == .regular,
                  let bundle = app.bundleIdentifier,
                  let name = app.localizedName else { return nil }
            return AppEntry(name: name, bundle: bundle, url: app.bundleURL,
                            isInstalled: true, isRunning: true, pid: app.processIdentifier)
        }
    }

    static func merged(installed: [AppEntry], running: [AppEntry], known: [AppEntry] = builtInKnown) -> AppCatalog {
        var byBundle: [String: AppEntry] = [:]
        for item in known {
            byBundle[item.bundle.lowercased()] = item
        }
        for item in installed {
            let key = item.bundle.lowercased()
            let existing = byBundle[key]
            let aliases = Array(Set((existing?.aliases ?? []) + item.aliases)).sorted()
            byBundle[key] = AppEntry(
                name: item.name,
                bundle: item.bundle,
                url: item.url ?? existing?.url,
                aliases: aliases,
                isInstalled: true,
                isRunning: existing?.isRunning ?? false,
                pid: existing?.pid
            )
        }
        for item in running {
            let key = item.bundle.lowercased()
            let existing = byBundle[key]
            let aliases = Array(Set((existing?.aliases ?? []) + item.aliases)).sorted()
            byBundle[key] = AppEntry(
                name: existing?.name ?? item.name,
                bundle: item.bundle,
                url: item.url ?? existing?.url,
                aliases: aliases,
                isInstalled: true,
                isRunning: true,
                pid: item.pid
            )
        }
        let sorted = byBundle.values.sorted {
            if $0.isRunning != $1.isRunning { return $0.isRunning }
            if $0.isInstalled != $1.isInstalled { return $0.isInstalled }
            return $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending
        }
        return AppCatalog(entries: sorted)
    }

    @MainActor
    func resolve(_ prompt: String) -> AppResolution {
        guard let parsed = AppPromptParser.parse(prompt) else { return .notAnAppRequest }
        let resolution = resolve(parsed: parsed)
        // "Show me the weather in Paris" asks to see something, so it asks for an app only when it names one outright.
        if parsed.verb == "show me", resolution.isUncertain { return .notAnAppRequest }
        return resolution
    }

    @MainActor
    private func resolve(parsed: AppPromptParser.Parsed) -> AppResolution {
        let query = parsed.query
        let lowerQuery = query.lowercased()
        let normalizedQuery = Self.normalize(query)

        // 1. Exact bundle identifier match
        let bundleMatches = entries.filter { $0.bundle.caseInsensitiveCompare(query) == .orderedSame }
        if let best = Self.pickSingleOrNil(bundleMatches) {
            return .resolved(AppTarget(entry: best), matchKind: .bundleIdentifier)
        }

        // 2. Exact display name match
        let exactMatches = entries.filter { $0.name.caseInsensitiveCompare(query) == .orderedSame }
        if let best = Self.pickSingleOrNil(exactMatches) {
            return .resolved(AppTarget(entry: best), matchKind: .exactName)
        }
        if exactMatches.count > 1 {
            return .ambiguous(query: query, candidates: exactMatches.map(AppTarget.init(entry:)))
        }

        // 3. Exact normalized name match (e.g. "photobooth" -> "Photo Booth", "text edit" -> "TextEdit")
        let normMatches = entries.filter { Self.normalize($0.name) == normalizedQuery }
        if let best = Self.pickSingleOrNil(normMatches) {
            return .resolved(AppTarget(entry: best), matchKind: .normalizedName)
        }
        if normMatches.count > 1 {
            return .ambiguous(query: query, candidates: normMatches.map(AppTarget.init(entry:)))
        }

        // 4. Exact alias match
        let aliasMatches = entries.filter { entry in
            entry.aliases.contains { alias in
                alias.caseInsensitiveCompare(query) == .orderedSame || Self.normalize(alias) == normalizedQuery
            }
        }
        if let best = Self.pickSingleOrNil(aliasMatches) {
            return .resolved(AppTarget(entry: best), matchKind: .alias)
        }
        if aliasMatches.count > 1 {
            return .ambiguous(query: query, candidates: aliasMatches.map(AppTarget.init(entry:)))
        }

        // 5. Web destination check (e.g. "Can you go to 2048?" or explicit domain) when no exact app matched
        if let web = AppPromptParser.webDestination(for: query, isNavigationVerb: parsed.isNavigationVerb) {
            return .webDestination(web)
        }

        // 6. Strict token-prefix matching on installed or running apps only.
        // Every query token must match a distinct word prefix so "photo booth" never matches "Photos".
        let queryTokens = Self.tokens(lowerQuery)
        if !queryTokens.isEmpty {
            let activePool = entries.filter { $0.isInstalled || $0.isRunning }
            let tokenMatches = activePool.filter { entry in
                Self.matchesAllTokens(queryTokens, candidate: entry.name)
                    || entry.aliases.contains { Self.matchesAllTokens(queryTokens, candidate: $0) }
            }
            if tokenMatches.count == 1, let only = tokenMatches.first {
                return .resolved(AppTarget(entry: only), matchKind: .tokenPrefix)
            }
            if tokenMatches.count > 1 {
                return .ambiguous(query: query, candidates: tokenMatches.map(AppTarget.init(entry:)))
            }
        }

        // 7. Missing host — collect near-miss installed suggestions for a helpful offline error.
        let suggestions = entries
            .filter { ($0.isInstalled || $0.isRunning) && Self.isNearMiss(query: lowerQuery, candidate: $0.name.lowercased()) }
            .prefix(3)
            .map(AppTarget.init(entry:))
        return .missing(query: query, suggestions: Array(suggestions))
    }

    private static func pickSingleOrNil(_ candidates: [AppEntry]) -> AppEntry? {
        guard !candidates.isEmpty else { return nil }
        if candidates.count == 1 { return candidates[0] }
        let installed = candidates.filter { $0.isInstalled || $0.isRunning }
        if installed.count == 1 { return installed[0] }
        return nil
    }

    private static func normalize(_ value: String) -> String {
        value.lowercased().filter { $0.isLetter || $0.isNumber }
    }

    private static func tokens(_ value: String) -> [String] {
        value.lowercased()
            .split { !$0.isLetter && !$0.isNumber }
            .map(String.init)
            .filter { !$0.isEmpty }
    }

    private static func matchesAllTokens(_ queryTokens: [String], candidate: String) -> Bool {
        let candidateTokens = tokens(candidate)
        guard queryTokens.count <= candidateTokens.count else { return false }
        var used = Set<Int>()
        for q in queryTokens {
            guard let index = candidateTokens.enumerated().first(where: { !used.contains($0.offset) && $0.element.hasPrefix(q) })?.offset else {
                return false
            }
            used.insert(index)
        }
        return true
    }

    private static func isNearMiss(query: String, candidate: String) -> Bool {
        let qTokens = tokens(query)
        let cTokens = tokens(candidate)
        guard !qTokens.isEmpty, !cTokens.isEmpty else { return false }
        return qTokens.contains { q in
            q.count >= 3 && cTokens.contains { $0.hasPrefix(q) || q.hasPrefix($0) }
        }
    }

    /// Reads every app bundle in the app folders, and the folders' modification dates before each is listed.
    fileprivate static func scanInstalledApps() -> AppFolders.Scan {
        let fm = FileManager.default
        var stamp: [String: Date] = [:]
        let homeApps = fm.homeDirectoryForCurrentUser.appendingPathComponent("Applications")
        let roots = [
            URL(fileURLWithPath: "/Applications"),
            URL(fileURLWithPath: "/Applications/Utilities"),
            URL(fileURLWithPath: "/System/Applications"),
            URL(fileURLWithPath: "/System/Applications/Utilities"),
            URL(fileURLWithPath: "/System/Library/CoreServices"),
            homeApps
        ]
        var found: [AppEntry] = []
        var seenBundles = Set<String>()

        func inspectBundle(at url: URL) {
            guard url.pathExtension.caseInsensitiveCompare("app") == .orderedSame else { return }
            let plistURL = url.appendingPathComponent("Contents/Info.plist")
            guard let dict = NSDictionary(contentsOf: plistURL),
                  let bundle = dict["CFBundleIdentifier"] as? String, !bundle.isEmpty else { return }
            let key = bundle.lowercased()
            guard !seenBundles.contains(key) else { return }
            let stem = url.deletingPathExtension().lastPathComponent
            let display = (dict["CFBundleDisplayName"] as? String)
                ?? (dict["CFBundleName"] as? String)
                ?? stem
            let name = stem.isEmpty ? display : stem
            var aliases: [String] = []
            if display.caseInsensitiveCompare(name) != .orderedSame && !display.isEmpty {
                aliases.append(display)
            }
            seenBundles.insert(key)
            found.append(AppEntry(name: name, bundle: bundle, url: url, aliases: aliases, isInstalled: true))
        }

        for root in roots {
            stamp[root.path] = AppFolders.modificationDate(root.path)
            guard let items = try? fm.contentsOfDirectory(
                at: root,
                includingPropertiesForKeys: [.isDirectoryKey],
                options: [.skipsHiddenFiles]
            ) else { continue }
            for item in items {
                if item.pathExtension.caseInsensitiveCompare("app") == .orderedSame {
                    inspectBundle(at: item)
                } else if root.path == "/Applications" || root.path == homeApps.path {
                    // Check one subfolder deep for suites like /Applications/Adobe Premiere Pro 2025/
                    let date = AppFolders.modificationDate(item.path)
                    if let subitems = try? fm.contentsOfDirectory(
                        at: item,
                        includingPropertiesForKeys: nil,
                        options: [.skipsHiddenFiles]
                    ) {
                        stamp[item.path] = date
                        for sub in subitems where sub.pathExtension.caseInsensitiveCompare("app") == .orderedSame {
                            inspectBundle(at: sub)
                        }
                    }
                }
            }
        }
        return AppFolders.Scan(apps: found, stamp: stamp)
    }
}

/// The folders apps are installed in. Reading them is the only disk work behind an app request.
struct AppFolders: Sendable {
    struct Scan: Sendable {
        let apps: [AppEntry]
        /// The modification date of every folder read, which changes when an app is added or removed there.
        let stamp: [String: Date]
    }

    /// Reads every installed app.
    var scan: @Sendable () -> Scan
    /// The modification dates of these folders now. A folder that is missing has the earliest date.
    var stamp: @Sendable ([String]) -> [String: Date]

    static let disk = AppFolders(
        scan: { AppCatalog.scanInstalledApps() },
        stamp: { paths in Dictionary(uniqueKeysWithValues: paths.map { ($0, AppFolders.modificationDate($0)) }) }
    )

    static func modificationDate(_ path: String) -> Date {
        let values = try? URL(fileURLWithPath: path).resourceValues(forKeys: [.contentModificationDateKey])
        return values?.contentModificationDate ?? .distantPast
    }
}

@MainActor
final class AppLaunchCoordinator {
    static let shared = AppLaunchCoordinator()

    /// The launch in flight for each app, by lower-cased bundle identifier, when it began, and the repeat requests
    /// that joined it. Plain values only: nothing here holds the task that refers to it.
    private var launches: [String: Task<AppLaunchOutcome, Error>] = [:]
    private var launchStarts: [String: ContinuousClock.Instant] = [:]
    private var joinedEvents: [String: [LaunchEvent]] = [:]

    /// True when no launch is in flight and nothing about an earlier one is kept.
    var isIdle: Bool {
        launches.isEmpty && launchStarts.isEmpty && joinedEvents.isEmpty
    }

    func open(_ target: AppTarget, bounds: CGRect, prompt: String? = nil,
              policy: AppLaunchPolicy = .default, driver: WorkspaceDriver) async throws -> AppLaunchOutcome {
        let key = target.bundle.lowercased()
        // A repeat request joins a launch still within its own time limit. One that was given up on, or whose
        // Launch Services call never came back, stays out of the way, so no open waits on another open's launch.
        if let existing = launches[key], !existing.isCancelled, let started = launchStarts[key],
           ContinuousClock.now - started < policy.timeout + .seconds(2) {
            let repeatEvent = LaunchEvent.repeatRequestObserved(prompt: prompt ?? target.name, whileInFlight: true)
            joinedEvents[key, default: []].append(repeatEvent)
            let outcome = try await existing.value
            return outcome.events.contains(repeatEvent) ? outcome : outcome.adding([repeatEvent])
        }

        // The task gets its own copies of everything it needs, and refers to nothing that refers back to it.
        let launchTarget = target
        let launchBounds = bounds
        let launchPolicy = policy
        let launchDriver = driver
        let task = Task<AppLaunchOutcome, Error> { @MainActor in
            try await AppLaunchCoordinator.performOpen(target: launchTarget, bounds: launchBounds, policy: launchPolicy,
                                                       driver: launchDriver)
        }
        launches[key] = task
        launchStarts[key] = ContinuousClock.now
        joinedEvents[key] = []

        let outcome: AppLaunchOutcome
        do {
            outcome = try await withTaskCancellationHandler {
                try await task.value
            } onCancel: {
                task.cancel()
            }
        } catch {
            _ = endLaunch(key, task)
            throw error
        }
        let joined = endLaunch(key, task)
        return joined.isEmpty ? outcome : outcome.adding(joined)
    }

    /// Forgets the launch for the key when it is still this task's, and returns the repeat requests that joined it.
    private func endLaunch(_ key: String, _ task: Task<AppLaunchOutcome, Error>) -> [LaunchEvent] {
        guard launches[key] == task else { return [] }
        let joined = joinedEvents[key] ?? []
        launches[key] = nil
        launchStarts[key] = nil
        joinedEvents[key] = nil
        return joined
    }

    private static func performOpen(target: AppTarget, bounds: CGRect, policy: AppLaunchPolicy,
                                    driver: WorkspaceDriver) async throws -> AppLaunchOutcome {
        var events: [LaunchEvent] = []
        var observedWrongBundle: String?
        var lastWrongSignature: String?
        var lastContentState: WindowContentState?
        var reusedProcess = false

        func recordWrongApp(name: String, bundle: String?, pid: pid_t, windowTitle: String?) {
            let signature = "\(bundle ?? name)#\(pid)#\(windowTitle ?? "")"
            if signature != lastWrongSignature {
                lastWrongSignature = signature
                observedWrongBundle = bundle ?? name
                events.append(.wrongAppObserved(name: name, bundle: bundle, pid: pid, windowTitle: windowTitle))
            }
        }

        func recordContent(_ state: WindowContentState) {
            if state != lastContentState {
                lastContentState = state
                events.append(.contentStateObserved(state))
            }
        }

        try Task.checkCancellation()

        // Capture initial workspace to preserve any pre-existing wrong-app state (e.g. Photos before Photo Booth).
        let initialState = driver.snapshot(bounds: bounds)
        if let frontBundle = initialState.frontBundle,
           frontBundle.caseInsensitiveCompare(target.bundle) != .orderedSame,
           Self.isConfusable(frontName: initialState.frontName, frontBundle: frontBundle, target: target) {
            let wrongTitle = initialState.primaryWindow(for: initialState.front)?.title
            recordWrongApp(name: initialState.frontName, bundle: frontBundle,
                           pid: initialState.front, windowTitle: wrongTitle)
        }

        // Step 1: Reuse existing process or launch/reopen without spawning a second process.
        var handle: RunningAppHandle
        let existingApps = driver.runningApps(bundle: target.bundle)
        if let existing = existingApps.first(where: \.isActive) ?? existingApps.first {
            var wasHidden = false
            var restoredMinimized = false
            if existing.isHidden {
                wasHidden = driver.unhide(pid: existing.pid)
                let unhideStart = driver.now()
                while driver.now() - unhideStart < policy.unhideWait {
                    try Task.checkCancellation()
                    if !driver.snapshot(bounds: bounds).visibleWindows(for: existing.pid, minimumSize: policy.minimumWindowSize).isEmpty {
                        break
                    }
                    try await driver.sleep(policy.pollInterval)
                }
            }
            var stateAfterUnhide = driver.snapshot(bounds: bounds)
            var hasVisible = !stateAfterUnhide.visibleWindows(for: existing.pid, minimumSize: policy.minimumWindowSize).isEmpty
            if !hasVisible {
                let restored = driver.restoreMinimized(pid: existing.pid)
                restoredMinimized = restored.restored
                if restoredMinimized {
                    stateAfterUnhide = driver.snapshot(bounds: bounds)
                    hasVisible = !stateAfterUnhide.visibleWindows(for: existing.pid, minimumSize: policy.minimumWindowSize).isEmpty
                }
            }
            if hasVisible || restoredMinimized {
                if !existing.isActive {
                    _ = driver.activate(pid: existing.pid)
                }
                reusedProcess = true
                handle = existing
                events.append(.reusedExistingProcess(pid: existing.pid, wasHidden: wasHidden, restoredMinimized: restoredMinimized))
            } else {
                // Inactive running app with no visible window: reopen via LaunchServices without spawning a second process.
                guard let url = driver.applicationURL(bundle: target.bundle, preferredURL: target.url) else {
                    let message = "\(target.name) isn’t installed."
                    events.append(.failed(message))
                    throw UserIssue(message)
                }
                handle = try await driver.openApplication(at: url)
                reusedProcess = handle.pid == existing.pid
                events.append(.launchedOrReopened(bundle: target.bundle, url: url))
            }
        } else {
            guard let url = driver.applicationURL(bundle: target.bundle, preferredURL: target.url) else {
                let message = "\(target.name) isn’t installed."
                events.append(.failed(message))
                throw UserIssue(message)
            }
            handle = try await driver.openApplication(at: url)
            events.append(.launchedOrReopened(bundle: target.bundle, url: url))
        }

        // Step 2: Bounded verification & recovery loop (slow launch, wrong app, missing window, loading preview/tab).
        let start = driver.now()
        var lastActionTime = start
        var recoveryAttempts = 0
        var lastObserved: WindowContentState = .noVisibleWindow

        while true {
            if Task.isCancelled {
                events.append(.cancelled)
                throw CancellationError()
            }

            if let refreshed = driver.runningApps(bundle: target.bundle).first(where: { $0.pid == handle.pid })
                ?? driver.runningApps(bundle: target.bundle).first {
                handle = refreshed
            }

            let state = driver.snapshot(bounds: bounds)
            let content = driver.inspectContent(
                target: target,
                handle: handle,
                workspace: state,
                minimumWindowSize: policy.minimumWindowSize,
                expectedTitle: policy.expectedTitle
            )
            lastObserved = content

            switch content {
            case .usable:
                recordContent(content)
                var recovered = false
                if let wrong = observedWrongBundle {
                    events.append(.recovered(fromBundle: wrong, toBundle: target.bundle, pid: handle.pid))
                    recovered = true
                }
                let finalEvents = events
                return AppLaunchOutcome(
                    target: target,
                    handle: handle,
                    content: content,
                    events: finalEvents,
                    reusedProcess: reusedProcess,
                    recoveredFromWrongApp: recovered
                )

            case let .wrongApp(actualName, actualBundle, actualWindowTitle):
                recordWrongApp(name: actualName, bundle: actualBundle, pid: state.front, windowTitle: actualWindowTitle)
                recordContent(content)
                let now = driver.now()
                if recoveryAttempts < policy.maxRecoveryAttempts && now - lastActionTime >= policy.recoveryCooldown {
                    recoveryAttempts += 1
                    lastActionTime = now
                    if let liveApp = driver.runningApps(bundle: target.bundle).first {
                        if liveApp.isHidden { _ = driver.unhide(pid: liveApp.pid) }
                        _ = driver.activate(pid: liveApp.pid)
                        handle = liveApp
                    } else if let url = driver.applicationURL(bundle: target.bundle, preferredURL: target.url) {
                        handle = try await driver.openApplication(at: url)
                        events.append(.launchedOrReopened(bundle: target.bundle, url: url))
                    }
                }

            case .noVisibleWindow:
                recordContent(content)
                let now = driver.now()
                let elapsed = now - start
                if handle.isFinishedLaunching,
                   elapsed >= policy.emptyWindowReopenDelay,
                   recoveryAttempts < policy.maxRecoveryAttempts,
                   now - lastActionTime >= policy.recoveryCooldown {
                    recoveryAttempts += 1
                    lastActionTime = now
                    let restored = driver.restoreMinimized(pid: handle.pid)
                    if !restored.restored,
                       let url = driver.applicationURL(bundle: target.bundle, preferredURL: target.url) {
                        handle = try await driver.openApplication(at: url)
                        events.append(.launchedOrReopened(bundle: target.bundle, url: url))
                    }
                }

            case .loading:
                recordContent(content)

            case .existingTabMismatch:
                recordContent(content)
                let finalEvents = events
                return AppLaunchOutcome(
                    target: target,
                    handle: handle,
                    content: content,
                    events: finalEvents,
                    reusedProcess: reusedProcess,
                    recoveredFromWrongApp: observedWrongBundle != nil
                )
            }

            let elapsed = driver.now() - start
            if elapsed >= policy.timeout {
                break
            }
            let elapsedMs = Int(elapsed.components.seconds * 1000 + elapsed.components.attoseconds / 1_000_000_000_000_000)
            let visibleCount = state.visibleWindows(for: handle.pid, minimumSize: policy.minimumWindowSize).count
            if events.last.map({ if case .waitingForLaunch = $0 { return false }; return true }) ?? true {
                events.append(.waitingForLaunch(elapsedMs: elapsedMs, finishedLaunching: handle.isFinishedLaunching, windowCount: visibleCount))
            }

            try await driver.sleep(policy.pollInterval)
        }

        let failureMessage: String
        switch lastObserved {
        case let .wrongApp(actualName, _, _):
            failureMessage = "Expected \(target.name), but \(actualName) stayed in front."
        case .noVisibleWindow:
            failureMessage = "\(target.name) is running, but no visible window appeared."
        case let .loading(reason):
            failureMessage = "\(target.name) didn’t finish loading (\(reason))."
        case let .existingTabMismatch(actualTitle, expectedTitle):
            failureMessage = "\(target.name) is open to “\(actualTitle)” instead of “\(expectedTitle)”."
        case .usable:
            failureMessage = "Couldn’t bring \(target.name) to the front."
        }
        events.append(.failed(failureMessage))
        throw UserIssue(failureMessage)
    }

    private static func isConfusable(frontName: String, frontBundle: String, target: AppTarget) -> Bool {
        let a = frontName.lowercased()
        let b = target.name.lowercased()
        if a.contains("photo") && b.contains("photo") { return true }
        let aTokens = Set(a.split { !$0.isLetter && !$0.isNumber }.map(String.init))
        let bTokens = Set(b.split { !$0.isLetter && !$0.isNumber }.map(String.init))
        return aTokens.contains { t in
            t.count >= 4 && bTokens.contains { $0.hasPrefix(t) || t.hasPrefix($0) }
        }
    }
}

@MainActor
struct LiveWorkspaceDriver: WorkspaceDriver {
    private let clock = ContinuousClock()

    func runningApps(bundle: String) -> [RunningAppHandle] {
        NSRunningApplication.runningApplications(withBundleIdentifier: bundle).map { app in
            RunningAppHandle(
                pid: app.processIdentifier,
                bundle: app.bundleIdentifier ?? bundle,
                localizedName: app.localizedName ?? bundle,
                isActive: app.isActive,
                isHidden: app.isHidden,
                isFinishedLaunching: app.isFinishedLaunching
            )
        }
    }

    func unhide(pid: pid_t) -> Bool {
        guard let app = NSRunningApplication(processIdentifier: pid) else { return false }
        return app.unhide()
    }

    func restoreMinimized(pid: pid_t) -> (restored: Bool, accessibilityAvailable: Bool) {
        guard AXIsProcessTrusted() else { return (false, false) }
        let target = AXUIElementCreateApplication(pid)
        AXUIElementSetMessagingTimeout(target, 0.2)
        var value: CFTypeRef?
        guard AXUIElementCopyAttributeValue(target, kAXWindowsAttribute as CFString, &value) == .success,
              let windows = value as? [AXUIElement] else { return (false, true) }
        let attribute = kAXMinimizedAttribute as CFString
        for window in windows {
            AXUIElementSetMessagingTimeout(window, 0.2)
            var minimized: CFTypeRef?
            if AXUIElementCopyAttributeValue(window, attribute, &minimized) == .success,
               minimized as? Bool == true {
                if AXUIElementSetAttributeValue(window, attribute, kCFBooleanFalse) == .success {
                    return (true, true)
                }
            }
        }
        return (false, true)
    }

    func activate(pid: pid_t) -> Bool {
        guard let app = NSRunningApplication(processIdentifier: pid) else { return false }
        return app.activate()
    }

    func applicationURL(bundle: String, preferredURL: URL?) -> URL? {
        if let preferredURL, FileManager.default.fileExists(atPath: preferredURL.path) {
            return preferredURL
        }
        return NSWorkspace.shared.urlForApplication(withBundleIdentifier: bundle)
    }

    func openApplication(at url: URL) async throws -> RunningAppHandle {
        let config = NSWorkspace.OpenConfiguration()
        config.createsNewApplicationInstance = false
        config.activates = true
        let app = try await NSWorkspace.shared.openApplication(at: url, configuration: config)
        return RunningAppHandle(
            pid: app.processIdentifier,
            bundle: app.bundleIdentifier ?? "",
            localizedName: app.localizedName ?? url.deletingPathExtension().lastPathComponent,
            isActive: app.isActive,
            isHidden: app.isHidden,
            isFinishedLaunching: app.isFinishedLaunching
        )
    }

    func snapshot(bounds: CGRect) -> Workspace {
        Workspace(bounds: bounds)
    }

    func inspectContent(target: AppTarget, handle: RunningAppHandle, workspace: Workspace,
                        minimumWindowSize: CGFloat, expectedTitle: String?) -> WindowContentState {
        guard workspace.isFrontmost(bundle: target.bundle) else {
            let wrongTitle = workspace.primaryWindow(for: workspace.front)?.title
            return .wrongApp(
                actualName: workspace.frontName,
                actualBundle: workspace.frontBundle,
                actualWindowTitle: wrongTitle?.isEmpty == true ? nil : wrongTitle
            )
        }
        guard let primary = workspace.visibleWindows(for: handle.pid, minimumSize: minimumWindowSize).first
            ?? workspace.visibleWindows(for: workspace.front, minimumSize: minimumWindowSize).first else {
            return .noVisibleWindow
        }
        guard handle.isFinishedLaunching else {
            return .loading(reason: "launching")
        }

        let axTrusted = AXIsProcessTrusted()
        var menuTitle: String?
        var windowTitle = primary.title

        if axTrusted {
            let appElement = AXUIElementCreateApplication(primary.pid)
            AXUIElementSetMessagingTimeout(appElement, 0.15)
            menuTitle = Self.readMenuTitle(appElement)
            if let axTitle = Self.readFocusedWindowTitle(appElement), !axTitle.isEmpty {
                windowTitle = axTitle
            }
        }

        if let menuTitle, !menuTitle.isEmpty,
           menuTitle.caseInsensitiveCompare(target.name) != .orderedSame,
           Self.menuClearlyMismatches(menuTitle: menuTitle, targetName: target.name) {
            return .wrongApp(actualName: menuTitle, actualBundle: workspace.frontBundle,
                             actualWindowTitle: windowTitle.isEmpty ? nil : windowTitle)
        }

        let lowerTitle = windowTitle.lowercased()
        if lowerTitle.contains("loading") || lowerTitle.contains("connecting") || lowerTitle.contains("please wait") {
            return .loading(reason: windowTitle)
        }

        if let expectedTitle, !expectedTitle.isEmpty {
            if windowTitle.isEmpty {
                return .loading(reason: "waiting for \(expectedTitle)")
            }
            if !lowerTitle.contains(expectedTitle.lowercased()) {
                return .existingTabMismatch(actualTitle: windowTitle, expectedTitle: expectedTitle)
            }
        }

        return .usable(
            window: primary,
            menuTitle: menuTitle,
            accessibilityVerified: axTrusted
        )
    }

    func sleep(_ duration: Duration) async throws {
        try await Task.sleep(for: duration)
    }

    func now() -> ContinuousClock.Instant {
        clock.now
    }

    private static func readMenuTitle(_ appElement: AXUIElement) -> String? {
        var menuBarRef: CFTypeRef?
        guard AXUIElementCopyAttributeValue(appElement, kAXMenuBarAttribute as CFString, &menuBarRef) == .success,
              let menuBarRef, CFGetTypeID(menuBarRef) == AXUIElementGetTypeID() else { return nil }
        let menuBar = menuBarRef as! AXUIElement
        // Every element gets the short timeout: one the app does not answer would otherwise hold the main
        // thread for the system's default of several seconds, on each check while an app is still launching.
        AXUIElementSetMessagingTimeout(menuBar, 0.15)
        var childrenRef: CFTypeRef?
        guard AXUIElementCopyAttributeValue(menuBar, kAXChildrenAttribute as CFString, &childrenRef) == .success,
              let children = childrenRef as? [AXUIElement], children.count > 1 else { return nil }
        AXUIElementSetMessagingTimeout(children[1], 0.15)
        var titleRef: CFTypeRef?
        guard AXUIElementCopyAttributeValue(children[1], kAXTitleAttribute as CFString, &titleRef) == .success else {
            return nil
        }
        return titleRef as? String
    }

    private static func readFocusedWindowTitle(_ appElement: AXUIElement) -> String? {
        var windowRef: CFTypeRef?
        let status = AXUIElementCopyAttributeValue(appElement, kAXFocusedWindowAttribute as CFString, &windowRef)
        if status != .success {
            _ = AXUIElementCopyAttributeValue(appElement, kAXMainWindowAttribute as CFString, &windowRef)
        }
        guard let windowRef, CFGetTypeID(windowRef) == AXUIElementGetTypeID() else { return nil }
        let window = windowRef as! AXUIElement
        AXUIElementSetMessagingTimeout(window, 0.15)
        var titleRef: CFTypeRef?
        guard AXUIElementCopyAttributeValue(window, kAXTitleAttribute as CFString, &titleRef) == .success else {
            return nil
        }
        return titleRef as? String
    }

    private static func menuClearlyMismatches(menuTitle: String, targetName: String) -> Bool {
        let a = menuTitle.lowercased().filter { $0.isLetter || $0.isNumber }
        let b = targetName.lowercased().filter { $0.isLetter || $0.isNumber }
        guard !a.isEmpty, !b.isEmpty else { return false }
        if a == b || a.contains(b) || b.contains(a) { return false }
        return true
    }
}
