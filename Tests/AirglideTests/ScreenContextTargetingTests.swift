import CoreGraphics
import XCTest
@testable import Airglide

final class ScreenContextTargetingTests: XCTestCase {
    private let ownPID: pid_t = 9999
    private let appPID: pid_t = 4242
    private let presenterPID: pid_t = 5151

    private var policy: OverlayExclusionPolicy {
        OverlayExclusionPolicy(
            excludedPIDs: [ownPID],
            excludedBundleIDs: ["com.example.airglide"],
            excludeFloatingLayers: true
        )
    }

    private var primaryDisplay: DisplayGeometry {
        DisplayGeometry(id: 1, bounds: CGRect(x: 0, y: 0, width: 1440, height: 900), scaleFactor: 2.0)
    }

    private var secondaryDisplay: DisplayGeometry {
        DisplayGeometry(id: 2, bounds: CGRect(x: 1440, y: 0, width: 1920, height: 1080), scaleFactor: 1.0)
    }

    // MARK: - SD-11: Screen and app context ("The first one")

    func testSD11FirstOneSelectsFirstVisibleContactAndCapturesTransientList() throws {
        let query = try XCTUnwrap(TargetQuery("The first one"))
        XCTAssertEqual(query.intent, .click)
        XCTAssertEqual(query.ordinal, .index(1))

        let windowFrame = CGRect(x: 120, y: 80, width: 900, height: 640)
        let window = WindowDescriptor(
            windowID: 101, pid: appPID, bundleID: "com.apple.mail",
            ownerName: "Mail", title: "New Message", bounds: windowFrame, zIndex: 0
        )

        // Dummy contact suggestions in a transient autocomplete popover plus a background inbox list.
        let contacts = [
            ControlNode(
                id: 1, pid: appPID, bundleID: "com.apple.mail", windowID: 101,
                windowFrame: windowFrame, displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
                name: "Alex Rivera", role: "AXRow", frame: CGRect(x: 240, y: 190, width: 260, height: 28),
                actions: ["AXPress"], containerID: "contact-suggestions", containerRole: "AXPopover", orderIndex: 0
            ),
            ControlNode(
                id: 2, pid: appPID, bundleID: "com.apple.mail", windowID: 101,
                windowFrame: windowFrame, displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
                name: "Blake Chen", role: "AXRow", frame: CGRect(x: 240, y: 222, width: 260, height: 28),
                actions: ["AXPress"], containerID: "contact-suggestions", containerRole: "AXPopover", orderIndex: 1
            ),
            ControlNode(
                id: 3, pid: appPID, bundleID: "com.apple.mail", windowID: 101,
                windowFrame: windowFrame, displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
                name: "Casey Patel", role: "AXRow", frame: CGRect(x: 240, y: 254, width: 260, height: 28),
                actions: ["AXPress"], containerID: "contact-suggestions", containerRole: "AXPopover", orderIndex: 2
            ),
            ControlNode(
                id: 4, pid: appPID, bundleID: "com.apple.mail", windowID: 101,
                windowFrame: windowFrame, displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
                name: "Inbox Row 1", role: "AXRow", frame: CGRect(x: 130, y: 300, width: 200, height: 40),
                actions: ["AXPress"], containerID: "mailbox-table", containerRole: "AXTable", orderIndex: 0
            )
        ]

        let snapshot = ScreenContextSnapshot(
            display: primaryDisplay,
            frontPID: appPID,
            frontAppName: "Mail",
            frontBundleID: "com.apple.mail",
            targetWindow: window,
            visibleWindows: [window],
            controls: contacts
        )

        let resolution = ControlGrounder.resolve(query, in: snapshot, policy: policy)
        guard case .resolved(let match, let nested, let capturedList) = resolution else {
            return XCTFail("Expected .resolved, got \(resolution)")
        }

        XCTAssertEqual(match.control.name, "Alex Rivera")
        XCTAssertEqual(match.surface, .liveOuter)
        XCTAssertEqual(match.preferredAction, .axPress)
        XCTAssertTrue(nested.isEmpty)
        XCTAssertEqual(capturedList.map(\.name), ["Alex Rivera", "Blake Chen", "Casey Patel"])

        // Also verify "last" and "second contact".
        let lastQuery = try XCTUnwrap(TargetQuery("Select the last suggestion"))
        if case .resolved(let lastMatch, _, _) = ControlGrounder.resolve(lastQuery, in: snapshot, policy: policy) {
            XCTAssertEqual(lastMatch.control.name, "Casey Patel")
        } else {
            XCTFail("Expected last suggestion to resolve to Casey Patel")
        }
    }

    func testSD11MultipleOrderedRegionsDetectAmbiguity() throws {
        let query = try XCTUnwrap(TargetQuery("The first one"))
        let windowFrame = CGRect(x: 0, y: 0, width: 1200, height: 800)
        let window = WindowDescriptor(windowID: 102, pid: appPID, ownerName: "Notes", bounds: windowFrame, zIndex: 0)

        let controls = [
            ControlNode(
                id: 1, pid: appPID, windowID: 102, windowFrame: windowFrame,
                displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
                name: "Folder A", role: "AXRow", frame: CGRect(x: 20, y: 100, width: 180, height: 30),
                containerID: "left-sidebar", containerRole: "AXOutline", orderIndex: 0
            ),
            ControlNode(
                id: 2, pid: appPID, windowID: 102, windowFrame: windowFrame,
                displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
                name: "Note 1", role: "AXRow", frame: CGRect(x: 240, y: 100, width: 220, height: 30),
                containerID: "notes-table", containerRole: "AXTable", orderIndex: 0
            )
        ]

        let snapshot = ScreenContextSnapshot(
            display: primaryDisplay,
            frontPID: appPID,
            frontAppName: "Notes",
            targetWindow: window,
            visibleWindows: [window],
            controls: controls
        )

        let resolution = ControlGrounder.resolve(query, in: snapshot, policy: policy)
        guard case .ambiguous(let candidates, let reason, let clarification) = resolution else {
            return XCTFail("Expected .ambiguous, got \(resolution)")
        }
        XCTAssertEqual(candidates.count, 2)
        XCTAssertEqual(reason, .multipleOrderedRegions(regionCount: 2))
        XCTAssertTrue(clarification.contains("Folder A"))
        XCTAssertTrue(clarification.contains("Note 1"))
    }

    func testSD11ScrollOrListChangeInvalidatesStaleTarget() {
        let windowFrame = CGRect(x: 100, y: 100, width: 800, height: 600)
        let window = WindowDescriptor(windowID: 103, pid: appPID, ownerName: "Mail", bounds: windowFrame, zIndex: 0)

        let originalFirst = ControlNode(
            id: 1, pid: appPID, windowID: 103, windowFrame: windowFrame,
            displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
            name: "Alex Rivera", role: "AXRow", frame: CGRect(x: 200, y: 200, width: 240, height: 30),
            containerID: "suggestions", containerRole: "AXPopover", orderIndex: 0
        )
        let scrolledFirst = ControlNode(
            id: 1, pid: appPID, windowID: 103, windowFrame: windowFrame,
            displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
            name: "Jordan Lee", role: "AXRow", frame: CGRect(x: 200, y: 200, width: 240, height: 30),
            containerID: "suggestions", containerRole: "AXPopover", orderIndex: 0
        )

        let before = ScreenContextSnapshot(
            display: primaryDisplay, frontPID: appPID, frontAppName: "Mail",
            targetWindow: window, visibleWindows: [window], controls: [originalFirst]
        )
        let after = ScreenContextSnapshot(
            display: primaryDisplay, frontPID: appPID, frontAppName: "Mail",
            targetWindow: window, visibleWindows: [window], controls: [scrolledFirst]
        )

        let stale = ControlGrounder.revalidate(
            target: originalFirst, originalSnapshot: before, currentSnapshot: after, policy: policy
        )
        XCTAssertEqual(stale, .controlChanged)
    }

    // MARK: - SD-66: Locate controls in a recursive screen share

    func testSD66RecursiveScreenShareSeparatesOuterLiveControlFromNestedVideoCopy() throws {
        let query = try XCTUnwrap(TargetQuery("Where is the Subscribe button on the show's YouTube page?"))
        XCTAssertEqual(query.intent, .locate)
        XCTAssertEqual(query.label, "Subscribe")

        let browserFrame = CGRect(x: 0, y: 25, width: 1440, height: 875)
        let browserWindow = WindowDescriptor(
            windowID: 201, pid: appPID, bundleID: "com.google.Chrome",
            ownerName: "Google Chrome", title: "Demo Show - YouTube", bounds: browserFrame, zIndex: 0
        )

        // Nested video player inside the YouTube watch page showing a recursive screen share of the same page.
        let nestedVideo = NestedMediaRegion(
            id: "movie_player",
            kind: .videoPlayer,
            frame: CGRect(x: 60, y: 120, width: 880, height: 495),
            sourceWindowID: 201,
            role: "AXGroup",
            label: "YouTube Video Player",
            signals: ["id:movie_player"]
        )

        // Live outer Subscribe button below the player on the actual watch page.
        let liveSubscribe = ControlNode(
            id: 1, pid: appPID, bundleID: "com.google.Chrome", windowID: 201,
            windowTitle: "Demo Show - YouTube", windowFrame: browserFrame,
            displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
            name: "Subscribe", role: "AXButton", identifier: "subscribe-button",
            frame: CGRect(x: 320, y: 660, width: 112, height: 36),
            actions: ["AXPress"], ancestorRoles: ["AXWebArea", "AXGroup"]
        )
        // Recursive copy of Subscribe inside the nested video frame.
        let nestedSubscribeCopy = ControlNode(
            id: 2, pid: appPID, bundleID: "com.google.Chrome", windowID: 201,
            windowTitle: "Demo Show - YouTube", windowFrame: browserFrame,
            displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
            name: "Subscribe", role: "AXButton", identifier: "nested-subscribe",
            frame: CGRect(x: 280, y: 490, width: 80, height: 24),
            actions: ["AXPress"], ancestorRoles: ["AXWebArea", "AXVideo"]
        )

        let snapshot = ScreenContextSnapshot(
            display: primaryDisplay,
            frontPID: appPID,
            frontAppName: "Google Chrome",
            frontBundleID: "com.google.Chrome",
            targetWindow: browserWindow,
            visibleWindows: [browserWindow],
            controls: [liveSubscribe, nestedSubscribeCopy],
            nestedMediaRegions: [nestedVideo],
            outerPageFrame: browserFrame,
            channelOrDocumentTitle: "Demo Show - YouTube"
        )

        let analysis = RecursiveShareAnalyzer.analyze(snapshot: snapshot, policy: policy)
        XCTAssertEqual(analysis.outerPageFrame, browserFrame)
        XCTAssertEqual(analysis.nestedRegions.count, 1)
        XCTAssertEqual(analysis.surface(for: liveSubscribe.id), .liveOuter)
        XCTAssertEqual(analysis.surface(for: nestedSubscribeCopy.id), .nestedCopy(regionID: "movie_player"))

        let resolution = ControlGrounder.resolve(query, in: snapshot, policy: policy)
        guard case .resolved(let match, let excludedNested, _) = resolution else {
            return XCTFail("Expected live outer Subscribe to resolve, got \(resolution)")
        }

        XCTAssertEqual(match.control.id, liveSubscribe.id)
        XCTAssertEqual(match.surface, .liveOuter)
        XCTAssertEqual(excludedNested.map(\.id), [nestedSubscribeCopy.id])

        // Check that the guidance mark points at the live channel control (outside the nested video).
        let mark = try match.control.guidanceAction(in: primaryDisplay.bounds, highlight: true).validated()
        XCTAssertEqual(mark.action, .highlight)
        let markCenter = CGPoint(
            x: (mark.x! + mark.width! / 2) * primaryDisplay.bounds.width,
            y: (mark.y! + mark.height! / 2) * primaryDisplay.bounds.height
        )
        XCTAssertFalse(nestedVideo.frame.contains(markCenter))
        XCTAssertTrue(liveSubscribe.frame.contains(markCenter))
    }

    func testSD66NestedOnlyCopyRefusedWhenOuterControlMissing() throws {
        let query = try XCTUnwrap(TargetQuery("Click the Subscribe button"))
        let browserFrame = CGRect(x: 0, y: 25, width: 1440, height: 875)
        let browserWindow = WindowDescriptor(windowID: 202, pid: appPID, ownerName: "Google Chrome", bounds: browserFrame, zIndex: 0)
        let nestedVideo = NestedMediaRegion(
            id: "stream-preview", kind: .screenShareMirror,
            frame: CGRect(x: 60, y: 120, width: 880, height: 495), signals: ["id:stream-preview"]
        )
        let nestedOnly = ControlNode(
            id: 1, pid: appPID, windowID: 202, windowFrame: browserFrame,
            displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
            name: "Subscribe", role: "AXButton", frame: CGRect(x: 280, y: 490, width: 80, height: 24)
        )

        let snapshot = ScreenContextSnapshot(
            display: primaryDisplay, frontPID: appPID, frontAppName: "Google Chrome",
            targetWindow: browserWindow, visibleWindows: [browserWindow],
            controls: [nestedOnly], nestedMediaRegions: [nestedVideo], outerPageFrame: browserFrame
        )

        let resolution = ControlGrounder.resolve(query, in: snapshot, policy: policy)
        guard case .nestedOnly(let candidates, let regions, let guidance) = resolution else {
            return XCTFail("Expected .nestedOnly, got \(resolution)")
        }
        XCTAssertEqual(candidates.count, 1)
        XCTAssertEqual(regions.count, 1)
        XCTAssertTrue(guidance.contains("Refusing to click"))
    }

    func testSD66PresenterTileOcclusionAndChannelChangeDetected() throws {
        let browserFrame = CGRect(x: 0, y: 25, width: 1440, height: 875)
        let browserWindow = WindowDescriptor(windowID: 203, pid: appPID, ownerName: "Google Chrome", bounds: browserFrame, zIndex: 1)
        let presenterTile = WindowDescriptor(
            windowID: 204, pid: presenterPID, ownerName: "StreamYard Presenter Tile",
            bounds: CGRect(x: 300, y: 640, width: 220, height: 140), zIndex: 0
        )
        let liveSubscribe = ControlNode(
            id: 1, pid: appPID, windowID: 203, windowFrame: browserFrame,
            displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
            name: "Subscribe", role: "AXButton", frame: CGRect(x: 320, y: 660, width: 112, height: 36)
        )

        let occludedSnapshot = ScreenContextSnapshot(
            display: primaryDisplay, frontPID: appPID, frontAppName: "Google Chrome",
            targetWindow: browserWindow, visibleWindows: [presenterTile, browserWindow],
            controls: [liveSubscribe], channelOrDocumentTitle: "Demo Show - YouTube"
        )
        let query = try XCTUnwrap(TargetQuery("Click Subscribe"))
        let res = ControlGrounder.resolve(query, in: occludedSnapshot, policy: policy)
        guard case .occluded(let candidates, let reason) = res else {
            return XCTFail("Expected .occluded, got \(res)")
        }
        XCTAssertEqual(candidates.count, 1)
        XCTAssertTrue(reason.contains("StreamYard Presenter Tile"))

        // Channel change check between guidance and action delegation.
        let cleanBefore = ScreenContextSnapshot(
            display: primaryDisplay, frontPID: appPID, frontAppName: "Google Chrome",
            targetWindow: browserWindow, visibleWindows: [browserWindow],
            controls: [liveSubscribe], channelOrDocumentTitle: "Demo Show - YouTube"
        )
        let switchedChannel = ScreenContextSnapshot(
            display: primaryDisplay, frontPID: appPID, frontAppName: "Google Chrome",
            targetWindow: browserWindow, visibleWindows: [browserWindow],
            controls: [liveSubscribe], channelOrDocumentTitle: "Other Channel - YouTube"
        )
        let stale = ControlGrounder.revalidate(
            target: liveSubscribe, originalSnapshot: cleanBefore, currentSnapshot: switchedChannel, policy: policy
        )
        XCTAssertEqual(stale, .channelOrContextChanged(expected: "Demo Show - YouTube", actual: "Other Channel - YouTube"))
    }

    // MARK: - Overlay exclusion, ambiguity, and native action preference

    func testAirglideOverlayExcludedFromSnapshotAndControls() throws {
        let overlayWindow = WindowDescriptor(
            windowID: 301, pid: ownPID, bundleID: "com.example.airglide",
            ownerName: "Airglide", bounds: CGRect(x: 400, y: 10, width: 240, height: 60), layer: 25, zIndex: 0
        )
        let appWindow = WindowDescriptor(
            windowID: 302, pid: appPID, bundleID: "com.apple.TextEdit",
            ownerName: "TextEdit", bounds: CGRect(x: 100, y: 100, width: 700, height: 500), layer: 0, zIndex: 1
        )

        let selection = SnapshotSelector.selectTargetWindow(
            windows: [overlayWindow, appWindow],
            preferredPID: nil,
            display: primaryDisplay,
            policy: policy
        )
        XCTAssertEqual(selection.target?.windowID, 302)
        XCTAssertEqual(selection.visible.map(\.windowID), [302])
        XCTAssertEqual(selection.excluded.map(\.windowID), [301])

        let overlayButton = ControlNode(
            id: 1, pid: ownPID, bundleID: "com.example.airglide", windowID: 301,
            windowFrame: overlayWindow.bounds, displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
            name: "Save", role: "AXButton", frame: CGRect(x: 420, y: 20, width: 60, height: 30)
        )
        let realButton = ControlNode(
            id: 2, pid: appPID, bundleID: "com.apple.TextEdit", windowID: 302,
            windowFrame: appWindow.bounds, displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
            name: "Save", role: "AXButton", frame: CGRect(x: 680, y: 540, width: 80, height: 30),
            actions: ["AXConfirm", "AXPress"]
        )

        let snapshot = ScreenContextSnapshot(
            display: primaryDisplay, frontPID: appPID, frontAppName: "TextEdit",
            targetWindow: appWindow, visibleWindows: [appWindow],
            excludedOverlayWindows: [overlayWindow],
            controls: [overlayButton, realButton]
        )

        let query = try XCTUnwrap(TargetQuery("Click Save"))
        let resolution = ControlGrounder.resolve(query, in: snapshot, policy: policy)
        guard case .resolved(let match, _, _) = resolution else {
            return XCTFail("Expected real Save button to resolve, got \(resolution)")
        }
        XCTAssertEqual(match.control.id, realButton.id)
        XCTAssertEqual(match.preferredAction, .axPress)
        XCTAssertTrue(match.preferredAction.isNativeScoped)

        // Live NativeControl.verifyHit must also reject Airglide's own PID.
        XCTAssertThrowsError(try NativeControl.verifyHit(CGPoint(x: 10, y: 10), pid: getpid()))
    }

    func testAmbiguousLiveLabelsAndSpatialDisambiguation() throws {
        let windowFrame = CGRect(x: 0, y: 0, width: 1000, height: 700)
        let window = WindowDescriptor(windowID: 401, pid: appPID, ownerName: "Editor", bounds: windowFrame, zIndex: 0)
        let topSave = ControlNode(
            id: 1, pid: appPID, windowID: 401, windowFrame: windowFrame,
            displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
            name: "Save", role: "AXButton", frame: CGRect(x: 800, y: 50, width: 70, height: 28),
            actions: ["AXConfirm"]
        )
        let bottomSave = ControlNode(
            id: 2, pid: appPID, windowID: 401, windowFrame: windowFrame,
            displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
            name: "Save", role: "AXButton", frame: CGRect(x: 800, y: 620, width: 70, height: 28),
            actions: []
        )

        XCTAssertEqual(topSave.preferredAction, .axConfirm)
        XCTAssertEqual(bottomSave.preferredAction, .coordinateClick)

        let snapshot = ScreenContextSnapshot(
            display: primaryDisplay, frontPID: appPID, frontAppName: "Editor",
            targetWindow: window, visibleWindows: [window], controls: [topSave, bottomSave]
        )

        let ambiguousQuery = try XCTUnwrap(TargetQuery("Click Save"))
        let ambiguousRes = ControlGrounder.resolve(ambiguousQuery, in: snapshot, policy: policy)
        guard case .ambiguous(let candidates, let reason, _) = ambiguousRes else {
            return XCTFail("Expected .ambiguous, got \(ambiguousRes)")
        }
        XCTAssertEqual(candidates.count, 2)
        XCTAssertEqual(reason, .multipleMatchingLabels(label: "Save", count: 2))

        let spatialQuery = try XCTUnwrap(TargetQuery("Click the top Save button"))
        let resolvedRes = ControlGrounder.resolve(spatialQuery, in: snapshot, policy: policy)
        guard case .resolved(let match, _, _) = resolvedRes else {
            return XCTFail("Expected spatial hint to disambiguate, got \(resolvedRes)")
        }
        XCTAssertEqual(match.control.id, topSave.id)
    }

    // MARK: - Window move & display change cross-check and re-grounding

    func testWindowMoveInvalidatesStaleTargetAndRegrounds() {
        let initialWindowFrame = CGRect(x: 100, y: 100, width: 700, height: 500)
        let movedWindowFrame = CGRect(x: 340, y: 220, width: 700, height: 500)

        let initialWindow = WindowDescriptor(windowID: 501, pid: appPID, ownerName: "Notes", bounds: initialWindowFrame, zIndex: 0)
        let movedWindow = WindowDescriptor(windowID: 501, pid: appPID, ownerName: "Notes", bounds: movedWindowFrame, zIndex: 0)

        let initialButton = ControlNode(
            id: 1, pid: appPID, windowID: 501, windowFrame: initialWindowFrame,
            displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
            name: "Done", role: "AXButton", identifier: "done-btn",
            frame: CGRect(x: 700, y: 140, width: 70, height: 28)
        )
        let movedButton = ControlNode(
            id: 1, pid: appPID, windowID: 501, windowFrame: movedWindowFrame,
            displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
            name: "Done", role: "AXButton", identifier: "done-btn",
            frame: CGRect(x: 940, y: 260, width: 70, height: 28)
        )

        let before = ScreenContextSnapshot(
            display: primaryDisplay, frontPID: appPID, frontAppName: "Notes",
            targetWindow: initialWindow, visibleWindows: [initialWindow], controls: [initialButton]
        )
        let after = ScreenContextSnapshot(
            display: primaryDisplay, frontPID: appPID, frontAppName: "Notes",
            targetWindow: movedWindow, visibleWindows: [movedWindow], controls: [movedButton]
        )

        let stale = ControlGrounder.revalidate(
            target: initialButton, originalSnapshot: before, currentSnapshot: after, policy: policy
        )
        XCTAssertEqual(stale, .windowMoved(delta: CGVector(dx: 240, dy: 120)))

        let regrounded = ControlGrounder.reground(target: initialButton, afterChangeIn: after, policy: policy)
        guard case .resolved(let match, _, _) = regrounded else {
            return XCTFail("Expected successful re-grounding after window move, got \(regrounded)")
        }
        XCTAssertEqual(match.control.frame, movedButton.frame)
    }

    func testDisplayChangeInvalidatesStaleTargetAndRegroundsOnSecondaryDisplay() {
        let initialFrame = CGRect(x: 200, y: 120, width: 800, height: 600)
        let movedFrame = CGRect(x: 1640, y: 180, width: 800, height: 600)

        let selectedDisplay = SnapshotSelector.selectDisplay(
            for: movedFrame, among: [primaryDisplay, secondaryDisplay]
        )
        XCTAssertEqual(selectedDisplay?.id, secondaryDisplay.id)

        let initialWindow = WindowDescriptor(windowID: 502, pid: appPID, ownerName: "Safari", bounds: initialFrame, zIndex: 0)
        let movedWindow = WindowDescriptor(windowID: 502, pid: appPID, ownerName: "Safari", bounds: movedFrame, zIndex: 0)

        let initialButton = ControlNode(
            id: 1, pid: appPID, windowID: 502, windowFrame: initialFrame,
            displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
            name: "Share", role: "AXButton", identifier: "share-btn",
            frame: CGRect(x: 920, y: 150, width: 40, height: 28)
        )
        let movedButton = ControlNode(
            id: 1, pid: appPID, windowID: 502, windowFrame: movedFrame,
            displayID: secondaryDisplay.id, displayBounds: secondaryDisplay.bounds,
            name: "Share", role: "AXButton", identifier: "share-btn",
            frame: CGRect(x: 2360, y: 210, width: 40, height: 28)
        )

        let before = ScreenContextSnapshot(
            display: primaryDisplay, frontPID: appPID, frontAppName: "Safari",
            targetWindow: initialWindow, visibleWindows: [initialWindow], controls: [initialButton]
        )
        let after = ScreenContextSnapshot(
            display: secondaryDisplay, frontPID: appPID, frontAppName: "Safari",
            targetWindow: movedWindow, visibleWindows: [movedWindow], controls: [movedButton]
        )

        let stale = ControlGrounder.revalidate(
            target: initialButton, originalSnapshot: before, currentSnapshot: after, policy: policy
        )
        XCTAssertEqual(stale, .displayChanged(expectedID: primaryDisplay.id, actualID: secondaryDisplay.id))

        let regrounded = ControlGrounder.reground(target: initialButton, afterChangeIn: after, policy: policy)
        guard case .resolved(let match, _, _) = regrounded else {
            return XCTFail("Expected successful re-grounding on secondary display, got \(regrounded)")
        }
        XCTAssertEqual(match.control.displayID, secondaryDisplay.id)
        let action = match.control.clickAction(in: secondaryDisplay.bounds)
        XCTAssertEqual(action.x ?? -1, (2380 - 1440) / 1920, accuracy: 0.001)
    }

    // MARK: - Denied access, cancellation, retries, and context formatting

    func testDeniedAccessibilityAccessReturnsAccessDeniedImmediately() async throws {
        let query = try XCTUnwrap(TargetQuery("Click Save"))
        let snapshot = ScreenContextSnapshot(display: primaryDisplay, frontPID: appPID, frontAppName: "TextEdit")

        let direct = ControlGrounder.resolve(query, in: snapshot, policy: policy, accessibilityTrusted: false)
        guard case .accessDenied = direct else {
            return XCTFail("Expected .accessDenied, got \(direct)")
        }

        let result = try await ControlGrounder.resolveWithRetry(
            query,
            maxAttempts: 3,
            policy: policy,
            accessibilityTrusted: { false },
            captureSnapshot: { _ in snapshot }
        )
        guard case .accessDenied = result.resolution else {
            return XCTFail("Expected .accessDenied, got \(result.resolution)")
        }
        XCTAssertEqual(result.attempts, 1)
    }

    func testCancellationStopsResolutionAndRetry() async throws {
        let query = try XCTUnwrap(TargetQuery("The first one"))
        let snapshot = ScreenContextSnapshot(display: primaryDisplay, frontPID: appPID, frontAppName: "Mail")

        let task = Task { () -> TargetResolution in
            withUnsafeCurrentTask { $0?.cancel() }
            return ControlGrounder.resolve(query, in: snapshot, policy: policy)
        }
        let cancelledRes = await task.value
        guard case .stale(let reason, _) = cancelledRes else {
            return XCTFail("Expected .stale(.cancelled), got \(cancelledRes)")
        }
        XCTAssertEqual(reason, .cancelled)

        let retryTask = Task {
            withUnsafeCurrentTask { $0?.cancel() }
            return try await ControlGrounder.resolveWithRetry(
                query,
                maxAttempts: 3,
                policy: policy,
                captureSnapshot: { _ in snapshot }
            )
        }
        do {
            _ = try await retryTask.value
            XCTFail("Expected CancellationError")
        } catch is CancellationError {
            // Expected.
        }
    }

    func testBoundedRetryRecoversWhenTransientListAppears() async throws {
        let query = try XCTUnwrap(TargetQuery("The first one"))
        let windowFrame = CGRect(x: 0, y: 0, width: 900, height: 600)
        let window = WindowDescriptor(windowID: 601, pid: appPID, ownerName: "Mail", bounds: windowFrame, zIndex: 0)
        let empty = ScreenContextSnapshot(
            display: primaryDisplay, frontPID: appPID, frontAppName: "Mail",
            targetWindow: window, visibleWindows: [window], controls: []
        )
        let populated = ScreenContextSnapshot(
            display: primaryDisplay, frontPID: appPID, frontAppName: "Mail",
            targetWindow: window, visibleWindows: [window],
            controls: [
                ControlNode(
                    id: 1, pid: appPID, windowID: 601, windowFrame: windowFrame,
                    displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
                    name: "Alex Rivera", role: "AXRow", frame: CGRect(x: 200, y: 180, width: 220, height: 28),
                    containerID: "contact-suggestions", containerRole: "AXPopover", orderIndex: 0
                )
            ]
        )

        let outcome = try await ControlGrounder.resolveWithRetry(
            query,
            maxAttempts: 3,
            policy: policy,
            captureSnapshot: { attempt in attempt == 1 ? empty : populated }
        )
        XCTAssertEqual(outcome.attempts, 2)
        guard case .resolved(let match, _, _) = outcome.resolution else {
            return XCTFail("Expected .resolved on attempt 2, got \(outcome.resolution)")
        }
        XCTAssertEqual(match.control.name, "Alex Rivera")
    }

    func testFormatContextExcludesNestedCopiesAndWarnsAboutMediaRegions() {
        let windowFrame = CGRect(x: 0, y: 0, width: 1440, height: 900)
        let window = WindowDescriptor(windowID: 701, pid: appPID, ownerName: "Google Chrome", bounds: windowFrame, zIndex: 0)
        let video = NestedMediaRegion(
            id: "yt-player", kind: .videoPlayer,
            frame: CGRect(x: 60, y: 100, width: 800, height: 450)
        )
        let live = ControlNode(
            id: 1, pid: appPID, windowID: 701, windowFrame: windowFrame,
            displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
            name: "Subscribe", role: "AXButton", frame: CGRect(x: 300, y: 600, width: 100, height: 32),
            actions: ["AXPress"]
        )
        let copy = ControlNode(
            id: 2, pid: appPID, windowID: 701, windowFrame: windowFrame,
            displayID: primaryDisplay.id, displayBounds: primaryDisplay.bounds,
            name: "Nested Copy", role: "AXButton", frame: CGRect(x: 200, y: 300, width: 80, height: 24),
            actions: ["AXPress"]
        )

        let snapshot = ScreenContextSnapshot(
            display: primaryDisplay, frontPID: appPID, frontAppName: "Google Chrome",
            targetWindow: window, visibleWindows: [window],
            controls: [live, copy], nestedMediaRegions: [video], outerPageFrame: windowFrame
        )
        let formatted = ControlGrounder.formatContext(snapshot)
        XCTAssertTrue(formatted.contains("Subscribe"))
        XCTAssertTrue(formatted.contains("[AXPress]"))
        XCTAssertFalse(formatted.contains("Nested Copy"))
        XCTAssertTrue(formatted.contains("Nested video/screen-share regions"))
        XCTAssertTrue(formatted.contains("yt-player"))
    }

    // MARK: Parsers built once

    func testRequestParsersReadEachRequestTheSameWayEveryTime() {
        // Their patterns are built once and shared, so the second and third readings must match the first.
        for _ in 0..<3 {
            let click = NamedClick("Please click the Save button in TextEdit.")
            XCTAssertEqual(click?.label, "Save")
            XCTAssertEqual(click?.app, "TextEdit")
            XCTAssertNil(NamedClick("click Save and close"))
            XCTAssertNil(NamedClick("open Safari"))
            let locate = TargetQuery("Where is the Subscribe button on YouTube?")
            XCTAssertEqual(locate?.intent, .locate)
            XCTAssertEqual(locate?.label, "Subscribe")
            XCTAssertEqual(locate?.contextHint, "YouTube")
            let ordinal = TargetQuery("click the second result in Safari")
            XCTAssertEqual(ordinal?.intent, .click)
            XCTAssertEqual(ordinal?.ordinal, .index(2))
            XCTAssertEqual(ordinal?.itemKind, "result")
            XCTAssertEqual(ordinal?.app, "Safari")
            XCTAssertNil(TargetQuery("top"))
            let spatial = TargetQuery("click the top left button")
            XCTAssertEqual(spatial?.label, "left")
            XCTAssertEqual(spatial?.spatialHint, .top)
            XCTAssertEqual(TargetQuery.parseOrdinalLabel("The last one"), .last)
            XCTAssertEqual(TargetQuery.parseOrdinalLabel("3rd"), .index(3))
            XCTAssertNil(TargetQuery.parseOrdinalLabel("eleventh"))
        }
    }
}
