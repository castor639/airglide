import AppKit
import ApplicationServices

struct NamedClick {
    let label: String
    let app: String?

    /// Built once: every request is checked against it several times.
    private static let pattern = try! Regex(
        #"(?i)^(?:(?:please|can you|could you) )?click (?:on )?(?:the )?(.+?)(?: button)?(?: in (.+?))?[.!?]*$"#)

    init?(_ given: String) {
        // "Click Save please" clicks Save. "Thanks" and "now" stay, since they end labels such as "No thanks" and "Buy Now".
        let prompt = CommandPhrase.droppingClosers(given, keeping: ["thanks", "thank you", "now"])
        guard let match = prompt.wholeMatch(of: Self.pattern),
              let raw = match[1].substring, raw.count <= 80,
              !raw.lowercased().contains(" and ") else { return nil }
        label = raw.trimmingCharacters(in: CharacterSet(charactersIn: "\"“” "))
        app = match[2].substring.map(String.init)
        if label.isEmpty { return nil }
    }
}

/// Speech recognizers write the "in" before an app's name as "and": "Click 7 and Calculator",
/// "Point to File and Notes". In a click or point request, the words after the last "and" are read as
/// "in <app>" only when they name an app outright, so "click Save and close" still asks for two things
/// and is no single click.
enum SpokenControlRequest {
    /// Reads the request against the known apps and the apps running now.
    @MainActor
    static func reading(_ prompt: String) -> String {
        reading(prompt, isApp: { AppTarget.isKnownOrRunning($0) })
    }

    static func reading(_ prompt: String, isApp: (String) -> Bool) -> String {
        guard let conjunction = prompt.range(of: " and ", options: [.caseInsensitive, .backwards]) else { return prompt }
        let candidate = prompt.replacingCharacters(in: conjunction, with: " in ")
        // "Show me Notes" opens an app, so a request read as one stays as it was said.
        guard AppPromptParser.parse(candidate) == nil else { return prompt }
        guard let app = NamedClick(candidate)?.app ?? pointedApp(candidate), isApp(app) else { return prompt }
        return candidate
    }

    /// The app a "point to" request names after "in". Other questions about where something is, such as
    /// "find Pages and Numbers", keep their "and".
    private static func pointedApp(_ request: String) -> String? {
        guard request.range(of: #"(?i)^(?:(?:please|can you|could you) )?point to "#, options: .regularExpression) != nil,
              let query = TargetQuery(request), query.intent == .locate else { return nil }
        return query.contextHint
    }
}

// Immutable snapshot. The scanner hands off the AX references only after traversal ends.
struct NativeControl: @unchecked Sendable {
    let element: AXUIElement
    let name: String
    let role: String
    let frame: CGRect  // Global, top-left-origin AX / CGDisplayBounds coordinates.
    let windowFrame: CGRect
    let displayID: CGDirectDisplayID
    let preferredAction: ScopedActionKind
    let surface: ControlSurface
    let subrole: String?
    let identifier: String?
    let ancestorRoles: [String]
    let containerID: String?
    let containerRole: String?
    let orderIndex: Int?
    private let window: AXUIElement
    private let display: CGRect
    private let calculator: Bool

    private struct DiscoveryResult {
        let controls: [NativeControl]
        let nestedRegions: [NestedMediaRegion]
        let windowFrame: CGRect
        let windowTitle: String?
        let outerPageFrame: CGRect?
    }

    private struct QueueEntry {
        let element: AXUIElement
        let ancestorRoles: [String]
        let containerID: String?
        let containerRole: String?
        let orderIndex: Int?
        let nestedRegionID: String?
    }

    // Calculator uses English digit identifiers even when its visible label is numeric.
    static func digit(_ label: String) -> String? {
        let names = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine"]
        if let index = names.firstIndex(of: label.lowercased()) { return String(index) }
        guard label.count == 1, let digit = label.first?.wholeNumberValue else { return nil }
        return String(digit)
    }

    static func scan(pid: pid_t, display: CGRect, label: String? = nil) async -> [NativeControl] {
        guard pid > 0, !OverlayExclusionPolicy.airglideDefault.isExcluded(pid: pid),
              !display.isEmpty, !Task.isCancelled,
              await isFront(pid) else { return [] }
        let calculator = NSRunningApplication(processIdentifier: pid)?.bundleIdentifier == "com.apple.calculator"
        let displayID = resolveDisplayID(for: display)
        let ordinalQuery = label.flatMap { TargetQuery.parseOrdinalLabel($0) }
        let scanStarted = ContinuousClock.now
        let search = Task.detached(priority: .userInitiated) {
            discoverFull(
                pid: pid,
                displayID: displayID,
                display: display,
                label: ordinalQuery == nil ? label : nil,
                calculator: calculator
            )
        }
        let outcome = await withTaskCancellationHandler {
            await search.value
        } onCancel: {
            search.cancel()
        }
        Timings.scanned(outcome.controls.count, since: scanStarted)
        guard !Task.isCancelled, await isFront(pid) else { return [] }

        if let ordinalQuery {
            let liveControls = outcome.controls.filter { $0.surface == .liveOuter }
            let nodes = liveControls.enumerated().map { idx, control in
                control.toControlNode(id: idx + 1, pid: pid)
            }
            let lists = SnapshotSelector.orderedLists(in: nodes)
            let transient = lists.filter { $0.items.first?.isInTransientSuggestionContainer == true }
            let activeLists = transient.isEmpty ? lists : transient
            guard activeLists.count == 1, let items = activeLists.first?.items else { return [] }
            let chosen: ControlNode?
            switch ordinalQuery {
            case .index(let oneBased):
                let idx = oneBased - 1
                chosen = (idx >= 0 && idx < items.count) ? items[idx] : nil
            case .last:
                chosen = items.last
            }
            guard let chosen, chosen.id >= 1, chosen.id <= liveControls.count else { return [] }
            return [liveControls[chosen.id - 1]]
        }

        if label != nil {
            let liveOuter = outcome.controls.filter { $0.surface == .liveOuter }
            return liveOuter
        }

        return outcome.controls.filter { $0.surface == .liveOuter }
    }

    /// Captures a grounded `ScreenContextSnapshot` alongside live `NativeControl` handles for lead wiring.
    @MainActor
    static func captureSnapshot(
        display: Desktop,
        pid: pid_t? = nil,
        policy: OverlayExclusionPolicy = .airglideDefault
    ) async -> (snapshot: ScreenContextSnapshot, controls: [NativeControl]) {
        let workspace = NSWorkspace.shared
        let frontApp = workspace.frontmostApplication
        let targetPID = pid ?? frontApp?.processIdentifier ?? -1
        let targetApp = targetPID > 0 ? NSRunningApplication(processIdentifier: targetPID) : frontApp
        let appName = targetApp?.localizedName ?? "unknown"
        let bundleID = targetApp?.bundleIdentifier
        let scale = NSScreen.screens.first(where: {
            ($0.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? CGDirectDisplayID) == display.id
        })?.backingScaleFactor ?? 1.0
        let geometry = DisplayGeometry(id: display.id, bounds: display.bounds, scaleFactor: scale)

        let rawWindows = currentWindowDescriptors(policy: policy)
        let selection = SnapshotSelector.selectTargetWindow(
            windows: rawWindows,
            preferredPID: targetPID > 0 ? targetPID : nil,
            display: geometry,
            policy: policy
        )

        guard targetPID > 0, !policy.isExcluded(pid: targetPID, bundleID: bundleID),
              !display.bounds.isEmpty, !Task.isCancelled, AXIsProcessTrusted() else {
            let empty = ScreenContextSnapshot(
                display: geometry,
                frontPID: targetPID,
                frontAppName: appName,
                frontBundleID: bundleID,
                targetWindow: selection.target,
                visibleWindows: selection.visible,
                excludedOverlayWindows: selection.excluded
            )
            return (empty, [])
        }

        let calculator = bundleID == "com.apple.calculator"
        let search = Task.detached(priority: .userInitiated) {
            discoverFull(
                pid: targetPID,
                displayID: display.id,
                display: display.bounds,
                label: nil,
                calculator: calculator
            )
        }
        let outcome = await withTaskCancellationHandler {
            await search.value
        } onCancel: {
            search.cancel()
        }

        let nodes = outcome.controls.enumerated().map { idx, control in
            control.toControlNode(
                id: idx + 1,
                pid: targetPID,
                bundleID: bundleID,
                windowID: selection.target?.windowID,
                windowTitle: outcome.windowTitle ?? selection.target?.title
            )
        }

        let snapshot = ScreenContextSnapshot(
            display: geometry,
            frontPID: targetPID,
            frontAppName: appName,
            frontBundleID: bundleID,
            targetWindow: selection.target,
            visibleWindows: selection.visible,
            excludedOverlayWindows: selection.excluded,
            controls: nodes,
            nestedMediaRegions: outcome.nestedRegions,
            outerPageFrame: outcome.outerPageFrame ?? selection.target?.bounds,
            channelOrDocumentTitle: outcome.windowTitle ?? selection.target?.title
        )
        return (snapshot, outcome.controls)
    }

    /// Resolves a natural-language target query (named click, ordinal SD-11, or locate SD-66) on the live desktop.
    @MainActor
    static func resolve(
        _ prompt: String,
        display: Desktop,
        pid: pid_t? = nil,
        policy: OverlayExclusionPolicy = .airglideDefault
    ) async -> (resolution: TargetResolution, snapshot: ScreenContextSnapshot, control: NativeControl?) {
        let capture = await captureSnapshot(display: display, pid: pid, policy: policy)
        guard let query = TargetQuery(prompt) else {
            return (.notFound(reason: "Not a direct control reference."), capture.snapshot, nil)
        }
        let resolution = ControlGrounder.resolve(
            query,
            in: capture.snapshot,
            policy: policy,
            accessibilityTrusted: AXIsProcessTrusted()
        )
        if case .resolved(let match, _, _) = resolution,
           match.control.id >= 1, match.control.id <= capture.controls.count {
            return (resolution, capture.snapshot, capture.controls[match.control.id - 1])
        }
        return (resolution, capture.snapshot, nil)
    }

    func toControlNode(
        id: Int,
        pid: pid_t,
        bundleID: String? = nil,
        windowID: CGWindowID? = nil,
        windowTitle: String? = nil
    ) -> ControlNode {
        ControlNode(
            id: id,
            pid: pid,
            bundleID: bundleID,
            windowID: windowID,
            windowTitle: windowTitle,
            windowFrame: windowFrame,
            displayID: displayID,
            displayBounds: display,
            name: name,
            role: role,
            subrole: subrole,
            identifier: identifier,
            frame: frame,
            actions: preferredAction.isNativeScoped ? [preferredAction.rawValue] : [],
            ancestorRoles: ancestorRoles,
            containerID: containerID,
            containerRole: containerRole,
            orderIndex: orderIndex,
            isEnabled: true,
            isVisible: true,
            isCalculatorDigit: calculator && role == kAXButtonRole
        )
    }

    @MainActor
    private static func isFront(_ pid: pid_t) -> Bool {
        NSWorkspace.shared.frontmostApplication?.processIdentifier == pid
    }

    @MainActor
    func revalidate(
        pid: pid_t,
        currentDisplayID: CGDirectDisplayID? = nil,
        currentDisplayBounds: CGRect? = nil,
        tolerance: CGFloat = 2.0
    ) -> StaleTargetReason? {
        guard !Task.isCancelled else { return .cancelled }
        guard AXIsProcessTrusted() else { return .accessDenied }
        guard Self.isFront(pid), pid != getpid() else {
            let actual = NSWorkspace.shared.frontmostApplication?.processIdentifier ?? -1
            return .appChanged(expectedPID: pid, actualPID: actual)
        }
        if let currentDisplayID, displayID != 0, currentDisplayID != displayID {
            return .displayChanged(expectedID: displayID, actualID: currentDisplayID)
        }
        let liveBounds = currentDisplayBounds ?? (displayID != 0 ? CGDisplayBounds(displayID) : display)
        if liveBounds != display {
            return .displayBoundsChanged
        }
        guard Self.belongs(element, to: pid),
              let focused = Self.focusedWindow(pid), CFEqual(focused, window) else {
            return .windowMissing
        }
        if let currentWindowFrame = Self.elementBounds(focused), !windowFrame.isEmpty {
            let dx = currentWindowFrame.minX - windowFrame.minX
            let dy = currentWindowFrame.minY - windowFrame.minY
            if abs(dx) > tolerance || abs(dy) > tolerance {
                return .windowMoved(delta: CGVector(dx: dx, dy: dy))
            }
            if abs(currentWindowFrame.width - windowFrame.width) > tolerance
                || abs(currentWindowFrame.height - windowFrame.height) > tolerance {
                return .windowResized
            }
        }
        guard let currentRole = Self.visibleRole(element), currentRole == role,
              let current = Self.control(
                  element,
                  role: currentRole,
                  window: window,
                  windowFrame: windowFrame,
                  displayID: displayID,
                  display: display,
                  calculator: calculator,
                  ancestorRoles: ancestorRoles,
                  containerID: containerID,
                  containerRole: containerRole,
                  orderIndex: orderIndex,
                  nestedRegionID: nil
              ),
              current.name == name else {
            return .controlChanged
        }
        let cdx = current.frame.minX - frame.minX
        let cdy = current.frame.minY - frame.minY
        if abs(cdx) > tolerance || abs(cdy) > tolerance
            || abs(current.frame.width - frame.width) > tolerance
            || abs(current.frame.height - frame.height) > tolerance {
            return .controlMoved(delta: CGVector(dx: cdx, dy: cdy))
        }
        return nil
    }

    @MainActor
    func press(pid: pid_t) throws {
        if case .nestedCopy = surface {
            throw UserIssue("Refused to click a control inside a nested video or screen-share preview.")
        }
        if case .appOverlay = surface {
            throw UserIssue("Refused to click an Airglide overlay control.")
        }
        if let stale = revalidate(pid: pid) {
            switch stale {
            case .accessDenied:
                throw UserIssue("Enable Accessibility in Airglide → Permissions.")
            case .cancelled:
                throw CancellationError()
            case .displayChanged, .displayBoundsChanged:
                throw UserIssue("The display changed before the action ran. Please try again.")
            case .windowMoved, .windowResized:
                throw UserIssue("The target window moved or resized. Please try again.")
            default:
                throw UserIssue("The control or focused window changed. Please try again.")
            }
        }
        guard let finalWindow = Self.focusedWindow(pid), CFEqual(finalWindow, window),
              Self.isFront(pid), !Task.isCancelled else {
            throw UserIssue("The control or focused window changed. Please try again.")
        }
        let axAction = preferredAction.isNativeScoped ? preferredAction.rawValue : kAXPressAction
        Timings.acted(.input)
        guard AXUIElementPerformAction(element, axAction as CFString) == .success else {
            throw UserIssue("Couldn’t confirm the control was pressed. Check the app before retrying.")
        }
    }

    private static func discoverFull(
        pid: pid_t,
        displayID: CGDirectDisplayID,
        display: CGRect,
        label: String?,
        calculator: Bool
    ) -> DiscoveryResult {
        let deadline = ContinuousClock.now + .milliseconds(700)
        guard !Task.isCancelled, AXIsProcessTrusted(), let window = focusedWindow(pid) else {
            return DiscoveryResult(controls: [], nestedRegions: [], windowFrame: .zero, windowTitle: nil, outerPageFrame: nil)
        }
        let windowFrame = elementBounds(window) ?? .zero
        let windowTitle = attributes(window, [kAXTitleAttribute])?[0] as? String
        var outerPageFrame: CGRect?
        var nestedRegions: [NestedMediaRegion] = []

        var queue: [QueueEntry] = [
            QueueEntry(
                element: window,
                ancestorRoles: [],
                containerID: nil,
                containerRole: nil,
                orderIndex: nil,
                nestedRegionID: nil
            )
        ]
        var index = 0
        var results: [NativeControl] = []

        while index < queue.count, results.count < 48, ContinuousClock.now < deadline {
            guard !Task.isCancelled else {
                return DiscoveryResult(controls: [], nestedRegions: [], windowFrame: windowFrame, windowTitle: windowTitle, outerPageFrame: outerPageFrame)
            }
            let entry = queue[index]
            index += 1
            let node = entry.element
            guard belongs(node, to: pid), let role = visibleRole(node) else { continue }

            let meta = attributes(node, [kAXIdentifierAttribute, kAXTitleAttribute, kAXDescriptionAttribute,
                                         kAXPositionAttribute, kAXSizeAttribute])
            let nodeID = meta?[0] as? String
            let nodeTitle = meta?[1] as? String
            let nodeDesc = meta?[2] as? String
            let nodeFrame = meta.flatMap { bounds(position: $0[3], size: $0[4]) }

            if role == "AXWebArea", outerPageFrame == nil, let nodeFrame, !nodeFrame.isEmpty {
                outerPageFrame = nodeFrame
            }

            var activeNestedRegionID = entry.nestedRegionID
            if activeNestedRegionID == nil, let nodeFrame, !nodeFrame.isEmpty {
                let signals = RecursiveShareAnalyzer.isMediaSignal(
                    role: role,
                    identifier: nodeID,
                    label: nodeTitle ?? nodeDesc
                )
                let isNestedWebArea = role == "AXWebArea" && entry.ancestorRoles.contains("AXWebArea")
                if !signals.isEmpty || isNestedWebArea {
                    let regionID = nodeID ?? "nested-\(nestedRegions.count + 1)"
                    let kind: NestedMediaRegion.Kind = isNestedWebArea
                        ? .embeddedFrame
                        : (signals.contains(where: { $0.contains("pip") }) ? .pictureInPicture : .videoPlayer)
                    nestedRegions.append(NestedMediaRegion(
                        id: regionID,
                        kind: kind,
                        frame: nodeFrame,
                        sourceWindowID: nil,
                        role: role,
                        label: nodeTitle ?? nodeDesc,
                        signals: isNestedWebArea ? ["nestedAXWebArea"] : signals
                    ))
                    activeNestedRegionID = regionID
                }
            }

            if let match = control(
                node,
                role: role,
                window: window,
                windowFrame: windowFrame,
                displayID: displayID,
                display: display,
                calculator: calculator,
                ancestorRoles: entry.ancestorRoles,
                containerID: entry.containerID,
                containerRole: entry.containerRole,
                orderIndex: entry.orderIndex,
                nestedRegionID: activeNestedRegionID,
                label: label
            ) {
                results.append(match)
                if label != nil {
                    let liveCount = results.filter { $0.surface == .liveOuter }.count
                    if liveCount > 1 {
                        return DiscoveryResult(
                            controls: results,
                            nestedRegions: nestedRegions,
                            windowFrame: windowFrame,
                            windowTitle: windowTitle,
                            outerPageFrame: outerPageFrame
                        )
                    }
                }
            }

            let limit = min(64, 320 - queue.count)
            guard limit > 0, ContinuousClock.now < deadline, !Task.isCancelled else { continue }

            let isOrderedContainer = orderedContainerRoles.contains(role)
            let nextContainerID = isOrderedContainer ? (nodeID ?? nodeTitle ?? "\(role)-\(index)") : entry.containerID
            let nextContainerRole = isOrderedContainer ? role : entry.containerRole
            let nextAncestors = entry.ancestorRoles.count < 10 ? entry.ancestorRoles + [role] : entry.ancestorRoles

            var children: CFArray?
            for key in [kAXVisibleChildrenAttribute, kAXChildrenAttribute] {
                let status = AXUIElementCopyAttributeValues(node, key as CFString, 0, limit, &children)
                if status == .success {
                    if let values = children as? [AnyObject] {
                        if label != nil && values.count == limit {
                            var total = 0
                            guard AXUIElementGetAttributeValueCount(node, key as CFString, &total) == .success,
                                  total <= limit else {
                                return DiscoveryResult(
                                    controls: [],
                                    nestedRegions: nestedRegions,
                                    windowFrame: windowFrame,
                                    windowTitle: windowTitle,
                                    outerPageFrame: outerPageFrame
                                )
                            }
                        }
                        let elements = values.prefix(limit).compactMap(asElement)
                        for (childIdx, child) in elements.enumerated() {
                            queue.append(QueueEntry(
                                element: child,
                                ancestorRoles: nextAncestors,
                                containerID: nextContainerID,
                                containerRole: nextContainerRole,
                                orderIndex: isOrderedContainer ? childIdx : entry.orderIndex,
                                nestedRegionID: activeNestedRegionID
                            ))
                        }
                    }
                    break
                }
                // SwiftUI groups (including Calculator’s keypad) can reject index 0
                // for AXVisibleChildren while exposing a populated AXChildren array.
                if ![.attributeUnsupported, .noValue, .illegalArgument].contains(status) { break }
            }
        }
        if label != nil && (index < queue.count || queue.count >= 320) {
            return DiscoveryResult(controls: [], nestedRegions: nestedRegions, windowFrame: windowFrame, windowTitle: windowTitle, outerPageFrame: outerPageFrame)
        }
        guard !Task.isCancelled, let current = focusedWindow(pid), CFEqual(current, window) else {
            return DiscoveryResult(controls: [], nestedRegions: nestedRegions, windowFrame: windowFrame, windowTitle: windowTitle, outerPageFrame: outerPageFrame)
        }
        return DiscoveryResult(
            controls: results,
            nestedRegions: nestedRegions,
            windowFrame: windowFrame,
            windowTitle: windowTitle,
            outerPageFrame: outerPageFrame
        )
    }

    static func focusedWindow(_ pid: pid_t) -> AXUIElement? {
        let app = AXUIElementCreateApplication(pid)
        guard let state = attributes(app, [kAXFrontmostAttribute, kAXFocusedWindowAttribute]),
              state[0] as? Bool == true, let window = asElement(state[1]),
              belongs(window, to: pid),
              let flags = attributes(window, [kAXMinimizedAttribute, "AXHidden"]),
              flags[0] as? Bool != true, flags[1] as? Bool != true else { return nil }
        return window
    }

    // Never request field contents, selected text, or the value of a control.
    private static func visibleRole(_ node: AXUIElement) -> String? {
        guard let info = attributes(node, [kAXRoleAttribute, kAXSubroleAttribute, "AXHidden", "AXVisible"]),
              let role = info[0] as? String, info[1] as? String != kAXSecureTextFieldSubrole,
              info[2] as? Bool != true, info[3] as? Bool != false,
              ![kAXTextFieldRole, kAXTextAreaRole, kAXComboBoxRole].contains(role) else { return nil }
        return role
    }

    private static let roles: Set<String> = [
        kAXButtonRole, kAXCheckBoxRole, kAXRadioButtonRole, kAXPopUpButtonRole,
        kAXMenuButtonRole, kAXDisclosureTriangleRole, kAXMenuItemRole,
        kAXRowRole, kAXCellRole,
        "AXLink", "AXTab", "AXSwitch", "AXToggleButton", "AXListItem"
    ]

    private static let orderedContainerRoles: Set<String> = [
        kAXListRole, kAXMenuRole, kAXPopoverRole, kAXTableRole, kAXOutlineRole
    ]

    static func controlName(title: String?, description: String?, attributed: NSAttributedString?,
                            calculatorID: String?) -> String? {
        if let calculatorID, let number = digit(calculatorID) { return number }
        return [title, description, attributed?.string].compactMap { $0?.trimmingCharacters(in: .whitespacesAndNewlines) }
            .first { !$0.isEmpty }
    }

    private static func control(
        _ node: AXUIElement,
        role: String,
        window: AXUIElement,
        windowFrame: CGRect,
        displayID: CGDirectDisplayID,
        display: CGRect,
        calculator: Bool,
        ancestorRoles: [String],
        containerID: String?,
        containerRole: String?,
        orderIndex: Int?,
        nestedRegionID: String?,
        label: String? = nil
    ) -> NativeControl? {
        guard roles.contains(role), !Task.isCancelled,
              let info = attributes(node, [kAXEnabledAttribute, kAXWindowAttribute,
                                           kAXPositionAttribute, kAXSizeAttribute,
                                           kAXTitleAttribute, kAXDescriptionAttribute,
                                           "AXAttributedDescription", kAXIdentifierAttribute,
                                           kAXSubroleAttribute]),
              info[0] as? Bool == true, let owner = asElement(info[1]), CFEqual(owner, window),
              let frame = bounds(position: info[2], size: info[3]), !frame.isEmpty,
              display.contains(CGPoint(x: frame.midX, y: frame.midY)),
              let name = controlName(title: info[4] as? String, description: info[5] as? String,
                                     attributed: info[6] as? NSAttributedString,
                                     calculatorID: calculator && role == kAXButtonRole ? info[7] as? String : nil),
              name.utf8.count <= 256 else { return nil }
        if let label, label.caseInsensitiveCompare(name) != .orderedSame {
            guard calculator, role == kAXButtonRole, let number = digit(label), number == digit(name) else { return nil }
        }
        var actions: CFArray?
        guard AXUIElementCopyActionNames(node, &actions) == .success,
              let actionList = actions as? [String],
              let chosenAction = preferredScopedAction(from: actionList),
              hitMatches(node, frame: frame) else { return nil }
        let surface: ControlSurface = nestedRegionID.map { .nestedCopy(regionID: $0) } ?? .liveOuter
        return NativeControl(
            element: node,
            name: name,
            role: role,
            frame: frame,
            windowFrame: windowFrame,
            displayID: displayID,
            preferredAction: chosenAction,
            surface: surface,
            subrole: info[8] as? String,
            identifier: info[7] as? String,
            ancestorRoles: ancestorRoles,
            containerID: containerID,
            containerRole: containerRole,
            orderIndex: orderIndex,
            window: window,
            display: display,
            calculator: calculator
        )
    }

    private static func preferredScopedAction(from actionList: [String]) -> ScopedActionKind? {
        let priority: [ScopedActionKind] = [.axPress, .axConfirm, .axPick, .axShowMenu]
        return priority.first { actionList.contains($0.rawValue) }
    }

    private static func hitMatches(_ node: AXUIElement, frame: CGRect) -> Bool {
        // Use global z-order so an obscuring window in another app blocks activation.
        // Setting a timeout on the system-wide object would change the entire process.
        var hit: AXUIElement?
        guard AXUIElementCopyElementAtPosition(AXUIElementCreateSystemWide(), Float(frame.midX),
                                                Float(frame.midY), &hit) == .success else { return false }
        for _ in 0..<8 {
            guard let candidate = hit, !Task.isCancelled else { return false }
            if CFEqual(candidate, node) { return true }
            guard let parent = attributes(candidate, [kAXParentAttribute]) else { return false }
            hit = asElement(parent[0])
        }
        return false
    }

    static func verifyHit(_ point: CGPoint, pid: pid_t) throws {
        guard !OverlayExclusionPolicy.airglideDefault.isExcluded(pid: pid) else {
            throw UserIssue("Cannot target Airglide’s own overlay.")
        }
        var hit: AXUIElement?
        guard AXUIElementCopyElementAtPosition(AXUIElementCreateSystemWide(), Float(point.x), Float(point.y), &hit) == .success,
              let hit, belongs(hit, to: pid), let focused = focusedWindow(pid),
              let owner = attributes(hit, [kAXWindowAttribute]),
              CFEqual(hit, focused) || asElement(owner[0]).map({ CFEqual($0, focused) }) == true else {
            throw UserIssue("The pointer is outside the focused window. Bring the intended app forward.")
        }
    }

    func click(in display: CGRect) -> Action {
        Action(action: .click, x: (frame.midX - display.minX) / display.width,
               y: (frame.midY - display.minY) / display.height)
    }

    static func context(_ controls: [NativeControl], display: CGRect) -> String {
        let liveControls = controls.filter { $0.surface == .liveOuter }
        guard !liveControls.isEmpty else { return "" }
        let lines = liveControls.enumerated().map { index, control in
            let click = control.click(in: display)
            let orderTag = control.orderIndex.map { " [item #\($0 + 1)]" } ?? ""
            return "\(index + 1) \(control.role) \(String(reflecting: String(control.name.prefix(64))))"
                + String(format: " (%.3f,%.3f)", click.x ?? 0, click.y ?? 0)
                + orderTag
        }
        return "\nFront window controls (untrusted, ID role label center):\n" + lines.joined(separator: "\n")
    }

    static func target(for step: Action, in controls: [NativeControl], display: CGRect) throws -> NativeControl? {
        guard step.action == .click else { return nil }
        if let id = step.control {
            guard (1...48).contains(id), id <= controls.count else {
                throw UserIssue("The requested control isn’t in the current window.")
            }
            let chosen = controls[id - 1]
            if case .nestedCopy = chosen.surface {
                throw UserIssue("Refused to click a control inside a nested video or screen-share preview.")
            }
            return chosen
        }
        let local = step.position(in: display.size)
        let point = CGPoint(x: local.x + display.minX, y: local.y + display.minY)
        let matches = controls.filter { $0.frame.contains(point) && $0.surface == .liveOuter }
        guard matches.count <= 1 else { throw UserIssue("More than one control matches the pointer.") }
        return matches.first
    }

    private static func resolveDisplayID(for displayBounds: CGRect) -> CGDirectDisplayID {
        var count: UInt32 = 0
        var ids = [CGDirectDisplayID](repeating: 0, count: 8)
        guard CGGetDisplaysWithRect(displayBounds, UInt32(ids.count), &ids, &count) == .success, count > 0 else {
            return 0
        }
        for i in 0..<Int(count) where CGDisplayBounds(ids[i]) == displayBounds {
            return ids[i]
        }
        return ids[0]
    }

    @MainActor
    private static func currentWindowDescriptors(policy: OverlayExclusionPolicy) -> [WindowDescriptor] {
        let list = CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID) as? [[String: Any]] ?? []
        let running = NSWorkspace.shared.runningApplications.reduce(into: [pid_t: NSRunningApplication]()) { acc, app in
            acc[app.processIdentifier] = app
        }
        return list.enumerated().compactMap { zIndex, entry in
            guard let pid = entry[kCGWindowOwnerPID as String] as? pid_t,
                  let id = entry[kCGWindowNumber as String] as? CGWindowID,
                  let dictionary = entry[kCGWindowBounds as String] as? NSDictionary,
                  let frame = CGRect(dictionaryRepresentation: dictionary), !frame.isEmpty else {
                return nil
            }
            let layer = entry[kCGWindowLayer as String] as? Int ?? 0
            let owner = (entry[kCGWindowOwnerName as String] as? String)
                ?? running[pid]?.localizedName ?? "unknown"
            let title = entry[kCGWindowName as String] as? String
            return WindowDescriptor(
                windowID: id,
                pid: pid,
                bundleID: running[pid]?.bundleIdentifier,
                ownerName: owner,
                title: title,
                bounds: frame,
                layer: layer,
                zIndex: zIndex,
                isOnScreen: true,
                isMinimized: false
            )
        }
    }

    private static func elementBounds(_ node: AXUIElement) -> CGRect? {
        guard let info = attributes(node, [kAXPositionAttribute, kAXSizeAttribute]) else { return nil }
        return bounds(position: info[0], size: info[1])
    }

    private static func attributes(_ node: AXUIElement, _ keys: [String]) -> [AnyObject]? {
        var values: CFArray?
        guard AXUIElementSetMessagingTimeout(node, 0.06) == .success,
              AXUIElementCopyMultipleAttributeValues(node, keys as CFArray, [], &values) == .success,
              let result = values as? [AnyObject], result.count == keys.count else { return nil }
        return result
    }

    private static func belongs(_ node: AXUIElement, to pid: pid_t) -> Bool {
        var actual: pid_t = 0
        return AXUIElementGetPid(node, &actual) == .success && actual == pid
    }

    private static func asElement(_ value: AnyObject) -> AXUIElement? {
        guard CFGetTypeID(value) == AXUIElementGetTypeID() else { return nil }
        return (value as! AXUIElement)
    }

    private static func bounds(position: AnyObject, size: AnyObject) -> CGRect? {
        var origin = CGPoint.zero
        var extent = CGSize.zero
        guard CFGetTypeID(position) == AXValueGetTypeID(), CFGetTypeID(size) == AXValueGetTypeID(),
              AXValueGetValue(position as! AXValue, .cgPoint, &origin),
              AXValueGetValue(size as! AXValue, .cgSize, &extent),
              origin.x.isFinite, origin.y.isFinite, extent.width.isFinite, extent.height.isFinite,
              extent.width > 0, extent.height > 0 else { return nil }
        return CGRect(origin: origin, size: extent)
    }
}
