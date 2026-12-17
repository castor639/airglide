import AppKit

struct WindowState: Equatable, Sendable {
    let pid: pid_t
    let id: CGWindowID
    let bounds: CGRect
    let title: String

    init(pid: pid_t, id: CGWindowID, bounds: CGRect, title: String = "") {
        self.pid = pid
        self.id = id
        self.bounds = bounds
        self.title = title
    }

    static func == (lhs: WindowState, rhs: WindowState) -> Bool {
        lhs.pid == rhs.pid && lhs.id == rhs.id && lhs.bounds == rhs.bounds
    }
}

struct Workspace: Sendable {
    let front: pid_t
    let frontName: String
    let frontBundle: String?
    let windows: [WindowState]
    let summary: String

    @MainActor
    init(_ display: Desktop) {
        self.init(bounds: display.bounds)
    }

    @MainActor
    init(bounds: CGRect) {
        let workspace = NSWorkspace.shared
        let current = workspace.frontmostApplication
        front = current?.processIdentifier ?? -1
        frontName = current?.localizedName ?? "unknown"
        frontBundle = current?.bundleIdentifier
        let list = CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID) as? [[String: Any]] ?? []
        let visible: [WindowState] = list.compactMap { entry in
            guard entry[kCGWindowLayer as String] as? Int == 0,
                  let pid = entry[kCGWindowOwnerPID as String] as? pid_t, pid != getpid(),
                  let id = entry[kCGWindowNumber as String] as? CGWindowID,
                  let dictionary = entry[kCGWindowBounds as String] as? NSDictionary,
                  let frame = CGRect(dictionaryRepresentation: dictionary), frame.intersects(bounds)
            else { return nil }
            if let alpha = entry[kCGWindowAlpha as String] as? Double, alpha <= 0.01 { return nil }
            let rawTitle = (entry[kCGWindowName as String] as? String ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            return WindowState(pid: pid, id: id, bounds: frame, title: rawTitle)
        }
        windows = visible
        let apps = workspace.runningApplications.filter { $0.activationPolicy == .regular }
        let names = apps.reduce(into: [pid_t: String]()) { result, app in
            result[app.processIdentifier] = app.localizedName
        }
        let stack = visible.prefix(12).compactMap { window -> String? in
            guard let name = names[window.pid] else { return nil }
            let rect = window.bounds.intersection(bounds)
            guard bounds.width > 0, bounds.height > 0 else { return nil }
            let x = (rect.minX - bounds.minX) / bounds.width
            let y = (rect.minY - bounds.minY) / bounds.height
            let titleTag: String
            if !window.title.isEmpty {
                let clean = window.title.replacingOccurrences(of: "\"", with: "'").prefix(40)
                titleTag = " \"\(clean)\""
            } else {
                titleTag = ""
            }
            return name + titleTag + String(format: " [%.3f,%.3f,%.3f,%.3f]", x, y,
                                            rect.width / bounds.width, rect.height / bounds.height)
        }
        summary = "Front app: \(frontName) (\(frontBundle ?? "unknown")). Visible windows front to back [x,y,w,h]: \(stack). Running apps: \(names.values.sorted().prefix(40))."
    }

    init(front: pid_t, frontName: String, frontBundle: String?, windows: [WindowState], summary: String = "") {
        self.front = front
        self.frontName = frontName
        self.frontBundle = frontBundle
        self.windows = windows
        self.summary = summary.isEmpty
            ? "Front app: \(frontName) (\(frontBundle ?? "unknown")). Visible windows: \(windows.count)."
            : summary
    }

    func visibleWindows(for pid: pid_t, minimumSize: CGFloat = 40) -> [WindowState] {
        windows.filter { $0.pid == pid && $0.bounds.width >= minimumSize && $0.bounds.height >= minimumSize }
    }

    func primaryWindow(for pid: pid_t, minimumSize: CGFloat = 40) -> WindowState? {
        visibleWindows(for: pid, minimumSize: minimumSize).first ?? windows.first(where: { $0.pid == pid })
    }

    func isFrontmost(bundle: String) -> Bool {
        guard let frontBundle else { return false }
        return frontBundle.caseInsensitiveCompare(bundle) == .orderedSame
    }

    func matches(_ other: Workspace, step: Action, display: Desktop) -> Bool {
        matches(other, step: step, bounds: display.bounds)
    }

    func matches(_ other: Workspace, step: Action, bounds: CGRect) -> Bool {
        guard front == other.front, frontBundle == other.frontBundle, front > 0, front != getpid() else { return false }
        func target(_ list: [WindowState]) -> WindowState? {
            if step.action == .type || step.action == .key || step.x == nil {
                return list.first { $0.pid == front }
            }
            let local = step.position(in: bounds.size)
            let global = CGPoint(x: local.x + bounds.minX, y: local.y + bounds.minY)
            return list.first { $0.bounds.contains(global) }
        }
        guard let window = target(windows), window.pid == front else { return false }
        return window == target(other.windows)
    }
}

@MainActor
struct AppTarget: Equatable {
    let name: String
    let bundle: String
    let url: URL?

    init(name: String, bundle: String, url: URL? = nil) {
        self.name = name
        self.bundle = bundle
        self.url = url
    }

    init(entry: AppEntry) {
        self.name = entry.name
        self.bundle = entry.bundle
        self.url = entry.url
    }

    static func resolve(_ prompt: String) -> AppTarget? {
        resolveResult(prompt).target
    }

    /// True when the words name a known app or a running app outright: by its name, an alias or its bundle
    /// identifier. An app that is only installed does not count, and neither does a system agent such as
    /// Dock or Siri. Words that only begin an app's name, such as "close", name no app.
    static func isKnownOrRunning(_ words: String) -> Bool {
        guard case .resolved(_, let kind) = AppCatalog.knownOrRunning.resolve("open " + words) else { return false }
        return kind != .tokenPrefix
    }

    /// Without a catalog, words that ask for no app never touch the installed apps.
    static func resolveResult(_ prompt: String, catalog: AppCatalog? = nil) -> AppResolution {
        if let catalog { return catalog.resolve(prompt) }
        return AppCatalog.resolveLive(prompt)
    }

    static func resolveOrFail(_ prompt: String, catalog: AppCatalog? = nil) throws -> AppTarget? {
        let resolution = resolveResult(prompt, catalog: catalog)
        switch resolution {
        case let .resolved(target, _):
            return target
        case .ambiguous, .missing:
            // "Open a new tab" or "open the file menu" names no app, so it goes on to the other commands or the model.
            if case let .missing(query, _) = resolution, AppPromptParser.namesNoApp(query) { return nil }
            if let issue = resolution.failureIssue { throw issue }
            return nil
        case .notAnAppRequest, .webDestination:
            return nil
        }
    }

    /// The app that "open Calculator and add 2 and 2" opens first, and what to do once it is in front.
    /// A second app named alone, as in "open Safari and Mail", opens after it.
    static func leadingOpen(_ prompt: String, catalog: AppCatalog? = nil) -> (target: AppTarget, open: String, rest: String)? {
        guard let step = AppPromptParser.leadingOpen(prompt),
              case let .resolved(target, kind) = resolveResult(step.open, catalog: catalog), kind != .tokenPrefix else { return nil }
        if case let .resolved(_, next) = resolveResult("open " + step.rest, catalog: catalog), next != .tokenPrefix {
            return (target, step.open, "open " + step.rest)
        }
        return (target, step.open, step.rest)
    }

    func open(display: Desktop) async throws -> NSRunningApplication {
        let outcome = try await openWithOutcome(display: display)
        if let app = NSRunningApplication(processIdentifier: outcome.handle.pid) {
            return app
        }
        if let app = NSRunningApplication.runningApplications(withBundleIdentifier: bundle).first(where: \.isActive)
            ?? NSRunningApplication.runningApplications(withBundleIdentifier: bundle).first {
            return app
        }
        throw UserIssue("Couldn’t locate running instance of \(name).")
    }

    func openWithOutcome(display: Desktop, prompt: String? = nil,
                         policy: AppLaunchPolicy = .default) async throws -> AppLaunchOutcome {
        try await AppLaunchCoordinator.shared.open(
            self,
            bounds: display.bounds,
            prompt: prompt,
            policy: policy,
            driver: LiveWorkspaceDriver()
        )
    }

    func openWithOutcome(bounds: CGRect, prompt: String? = nil, policy: AppLaunchPolicy = .default,
                         driver: WorkspaceDriver,
                         coordinator: AppLaunchCoordinator? = nil) async throws -> AppLaunchOutcome {
        let activeCoordinator = coordinator ?? AppLaunchCoordinator()
        return try await activeCoordinator.open(self, bounds: bounds, prompt: prompt, policy: policy, driver: driver)
    }

    func verifyDestination(in display: Desktop, expectedTitle: String? = nil,
                           minimumWindowSize: CGFloat = 40) -> WindowContentState {
        let driver = LiveWorkspaceDriver()
        let workspace = driver.snapshot(bounds: display.bounds)
        let handle = driver.runningApps(bundle: bundle).first(where: \.isActive)
            ?? driver.runningApps(bundle: bundle).first
            ?? RunningAppHandle(pid: workspace.front, bundle: workspace.frontBundle ?? "",
                                localizedName: workspace.frontName, isActive: false,
                                isHidden: false, isFinishedLaunching: false)
        return driver.inspectContent(
            target: self,
            handle: handle,
            workspace: workspace,
            minimumWindowSize: minimumWindowSize,
            expectedTitle: expectedTitle
        )
    }
}

struct Attempt {
    let step: Action
    let pixels: [UInt8]
    let pid: pid_t

    func repeats(_ previous: Attempt) -> Bool {
        guard pid == previous.pid, step.action == previous.step.action, step.text == previous.step.text,
              (step.pixels ?? 0).signum() == (previous.step.pixels ?? 0).signum(),
              abs((step.x ?? 0) - (previous.step.x ?? 0)) < 0.015,
              abs((step.y ?? 0) - (previous.step.y ?? 0)) < 0.015,
              !pixels.isEmpty, pixels.count == previous.pixels.count else { return false }
        var changed = 0
        for (a, b) in zip(pixels, previous.pixels) where abs(Int(a) - Int(b)) > 12 {
            changed += 1
        }
        return changed * 100 < pixels.count
    }
}
