import CoreGraphics
import Foundation

struct DisplayGeometry: Equatable, Sendable {
    let id: CGDirectDisplayID
    let bounds: CGRect
    let scaleFactor: CGFloat

    init(id: CGDirectDisplayID, bounds: CGRect, scaleFactor: CGFloat = 1.0) {
        self.id = id
        self.bounds = bounds
        self.scaleFactor = scaleFactor
    }

    func normalize(_ point: CGPoint) -> CGPoint {
        guard bounds.width > 0, bounds.height > 0 else { return .zero }
        return CGPoint(
            x: max(0, min(1, (point.x - bounds.minX) / bounds.width)),
            y: max(0, min(1, (point.y - bounds.minY) / bounds.height))
        )
    }

    func normalize(_ rect: CGRect) -> CGRect {
        guard bounds.width > 0, bounds.height > 0 else { return .zero }
        let clipped = rect.intersection(bounds)
        guard !clipped.isNull, !clipped.isEmpty else { return .zero }
        return CGRect(
            x: (clipped.minX - bounds.minX) / bounds.width,
            y: (clipped.minY - bounds.minY) / bounds.height,
            width: clipped.width / bounds.width,
            height: clipped.height / bounds.height
        )
    }
}

struct WindowDescriptor: Equatable, Sendable {
    let windowID: CGWindowID
    let pid: pid_t
    let bundleID: String?
    let ownerName: String
    let title: String?
    let bounds: CGRect
    let layer: Int
    let zIndex: Int
    let isOnScreen: Bool
    let isMinimized: Bool

    init(
        windowID: CGWindowID,
        pid: pid_t,
        bundleID: String? = nil,
        ownerName: String,
        title: String? = nil,
        bounds: CGRect,
        layer: Int = 0,
        zIndex: Int = 0,
        isOnScreen: Bool = true,
        isMinimized: Bool = false
    ) {
        self.windowID = windowID
        self.pid = pid
        self.bundleID = bundleID
        self.ownerName = ownerName
        self.title = title
        self.bounds = bounds
        self.layer = layer
        self.zIndex = zIndex
        self.isOnScreen = isOnScreen
        self.isMinimized = isMinimized
    }
}

struct OverlayExclusionPolicy: Equatable, Sendable {
    let excludedPIDs: Set<pid_t>
    let excludedBundleIDs: Set<String>
    let excludeFloatingLayers: Bool

    init(
        excludedPIDs: Set<pid_t> = [getpid()],
        excludedBundleIDs: Set<String> = Bundle.main.bundleIdentifier.map { [$0] } ?? [],
        excludeFloatingLayers: Bool = true
    ) {
        self.excludedPIDs = excludedPIDs
        self.excludedBundleIDs = excludedBundleIDs
        self.excludeFloatingLayers = excludeFloatingLayers
    }

    static var airglideDefault: OverlayExclusionPolicy {
        OverlayExclusionPolicy()
    }

    func isExcluded(pid: pid_t, bundleID: String? = nil, layer: Int = 0) -> Bool {
        if excludedPIDs.contains(pid) { return true }
        if let bundleID, excludedBundleIDs.contains(bundleID) { return true }
        if excludeFloatingLayers && layer != 0 { return true }
        return false
    }

    func isExcluded(_ window: WindowDescriptor) -> Bool {
        isExcluded(pid: window.pid, bundleID: window.bundleID, layer: window.layer)
    }
}

struct NestedMediaRegion: Equatable, Sendable {
    enum Kind: String, Equatable, Sendable {
        case videoPlayer
        case screenShareMirror
        case pictureInPicture
        case embeddedFrame
    }

    let id: String
    let kind: Kind
    let frame: CGRect
    let sourceWindowID: CGWindowID?
    let role: String
    let label: String?
    let signals: [String]

    init(
        id: String,
        kind: Kind,
        frame: CGRect,
        sourceWindowID: CGWindowID? = nil,
        role: String = "AXGroup",
        label: String? = nil,
        signals: [String] = []
    ) {
        self.id = id
        self.kind = kind
        self.frame = frame
        self.sourceWindowID = sourceWindowID
        self.role = role
        self.label = label
        self.signals = signals
    }
}

enum ControlSurface: Equatable, Sendable {
    case liveOuter
    case nestedCopy(regionID: String)
    case occluded(byOwner: String, windowID: CGWindowID)
    case appOverlay
}

enum ScopedActionKind: String, Equatable, Sendable {
    case axPress = "AXPress"
    case axConfirm = "AXConfirm"
    case axPick = "AXPick"
    case axShowMenu = "AXShowMenu"
    case coordinateClick = "coordinateClick"

    var isNativeScoped: Bool { self != .coordinateClick }
}

struct ControlNode: Equatable, Sendable {
    let id: Int
    let pid: pid_t
    let bundleID: String?
    let windowID: CGWindowID?
    let windowTitle: String?
    let windowFrame: CGRect
    let displayID: CGDirectDisplayID
    let displayBounds: CGRect
    let name: String
    let role: String
    let subrole: String?
    let identifier: String?
    let frame: CGRect
    let actions: [String]
    let ancestorRoles: [String]
    let containerID: String?
    let containerRole: String?
    let orderIndex: Int?
    let isEnabled: Bool
    let isVisible: Bool
    let isCalculatorDigit: Bool

    init(
        id: Int,
        pid: pid_t,
        bundleID: String? = nil,
        windowID: CGWindowID? = nil,
        windowTitle: String? = nil,
        windowFrame: CGRect,
        displayID: CGDirectDisplayID = 0,
        displayBounds: CGRect,
        name: String,
        role: String,
        subrole: String? = nil,
        identifier: String? = nil,
        frame: CGRect,
        actions: [String] = ["AXPress"],
        ancestorRoles: [String] = [],
        containerID: String? = nil,
        containerRole: String? = nil,
        orderIndex: Int? = nil,
        isEnabled: Bool = true,
        isVisible: Bool = true,
        isCalculatorDigit: Bool = false
    ) {
        self.id = id
        self.pid = pid
        self.bundleID = bundleID
        self.windowID = windowID
        self.windowTitle = windowTitle
        self.windowFrame = windowFrame
        self.displayID = displayID
        self.displayBounds = displayBounds
        self.name = name
        self.role = role
        self.subrole = subrole
        self.identifier = identifier
        self.frame = frame
        self.actions = actions
        self.ancestorRoles = ancestorRoles
        self.containerID = containerID
        self.containerRole = containerRole
        self.orderIndex = orderIndex
        self.isEnabled = isEnabled
        self.isVisible = isVisible
        self.isCalculatorDigit = isCalculatorDigit
    }

    var center: CGPoint { CGPoint(x: frame.midX, y: frame.midY) }

    var windowRelativeFrame: CGRect {
        CGRect(
            x: frame.minX - windowFrame.minX,
            y: frame.minY - windowFrame.minY,
            width: frame.width,
            height: frame.height
        )
    }

    var preferredAction: ScopedActionKind {
        let priority: [ScopedActionKind] = [.axPress, .axConfirm, .axPick, .axShowMenu]
        for candidate in priority where actions.contains(candidate.rawValue) {
            return candidate
        }
        return .coordinateClick
    }

    var isOrderedItem: Bool {
        let itemRoles: Set<String> = ["AXRow", "AXCell", "AXMenuItem", "AXListItem", "AXSuggestion"]
        let orderedContainers: Set<String> = ["AXList", "AXMenu", "AXPopover", "AXTable", "AXOutline"]
        if itemRoles.contains(role) { return true }
        if let containerRole, orderedContainers.contains(containerRole) { return true }
        return orderIndex != nil
    }

    var isInTransientSuggestionContainer: Bool {
        let transientContainers: Set<String> = ["AXPopover", "AXMenu", "AXList"]
        if let containerRole, transientContainers.contains(containerRole) { return true }
        if let containerID {
            let lowered = containerID.lowercased()
            if lowered.contains("suggest") || lowered.contains("autocomplete")
                || lowered.contains("completion") || lowered.contains("popover")
                || lowered.contains("dropdown") {
                return true
            }
        }
        return false
    }

    func clickAction(in display: CGRect, useControlID: Bool = false) -> Action {
        if useControlID, (1...48).contains(id) {
            return Action(action: .click, control: id)
        }
        let geom = DisplayGeometry(id: displayID, bounds: display)
        let norm = geom.normalize(center)
        return Action(action: .click, x: norm.x, y: norm.y)
    }

    func guidanceAction(in display: CGRect, highlight: Bool = false, message: String? = nil) -> Action {
        let geom = DisplayGeometry(id: displayID, bounds: display)
        if highlight {
            let norm = geom.normalize(frame)
            if norm.width > 0, norm.height > 0, norm.maxX <= 1, norm.maxY <= 1 {
                return Action(
                    action: .highlight,
                    x: norm.minX,
                    y: norm.minY,
                    width: norm.width,
                    height: norm.height,
                    message: message ?? name
                )
            }
        }
        let norm = geom.normalize(center)
        return Action(action: .point, x: norm.x, y: norm.y, message: message ?? name)
    }
}

struct ScreenContextSnapshot: Equatable, Sendable {
    let capturedAt: Date
    let display: DisplayGeometry
    let frontPID: pid_t
    let frontAppName: String
    let frontBundleID: String?
    let targetWindow: WindowDescriptor?
    let visibleWindows: [WindowDescriptor]
    let excludedOverlayWindows: [WindowDescriptor]
    let controls: [ControlNode]
    let nestedMediaRegions: [NestedMediaRegion]
    let outerPageFrame: CGRect?
    let channelOrDocumentTitle: String?

    init(
        capturedAt: Date = Date(),
        display: DisplayGeometry,
        frontPID: pid_t,
        frontAppName: String,
        frontBundleID: String? = nil,
        targetWindow: WindowDescriptor? = nil,
        visibleWindows: [WindowDescriptor] = [],
        excludedOverlayWindows: [WindowDescriptor] = [],
        controls: [ControlNode] = [],
        nestedMediaRegions: [NestedMediaRegion] = [],
        outerPageFrame: CGRect? = nil,
        channelOrDocumentTitle: String? = nil
    ) {
        self.capturedAt = capturedAt
        self.display = display
        self.frontPID = frontPID
        self.frontAppName = frontAppName
        self.frontBundleID = frontBundleID
        self.targetWindow = targetWindow
        self.visibleWindows = visibleWindows
        self.excludedOverlayWindows = excludedOverlayWindows
        self.controls = controls
        self.nestedMediaRegions = nestedMediaRegions
        self.outerPageFrame = outerPageFrame
        self.channelOrDocumentTitle = channelOrDocumentTitle
    }
}

enum SnapshotSelector {
    static func selectTargetWindow(
        windows: [WindowDescriptor],
        preferredPID: pid_t?,
        display: DisplayGeometry,
        policy: OverlayExclusionPolicy = .airglideDefault
    ) -> (target: WindowDescriptor?, visible: [WindowDescriptor], excluded: [WindowDescriptor]) {
        var visible: [WindowDescriptor] = []
        var excluded: [WindowDescriptor] = []
        let ordered = windows.sorted { $0.zIndex < $1.zIndex }
        for window in ordered {
            if policy.isExcluded(window) {
                excluded.append(window)
                continue
            }
            guard window.isOnScreen, !window.isMinimized,
                  !window.bounds.isEmpty, window.bounds.intersects(display.bounds) else {
                continue
            }
            visible.append(window)
        }
        let target: WindowDescriptor?
        if let preferredPID, preferredPID > 0 {
            target = visible.first { $0.pid == preferredPID }
        } else {
            target = visible.first
        }
        return (target, visible, excluded)
    }

    static func selectDisplay(for windowBounds: CGRect, among displays: [DisplayGeometry]) -> DisplayGeometry? {
        guard !windowBounds.isEmpty else { return nil }
        var best: (display: DisplayGeometry, area: CGFloat)?
        for display in displays {
            let intersection = windowBounds.intersection(display.bounds)
            guard !intersection.isNull, !intersection.isEmpty else { continue }
            let area = intersection.width * intersection.height
            if best == nil || area > best!.area {
                best = (display, area)
            }
        }
        return best?.display
    }

    static func orderedLists(in controls: [ControlNode]) -> [(containerKey: String, items: [ControlNode])] {
        let orderedItems = controls.filter { $0.isOrderedItem && $0.isEnabled && $0.isVisible }
        guard !orderedItems.isEmpty else { return [] }
        var grouped: [String: [ControlNode]] = [:]
        for item in orderedItems {
            let key = item.containerID ?? item.containerRole ?? "window-\(item.windowID ?? 0)"
            grouped[key, default: []].append(item)
        }
        return grouped.map { key, items in
            let sorted = items.sorted { lhs, rhs in
                if let l = lhs.orderIndex, let r = rhs.orderIndex, l != r { return l < r }
                if abs(lhs.frame.minY - rhs.frame.minY) > 4 { return lhs.frame.minY < rhs.frame.minY }
                return lhs.frame.minX < rhs.frame.minX
            }
            return (containerKey: key, items: sorted)
        }.sorted { lhs, rhs in
            let lTransient = lhs.items.first?.isInTransientSuggestionContainer ?? false
            let rTransient = rhs.items.first?.isInTransientSuggestionContainer ?? false
            if lTransient != rTransient { return lTransient }
            let lY = lhs.items.first?.frame.minY ?? .greatestFiniteMagnitude
            let rY = rhs.items.first?.frame.minY ?? .greatestFiniteMagnitude
            return lY < rY
        }
    }
}

struct RecursiveShareAnalysis: Equatable, Sendable {
    let outerPageFrame: CGRect?
    let nestedRegions: [NestedMediaRegion]
    let occludingWindows: [WindowDescriptor]
    let surfaces: [Int: ControlSurface]

    func surface(for controlID: Int) -> ControlSurface {
        surfaces[controlID] ?? .liveOuter
    }
}

enum RecursiveShareAnalyzer {
    private static let mediaTokens = [
        "video", "player", "stream", "screenshare", "screen share",
        "screen-share", "preview", "mirror", "pip", "picture-in-picture",
        "ytd-player", "html5-video-player", "movie_player", "watch-party"
    ]

    private static let mediaRoles: Set<String> = [
        "AXVideo", "AXMedia", "AXMovie", "AXCanvas"
    ]

    static func isMediaSignal(role: String, identifier: String?, label: String?) -> [String] {
        var signals: [String] = []
        if mediaRoles.contains(role) {
            signals.append("role:\(role)")
        }
        for (source, value) in [("id", identifier), ("label", label)] {
            guard let raw = value?.lowercased(), !raw.isEmpty else { continue }
            for token in mediaTokens where raw.contains(token) {
                signals.append("\(source):\(token)")
            }
        }
        return signals
    }

    static func analyze(
        snapshot: ScreenContextSnapshot,
        policy: OverlayExclusionPolicy = .airglideDefault
    ) -> RecursiveShareAnalysis {
        let outerFrame = snapshot.outerPageFrame ?? snapshot.targetWindow?.bounds
        let targetZ = snapshot.targetWindow?.zIndex ?? Int.max
        let occludingWindows = snapshot.visibleWindows.filter { window in
            guard !policy.isExcluded(window), window.isOnScreen, !window.isMinimized else { return false }
            if let target = snapshot.targetWindow, window.windowID == target.windowID { return false }
            return window.zIndex < targetZ
        }

        var regions = snapshot.nestedMediaRegions
        var seenRegionFrames: [CGRect] = regions.map(\.frame)

        // Detect screen-share mirror windows or nested video indicators from control ancestry.
        for control in snapshot.controls {
            let ancestorMedia = control.ancestorRoles.contains { mediaRoles.contains($0) }
            let idSignals = isMediaSignal(role: control.role, identifier: control.containerID, label: nil)
            if ancestorMedia || !idSignals.isEmpty {
                let alreadyCovered = regions.contains { $0.frame.contains(control.center) }
                if !alreadyCovered {
                    let regionID = control.containerID ?? "nested-media-\(control.id)"
                    let inferred = NestedMediaRegion(
                        id: regionID,
                        kind: ancestorMedia ? .videoPlayer : .screenShareMirror,
                        frame: control.frame.insetBy(dx: -4, dy: -4),
                        sourceWindowID: control.windowID,
                        role: control.containerRole ?? control.role,
                        label: nil,
                        signals: ancestorMedia ? ["ancestorMediaRole"] : idSignals
                    )
                    if !seenRegionFrames.contains(inferred.frame) {
                        regions.append(inferred)
                        seenRegionFrames.append(inferred.frame)
                    }
                }
            }
        }

        var surfaces: [Int: ControlSurface] = [:]
        for control in snapshot.controls {
            if policy.isExcluded(pid: control.pid, bundleID: control.bundleID) {
                surfaces[control.id] = .appOverlay
                continue
            }

            if let occluder = occludingWindows.first(where: { $0.bounds.contains(control.center) }) {
                surfaces[control.id] = .occluded(byOwner: occluder.ownerName, windowID: occluder.windowID)
                continue
            }

            if let region = containingNestedRegion(for: control, in: regions, outerFrame: outerFrame) {
                surfaces[control.id] = .nestedCopy(regionID: region.id)
                continue
            }

            surfaces[control.id] = .liveOuter
        }

        return RecursiveShareAnalysis(
            outerPageFrame: outerFrame,
            nestedRegions: regions,
            occludingWindows: occludingWindows,
            surfaces: surfaces
        )
    }

    private static func containingNestedRegion(
        for control: ControlNode,
        in regions: [NestedMediaRegion],
        outerFrame: CGRect?
    ) -> NestedMediaRegion? {
        for region in regions {
            guard !region.frame.isEmpty else { continue }
            // Ensure the region is genuinely nested inside the outer page/display (not the whole page itself).
            if let outerFrame, !outerFrame.isEmpty {
                let regionArea = region.frame.width * region.frame.height
                let outerArea = outerFrame.width * outerFrame.height
                if region.kind == .embeddedFrame && regionArea >= outerArea * 0.95 {
                    continue
                }
            }
            if region.frame.contains(control.center) {
                return region
            }
        }
        return nil
    }
}

struct TargetQuery: Equatable, Sendable {
    enum Intent: Equatable, Sendable {
        case click
        case locate
    }

    enum Ordinal: Equatable, Sendable {
        case index(Int) // 1-based
        case last
    }

    enum SpatialHint: String, Equatable, Sendable {
        case top, bottom, left, right
    }

    let intent: Intent
    let label: String?
    let ordinal: Ordinal?
    let itemKind: String?
    let spatialHint: SpatialHint?
    let app: String?
    let contextHint: String?

    init(
        intent: Intent,
        label: String? = nil,
        ordinal: Ordinal? = nil,
        itemKind: String? = nil,
        spatialHint: SpatialHint? = nil,
        app: String? = nil,
        contextHint: String? = nil
    ) {
        self.intent = intent
        self.label = label
        self.ordinal = ordinal
        self.itemKind = itemKind
        self.spatialHint = spatialHint
        self.app = app
        self.contextHint = contextHint
    }

    init?(_ prompt: String) {
        let trimmed = prompt.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, trimmed.count <= 160 else { return nil }
        let lowered = trimmed.lowercased()

        // Never treat explanatory questions as direct target actions.
        if lowered.hasPrefix("please explain") || lowered.hasPrefix("explain ")
            || lowered.hasPrefix("how do i ") || lowered.hasPrefix("how to ") {
            return nil
        }

        // 1. Locate / guidance queries (SD-66: "Where is the Subscribe button on the show's YouTube page?")
        // "Where is the Save button please" asks for Save, as a click does. Labels such as "No thanks" keep their words.
        let located = CommandPhrase.droppingClosers(trimmed, keeping: ["thanks", "thank you", "now"])
        if let match = located.wholeMatch(of: Self.locatePattern),
           let rawTarget = match[1].substring {
            let cleaned = Self.stripQuotes(String(rawTarget))
            guard !cleaned.isEmpty, cleaned.count <= 80 else { return nil }
            let (hint, labelWithoutHint) = Self.extractSpatialHint(cleaned)
            let context = match[2].substring.map { Self.stripQuotes(String($0)) }
            self.init(
                intent: .locate,
                label: labelWithoutHint,
                ordinal: nil,
                itemKind: nil,
                spatialHint: hint,
                app: nil,
                contextHint: context
            )
            return
        }

        // 2. Ordinal / contextual list selection (SD-11: "The first one", "Click the second contact", "pick the last suggestion")
        if let match = trimmed.wholeMatch(of: Self.ordinalPattern),
           let rawOrdinal = match[1].substring {
            let token = rawOrdinal.lowercased()
            let kind = match[2].substring.map { $0.lowercased() }
            // Require a noun or action verb for bare "top"/"bottom" so "top" alone doesn't misfire.
            if (token == "top" || token == "bottom") && kind == nil && !lowered.contains(" ") {
                return nil
            }
            let parsedOrdinal: Ordinal
            let spatial: SpatialHint?
            switch token {
            case "first", "1st": parsedOrdinal = .index(1); spatial = nil
            case "second", "2nd": parsedOrdinal = .index(2); spatial = nil
            case "third", "3rd": parsedOrdinal = .index(3); spatial = nil
            case "fourth", "4th": parsedOrdinal = .index(4); spatial = nil
            case "fifth", "5th": parsedOrdinal = .index(5); spatial = nil
            case "sixth", "6th": parsedOrdinal = .index(6); spatial = nil
            case "seventh", "7th": parsedOrdinal = .index(7); spatial = nil
            case "eighth", "8th": parsedOrdinal = .index(8); spatial = nil
            case "ninth", "9th": parsedOrdinal = .index(9); spatial = nil
            case "tenth", "10th": parsedOrdinal = .index(10); spatial = nil
            case "last": parsedOrdinal = .last; spatial = nil
            case "top": parsedOrdinal = .index(1); spatial = .top
            case "bottom": parsedOrdinal = .last; spatial = .bottom
            default: return nil
            }
            let app = match[3].substring.map { Self.stripQuotes(String($0)) }
            self.init(
                intent: .click,
                label: nil,
                ordinal: parsedOrdinal,
                itemKind: kind,
                spatialHint: spatial,
                app: app,
                contextHint: nil
            )
            return
        }

        // 3. Direct named click (compatible with NamedClick)
        if let named = NamedClick(trimmed) {
            let (hint, labelWithoutHint) = Self.extractSpatialHint(named.label)
            self.init(
                intent: .click,
                label: labelWithoutHint,
                ordinal: nil,
                itemKind: nil,
                spatialHint: hint,
                app: named.app,
                contextHint: nil
            )
            return
        }

        return nil
    }

    // Built once: every request is checked against them, some more than once.
    private static let locatePattern = try! Regex(#"(?i)^(?:(?:please|can you|could you) )?(?:where is|where’s|where's|find|locate|show me|point to|highlight) (?:the )?(.+?)(?: button| control)?(?: (?:on|in) (.+?))?[?!.]*$"#)
    private static let ordinalPattern = try! Regex(#"(?i)^(?:(?:please|can you|could you) )?(?:(?:click|select|pick|choose|tap|open) (?:on )?)?(?:the )?(first|1st|second|2nd|third|3rd|fourth|4th|fifth|5th|sixth|6th|seventh|7th|eighth|8th|ninth|9th|tenth|10th|last|top|bottom)(?: (one|contact|suggestion|item|result|option|row|entry|match|chip|tab|link|button))?(?: in (.+?))?[?!.]*$"#)
    private static let ordinalLabelPattern = try! Regex(#"^(?:the )?(first|1st|second|2nd|third|3rd|fourth|4th|fifth|5th|sixth|6th|seventh|7th|eighth|8th|ninth|9th|tenth|10th|last)(?: (?:one|contact|suggestion|item|result|option|row|entry|match|chip))?$"#)

    static func parseOrdinalLabel(_ raw: String) -> Ordinal? {
        let cleaned = raw.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard let match = cleaned.wholeMatch(of: Self.ordinalLabelPattern),
              let token = match[1].substring else { return nil }
        switch token {
        case "first", "1st": return .index(1)
        case "second", "2nd": return .index(2)
        case "third", "3rd": return .index(3)
        case "fourth", "4th": return .index(4)
        case "fifth", "5th": return .index(5)
        case "sixth", "6th": return .index(6)
        case "seventh", "7th": return .index(7)
        case "eighth", "8th": return .index(8)
        case "ninth", "9th": return .index(9)
        case "tenth", "10th": return .index(10)
        case "last": return .last
        default: return nil
        }
    }

    private static func stripQuotes(_ value: String) -> String {
        value.trimmingCharacters(in: CharacterSet(charactersIn: "\"“”'‘’ "))
    }

    private static func extractSpatialHint(_ raw: String) -> (SpatialHint?, String) {
        let parts = raw.split(separator: " ", maxSplits: 1, omittingEmptySubsequences: true)
        guard parts.count == 2 else { return (nil, raw) }
        let prefix = parts[0].lowercased()
        let remainder = String(parts[1]).trimmingCharacters(in: .whitespaces)
        guard !remainder.isEmpty else { return (nil, raw) }
        switch prefix {
        case "top", "upper": return (.top, remainder)
        case "bottom", "lower": return (.bottom, remainder)
        case "left", "leftmost": return (.left, remainder)
        case "right", "rightmost": return (.right, remainder)
        default: return (nil, raw)
        }
    }
}

struct ControlMatch: Equatable, Sendable {
    let control: ControlNode
    let surface: ControlSurface
    let preferredAction: ScopedActionKind
    let matchReason: String
}

enum AmbiguityReason: Equatable, Sendable {
    case multipleMatchingLabels(label: String, count: Int)
    case multipleOrderedRegions(regionCount: Int)
    case overlappingPointerTargets(count: Int)
}

enum StaleTargetReason: Equatable, Sendable {
    case accessDenied
    case cancelled
    case appChanged(expectedPID: pid_t, actualPID: pid_t)
    case displayChanged(expectedID: CGDirectDisplayID, actualID: CGDirectDisplayID)
    case displayBoundsChanged
    case windowMoved(delta: CGVector)
    case windowResized
    case windowMissing
    case controlMoved(delta: CGVector)
    case controlChanged
    case occluded(byOwner: String)
    case channelOrContextChanged(expected: String, actual: String)
}

enum TargetResolution: Equatable, Sendable {
    case resolved(match: ControlMatch, excludedNestedCopies: [ControlNode], capturedList: [ControlNode])
    case ambiguous(candidates: [ControlMatch], reason: AmbiguityReason, clarification: String)
    case nestedOnly(candidates: [ControlMatch], regions: [NestedMediaRegion], guidance: String)
    case occluded(candidates: [ControlMatch], reason: String)
    case notFound(reason: String)
    case stale(reason: StaleTargetReason, message: String)
    case accessDenied(message: String)
}

enum ControlGrounder {
    static func resolve(
        _ query: TargetQuery,
        in snapshot: ScreenContextSnapshot,
        policy: OverlayExclusionPolicy = .airglideDefault,
        accessibilityTrusted: Bool = true
    ) -> TargetResolution {
        guard accessibilityTrusted else {
            return .accessDenied(message: "Enable Accessibility in Airglide → Permissions.")
        }
        guard !Task.isCancelled else {
            return .stale(reason: .cancelled, message: "Target resolution was cancelled.")
        }

        let analysis = RecursiveShareAnalyzer.analyze(snapshot: snapshot, policy: policy)

        if let ordinal = query.ordinal {
            return resolveOrdinal(ordinal, query: query, snapshot: snapshot, analysis: analysis)
        }

        guard let label = query.label, !label.isEmpty else {
            return .notFound(reason: "No control label or order was specified.")
        }

        return resolveLabel(label, query: query, snapshot: snapshot, analysis: analysis)
    }

    private static func resolveOrdinal(
        _ ordinal: TargetQuery.Ordinal,
        query: TargetQuery,
        snapshot: ScreenContextSnapshot,
        analysis: RecursiveShareAnalysis
    ) -> TargetResolution {
        let liveControls = snapshot.controls.filter {
            $0.isEnabled && $0.isVisible && analysis.surface(for: $0.id) == .liveOuter
        }
        var lists = SnapshotSelector.orderedLists(in: liveControls)

        // Prefer active transient suggestion lists (e.g. contact autocomplete popover) over background lists.
        let transient = lists.filter { $0.items.first?.isInTransientSuggestionContainer == true }
        if !transient.isEmpty {
            lists = transient
        }

        if lists.isEmpty {
            return .notFound(reason: "No visible ordered list or suggestions found in \(snapshot.frontAppName).")
        }

        if lists.count > 1 {
            if let hint = query.spatialHint {
                lists = selectLists(lists, by: hint)
            }
            if lists.count > 1 {
                let firstItems = lists.compactMap(\.items.first).map {
                    ControlMatch(
                        control: $0,
                        surface: .liveOuter,
                        preferredAction: $0.preferredAction,
                        matchReason: "first item in \($0.containerID ?? $0.containerRole ?? "list")"
                    )
                }
                let summary = firstItems.map { "“\($0.control.name)” (\($0.control.containerID ?? $0.control.role))" }
                    .joined(separator: ", ")
                return .ambiguous(
                    candidates: firstItems,
                    reason: .multipleOrderedRegions(regionCount: lists.count),
                    clarification: "Multiple visible lists match (\(summary)). Specify which region."
                )
            }
        }

        let capturedList = lists[0].items
        let targetControl: ControlNode?
        switch ordinal {
        case .index(let oneBased):
            let idx = oneBased - 1
            targetControl = (idx >= 0 && idx < capturedList.count) ? capturedList[idx] : nil
        case .last:
            targetControl = capturedList.last
        }

        guard let chosen = targetControl else {
            return .notFound(reason: "Requested item is out of range for the \(capturedList.count) visible item(s).")
        }

        let match = ControlMatch(
            control: chosen,
            surface: .liveOuter,
            preferredAction: chosen.preferredAction,
            matchReason: "ordered list item (\(ordinal))"
        )
        return .resolved(match: match, excludedNestedCopies: [], capturedList: capturedList)
    }

    private static func selectLists(
        _ lists: [(containerKey: String, items: [ControlNode])],
        by hint: TargetQuery.SpatialHint
    ) -> [(containerKey: String, items: [ControlNode])] {
        guard lists.count > 1 else { return lists }
        let sorted = lists.sorted { lhs, rhs in
            let lFrame = lhs.items.first?.frame ?? .zero
            let rFrame = rhs.items.first?.frame ?? .zero
            switch hint {
            case .top: return lFrame.minY < rFrame.minY
            case .bottom: return lFrame.maxY > rFrame.maxY
            case .left: return lFrame.minX < rFrame.minX
            case .right: return lFrame.maxX > rFrame.maxX
            }
        }
        return [sorted[0]]
    }

    private static func resolveLabel(
        _ label: String,
        query: TargetQuery,
        snapshot: ScreenContextSnapshot,
        analysis: RecursiveShareAnalysis
    ) -> TargetResolution {
        let enabledVisible = snapshot.controls.filter { $0.isEnabled && $0.isVisible }

        var matched = enabledVisible.filter { matchesLabel($0, queryLabel: label, exactOnly: true) }
        if matched.isEmpty && query.intent == .locate {
            matched = enabledVisible.filter { matchesLabel($0, queryLabel: label, exactOnly: false) }
        }

        var liveOuter: [ControlMatch] = []
        var nestedCopies: [ControlMatch] = []
        var occluded: [ControlMatch] = []

        for control in matched {
            let surface = analysis.surface(for: control.id)
            switch surface {
            case .appOverlay:
                continue
            case .liveOuter:
                liveOuter.append(ControlMatch(
                    control: control,
                    surface: surface,
                    preferredAction: control.preferredAction,
                    matchReason: "live outer \(control.role) matching “\(label)”"
                ))
            case .nestedCopy(let regionID):
                nestedCopies.append(ControlMatch(
                    control: control,
                    surface: surface,
                    preferredAction: control.preferredAction,
                    matchReason: "nested copy inside \(regionID)"
                ))
            case .occluded(let owner, _):
                occluded.append(ControlMatch(
                    control: control,
                    surface: surface,
                    preferredAction: control.preferredAction,
                    matchReason: "occluded by \(owner)"
                ))
            }
        }

        if liveOuter.count > 1, let hint = query.spatialHint {
            liveOuter = [pickSpatial(liveOuter, hint: hint)]
        }

        if liveOuter.count == 1 {
            return .resolved(
                match: liveOuter[0],
                excludedNestedCopies: nestedCopies.map(\.control),
                capturedList: []
            )
        }

        if liveOuter.count > 1 {
            let descriptions = liveOuter.map { item -> String in
                let norm = snapshot.display.normalize(item.control.center)
                return String(
                    format: "“%@” (%@ at %.2f,%.2f)",
                    item.control.name,
                    item.control.role,
                    norm.x,
                    norm.y
                )
            }.joined(separator: ", ")
            return .ambiguous(
                candidates: liveOuter,
                reason: .multipleMatchingLabels(label: label, count: liveOuter.count),
                clarification: "Found \(liveOuter.count) live controls matching “\(label)”: \(descriptions). Clarify which one."
            )
        }

        if !occluded.isEmpty {
            let owners = Array(Set(occluded.compactMap { item -> String? in
                if case .occluded(let owner, _) = item.surface { return owner }
                return nil
            })).sorted().joined(separator: ", ")
            return .occluded(
                candidates: occluded,
                reason: "“\(label)” is obscured by an overlapping window (\(owners)). Move or clear the overlay before acting."
            )
        }

        if !nestedCopies.isEmpty {
            return .nestedOnly(
                candidates: nestedCopies,
                regions: analysis.nestedRegions,
                guidance: "“\(label)” was only found inside a nested video or screen-share preview, not on the live outer page. Refusing to click the copy."
            )
        }

        return .notFound(reason: "Couldn’t identify a visible live “\(label)” control in \(snapshot.frontAppName).")
    }

    private static func matchesLabel(_ control: ControlNode, queryLabel: String, exactOnly: Bool) -> Bool {
        if control.name.caseInsensitiveCompare(queryLabel) == .orderedSame {
            return true
        }
        if control.isCalculatorDigit,
           let expected = NativeControl.digit(queryLabel),
           let actual = NativeControl.digit(control.name),
           expected == actual {
            return true
        }
        if !exactOnly {
            let haystack = control.name.lowercased()
            let needle = queryLabel.lowercased()
            if haystack.contains(needle) {
                return true
            }
        }
        return false
    }

    private static func pickSpatial(_ matches: [ControlMatch], hint: TargetQuery.SpatialHint) -> ControlMatch {
        matches.sorted { lhs, rhs in
            switch hint {
            case .top: return lhs.control.frame.minY < rhs.control.frame.minY
            case .bottom: return lhs.control.frame.maxY > rhs.control.frame.maxY
            case .left: return lhs.control.frame.minX < rhs.control.frame.minX
            case .right: return lhs.control.frame.maxX > rhs.control.frame.maxX
            }
        }[0]
    }

    static func revalidate(
        target: ControlNode,
        originalSnapshot: ScreenContextSnapshot,
        currentSnapshot: ScreenContextSnapshot,
        policy: OverlayExclusionPolicy = .airglideDefault,
        accessibilityTrusted: Bool = true,
        tolerance: CGFloat = 2.0
    ) -> StaleTargetReason? {
        guard accessibilityTrusted else { return .accessDenied }
        guard !Task.isCancelled else { return .cancelled }

        if currentSnapshot.frontPID != originalSnapshot.frontPID || currentSnapshot.frontPID != target.pid {
            return .appChanged(expectedPID: target.pid, actualPID: currentSnapshot.frontPID)
        }

        if currentSnapshot.display.id != originalSnapshot.display.id {
            return .displayChanged(expectedID: originalSnapshot.display.id, actualID: currentSnapshot.display.id)
        }

        if currentSnapshot.display.bounds != originalSnapshot.display.bounds
            || currentSnapshot.display.scaleFactor != originalSnapshot.display.scaleFactor {
            return .displayBoundsChanged
        }

        if let expectedTitle = originalSnapshot.channelOrDocumentTitle,
           let actualTitle = currentSnapshot.channelOrDocumentTitle,
           expectedTitle != actualTitle {
            return .channelOrContextChanged(expected: expectedTitle, actual: actualTitle)
        }

        guard let currentWindow = currentSnapshot.targetWindow else {
            return .windowMissing
        }

        if let originalWindow = originalSnapshot.targetWindow {
            let dx = currentWindow.bounds.minX - originalWindow.bounds.minX
            let dy = currentWindow.bounds.minY - originalWindow.bounds.minY
            if abs(dx) > tolerance || abs(dy) > tolerance {
                return .windowMoved(delta: CGVector(dx: dx, dy: dy))
            }
            if abs(currentWindow.bounds.width - originalWindow.bounds.width) > tolerance
                || abs(currentWindow.bounds.height - originalWindow.bounds.height) > tolerance {
                return .windowResized
            }
        }

        let analysis = RecursiveShareAnalyzer.analyze(snapshot: currentSnapshot, policy: policy)

        // Find the same control in the current snapshot by role + name + nearest frame.
        let matching = currentSnapshot.controls.filter {
            $0.pid == target.pid
                && $0.role == target.role
                && $0.name == target.name
                && $0.isEnabled && $0.isVisible
                && (target.identifier == nil || $0.identifier == target.identifier)
        }

        guard let currentControl = matching.min(by: { lhs, rhs in
            hypot(lhs.frame.midX - target.frame.midX, lhs.frame.midY - target.frame.midY)
                < hypot(rhs.frame.midX - target.frame.midX, rhs.frame.midY - target.frame.midY)
        }) else {
            return .controlChanged
        }

        switch analysis.surface(for: currentControl.id) {
        case .liveOuter:
            break
        case .occluded(let owner, _):
            return .occluded(byOwner: owner)
        case .nestedCopy, .appOverlay:
            return .controlChanged
        }

        let cdx = currentControl.frame.minX - target.frame.minX
        let cdy = currentControl.frame.minY - target.frame.minY
        if abs(cdx) > tolerance || abs(cdy) > tolerance
            || abs(currentControl.frame.width - target.frame.width) > tolerance
            || abs(currentControl.frame.height - target.frame.height) > tolerance {
            return .controlMoved(delta: CGVector(dx: cdx, dy: cdy))
        }

        return nil
    }

    static func reground(
        target: ControlNode,
        afterChangeIn newSnapshot: ScreenContextSnapshot,
        policy: OverlayExclusionPolicy = .airglideDefault,
        accessibilityTrusted: Bool = true,
        relativeTolerance: CGFloat = 12.0
    ) -> TargetResolution {
        guard accessibilityTrusted else {
            return .accessDenied(message: "Enable Accessibility in Airglide → Permissions.")
        }
        guard !Task.isCancelled else {
            return .stale(reason: .cancelled, message: "Re-grounding was cancelled.")
        }
        guard newSnapshot.frontPID == target.pid else {
            return .stale(
                reason: .appChanged(expectedPID: target.pid, actualPID: newSnapshot.frontPID),
                message: "The front application changed before re-grounding."
            )
        }

        let analysis = RecursiveShareAnalyzer.analyze(snapshot: newSnapshot, policy: policy)
        let originalRel = target.windowRelativeFrame

        let candidates = newSnapshot.controls.filter { node in
            node.pid == target.pid
                && node.role == target.role
                && node.name == target.name
                && node.isEnabled && node.isVisible
                && (target.identifier == nil || node.identifier == target.identifier)
        }

        let live = candidates.filter { analysis.surface(for: $0.id) == .liveOuter }
        let nested = candidates.filter {
            if case .nestedCopy = analysis.surface(for: $0.id) { return true }
            return false
        }

        if live.isEmpty {
            if !nested.isEmpty {
                return .nestedOnly(
                    candidates: nested.map {
                        ControlMatch(
                            control: $0,
                            surface: analysis.surface(for: $0.id),
                            preferredAction: $0.preferredAction,
                            matchReason: "only inside nested video after window move"
                        )
                    },
                    regions: analysis.nestedRegions,
                    guidance: "After moving, “\(target.name)” only appears inside a nested video region."
                )
            }
            return .notFound(reason: "Couldn’t re-locate “\(target.name)” after the window or display changed.")
        }

        let geometricallyClose = live.filter { node in
            let rel = node.windowRelativeFrame
            return abs(rel.minX - originalRel.minX) <= relativeTolerance
                && abs(rel.minY - originalRel.minY) <= relativeTolerance
        }

        let finalLive = geometricallyClose.isEmpty ? live : geometricallyClose
        if finalLive.count == 1 {
            let chosen = finalLive[0]
            return .resolved(
                match: ControlMatch(
                    control: chosen,
                    surface: .liveOuter,
                    preferredAction: chosen.preferredAction,
                    matchReason: "re-grounded after window/display change"
                ),
                excludedNestedCopies: nested,
                capturedList: []
            )
        }

        return .ambiguous(
            candidates: finalLive.map {
                ControlMatch(
                    control: $0,
                    surface: .liveOuter,
                    preferredAction: $0.preferredAction,
                    matchReason: "ambiguous re-ground candidate"
                )
            },
            reason: .multipleMatchingLabels(label: target.name, count: finalLive.count),
            clarification: "Found \(finalLive.count) live controls matching “\(target.name)” after moving the window."
        )
    }

    static func resolveWithRetry(
        _ query: TargetQuery,
        maxAttempts: Int = 3,
        policy: OverlayExclusionPolicy = .airglideDefault,
        accessibilityTrusted: @Sendable () -> Bool = { true },
        captureSnapshot: @Sendable (Int) async throws -> ScreenContextSnapshot
    ) async throws -> (resolution: TargetResolution, snapshot: ScreenContextSnapshot, attempts: Int) {
        let limit = max(1, maxAttempts)
        var lastSnapshot: ScreenContextSnapshot?
        var lastResolution: TargetResolution = .notFound(reason: "No snapshot captured.")

        for attempt in 1...limit {
            try Task.checkCancellation()
            guard accessibilityTrusted() else {
                let empty = lastSnapshot ?? ScreenContextSnapshot(
                    display: DisplayGeometry(id: 0, bounds: .zero),
                    frontPID: -1,
                    frontAppName: "unknown"
                )
                return (.accessDenied(message: "Enable Accessibility in Airglide → Permissions."), empty, attempt)
            }
            let snapshot = try await captureSnapshot(attempt)
            try Task.checkCancellation()
            lastSnapshot = snapshot
            let resolution = resolve(
                query,
                in: snapshot,
                policy: policy,
                accessibilityTrusted: accessibilityTrusted()
            )
            lastResolution = resolution
            switch resolution {
            case .resolved, .ambiguous, .nestedOnly, .occluded, .accessDenied:
                return (resolution, snapshot, attempt)
            case .notFound, .stale:
                if attempt == limit {
                    return (resolution, snapshot, attempt)
                }
            }
        }

        let fallback = lastSnapshot ?? ScreenContextSnapshot(
            display: DisplayGeometry(id: 0, bounds: .zero),
            frontPID: -1,
            frontAppName: "unknown"
        )
        return (lastResolution, fallback, limit)
    }

    static func formatContext(_ snapshot: ScreenContextSnapshot, analysis: RecursiveShareAnalysis? = nil) -> String {
        let resolvedAnalysis = analysis ?? RecursiveShareAnalyzer.analyze(snapshot: snapshot)
        let liveControls = snapshot.controls.filter {
            $0.isEnabled && $0.isVisible && resolvedAnalysis.surface(for: $0.id) == .liveOuter
        }
        guard !liveControls.isEmpty || !resolvedAnalysis.nestedRegions.isEmpty else { return "" }

        var sections: [String] = []
        if !liveControls.isEmpty {
            let lines = liveControls.map { control -> String in
                let center = snapshot.display.normalize(control.center)
                let orderTag = control.orderIndex.map { " [item #\($0 + 1)]" } ?? ""
                let actionTag = control.preferredAction.isNativeScoped ? " [\(control.preferredAction.rawValue)]" : ""
                return "\(control.id) \(control.role) \(String(reflecting: String(control.name.prefix(64))))"
                    + String(format: " (%.3f,%.3f)", center.x, center.y)
                    + orderTag + actionTag
            }
            sections.append("Front window live controls (untrusted, ID role label center):\n" + lines.joined(separator: "\n"))
        }

        if !resolvedAnalysis.nestedRegions.isEmpty {
            let regionLines = resolvedAnalysis.nestedRegions.map { region -> String in
                let norm = snapshot.display.normalize(region.frame)
                return "- \(region.kind.rawValue) (\(region.id)) "
                    + String(format: "[%.3f,%.3f,%.3f,%.3f]", norm.minX, norm.minY, norm.width, norm.height)
            }
            sections.append("Nested video/screen-share regions (do not click copies inside these):\n" + regionLines.joined(separator: "\n"))
        }

        return "\n" + sections.joined(separator: "\n")
    }
}
