import Foundation

struct ProfileDiscoverySnapshot: Codable, Equatable, Sendable {
    var status: CatalogDiscoveryStatus
    var capabilities: ModelCapabilities?
    var provenance: CapabilityProvenance
    var pace: ModelPace
    var lastProbe: ProbeResult?
    var gaps: [String]
    var updatedAt: Date

    init(
        status: CatalogDiscoveryStatus,
        capabilities: ModelCapabilities? = nil,
        provenance: CapabilityProvenance = .unknown,
        pace: ModelPace = .unavailable,
        lastProbe: ProbeResult? = nil,
        gaps: [String] = [],
        updatedAt: Date = Date()
    ) {
        self.status = status
        self.capabilities = capabilities
        self.provenance = provenance
        self.pace = pace
        self.lastProbe = lastProbe
        self.gaps = gaps
        self.updatedAt = updatedAt
    }
}

struct ModelProfile: Codable, Identifiable, Equatable {
    private(set) var id = UUID()
    var name = ""
    var settings: Settings
    var discovery: ProfileDiscoverySnapshot?

    init(
        settings: Settings = Settings(provider: .chat, endpoint: Provider.chat.endpoint, keyScope: UUID()),
        discovery: ProfileDiscoverySnapshot? = nil
    ) {
        self.settings = settings
        self.discovery = discovery
    }

    var title: String {
        if !name.isEmpty { return name }
        return settings.model.isEmpty ? settings.provider.rawValue : settings.model
    }

    mutating func apply(_ recommendation: ModelRecommendation, from catalog: ModelCatalog? = nil) {
        settings = recommendation.applied(to: settings)
        let candidate = catalog?.candidate(id: recommendation.modelID)
        discovery = ProfileDiscoverySnapshot(
            status: catalog?.status ?? .listed,
            capabilities: candidate?.capabilities,
            provenance: recommendation.provenance,
            pace: candidate?.capabilities.pace.recommended ?? .unavailable,
            lastProbe: catalog?.probe ?? discovery?.lastProbe,
            gaps: recommendation.gaps,
            updatedAt: catalog?.fetchedAt ?? Date()
        )
    }

    mutating func apply(candidate: ModelCandidate, from catalog: ModelCatalog? = nil) {
        settings.provider = candidate.provider
        settings.model = candidate.id
        if candidate.provider == .tools {
            settings.screenContext = false
            settings.allowActions = false
        } else {
            let vision = candidate.capabilities.vision
            settings.screenContext = vision.isSupported
            // Actions run through Accessibility without sight. A model whose sight is unknown may act unless its
            // test request found no action; screenshots stay off until it is known to read them.
            let probe = catalog?.probe ?? discovery?.lastProbe
            settings.allowActions = vision.supported == nil
                ? probe?.verifiedStructuredAction ?? true
                : vision.isSupported && candidate.capabilities.desktopActions.isSupported
        }
        discovery = ProfileDiscoverySnapshot(
            status: catalog?.status ?? .listed,
            capabilities: candidate.capabilities,
            provenance: candidate.provenance,
            pace: candidate.capabilities.pace.recommended,
            lastProbe: catalog?.probe ?? discovery?.lastProbe,
            gaps: candidate.notes,
            updatedAt: catalog?.fetchedAt ?? Date()
        )
    }

    mutating func recordProbe(_ result: ProbeResult) {
        var current = discovery ?? ProfileDiscoverySnapshot(
            status: .noListingAPI,
            capabilities: nil,
            provenance: result.provenance,
            pace: .unavailable,
            lastProbe: result,
            gaps: result.isUsable ? [] : [result.message],
            updatedAt: Date()
        )
        current.lastProbe = result
        if result.isUsable {
            current.provenance = .verifiedProbe
        }
        current.updatedAt = Date()
        discovery = current
    }
}

struct ModelLibrary: Codable {
    private(set) var profiles: [ModelProfile] = []
    private(set) var selected: UUID?

    var active: ModelProfile? { profiles.first { $0.id == selected } }

    func profile(id: UUID) -> ModelProfile? {
        profiles.first { $0.id == id }
    }

    static func load(from defaults: UserDefaults = .standard) -> Self {
        let decoder = JSONDecoder()
        if let data = defaults.data(forKey: "models"),
           let saved = try? decoder.decode(Self.self, from: data) { return saved }
        var library = Self()
        if let data = defaults.data(forKey: "settings"),
           let legacy = try? decoder.decode(Settings.self, from: data), legacy.provider != .demo {
            library.use(ModelProfile(settings: legacy))
        }
        return library
    }

    func save(to defaults: UserDefaults = .standard) throws {
        // Keys kept in memory belong to the models as they were, so the next request reads its key again.
        defer { KeyMemory.shared.forgetAll() }
        defaults.set(try JSONEncoder().encode(self), forKey: "models")
        defaults.removeObject(forKey: "settings")
    }

    mutating func use(_ profile: ModelProfile?) {
        selected = profile?.id
        guard let profile else { return }
        if let index = profiles.firstIndex(where: { $0.id == profile.id }) {
            profiles[index] = profile
        } else {
            profiles.append(profile)
        }
    }

    mutating func update(_ profile: ModelProfile) {
        guard let index = profiles.firstIndex(where: { $0.id == profile.id }) else { return }
        profiles[index] = profile
    }

    mutating func remove(_ profile: ModelProfile) {
        profiles.removeAll { $0.id == profile.id }
        if selected == profile.id { selected = nil }
    }
}
