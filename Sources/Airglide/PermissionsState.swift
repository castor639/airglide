import AppKit
import AVFoundation
import Foundation
import Speech

enum PermissionKind: String, CaseIterable, Identifiable, Equatable {
    case screenRecording
    case accessibility
    case microphone
    case speechRecognition

    var id: String { rawValue }

    var title: String {
        switch self {
        case .screenRecording: return "Screen Recording"
        case .accessibility: return "Accessibility"
        case .microphone: return "Microphone"
        case .speechRecognition: return "Speech Recognition"
        }
    }

    var detail: String {
        switch self {
        case .screenRecording: return "See the active window and share screenshots with models using screen context. macOS asks about “screen and audio”; Airglide takes still pictures only and records no audio."
        case .accessibility: return "Click controls, scroll and type inside other apps. Separate from screen visibility."
        case .microphone: return "Optional for voice commands. Skip to use typed prompts."
        case .speechRecognition: return "Optional Apple transcription for spoken commands, on this Mac unless you allow Apple’s servers in Voice settings."
        }
    }

    var icon: String {
        switch self {
        case .screenRecording: return "display"
        case .accessibility: return "cursorarrow.click"
        case .microphone: return "mic"
        case .speechRecognition: return "waveform"
        }
    }

    var settingsPane: String {
        switch self {
        case .screenRecording: return "ScreenCapture"
        case .accessibility: return "Accessibility"
        case .microphone: return "Microphone"
        case .speechRecognition: return "SpeechRecognition"
        }
    }

    var isOptionalForTyping: Bool {
        self == .microphone || self == .speechRecognition
    }

    var supportsBundleDrag: Bool {
        self == .screenRecording || self == .accessibility
    }
}

enum PermissionGrant: Equatable {
    case granted
    case notDetermined
    case needsSettings
    case denied
    case restricted

    var isGranted: Bool { self == .granted }

    var label: String {
        switch self {
        case .granted: return "Enabled"
        case .notDetermined: return "Not enabled"
        case .needsSettings: return "Enable in Settings"
        case .denied: return "Denied"
        case .restricted: return "Restricted"
        }
    }
}

struct PermissionItemStatus: Equatable {
    let kind: PermissionKind
    let grant: PermissionGrant
    let recoveryHint: String?
    let needsRelaunch: Bool
    let canRevealApp: Bool
}

struct PermissionSnapshot: Equatable {
    var screenRecording: Bool
    var accessibility: Bool
    var microphone: PermissionGrant
    var speechRecognition: PermissionGrant
    var requestedScreen: Bool
    var requestedControl: Bool

    static let empty = PermissionSnapshot(
        screenRecording: false,
        accessibility: false,
        microphone: .notDetermined,
        speechRecognition: .notDetermined,
        requestedScreen: false,
        requestedControl: false
    )

    var canTypeCommands: Bool { true }
    var canCaptureScreen: Bool { screenRecording }
    var canControlDesktop: Bool { accessibility }
    var canUseVoice: Bool { microphone.isGranted && speechRecognition.isGranted }
    var voicePartiallyGranted: Bool { microphone.isGranted != speechRecognition.isGranted }

    var allGranted: Bool {
        screenRecording && accessibility && microphone.isGranted && speechRecognition.isGranted
    }

    var anyGranted: Bool {
        screenRecording || accessibility || microphone.isGranted || speechRecognition.isGranted
    }

    var hasPartialGrants: Bool {
        anyGranted && !allGranted
    }

    var needsRelaunchHint: Bool {
        requestedScreen && !screenRecording
    }

    var disabledCapabilities: [String] {
        var items: [String] = []
        if !canCaptureScreen { items.append("Screen visibility") }
        if !canControlDesktop { items.append("Desktop editing & clicks") }
        if !canUseVoice { items.append("Voice input") }
        return items
    }

    var enabledCapabilities: [String] {
        var items = ["Typed prompts"]
        if canCaptureScreen { items.append("Screen visibility") }
        if canControlDesktop { items.append("Desktop editing & clicks") }
        if canUseVoice { items.append("Voice input") }
        return items
    }

    var readinessSummary: String {
        if allGranted {
            return "Ready for typed prompts, voice input, screen visibility and desktop control."
        }
        let enabled = enabledCapabilities.joined(separator: ", ")
        let disabled = disabledCapabilities.joined(separator: ", ")
        return "Available now: \(enabled). Disabled until granted: \(disabled)."
    }

    func grant(for kind: PermissionKind) -> PermissionGrant {
        switch kind {
        case .screenRecording:
            if screenRecording { return .granted }
            return requestedScreen ? .needsSettings : .notDetermined
        case .accessibility:
            if accessibility { return .granted }
            return requestedControl ? .needsSettings : .notDetermined
        case .microphone:
            return microphone
        case .speechRecognition:
            return speechRecognition
        }
    }

    func status(for kind: PermissionKind) -> PermissionItemStatus {
        let grant = grant(for: kind)
        var hint: String?
        var relaunch = false
        switch kind {
        case .screenRecording:
            if grant == .needsSettings {
                hint = "Enable Airglide in Privacy & Security → Screen Recording, then relaunch Airglide. If Airglide is missing or was replaced by a newer build, remove the stale entry and drag Airglide.app into the list."
                relaunch = true
            }
        case .accessibility:
            if grant == .needsSettings {
                hint = "Enable Airglide in Privacy & Security → Accessibility. After updating an ad-hoc build, remove the old Airglide entry and add this app again."
            }
        case .microphone:
            if grant == .denied {
                hint = "Microphone access was denied. Open System Settings to enable voice, or skip and use typed prompts."
            } else if grant == .restricted {
                hint = "Microphone access is restricted on this Mac. Typed prompts remain available."
            }
        case .speechRecognition:
            if grant == .denied {
                hint = "Speech Recognition was denied. Enable it in System Settings for Apple transcription, or use typed prompts."
            } else if grant == .restricted {
                hint = "Speech Recognition is restricted on this Mac. Typed prompts remain available."
            }
        }
        return PermissionItemStatus(
            kind: kind,
            grant: grant,
            recoveryHint: hint,
            needsRelaunch: relaunch,
            canRevealApp: kind.supportsBundleDrag && grant == .needsSettings
        )
    }
}

protocol PermissionClient: AnyObject {
    func snapshot(requestedScreen: Bool, requestedControl: Bool) -> PermissionSnapshot
    func requestMicrophone() async
    func requestRecognition() async
    func requestAccessibility() -> Bool
    func requestScreenRecording() -> Bool
    func openSettings(pane: String)
    /// Keyboard in System Settings, where Dictation is turned on.
    func openKeyboardSettings()
    func revealAppInFinder()
    func relaunchApp()
}

extension PermissionClient {
    func openKeyboardSettings() {}
}

final class LivePermissionClient: PermissionClient {
    func snapshot(requestedScreen: Bool, requestedControl: Bool) -> PermissionSnapshot {
        PermissionSnapshot(
            screenRecording: CGPreflightScreenCaptureAccess(),
            accessibility: AXIsProcessTrusted(),
            microphone: Self.mapAV(AVCaptureDevice.authorizationStatus(for: .audio)),
            speechRecognition: Self.mapSpeech(SFSpeechRecognizer.authorizationStatus()),
            requestedScreen: requestedScreen,
            requestedControl: requestedControl
        )
    }

    func requestMicrophone() async {
        _ = await AVCaptureDevice.requestAccess(for: .audio)
    }

    func requestRecognition() async {
        await withCheckedContinuation { continuation in
            SFSpeechRecognizer.requestAuthorization { _ in continuation.resume() }
        }
    }

    func requestAccessibility() -> Bool {
        let options = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true]
        return AXIsProcessTrustedWithOptions(options as CFDictionary)
    }

    func requestScreenRecording() -> Bool {
        CGRequestScreenCaptureAccess()
    }

    func openSettings(pane: String) {
        if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_\(pane)") {
            NSWorkspace.shared.open(url)
        }
    }

    func openKeyboardSettings() {
        if let url = URL(string: Self.keyboardSettingsURL) {
            NSWorkspace.shared.open(url)
        }
    }

    /// The Keyboard pane of System Settings on macOS 13 and later.
    static let keyboardSettingsURL = "x-apple.systempreferences:com.apple.Keyboard-Settings.extension"

    func revealAppInFinder() {
        NSWorkspace.shared.activateFileViewerSelecting([Bundle.main.bundleURL])
    }

    func relaunchApp() {
        let bundleURL = Bundle.main.bundleURL
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.createsNewApplicationInstance = true
        NSWorkspace.shared.openApplication(at: bundleURL, configuration: configuration) { _, error in
            if error == nil {
                DispatchQueue.main.async { NSApp.terminate(nil) }
            }
        }
    }

    static func mapAV(_ status: AVAuthorizationStatus) -> PermissionGrant {
        switch status {
        case .authorized: return .granted
        case .notDetermined: return .notDetermined
        case .denied: return .denied
        case .restricted: return .restricted
        @unknown default: return .denied
        }
    }

    static func mapSpeech(_ status: SFSpeechRecognizerAuthorizationStatus) -> PermissionGrant {
        switch status {
        case .authorized: return .granted
        case .notDetermined: return .notDetermined
        case .denied: return .denied
        case .restricted: return .restricted
        @unknown default: return .denied
        }
    }
}

@MainActor
final class PermissionsCoordinator: ObservableObject {
    static let requestedScreenKey = "requestedScreen"
    static let requestedControlKey = "requestedControl"

    @Published private(set) var snapshot: PermissionSnapshot
    @Published var setupAll = false
    @Published var waitingForSettings = false
    @Published private(set) var statusMessage = ""

    private let client: PermissionClient
    private let defaults: UserDefaults
    private let pollInterval: Duration
    private var setupTask: Task<Void, Never>?

    init(client: PermissionClient = LivePermissionClient(),
         defaults: UserDefaults = .standard,
         pollInterval: Duration = .milliseconds(400)) {
        self.client = client
        self.defaults = defaults
        self.pollInterval = pollInterval
        self.snapshot = client.snapshot(
            requestedScreen: defaults.bool(forKey: Self.requestedScreenKey),
            requestedControl: defaults.bool(forKey: Self.requestedControlKey)
        )
    }

    var requestedScreen: Bool {
        get { defaults.bool(forKey: Self.requestedScreenKey) }
        set { defaults.set(newValue, forKey: Self.requestedScreenKey) }
    }

    var requestedControl: Bool {
        get { defaults.bool(forKey: Self.requestedControlKey) }
        set { defaults.set(newValue, forKey: Self.requestedControlKey) }
    }

    func refresh() {
        snapshot = client.snapshot(requestedScreen: requestedScreen, requestedControl: requestedControl)
        if snapshot.allGranted {
            statusMessage = "All permissions enabled."
        }
    }

    func request(_ kind: PermissionKind) async {
        statusMessage = ""
        switch kind {
        case .microphone:
            await client.requestMicrophone()
        case .speechRecognition:
            await client.requestRecognition()
        case .accessibility:
            requestedControl = true
            _ = client.requestAccessibility()
        case .screenRecording:
            requestedScreen = true
            _ = client.requestScreenRecording()
        }
        refresh()
        if !snapshot.grant(for: kind).isGranted {
            statusMessage = snapshot.status(for: kind).recoveryHint ?? "\(kind.title) is not enabled yet."
        }
    }

    func openSettings(for kind: PermissionKind) {
        client.openSettings(pane: kind.settingsPane)
        statusMessage = "Opened System Settings for \(kind.title). Return here or click Refresh after enabling."
    }

    func openDictationSettings() {
        client.openKeyboardSettings()
        statusMessage = "Opened System Settings for Keyboard. Turn on Dictation, then return here or click Refresh."
    }

    func revealAppInFinder() {
        client.revealAppInFinder()
        statusMessage = "Revealed Airglide in Finder. Drag it into the Privacy & Security list if missing."
    }

    func relaunchApp() {
        client.relaunchApp()
    }

    func startSetupAll() {
        guard !setupAll else { return }
        setupAll = true
        statusMessage = ""
        setupTask?.cancel()
        setupTask = Task { [weak self] in
            guard let self else { return }
            await self.runSetupAll()
        }
    }

    func cancelSetupAll() {
        setupAll = false
        waitingForSettings = false
        setupTask?.cancel()
        setupTask = nil
        statusMessage = "Guided setup paused. You can enable individual permissions or continue with text."
    }

    func advanceFromSettingsWait() {
        waitingForSettings = false
    }

    // macOS can relaunch the app after screen consent. Ask for Screen Recording last.
    func runSetupAll() async {
        refresh()
        if snapshot.microphone == .notDetermined {
            await client.requestMicrophone()
            refresh()
        }
        guard setupAll, !Task.isCancelled else { finishSetupAll(); return }

        if snapshot.speechRecognition == .notDetermined {
            await client.requestRecognition()
            refresh()
        }
        guard setupAll, !Task.isCancelled else { finishSetupAll(); return }

        if !snapshot.accessibility {
            waitingForSettings = true
            if requestedControl {
                client.openSettings(pane: PermissionKind.accessibility.settingsPane)
            } else {
                requestedControl = true
                _ = client.requestAccessibility()
            }
            refresh()
            while waitingForSettings && !snapshot.accessibility && setupAll && !Task.isCancelled {
                do { try await Task.sleep(for: pollInterval) } catch { finishSetupAll(); return }
                refresh()
            }
            waitingForSettings = false
        }
        guard setupAll, !Task.isCancelled else { finishSetupAll(); return }

        if !snapshot.screenRecording {
            if requestedScreen {
                client.openSettings(pane: PermissionKind.screenRecording.settingsPane)
            } else {
                requestedScreen = true
                _ = client.requestScreenRecording()
            }
            refresh()
        }
        finishSetupAll()
    }

    private func finishSetupAll() {
        setupAll = false
        waitingForSettings = false
        setupTask = nil
    }
}
