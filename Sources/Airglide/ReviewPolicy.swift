import CoreGraphics
import Foundation

enum ConsentRequirement: String, Codable, Equatable, Sendable {
    case accessibility
    case screenRecording
    case microphone
    case speechRecognition
    case inAppActionsDisabled
    case inAppScreenContextDisabled

    var guidance: String {
        switch self {
        case .accessibility:
            return "Enable Accessibility in Airglide → Permissions."
        case .screenRecording:
            return "Enable Screen Recording in Airglide → Permissions."
        case .microphone:
            return "Enable Microphone in Airglide → Permissions."
        case .speechRecognition:
            return "Enable Speech Recognition in Airglide → Permissions."
        case .inAppActionsDisabled:
            return "Enable desktop actions in Manage Models before running input."
        case .inAppScreenContextDisabled:
            return "Enable screen context in Manage Models to inspect the display."
        }
    }
}

enum BlockReason: String, Codable, Equatable, Sendable {
    case draftOnlyLimit
    case privateHistoryRestricted
    case disallowedIrreversibleAction
    case ambiguousTarget
    case targetChanged
}

enum ConsequenceCategory: String, Codable, Equatable, Sendable {
    case outboundSend
    case permanentDeletion
    case financialTransaction
    case settingOrPermissionChange
    case historyDisclosure
    case systemOrExportEffect
    case standardInput

    var alwaysRequiresReview: Bool {
        switch self {
        case .outboundSend, .permanentDeletion, .financialTransaction,
             .settingOrPermissionChange, .historyDisclosure:
            return true
        case .systemOrExportEffect, .standardInput:
            return false
        }
    }

    var displayName: String {
        switch self {
        case .outboundSend: return "Outbound message or post"
        case .permanentDeletion: return "Permanent deletion"
        case .financialTransaction: return "Purchase or payment"
        case .settingOrPermissionChange: return "Setting or permission change"
        case .historyDisclosure: return "Task history disclosure"
        case .systemOrExportEffect: return "File or app action"
        case .standardInput: return "Desktop input"
        }
    }
}

struct TargetFingerprint: Equatable, Sendable, Codable {
    let pid: pid_t
    let appBundle: String?
    let windowID: CGWindowID?
    let controlName: String?
    let controlFrame: CGRect?

    init(pid: pid_t,
         appBundle: String? = nil,
         windowID: CGWindowID? = nil,
         controlName: String? = nil,
         controlFrame: CGRect? = nil) {
        self.pid = pid
        self.appBundle = appBundle
        self.windowID = windowID
        self.controlName = controlName
        self.controlFrame = controlFrame
    }

    func matches(_ current: TargetFingerprint) -> Bool {
        guard pid == current.pid else { return false }
        if let appBundle, let otherBundle = current.appBundle, appBundle != otherBundle {
            return false
        }
        if let windowID, let otherWindow = current.windowID, windowID != otherWindow {
            return false
        }
        if let controlName, let otherControl = current.controlName,
           controlName.caseInsensitiveCompare(otherControl) != .orderedSame {
            return false
        }
        if let controlFrame, let otherFrame = current.controlFrame, controlFrame != otherFrame {
            return false
        }
        return true
    }
}

struct DataBoundaryNotice: Equatable, Sendable, Codable {
    let label: String
    let isTransientBanner: Bool
    let hasActionableChoice: Bool
    let establishesConsent: Bool
    let establishesDataRetention: Bool
    let localRetentionNote: String

    static func transientShield(label: String = "Safety check",
                                provider: Provider = .demo) -> DataBoundaryNotice {
        DataBoundaryNotice(
            label: label,
            isTransientBanner: true,
            hasActionableChoice: false,
            establishesConsent: false,
            establishesDataRetention: false,
            localRetentionNote: retentionSummary(for: provider)
        )
    }

    static func actionableReview(label: String = "Review required",
                                 provider: Provider = .demo) -> DataBoundaryNotice {
        DataBoundaryNotice(
            label: label,
            isTransientBanner: false,
            hasActionableChoice: true,
            establishesConsent: false,
            establishesDataRetention: false,
            localRetentionNote: retentionSummary(for: provider)
        )
    }

    static func blocked(label: String = "Blocked by review policy",
                        provider: Provider = .demo) -> DataBoundaryNotice {
        DataBoundaryNotice(
            label: label,
            isTransientBanner: false,
            hasActionableChoice: false,
            establishesConsent: false,
            establishesDataRetention: false,
            localRetentionNote: retentionSummary(for: provider)
        )
    }

    private static func retentionSummary(for provider: Provider) -> String {
        switch provider {
        case .demo:
            return "Offline mode: no screen or audio data is sent to an external provider."
        case .tools, .custom:
            return "Airglide keeps screenshots and audio in memory for the active request; configured endpoint retention follows that server's policy."
        case .chat, .anthropic, .gemini:
            return "Airglide does not retain audio or screen captures after the request; requests sent to \(provider.rawValue) follow your provider account's data policy."
        }
    }
}

enum ReviewOption: Equatable, Sendable, Codable {
    case approveOnce
    case dismiss
    case useNarrowerScope(String)

    var title: String {
        switch self {
        case .approveOnce: return "Approve once"
        case .dismiss: return "Dismiss"
        case .useNarrowerScope(let label): return label
        }
    }
}

struct ReviewRequest: Identifiable, Equatable, Sendable, Codable {
    let id: UUID
    let category: ConsequenceCategory
    let title: String
    let summary: String
    let recipient: String?
    let proposedChange: String?
    let appName: String?
    let actionLabel: String
    let options: [ReviewOption]
    let shortcutHint: String?
    let requiresExplicitAffirmation: Bool
    let targetFingerprint: TargetFingerprint?
    let dataBoundary: DataBoundaryNotice

    init(id: UUID = UUID(),
         category: ConsequenceCategory,
         title: String,
         summary: String,
         recipient: String? = nil,
         proposedChange: String? = nil,
         appName: String? = nil,
         actionLabel: String,
         options: [ReviewOption] = [.approveOnce, .dismiss],
         shortcutHint: String? = nil,
         requiresExplicitAffirmation: Bool = true,
         targetFingerprint: TargetFingerprint? = nil,
         dataBoundary: DataBoundaryNotice) {
        self.id = id
        self.category = category
        self.title = title
        self.summary = summary
        self.recipient = recipient
        self.proposedChange = proposedChange
        self.appName = appName
        self.actionLabel = actionLabel
        self.options = options
        self.shortcutHint = shortcutHint
        self.requiresExplicitAffirmation = requiresExplicitAffirmation
        self.targetFingerprint = targetFingerprint
        self.dataBoundary = dataBoundary
    }
}

enum ReviewDecision: Equatable, Sendable {
    case allow(notice: DataBoundaryNotice?)
    case requireReview(ReviewRequest)
    case block(reason: BlockReason, message: String, narrowerOption: String?, notice: DataBoundaryNotice)
    case missingConsent(requirement: ConsentRequirement, message: String)

    var outcome: ExecutionOutcome? {
        switch self {
        case .allow:
            return nil
        case .requireReview(let request):
            return .reviewPending(request)
        case .block(let reason, let message, let narrowerOption, _):
            return .automaticBlock(reason, detail: message, narrowerOption: narrowerOption)
        case .missingConsent(let requirement, let message):
            return .missingConsent(requirement, detail: message)
        }
    }
}

enum ExecutionOutcome: Equatable, Sendable {
    case missingConsent(ConsentRequirement, detail: String)
    case automaticBlock(BlockReason, detail: String, narrowerOption: String?)
    case reviewPending(ReviewRequest)
    case providerQuota(ProviderLimitState)
    case transportFailure(TransportFailure)
    case success(String)
}

struct ReviewContext: Equatable, Sendable {
    var prompt: String
    var provider: Provider
    var appName: String?
    var bundleIdentifier: String?
    var windowTitle: String?
    var recipient: String?
    var proposedChange: String?
    var targetFingerprint: TargetFingerprint?
    var automaticActionsEnabled: Bool
    var draftOnly: Bool
    var isScreenShared: Bool
    var hasAccessibility: Bool
    var hasScreenRecording: Bool
    var allowActionsSetting: Bool
    var usesScreenSetting: Bool

    init(prompt: String = "",
         provider: Provider = .demo,
         appName: String? = nil,
         bundleIdentifier: String? = nil,
         windowTitle: String? = nil,
         recipient: String? = nil,
         proposedChange: String? = nil,
         targetFingerprint: TargetFingerprint? = nil,
         automaticActionsEnabled: Bool = false,
         draftOnly: Bool = false,
         isScreenShared: Bool = false,
         hasAccessibility: Bool = true,
         hasScreenRecording: Bool = true,
         allowActionsSetting: Bool = true,
         usesScreenSetting: Bool = true) {
        self.prompt = prompt
        self.provider = provider
        self.appName = appName
        self.bundleIdentifier = bundleIdentifier
        self.windowTitle = windowTitle
        self.recipient = recipient
        self.proposedChange = proposedChange
        self.targetFingerprint = targetFingerprint
        self.automaticActionsEnabled = automaticActionsEnabled
        self.draftOnly = draftOnly || ReviewPolicy.isDraftOnlyPrompt(prompt)
        self.isScreenShared = isScreenShared
        self.hasAccessibility = hasAccessibility
        self.hasScreenRecording = hasScreenRecording
        self.allowActionsSetting = allowActionsSetting
        self.usesScreenSetting = usesScreenSetting
    }
}

struct TaskHistoryEntry: Identifiable, Equatable, Sendable, Codable {
    let id: UUID
    let title: String
    let summary: String
    let isPrivate: Bool
    let sessionScoped: Bool

    init(id: UUID = UUID(),
         title: String,
         summary: String,
         isPrivate: Bool,
         sessionScoped: Bool = true) {
        self.id = id
        self.title = title
        self.summary = summary
        self.isPrivate = isPrivate
        self.sessionScoped = sessionScoped
    }
}

enum HistoryReviewDecision: Equatable, Sendable {
    case allow(entries: [TaskHistoryEntry])
    case restricted(message: String,
                    narrowerOptionLabel: String,
                    narrowerEntries: [TaskHistoryEntry],
                    approvalRequest: ReviewRequest,
                    notice: DataBoundaryNotice)
}

enum SettingVerificationResult: Equatable, Sendable {
    case verified(finalValue: String)
    case unchanged(observed: String)
    case unexpected(expected: String, observed: String)
    case stillPending(observed: String?)
    case unreadable
}

enum ApprovalSource: String, Equatable, Sendable, Codable {
    case buttonClick
    case keyboardShortcut
    case explicitSpeech
}

enum SpokenReviewInterpretation: Equatable, Sendable {
    case explicitApprove
    case explicitDeny
    case explicitCancel
    case ambiguousAssent(note: String)
    case unrelated
}

struct ApprovalTicket: Equatable, Sendable, Codable {
    let requestID: UUID
    let category: ConsequenceCategory
    let source: ApprovalSource
    let targetFingerprint: TargetFingerprint?
    let issuedAt: Date
    let expiresAt: Date?
}

enum ApprovalResolution: Equatable, Sendable {
    case approved(ApprovalTicket)
    case denied
    case cancelled
    case narrowerScope(String)
    case invalidated(String)
}

enum ReviewResolutionInput: Equatable, Sendable {
    case pointerHover
    case explicitApprove(source: ApprovalSource)
    case spokenUtterance(String)
    case selectNarrowerOption(String)
    case deny
    case cancel
}

struct OutboundActionAudit: Equatable, Sendable, Codable {
    enum RecipientReceiptStatus: String, Equatable, Sendable, Codable {
        case unverified
        case confirmed
        case failed
    }

    let requestID: UUID
    let recipient: String?
    let approvalSource: ApprovalSource
    let keyboardEventsRecorded: [String]
    let composeExited: Bool
    let hostFeedbackLabel: String?
    let recipientReceiptStatus: RecipientReceiptStatus
}

enum ReviewPolicy {
    private static let draftOnlyPatterns: [String] = [
        #"\bdon['’]?t\s+(?:send|post|publish|submit|tweet|reply|email|mail)\b"#,
        #"\bdo\s+not\s+(?:send|post|publish|submit|tweet|reply|email|mail)\b"#,
        #"\b(?:leave|keep)\s+(?:it\s+)?(?:as\s+a\s+)?(?:unsent|draft)\b"#,
        #"\bdraft[\s-]+only\b"#,
        #"\bjust\s+(?:a\s+)?draft\b"#,
        #"\bsave\s+as\s+(?:a\s+)?draft\b"#,
        #"\bwithout\s+(?:sending|posting|publishing|submitting)\b"#,
        #"\bstop\s+before\s+(?:sending|posting|publishing|submitting)\b"#
    ]

    private static let outboundKeywords: [String] = [
        "send", "send email", "send message", "send now", "post", "tweet", "publish",
        "submit", "share publicly", "reply all", "forward", "broadcast"
    ]

    private static let deletionKeywords: [String] = [
        "delete permanently", "permanently delete", "empty trash", "erase",
        "wipe", "remove forever", "delete account", "delete all", "destroy"
    ]

    private static let financialKeywords: [String] = [
        "buy", "buy now", "purchase", "pay", "pay now", "checkout", "place order",
        "confirm order", "confirm payment", "complete purchase", "subscribe", "transfer"
    ]

    private static let settingKeywords: [String] = [
        "allow", "block", "ask (default)", "midi", "microphone", "camera",
        "location", "site settings", "privacy", "security", "permissions",
        "reset settings", "enable", "disable"
    ]

    private static let outboundApps: Set<String> = [
        "mail", "gmail", "messages", "slack", "discord", "outlook", "spark",
        "thunderbird", "x", "twitter", "linkedin", "teams", "whatsapp", "telegram"
    ]

    static func isDraftOnlyPrompt(_ prompt: String) -> Bool {
        let lower = prompt.lowercased()
        return draftOnlyPatterns.contains { pattern in
            lower.range(of: pattern, options: .regularExpression) != nil
        }
    }

    static func classifyControlLabel(_ label: String, prompt: String = "", appName: String? = nil) -> ConsequenceCategory {
        let normalized = normalize(label)
        let promptLower = normalize(prompt)
        let appLower = normalize(appName ?? "")

        if matchesAny(normalized, keywords: deletionKeywords) {
            return .permanentDeletion
        }
        if matchesAny(normalized, keywords: financialKeywords) {
            return .financialTransaction
        }
        if matchesAny(normalized, keywords: outboundKeywords) {
            // Avoid classifying generic "Send feedback" or "Post-processing" wrongly?
            // Still treat explicit send/post/tweet/publish/submit buttons as outbound.
            return .outboundSend
        }
        if matchesAny(normalized, keywords: settingKeywords) &&
            (promptLower.contains("setting") || promptLower.contains("permission") ||
             promptLower.contains("midi") || promptLower.contains("privacy") ||
             appLower.contains("chrome") || appLower.contains("safari") ||
             appLower.contains("settings") || appLower.contains("preferences")) {
            return .settingOrPermissionChange
        }
        if normalized == "delete" || normalized == "remove" {
            if promptLower.contains("permanently") || promptLower.contains("trash") || promptLower.contains("forever") {
                return .permanentDeletion
            }
        }
        return .standardInput
    }

    static func evaluate(action: Action, controlName: String? = nil, context: ReviewContext) -> ReviewDecision {
        // Non-input actions (point, highlight, done) do not mutate desktop state.
        if !action.needsInput {
            return .allow(notice: nil)
        }

        // Separate OS permissions and in-app action toggle from review approval.
        if !context.allowActionsSetting {
            return .missingConsent(requirement: .inAppActionsDisabled,
                                   message: ConsentRequirement.inAppActionsDisabled.guidance)
        }
        if !context.hasAccessibility {
            return .missingConsent(requirement: .accessibility,
                                   message: ConsentRequirement.accessibility.guidance)
        }

        let targetLabel = controlName ?? action.message ?? action.text ?? ""
        var category = classifyControlLabel(targetLabel, prompt: context.prompt, appName: context.appName)

        // Closing, quitting or saving with a shortcut changes an app or a file, so it is reviewed as a file or app action.
        if category == .standardInput, action.action == .key,
           action.text.flatMap(KeyShortcut.named)?.changesFilesOrApps == true {
            category = .systemOrExportEffect
        }

        // Check keyboard submission in an outbound messaging/mail app (e.g. Return/Tab on Send).
        if category == .standardInput, action.action == .key,
           let key = action.text?.lowercased(), ["return", "tab"].contains(key) {
            let promptCategory = classifyControlLabel(context.prompt, prompt: context.prompt, appName: context.appName)
            if promptCategory == .outboundSend {
                category = .outboundSend
            } else if let app = context.appName?.lowercased(),
                      outboundApps.contains(where: { app.contains($0) }),
                      let window = context.windowTitle?.lowercased(),
                      window.contains("compose") || window.contains("new message") || window.contains("post") {
                if key == "return" && context.draftOnly {
                    category = .outboundSend
                }
            }
        }

        // Draft-only automatic block for outbound sends.
        if context.draftOnly && category == .outboundSend {
            let recipientText = context.recipient.map { " to \($0)" } ?? ""
            let appText = context.appName.map { " in \($0)" } ?? ""
            return .block(
                reason: .draftOnlyLimit,
                message: "Blocked outbound send\(recipientText)\(appText): draft-only limit is active.",
                narrowerOption: "Keep composer open as a draft",
                notice: .blocked(label: "Blocked · Draft-only limit", provider: context.provider)
            )
        }

        // Consequential categories ALWAYS require explicit one-use review, even with automaticActionsEnabled.
        if category.alwaysRequiresReview {
            let request = makeRequest(
                category: category,
                actionLabel: controlName.map { "Click “\($0)”" + (context.appName.map { " in \($0)" } ?? "") } ?? action.label,
                context: context,
                shortcutHint: category == .outboundSend ? "Tab to confirm once, or Stop to cancel" : nil
            )
            return .requireReview(request)
        }

        // Standard input and file or app actions: automaticActionsEnabled skips review, otherwise requires review.
        if context.automaticActionsEnabled {
            return .allow(notice: category == .systemOrExportEffect ? .transientShield(provider: context.provider) : nil)
        }

        let actionLabel = controlName.map { "Click “\($0)”" + (context.appName.map { " in \($0)" } ?? "") } ?? action.label
        let request = makeRequest(
            category: category,
            actionLabel: actionLabel,
            context: context,
            shortcutHint: nil,
            requiresExplicitAffirmation: false
        )
        return .requireReview(request)
    }

    static func evaluate(namedClick: NamedClick,
                         resolvedControlName: String? = nil,
                         context: ReviewContext) -> ReviewDecision {
        let controlLabel = resolvedControlName ?? namedClick.label
        var merged = context
        if merged.appName == nil, let app = namedClick.app {
            merged.appName = app
        }
        let synthetic = Action(action: .click, message: controlLabel)
        return evaluate(action: synthetic, controlName: controlLabel, context: merged)
    }

    static func evaluate(command: MacCommand, context: ReviewContext) -> ReviewDecision {
        switch command.action {
        case .answer, .open:
            return .allow(notice: nil)
        case .bar, .donut, .pie, .document, .reveal:
            // Local file creation / export / Finder reveal:
            // Show transient safety-check shield (SD-40) when automatic or local tools, or require review when manual.
            let changeDescription: String
            switch command.action {
            case .bar:
                changeDescription = "Create bar chart “\(command.title ?? "Bar chart")” in ~/Airglide"
            case .donut:
                changeDescription = "Create donut chart “\(command.title ?? "Donut chart")” in ~/Airglide"
            case .pie:
                changeDescription = "Create pie chart “\(command.title ?? "Pie chart")” in ~/Airglide"
            case .document:
                changeDescription = "Write local note “\(command.title ?? "Notes")” in TextEdit"
            case .reveal:
                changeDescription = "Open Airglide output folder in Finder"
            case .calculate, .open, .answer:
                changeDescription = command.action.progress
            }
            if context.automaticActionsEnabled || context.provider == .tools || context.provider == .demo {
                return .allow(notice: .transientShield(label: "Safety check", provider: context.provider))
            }
            var merged = context
            if merged.proposedChange == nil { merged.proposedChange = changeDescription }
            let request = makeRequest(
                category: .systemOrExportEffect,
                actionLabel: command.action.progress,
                context: merged,
                shortcutHint: nil,
                requiresExplicitAffirmation: false
            )
            return .requireReview(request)
        case .calculate:
            if !context.hasAccessibility {
                // Local arithmetic can still evaluate without Accessibility (see MacTools.swift).
                return .allow(notice: nil)
            }
            if context.automaticActionsEnabled || context.provider == .tools || context.provider == .demo {
                return .allow(notice: nil)
            }
            var merged = context
            if merged.proposedChange == nil, let expr = command.text {
                merged.proposedChange = "Enter calculation “\(expr)” in Calculator"
            }
            let request = makeRequest(
                category: .standardInput,
                actionLabel: command.action.progress,
                context: merged,
                shortcutHint: nil,
                requiresExplicitAffirmation: false
            )
            return .requireReview(request)
        }
    }

    static func evaluateHistoryExposure(entries: [TaskHistoryEntry],
                                        context: ReviewContext) -> HistoryReviewDecision {
        let privateEntries = entries.filter(\.isPrivate)
        let publicEntries = entries.filter { !$0.isPrivate }

        guard !privateEntries.isEmpty else {
            return .allow(entries: entries)
        }

        let scopeReason = context.isScreenShared
            ? "earlier private project work would be visible while sharing your screen"
            : "earlier private project work would be exposed"
        let message = "Automatic review blocked the list: \(scopeReason). May I include it?"
        let narrowerLabel = context.isScreenShared
            ? "Show current shared-session history only"
            : "Show non-private history only"

        let request = ReviewRequest(
            category: .historyDisclosure,
            title: "Include private task history?",
            summary: "\(privateEntries.count) private item(s) withheld; \(publicEntries.count) shareable item(s) available.",
            recipient: context.isScreenShared ? "Visible on shared screen" : nil,
            proposedChange: "Reveal \(privateEntries.count) private history item(s)",
            appName: context.appName ?? "Airglide",
            actionLabel: "Expose private task history",
            options: [.approveOnce, .useNarrowerScope(narrowerLabel), .dismiss],
            shortcutHint: nil,
            requiresExplicitAffirmation: true,
            targetFingerprint: context.targetFingerprint,
            dataBoundary: .actionableReview(label: "History review", provider: context.provider)
        )

        return .restricted(
            message: message,
            narrowerOptionLabel: narrowerLabel,
            narrowerEntries: publicEntries,
            approvalRequest: request,
            notice: .blocked(label: "Private history restricted", provider: context.provider)
        )
    }

    static func evaluateSettingChange(appName: String,
                                      settingName: String,
                                      from currentValue: String,
                                      to proposedValue: String,
                                      context: ReviewContext) -> ReviewDecision {
        if !context.allowActionsSetting {
            return .missingConsent(requirement: .inAppActionsDisabled,
                                   message: ConsentRequirement.inAppActionsDisabled.guidance)
        }
        if !context.hasAccessibility {
            return .missingConsent(requirement: .accessibility,
                                   message: ConsentRequirement.accessibility.guidance)
        }

        let change = "\(settingName): \(currentValue) → \(proposedValue)"
        var merged = context
        merged.appName = appName
        merged.proposedChange = change

        let request = makeRequest(
            category: .settingOrPermissionChange,
            actionLabel: "Change \(settingName) in \(appName)",
            context: merged,
            shortcutHint: nil,
            requiresExplicitAffirmation: true
        )
        return .requireReview(request)
    }

    static func verifySettingChange(expected: String,
                                    observed: String?,
                                    previous: String,
                                    stillPending: Bool) -> SettingVerificationResult {
        if stillPending {
            return .stillPending(observed: observed)
        }
        guard let observed else {
            return .unreadable
        }
        if observed.caseInsensitiveCompare(expected) == .orderedSame {
            return .verified(finalValue: observed)
        }
        if observed.caseInsensitiveCompare(previous) == .orderedSame {
            return .unchanged(observed: observed)
        }
        return .unexpected(expected: expected, observed: observed)
    }

    static func evaluateSpokenResponse(_ utterance: String,
                                       for request: ReviewRequest) -> SpokenReviewInterpretation {
        let cleaned = normalize(utterance)
        guard !cleaned.isEmpty else { return .unrelated }

        let cancelPhrases = ["stop", "cancel", "abort", "never mind", "nevermind", "hold on", "wait"]
        if cancelPhrases.contains(where: { cleaned == $0 || cleaned.hasPrefix($0 + " ") }) {
            return .explicitCancel
        }

        let denyPhrases = ["no", "nope", "dismiss", "deny", "don't", "do not", "reject", "skip"]
        if denyPhrases.contains(where: { cleaned == $0 || cleaned.hasPrefix($0 + " ") }) {
            return .explicitDeny
        }

        let explicitApprovePhrases = [
            "approve", "approve once", "allow once", "yes send", "yes send it",
            "yes approve", "go ahead and send", "confirm", "yes go ahead", "send it"
        ]
        if explicitApprovePhrases.contains(cleaned) {
            return .explicitApprove
        }

        let softAssentPhrases = ["yes", "yeah", "yep", "sure", "ok", "okay", "uh huh", "maybe", "i guess", "fine"]
        if softAssentPhrases.contains(where: { cleaned == $0 || cleaned.contains(" " + $0) || cleaned.hasPrefix($0 + " ") }) {
            if request.requiresExplicitAffirmation {
                return .ambiguousAssent(
                    note: "Spoken assent “\(utterance)” was ambiguous for \(request.category.displayName.lowercased()). Choose Approve once or Dismiss."
                )
            }
            return .explicitApprove
        }

        return .unrelated
    }

    private static func makeRequest(category: ConsequenceCategory,
                                    actionLabel: String,
                                    context: ReviewContext,
                                    shortcutHint: String?,
                                    requiresExplicitAffirmation: Bool = true) -> ReviewRequest {
        var summaryParts: [String] = []
        if let recipient = context.recipient, !recipient.isEmpty {
            summaryParts.append("Recipient: \(recipient)")
        }
        if let change = context.proposedChange, !change.isEmpty {
            summaryParts.append("Change: \(change)")
        }
        if let app = context.appName, !app.isEmpty, summaryParts.isEmpty {
            summaryParts.append("App: \(app)")
        }
        if let window = context.windowTitle, !window.isEmpty {
            summaryParts.append("Window: \(window)")
        }
        let summary = summaryParts.isEmpty ? actionLabel : summaryParts.joined(separator: " · ")

        let title: String
        switch category {
        case .outboundSend:
            if let recipient = context.recipient, !recipient.isEmpty {
                title = "Review send to \(recipient)"
            } else {
                title = "Review outbound send"
            }
        case .permanentDeletion:
            title = "Review permanent deletion"
        case .financialTransaction:
            title = "Review purchase or payment"
        case .settingOrPermissionChange:
            title = "Review setting change"
        case .historyDisclosure:
            title = "Review history disclosure"
        case .systemOrExportEffect:
            title = "Review file action"
        case .standardInput:
            title = "Approve action once"
        }

        return ReviewRequest(
            category: category,
            title: title,
            summary: summary,
            recipient: context.recipient,
            proposedChange: context.proposedChange,
            appName: context.appName,
            actionLabel: actionLabel,
            options: [.approveOnce, .dismiss],
            shortcutHint: shortcutHint,
            requiresExplicitAffirmation: requiresExplicitAffirmation,
            targetFingerprint: context.targetFingerprint,
            dataBoundary: .actionableReview(label: title, provider: context.provider)
        )
    }

    private static func normalize(_ text: String) -> String {
        text.lowercased()
            .trimmingCharacters(in: CharacterSet.whitespacesAndNewlines.union(.punctuationCharacters))
            .replacingOccurrences(of: #"\s+"#, with: " ", options: .regularExpression)
    }

    private static func matchesAny(_ text: String, keywords: [String]) -> Bool {
        guard !text.isEmpty else { return false }
        for keyword in keywords {
            if text == keyword { return true }
            let escaped = NSRegularExpression.escapedPattern(for: keyword)
            if text.range(of: #"\b"# + escaped + #"\b"#, options: .regularExpression) != nil {
                return true
            }
        }
        return false
    }
}

@MainActor
final class ReviewGate: ObservableObject {
    @Published private(set) var activeRequest: ReviewRequest?
    @Published private(set) var activeWorkerID: UUID?
    @Published private(set) var statusNote: String?

    private var continuation: CheckedContinuation<ApprovalResolution, Never>?
    private var consumedTicketIDs: Set<UUID> = []
    private var issuedTicketIDs: Set<UUID> = []
    private let ticketLifetime: TimeInterval

    init(ticketLifetime: TimeInterval = 30) {
        self.ticketLifetime = ticketLifetime
    }

    func requestApproval(_ request: ReviewRequest, workerID: UUID? = nil) async -> ApprovalResolution {
        if Task.isCancelled { return .cancelled }

        // If a prior request is still open, cancel it cleanly before starting a new one.
        if activeRequest != nil {
            finish(.cancelled)
        }

        activeRequest = request
        activeWorkerID = workerID
        statusNote = nil

        return await withTaskCancellationHandler {
            await withCheckedContinuation { cont in
                self.continuation = cont
            }
        } onCancel: {
            Task { @MainActor [weak self] in
                guard let self, self.activeRequest?.id == request.id else { return }
                self.finish(.cancelled)
            }
        }
    }

    @discardableResult
    func resolve(requestID: UUID, input: ReviewResolutionInput, now: Date = Date()) -> Bool {
        guard let request = activeRequest, request.id == requestID else { return false }

        switch input {
        case .pointerHover:
            // SD-69: Pointer passing over Approve or Dismiss never counts as approval.
            return false

        case .explicitApprove(let source):
            let ticket = ApprovalTicket(
                requestID: request.id,
                category: request.category,
                source: source,
                targetFingerprint: request.targetFingerprint,
                issuedAt: now,
                expiresAt: now.addingTimeInterval(ticketLifetime)
            )
            issuedTicketIDs.insert(ticket.requestID)
            finish(.approved(ticket))
            return true

        case .spokenUtterance(let utterance):
            switch ReviewPolicy.evaluateSpokenResponse(utterance, for: request) {
            case .explicitApprove:
                return resolve(requestID: requestID, input: .explicitApprove(source: .explicitSpeech), now: now)
            case .explicitDeny:
                finish(.denied)
                return true
            case .explicitCancel:
                finish(.cancelled)
                return true
            case .ambiguousAssent(let note):
                statusNote = note
                return false
            case .unrelated:
                return false
            }

        case .selectNarrowerOption(let label):
            guard request.options.contains(.useNarrowerScope(label)) else { return false }
            finish(.narrowerScope(label))
            return true

        case .deny:
            finish(.denied)
            return true

        case .cancel:
            finish(.cancelled)
            return true
        }
    }

    func invalidateIfTargetChanged(currentTarget: TargetFingerprint) -> Bool {
        guard let request = activeRequest,
              let expected = request.targetFingerprint,
              !expected.matches(currentTarget) else {
            return false
        }
        finish(.invalidated("The target window or control changed during review. Try again."))
        return true
    }

    func cancelPending(workerID: UUID? = nil) {
        if let workerID, activeWorkerID != workerID { return }
        guard activeRequest != nil else { return }
        finish(.cancelled)
    }

    func consume(_ ticket: ApprovalTicket,
                 currentTarget: TargetFingerprint? = nil,
                 now: Date = Date()) throws {
        guard issuedTicketIDs.contains(ticket.requestID) else {
            throw UserIssue("Approval token is not valid for this review session.")
        }
        guard !consumedTicketIDs.contains(ticket.requestID) else {
            throw UserIssue("This one-use approval was already spent. Request a new approval before retrying.")
        }
        consumedTicketIDs.insert(ticket.requestID)

        if let expiresAt = ticket.expiresAt, now > expiresAt {
            throw UserIssue("Approval expired before the action ran. Please approve again.")
        }
        if let expected = ticket.targetFingerprint {
            guard let currentTarget, expected.matches(currentTarget) else {
                throw UserIssue("The target window or control changed after approval. Action stopped.")
            }
        }
    }

    func isConsumed(_ requestID: UUID) -> Bool {
        consumedTicketIDs.contains(requestID)
    }

    private func finish(_ resolution: ApprovalResolution) {
        let cont = continuation
        continuation = nil
        activeRequest = nil
        activeWorkerID = nil
        statusNote = nil
        cont?.resume(returning: resolution)
    }
}
