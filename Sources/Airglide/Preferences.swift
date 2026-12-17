import SwiftUI
import Security

enum Vault {
    private static func query(_ account: String) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword,
         kSecAttrService as String: "io.github.castor639.airglide",
         kSecAttrAccount as String: account]
    }

    static func read(account: String) throws -> String {
        let started = ContinuousClock.now
        defer { Timings.keyRead(since: started) }
        var options = query(account)
        options[kSecReturnData as String] = true
        var item: CFTypeRef?
        let result = SecItemCopyMatching(options as CFDictionary, &item)
        if result == errSecItemNotFound { return "" }
        guard result == errSecSuccess, let data = item as? Data else { throw UserIssue("Keychain access denied.") }
        return String(decoding: data, as: UTF8.self)
    }

    /// Whether a key is saved for the account. Only the item's attributes are asked for, never the key.
    static func contains(account: String) -> Bool {
        var options = query(account)
        options[kSecReturnAttributes as String] = true
        var item: CFTypeRef?
        return SecItemCopyMatching(options as CFDictionary, &item) == errSecSuccess
    }

    static func write(_ key: String, account: String) throws {
        // A key kept in memory for this account is read again after any change, whether or not it succeeds.
        defer { KeyMemory.shared.forget(account: account) }
        let options = query(account)
        if key.isEmpty {
            let result = SecItemDelete(options as CFDictionary)
            guard result == errSecSuccess || result == errSecItemNotFound else { throw UserIssue("Unable to remove stored key.") }
            return
        }
        let data = [kSecValueData as String: Data(key.utf8)]
        var result = SecItemUpdate(options as CFDictionary, data as CFDictionary)
        if result == errSecItemNotFound {
            result = SecItemAdd(options.merging(data) { _, new in new } as CFDictionary, nil)
        }
        if result != errSecSuccess { throw UserIssue("Unable to save API key in Keychain.") }
    }
}

/// Keys read from the Keychain, kept in memory for this run so a request does not wait on the Keychain each time.
/// A key is kept by its account. It is read again after that account's key is saved or removed, and after the
/// models change. Keys are never written anywhere else, and descriptions leave them out.
final class KeyMemory: KeyStore, @unchecked Sendable {
    static let shared = KeyMemory(store: VaultKeyStore())

    private let store: KeyStore
    private let lock = NSLock()
    private var keys: [String: String] = [:]
    /// Counts every change, so a read that a save or removal overtook is not kept.
    private var generation = 0

    init(store: KeyStore) {
        self.store = store
    }

    /// The account's key: from memory after the first read that succeeded, or empty when none is saved.
    func read(account: String) throws -> String {
        let (kept, started) = lock.withLock { (keys[account], generation) }
        if let kept { return kept }
        let key = try store.read(account: account)
        lock.withLock {
            if generation == started { keys[account] = key }
        }
        return key
    }

    func write(_ key: String, account: String) throws {
        defer { forget(account: account) }
        try store.write(key, account: account)
    }

    /// Whether a read for the account is answered from memory.
    func holds(account: String) -> Bool {
        lock.withLock { keys[account] != nil }
    }

    func forget(account: String) {
        lock.withLock {
            keys[account] = nil
            generation += 1
        }
    }

    func forgetAll() {
        lock.withLock {
            keys = [:]
            generation += 1
        }
    }
}

extension KeyMemory: CustomStringConvertible, CustomDebugStringConvertible, CustomReflectable {
    var description: String { "KeyMemory(keys: redacted)" }

    var debugDescription: String { description }

    var customMirror: Mirror {
        Mirror(self, children: ["keys": "redacted"], displayStyle: .class)
    }
}

struct Preferences: View {
    static func needsModelSetup(library: ModelLibrary) -> Bool {
        library.active == nil
    }

    @AppStorage(AccessSetup.automaticKey) private var automatic = false
    let session: Session
    let close: (ModelLibrary?) -> Void
    @StateObject private var model: ProfileSetupModel
    @StateObject private var permissions = PermissionsCoordinator()
    @State private var confirmingDelete = false
    @State private var voice: Bool

    init(session: Session, voice: Bool, close: @escaping (ModelLibrary?) -> Void) {
        self.session = session
        _voice = State(initialValue: voice)
        self.close = close
        _model = StateObject(wrappedValue: ProfileSetupModel(
            library: session.models,
            launchSettings: session.launchSettings
        ))
    }

    var body: some View {
        HStack(spacing: 0) {
            sidebar
            Divider()
            if voice {
                VoicePreferences(session: session) { close(nil) }
            } else {
                editor
            }
        }
        .frame(width: 812, height: min(650, (NSScreen.main?.visibleFrame.height ?? 740) - 80))
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            permissions.refresh()
        }
        .onDisappear {
            model.cancelAsyncWork()
        }
        .alert("Delete this model and its saved API key?", isPresented: $confirmingDelete) {
            Button("Cancel", role: .cancel) {}
            Button("Delete", role: .destructive, action: delete)
        }
    }

    private var editor: some View {
        VStack(spacing: 0) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text(model.original == nil ? (model.isFreshInstall ? "Set up your first model" : "Add model") : "Edit model")
                        .font(.title2.bold())
                    if model.isFreshInstall {
                        Text("Enter a provider key, discover compatible models, then save and test.")
                            .font(.callout)
                            .foregroundStyle(.secondary)
                    }
                }
                Spacer()
                if model.original != nil {
                    Button(role: .destructive) { confirmingDelete = true } label: {
                        Image(systemName: "trash")
                    }.help("Delete model").accessibilityLabel("Delete model")
                }
            }.padding(20)
            Form {
                connection
                discoverySection
                if model.draft.settings.provider == .custom { adapter }
                capabilitiesSection
                testSection
            }.formStyle(.grouped)
            Divider()
            HStack(spacing: 10) {
                if !model.error.isEmpty {
                    Text(model.error)
                        .foregroundStyle(.red)
                        .font(.callout)
                        .fixedSize(horizontal: false, vertical: true)
                }
                Spacer()
                if model.isFreshInstall {
                    Button("Skip for now") {
                        model.cancelAsyncWork()
                        close(nil)
                    }
                    .help("Keep the compact mark accessible in Offline preview mode.")
                }
                Button("Cancel") {
                    model.cancelAsyncWork()
                    close(nil)
                }.keyboardShortcut(.cancelAction)
                Button("Save and Use", action: save).keyboardShortcut(.defaultAction)
            }.padding()
        }
    }

    private var sidebar: some View {
        VStack(alignment: .leading, spacing: 14) {
            Label("Models", systemImage: "square.stack.3d.up")
                .font(.title3.bold()).padding(.leading, 6)
            ScrollView {
                VStack(spacing: 4) {
                    ForEach(model.library.profiles) { profile in
                        Button {
                            voice = false
                            model.selectProfile(profile)
                        } label: {
                            HStack {
                                VStack(alignment: .leading, spacing: 4) {
                                    Text(profile.title).fontWeight(.medium)
                                    Text(profile.settings.provider.rawValue).font(.caption).foregroundStyle(.secondary)
                                }.lineLimit(1)
                                Spacer()
                                if session.launchSettings == nil && profile.id == model.library.selected {
                                    Image(systemName: "checkmark.circle.fill").foregroundStyle(Color.accentColor)
                                        .accessibilityLabel("Active")
                                }
                            }
                            .padding(10)
                            .background(!voice && model.draft.id == profile.id ? Color.accentColor.opacity(0.15) : .clear,
                                        in: RoundedRectangle(cornerRadius: 9))
                            .contentShape(Rectangle())
                        }.buttonStyle(.plain)
                    }
                    Button {
                        voice = false
                        model.beginNewProfile()
                    } label: {
                        Label("Add Model", systemImage: "plus")
                            .frame(maxWidth: .infinity, alignment: .leading).padding(10)
                            .background(!voice && model.original == nil ? Color.accentColor.opacity(0.15) : .clear,
                                        in: RoundedRectangle(cornerRadius: 9))
                            .contentShape(Rectangle())
                    }.buttonStyle(.plain)
                }
            }
            Divider()
            Button { voice = true } label: {
                Label("Voice", systemImage: "waveform")
                    .frame(maxWidth: .infinity, alignment: .leading).padding(10)
                    .background(voice ? Color.accentColor.opacity(0.15) : .clear, in: RoundedRectangle(cornerRadius: 9))
                    .contentShape(Rectangle())
            }.buttonStyle(.plain)
        }.padding(14).frame(width: 217).background(.thinMaterial)
    }

    private var connection: some View {
        Section("Provider and key") {
            TextField("Display name", text: $model.draft.name, prompt: Text("Optional"))
            Picker("Provider", selection: Binding(
                get: { model.draft.settings.provider },
                set: { model.selectProvider($0) }
            )) {
                ForEach(Provider.allCases.filter { $0 != .demo }, id: \.self) { provider in
                    Text(provider.rawValue).tag(provider)
                }
            }
            TextField("POST endpoint", text: Binding(
                get: { model.draft.settings.endpoint },
                set: { model.draft.settings.endpoint = $0; model.endpointChanged() }
            ))
            SecureField("API key", text: $model.key,
                        prompt: Text(model.keepsAccount && model.hasStoredKey ? "Blank keeps saved key" : "Optional for local models"))
                .disabled(model.remove)
                .onChange(of: model.key) { model.credentialsChanged() }
                .task(id: model.key) {
                    guard !model.key.isEmpty else { return }
                    do { try await Task.sleep(for: .milliseconds(750)) } catch { return }
                    guard !Task.isCancelled, case .idle = model.discovery else { return }
                    model.startDiscovery()
                }
            if model.keepsAccount && model.hasStoredKey {
                Toggle("Remove saved key", isOn: $model.remove)
            }
            Label(model.keyStatusLabel, systemImage: "lock")
                .foregroundStyle(.secondary)
                .font(.callout)
        }
    }

    private var discoverySection: some View {
        Section("Model and tool discovery") {
            HStack {
                if case .discovering = model.discovery {
                    ProgressView().controlSize(.small)
                    Text("Discovering available models and tools…").font(.callout).foregroundStyle(.secondary)
                    Spacer()
                    Button("Cancel") { model.cancelDiscovery() }
                } else {
                    Button("Discover models") { model.startDiscovery() }
                    Spacer()
                    if !model.discoveredCandidates.isEmpty {
                        Text("\(model.discoveredCandidates.count) found")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
            }

            switch model.discovery {
            case .idle:
                if let saved = model.draft.discovery {
                    savedDiscoverySummary(saved)
                }
            case .discovering:
                EmptyView()
            case .cancelled:
                Text("Discovery cancelled. Enter a Model ID manually or retry.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            case .failed(let message, let retryable, let gaps):
                VStack(alignment: .leading, spacing: 6) {
                    Text(message)
                        .font(.callout)
                        .foregroundStyle(.red)
                        .fixedSize(horizontal: false, vertical: true)
                    ForEach(gaps, id: \.self) { gap in
                        Text("• \(gap)")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    HStack {
                        if retryable {
                            Button("Retry discovery") { model.startDiscovery() }
                        }
                        Text("Enter a Model ID manually below if needed.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
            case .loaded(let catalog):
                if let id = model.unlistedModelID {
                    Label("“\(id)” wasn’t listed. Choose a discovered model or use Test request to check this ID.",
                          systemImage: "exclamationmark.triangle")
                        .font(.callout)
                        .foregroundStyle(.orange)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if !catalog.summary.isEmpty {
                    Text(catalog.summary)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if let recommendation = catalog.recommendation {
                    HStack(alignment: .top, spacing: 8) {
                        Image(systemName: "sparkles")
                            .foregroundStyle(Color.accentColor)
                            .padding(.top, 2)
                        VStack(alignment: .leading, spacing: 2) {
                            Text("Recommended: \(recommendation.modelID)")
                                .font(.callout.weight(.medium))
                            Text(recommendation.reason)
                                .font(.caption)
                                .foregroundStyle(.secondary)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                        Spacer()
                        if model.draft.settings.model != recommendation.modelID ||
                            recommendation.screenContext != model.draft.settings.usesScreen ||
                            recommendation.allowActions != model.draft.settings.allowActions {
                            Button(recommendation.allowActions ? "Use with screen and actions" :
                                    recommendation.screenContext ? "Use with screen" : "Use text only") {
                                model.applyRecommendation(recommendation)
                            }
                        }
                    }
                }
                if !catalog.candidates.isEmpty {
                    Picker("Discovered model", selection: Binding(
                        get: { model.draft.settings.model },
                        set: { id in
                            if let candidate = catalog.candidate(id: id) {
                                model.selectCandidate(candidate)
                            } else {
                                model.draft.settings.model = id
                            }
                        }
                    )) {
                        if model.selectedCandidate == nil {
                            let id = model.draft.settings.model
                            Text(id.isEmpty ? "Choose a model" : "\(id) (unlisted)").tag(id)
                        }
                        ForEach(catalog.candidates) { candidate in
                            let isRecommended = catalog.recommendation?.modelID == candidate.id
                            Text(isRecommended ? "\(candidate.displayName) (Recommended)" : candidate.displayName)
                                .tag(candidate.id)
                        }
                    }
                    if let chosen = model.selectedCandidate {
                        VStack(alignment: .leading, spacing: 4) {
                            HStack(spacing: 8) {
                                capabilityBadge("Vision", enabled: chosen.capabilities.vision.isSupported)
                                capabilityBadge("Tools", enabled: chosen.capabilities.tools.isSupported)
                                capabilityBadge("Actions", enabled: chosen.capabilities.desktopActions.isSupported)
                                Text(chosen.provenance.rawValue)
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                if chosen.capabilities.pace.recommended != .unavailable {
                                    Text("· \(chosen.capabilities.pace.recommended.rawValue)")
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                            }
                            ForEach(chosen.notes, id: \.self) { note in
                                Text("• \(note)")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                        }
                    }
                }
                if !catalog.tools.isEmpty {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("Account tools").font(.caption.weight(.semibold)).foregroundStyle(.secondary)
                        ForEach(catalog.tools) { tool in
                            HStack(spacing: 6) {
                                Image(systemName: tool.available ? "checkmark.circle.fill" : "minus.circle")
                                    .foregroundStyle(tool.available ? Color.green : Color.secondary)
                                    .font(.caption)
                                Text(tool.title).font(.caption.weight(.medium))
                                Text("— \(tool.detail)")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(2)
                            }
                        }
                    }
                }
                if !catalog.gaps.isEmpty {
                    VStack(alignment: .leading, spacing: 2) {
                        ForEach(catalog.gaps, id: \.self) { gap in
                            Text("• \(gap)")
                                .font(.caption)
                                .foregroundStyle(.orange)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                    }
                }
            }

            TextField("Model ID", text: $model.draft.settings.model, prompt: Text("From your provider"))
            if model.draft.settings.takesEffort {
                Picker("Reasoning effort", selection: $model.draft.settings.effort) {
                    Text("Provider default").tag(String?.none)
                    ForEach(Settings.effortLevels, id: \.self) { level in
                        Text(level.capitalized).tag(String?.some(level))
                    }
                }
            }
        }
    }

    private func savedDiscoverySummary(_ saved: ProfileDiscoverySnapshot) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 8) {
                Text("Saved metadata: \(saved.provenance.rawValue)")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                if let last = saved.lastProbe {
                    Label(last.isUsable ? "Verified" : "Last test failed",
                          systemImage: last.isUsable ? "checkmark.circle.fill" : "exclamationmark.triangle")
                        .font(.caption)
                        .foregroundStyle(last.isUsable ? Color.green : Color.orange)
                }
            }
            if let caps = saved.capabilities {
                HStack(spacing: 8) {
                    capabilityBadge("Vision", enabled: caps.vision.isSupported)
                    capabilityBadge("Tools", enabled: caps.tools.isSupported)
                    capabilityBadge("Actions", enabled: caps.desktopActions.isSupported)
                }
            }
        }
    }

    private func capabilityBadge(_ title: String, enabled: Bool) -> some View {
        Label(title, systemImage: enabled ? "checkmark.circle.fill" : "minus.circle")
            .font(.caption)
            .foregroundStyle(enabled ? Color.green : Color.secondary)
    }

    private var adapter: some View {
        Section("JSON adapter") {
            TextField("Authentication header", text: $model.draft.settings.authHeader)
            Toggle("Prefix key with Bearer", isOn: $model.draft.settings.bearer)
            Text("Request body · use $prompt, $model, $jpeg or $dataURL as JSON string values.")
                .font(.caption).foregroundStyle(.secondary)
            TextEditor(text: $model.draft.settings.template)
                .font(.system(.body, design: .monospaced))
                .frame(height: 76)
            TextField("Response path", text: $model.draft.settings.responsePath,
                      prompt: Text("Blank for root or e.g. results.0.text"))
        }
    }

    private var capabilitiesSection: some View {
        Section("Capabilities and permissions") {
            if model.draft.settings.provider == .tools {
                Text("Mac tools run immediately. The planner receives text and recent output. Video edits run on your Mac.")
            } else {
                Toggle("Use screen context", isOn: Binding(
                    get: { model.draft.settings.usesScreen },
                    set: { model.draft.settings.screenContext = $0 }
                ))
                if model.draft.settings.usesScreen {
                    Text("Each step sends your display to this model. Without Screen Recording access, Airglide uses text only.")
                        .foregroundStyle(.secondary).font(.callout)
                }
                Toggle(automatic ? "Allow automatic desktop actions" : "Allow desktop actions with individual approval",
                       isOn: $model.draft.settings.allowActions)
                Text(ProfileSetupModel.actionsNote(allowActions: model.draft.settings.allowActions))
                    .foregroundStyle(.secondary).font(.callout)
                Text("Manage Screen Recording and Accessibility in the Airglide menu under Permissions.")
                    .foregroundStyle(.secondary).font(.callout)
                let warnings = model.permissionWarnings(for: permissions.snapshot)
                if !warnings.isEmpty {
                    VStack(alignment: .leading, spacing: 6) {
                        ForEach(warnings, id: \.self) { warning in
                            Label(warning, systemImage: "exclamationmark.triangle")
                                .font(.callout)
                                .foregroundStyle(.orange)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                        HStack(spacing: 8) {
                            if !permissions.snapshot.screenRecording && model.draft.settings.usesScreen {
                                Button("Screen Recording Settings") {
                                    permissions.openSettings(for: .screenRecording)
                                }
                            }
                            if !permissions.snapshot.accessibility && model.draft.settings.allowActions {
                                Button("Accessibility Settings") {
                                    permissions.openSettings(for: .accessibility)
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private var testSection: some View {
        Section("Connection check") {
            HStack {
                if case .probing = model.probe {
                    ProgressView().controlSize(.small)
                    Text("Sending safe text test request…").font(.callout).foregroundStyle(.secondary)
                    Spacer()
                    Button("Cancel") { model.cancelProbe() }
                } else {
                    Button("Test request") { model.startProbe() }
                    Spacer()
                    Text("Sends a text-only check without screenshots or desktop actions.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            switch model.probe {
            case .idle, .probing:
                EmptyView()
            case .succeeded(let result):
                let timing = result.latencyMs.map { " (\($0) ms)" } ?? ""
                Label("\(result.message)\(timing) · \(result.provenance.rawValue)", systemImage: "checkmark.circle.fill")
                    .font(.callout)
                    .foregroundStyle(.green)
                    .fixedSize(horizontal: false, vertical: true)
            case .failed(let message, _):
                Label(message, systemImage: "xmark.circle.fill")
                    .font(.callout)
                    .foregroundStyle(.red)
                    .fixedSize(horizontal: false, vertical: true)
            case .cancelled:
                Text("Test request cancelled.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }
        }
    }

    private func save() {
        do {
            let updated = try model.save()
            close(updated)
        } catch {
            model.error = error.localizedDescription
        }
    }

    private func delete() {
        do {
            if let updated = try model.delete() {
                close(updated)
            }
        } catch {
            model.error = error.localizedDescription
        }
    }
}
