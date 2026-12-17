import Foundation

protocol KeyStore {
    func read(account: String) throws -> String
    func write(_ key: String, account: String) throws
}

struct VaultKeyStore: KeyStore {
    func read(account: String) throws -> String {
        try Vault.read(account: account)
    }

    func write(_ key: String, account: String) throws {
        try Vault.write(key, account: account)
    }
}

enum DiscoveryState: Equatable {
    case idle
    case discovering
    case loaded(ModelCatalog)
    case failed(message: String, retryable: Bool, gaps: [String])
    case cancelled
}

enum ProbeRunState: Equatable {
    case idle
    case probing
    case succeeded(ProbeResult)
    case failed(message: String, result: ProbeResult?)
    case cancelled
}

@MainActor
final class ProfileSetupModel: ObservableObject {
    typealias DiscoverAction = @Sendable (Settings, String) async throws -> ModelCatalog
    typealias ProbeAction = @Sendable (Settings, String) async throws -> ProbeResult

    @Published var library: ModelLibrary
    @Published var draft: ModelProfile
    @Published var key = ""
    @Published var remove = false
    @Published var error = ""
    @Published var discovery: DiscoveryState = .idle
    @Published var probe: ProbeRunState = .idle
    @Published var manualEntryExpanded = false

    private let keyStore: KeyStore
    private let defaults: UserDefaults
    private let discoverAction: DiscoverAction
    private let probeAction: ProbeAction
    private var discoveryTask: Task<Void, Never>?
    private var probeTask: Task<Void, Never>?
    private var discoveryGeneration = 0
    private var probeGeneration = 0

    init(library: ModelLibrary,
         launchSettings: Settings? = nil,
         keyStore: KeyStore = VaultKeyStore(),
         defaults: UserDefaults = .standard,
         discoverAction: @escaping DiscoverAction = ProfileSetupModel.defaultDiscover,
         probeAction: @escaping ProbeAction = ProfileSetupModel.defaultProbe) {
        self.library = library
        self.keyStore = keyStore
        self.defaults = defaults
        self.discoverAction = discoverAction
        self.probeAction = probeAction
        if var local = launchSettings {
            local.keyScope = UUID()
            self.draft = ModelProfile(settings: local)
        } else {
            self.draft = library.active ?? ModelProfile()
        }
    }

    var original: ModelProfile? {
        library.profiles.first { $0.id == draft.id }
    }

    var isFreshInstall: Bool {
        library.profiles.isEmpty && original == nil
    }

    var keepsAccount: Bool {
        guard let original, let old = try? original.settings.account() else { return false }
        return old == (try? draft.settings.account())
    }

    var hasStoredKey: Bool {
        guard let original, let account = try? original.settings.account(),
              let saved = try? keyStore.read(account: account) else { return false }
        return !saved.isEmpty
    }

    // Only the model segment of a path may vary when reusing a saved key.
    private var sameDestination: Bool {
        guard let prior = original?.settings,
              prior.provider == draft.settings.provider,
              prior.keyScope == draft.settings.keyScope,
              prior.endpoint == trimmedSettings().endpoint,
              let oldURL = try? prior.validatedEndpointURL(),
              let newURL = try? draft.settings.validatedEndpointURL() else { return false }
        return oldURL.host == newURL.host && oldURL.port == newURL.port && oldURL.scheme == newURL.scheme
    }

    var isLocalEndpoint: Bool {
        guard let url = URL(string: draft.settings.endpoint.trimmingCharacters(in: .whitespacesAndNewlines)),
              let host = url.host else { return false }
        return ["localhost", "127.0.0.1", "[::1]"].contains(host)
    }

    var keyStatusLabel: String {
        if remove { return "Saved key will be removed on save." }
        if !key.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return "New API key ready to save in Keychain."
        }
        if keepsAccount && hasStoredKey {
            return "Using saved Keychain key."
        }
        if sameDestination && hasStoredKey {
            return "Using this profile’s saved key for the new model."
        }
        if original != nil && !sameDestination {
            return "Destination changed. Enter a key for this endpoint if required."
        }
        if isLocalEndpoint {
            return "Local endpoint — API key optional."
        }
        return "Enter an API key to discover models or run commands."
    }

    var loadedCatalog: ModelCatalog? {
        if case .loaded(let catalog) = discovery { return catalog }
        return nil
    }

    var discoveredCandidates: [ModelCandidate] {
        loadedCatalog?.candidates ?? []
    }

    var selectedCandidate: ModelCandidate? {
        discoveredCandidates.first { $0.id == draft.settings.model }
    }

    var unlistedModelID: String? {
        guard let catalog = loadedCatalog, catalog.status == .listed || catalog.status == .emptyCatalog,
              !draft.settings.model.isEmpty, selectedCandidate == nil else { return nil }
        return draft.settings.model
    }

    func selectProfile(_ profile: ModelProfile) {
        cancelAsyncWork()
        draft = profile
        clearKeyAndStatus()
    }

    func beginNewProfile() {
        cancelAsyncWork()
        draft = ModelProfile()
        clearKeyAndStatus()
    }

    func selectProvider(_ provider: Provider) {
        guard provider != draft.settings.provider else { return }
        cancelAsyncWork()
        draft.settings = Settings(provider: provider, endpoint: provider.endpoint, keyScope: draft.settings.keyScope)
        draft.discovery = nil
        clearKeyAndStatus()
    }

    func endpointChanged() {
        key = ""
        draft.discovery = nil
        draft.settings.screenContext = false
        draft.settings.allowActions = false
        credentialsChanged()
    }

    func credentialsChanged() {
        cancelAsyncWork()
        error = ""
        discovery = .idle
        probe = .idle
        if !keepsAccount {
            remove = false
        }
    }

    func selectCandidate(_ candidate: ModelCandidate) {
        cancelProbe(markCancelled: false)
        let screen = draft.settings.usesScreen
        let actions = draft.settings.allowActions
        draft.apply(candidate: candidate, from: loadedCatalog)
        draft.settings.screenContext = screen && draft.settings.usesScreen
        draft.settings.allowActions = actions && draft.settings.allowActions
        error = ""
        probe = .idle
    }

    func applyRecommendation(_ recommendation: ModelRecommendation) {
        cancelProbe(markCancelled: false)
        draft.apply(recommendation, from: loadedCatalog)
        error = ""
        probe = .idle
    }

    func clearKeyAndStatus() {
        key = ""
        remove = false
        error = ""
        discovery = .idle
        probe = .idle
        manualEntryExpanded = false
    }

    func cancelAsyncWork() {
        cancelDiscovery(markCancelled: false)
        cancelProbe(markCancelled: false)
    }

    func cancelDiscovery(markCancelled: Bool = true) {
        discoveryGeneration += 1
        discoveryTask?.cancel()
        discoveryTask = nil
        if markCancelled, case .discovering = discovery {
            discovery = .cancelled
        }
    }

    func cancelProbe(markCancelled: Bool = true) {
        probeGeneration += 1
        probeTask?.cancel()
        probeTask = nil
        if markCancelled, case .probing = probe {
            probe = .cancelled
        }
    }

    func startDiscovery() {
        cancelDiscovery(markCancelled: false)
        error = ""
        let settings = trimmedSettings()
        if settings.endpoint.isEmpty {
            discovery = .failed(message: "Enter an endpoint URL before discovering models.", retryable: false, gaps: [])
            return
        }
        let secret: String
        do {
            secret = try resolveEffectiveKey()
        } catch {
            discovery = .failed(message: error.localizedDescription, retryable: false, gaps: [])
            return
        }
        discoveryGeneration += 1
        let generation = discoveryGeneration
        discovery = .discovering
        let action = discoverAction

        discoveryTask = Task { [weak self] in
            guard let self else { return }
            do {
                try Task.checkCancellation()
                let catalog = try await action(settings, secret)
                guard !Task.isCancelled, self.discoveryGeneration == generation else { return }
                if let catalogError = catalog.error {
                    self.manualEntryExpanded = true
                    self.discovery = .failed(
                        message: Self.sanitize(catalogError.localizedDescription, secret: secret),
                        retryable: catalog.retryable,
                        gaps: catalog.gaps.map { Self.sanitize($0, secret: secret) }
                    )
                } else {
                    self.discovery = .loaded(catalog)
                    // Listing a model never grants it access to the display or input devices.
                    let screenConsent = self.draft.settings.usesScreen
                    let actionConsent = self.draft.settings.allowActions
                    let currentModel = self.draft.settings.model.trimmingCharacters(in: .whitespacesAndNewlines)
                    if currentModel.isEmpty {
                        if let recommendation = catalog.recommendation {
                            self.draft.apply(recommendation, from: catalog)
                        } else if let first = catalog.candidates.first {
                            self.draft.apply(candidate: first, from: catalog)
                        } else {
                            self.manualEntryExpanded = true
                        }
                    } else if let matching = catalog.candidate(id: currentModel) {
                        self.draft.settings.model = matching.id
                        self.draft.discovery = ProfileDiscoverySnapshot(
                            status: catalog.status,
                            capabilities: matching.capabilities,
                            provenance: matching.provenance,
                            pace: matching.capabilities.pace.recommended,
                            lastProbe: catalog.probe ?? self.draft.discovery?.lastProbe,
                            gaps: matching.notes,
                            updatedAt: catalog.fetchedAt
                        )
                    } else if self.unlistedModelID != nil {
                        self.manualEntryExpanded = true
                        self.draft.discovery = nil
                        self.cancelProbe(markCancelled: false)
                        self.probe = .idle
                    }
                    self.draft.settings.screenContext = screenConsent && self.draft.settings.usesScreen
                    self.draft.settings.allowActions = actionConsent && self.draft.settings.allowActions
                }
            } catch is CancellationError {
                guard self.discoveryGeneration == generation else { return }
                self.discovery = .cancelled
            } catch {
                guard self.discoveryGeneration == generation else { return }
                self.manualEntryExpanded = true
                self.discovery = .failed(
                    message: Self.sanitize(error.localizedDescription, secret: secret),
                    retryable: true,
                    gaps: []
                )
            }
            if self.discoveryGeneration == generation {
                self.discoveryTask = nil
            }
        }
    }

    func startProbe() {
        cancelProbe(markCancelled: false)
        error = ""
        let settings = trimmedSettings()
        do {
            _ = try Client(settings, key: "").request(prompt: "Test", jpeg: Data())
        } catch {
            probe = .failed(message: error.localizedDescription, result: nil)
            return
        }
        let secret: String
        do {
            secret = try resolveEffectiveKey()
        } catch {
            probe = .failed(message: error.localizedDescription, result: nil)
            return
        }
        probeGeneration += 1
        let generation = probeGeneration
        probe = .probing
        let action = probeAction

        probeTask = Task { [weak self] in
            guard let self else { return }
            do {
                try Task.checkCancellation()
                let result = try await action(settings, secret)
                guard !Task.isCancelled, self.probeGeneration == generation,
                      self.trimmedSettings() == settings else { return }
                let sanitizedMessage = Self.sanitize(result.message, secret: secret)
                let sanitized = ProbeResult(
                    status: result.status,
                    provider: result.provider,
                    endpoint: result.endpoint,
                    model: result.model,
                    httpStatus: result.httpStatus,
                    latencyMs: result.latencyMs,
                    message: sanitizedMessage,
                    verifiedStructuredAction: result.verifiedStructuredAction,
                    provenance: result.provenance
                )
                if sanitized.status == .cancelled {
                    self.probe = .cancelled
                } else {
                    self.draft.recordProbe(sanitized)
                    if sanitized.isUsable {
                        self.probe = .succeeded(sanitized)
                    } else {
                        self.probe = .failed(message: sanitizedMessage, result: sanitized)
                    }
                }
            } catch is CancellationError {
                guard self.probeGeneration == generation else { return }
                self.probe = .cancelled
            } catch {
                guard self.probeGeneration == generation else { return }
                self.probe = .failed(message: Self.sanitize(error.localizedDescription, secret: secret), result: nil)
            }
            if self.probeGeneration == generation {
                self.probeTask = nil
            }
        }
    }

    func save() throws -> ModelLibrary {
        cancelAsyncWork()
        draft.name = draft.name.trimmingCharacters(in: .whitespacesAndNewlines)
        draft.settings = trimmedSettings()
        let settings = draft.settings
        _ = try Client(settings, key: "").request(prompt: "Test", jpeg: Data())
        let account = try settings.account()
        let entered = key.trimmingCharacters(in: .whitespacesAndNewlines)

        let prior = try original?.settings.account()
        let changesKey = remove || !entered.isEmpty || (prior != nil && prior != account)
        let previous = changesKey ? try keyStore.read(account: account) : ""
        if changesKey { try keyStore.write(try resolveEffectiveKey(), account: account) }
        var updated = library
        updated.use(draft)
        do {
            try updated.save(to: defaults)
        } catch {
            if changesKey { try keyStore.write(previous, account: account) }
            throw error
        }
        library = updated
        if let prior, prior != account {
            try keyStore.write("", account: prior)
        }
        key = ""
        remove = false
        error = ""
        return updated
    }

    func delete() throws -> ModelLibrary? {
        guard let original else { return nil }
        cancelAsyncWork()
        var updated = library
        updated.remove(original)
        try keyStore.write("", account: original.settings.account())
        try updated.save(to: defaults)
        library = updated
        error = ""
        return updated
    }

    /// The line under the actions switch: what it does, or why requests to act will stop.
    static func actionsNote(allowActions: Bool) -> String {
        allowActions
            ? "Airglide can press keys, type and press listed controls in the front app, even without screen context. It needs Accessibility."
            : "Actions are off for this model, so it can only answer. Requests to act will say so."
    }

    func permissionWarnings(for snapshot: PermissionSnapshot) -> [String] {
        guard draft.settings.provider != .tools else { return [] }
        var warnings: [String] = []
        if draft.settings.usesScreen && !snapshot.screenRecording {
            warnings.append("Screen Recording is off — Airglide will send text-only requests until enabled in Permissions.")
        }
        if draft.settings.allowActions && !snapshot.accessibility {
            warnings.append("Accessibility is off — desktop clicks and typing are paused until enabled in Permissions.")
        }
        return warnings
    }

    func resolveEffectiveKey() throws -> String {
        if remove { return "" }
        let entered = key.trimmingCharacters(in: .whitespacesAndNewlines)
        if !entered.isEmpty { return entered }
        if let original, sameDestination {
            let account = try original.settings.account()
            return try keyStore.read(account: account)
        }
        return ""
    }

    private func trimmedSettings() -> Settings {
        var settings = draft.settings
        settings.model = settings.model.trimmingCharacters(in: .whitespacesAndNewlines)
        settings.endpoint = settings.endpoint.trimmingCharacters(in: .whitespacesAndNewlines)
        return settings
    }

    static func sanitize(_ message: String, secret: String) -> String {
        let trimmed = secret.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.count >= 6 else { return message }
        return message.replacingOccurrences(of: trimmed, with: "[redacted]")
    }

    nonisolated static let defaultDiscover: DiscoverAction = { settings, key in
        try await ProviderCatalog.discover(settings: settings, key: key)
    }

    nonisolated static let defaultProbe: ProbeAction = { settings, key in
        try await ProviderCatalog.probe(settings: settings, key: key)
    }
}
