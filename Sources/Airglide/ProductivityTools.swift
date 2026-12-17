import AppKit
import Foundation

// MARK: - Strict Intent Parser

enum ProductivityIntent: Equatable, Sendable {
    // SD-22 · Mail drafting & recipient choice
    case draftEmail(recipientQuery: String?, subject: String?, bodyText: String?, includeHaiku: Bool)
    case resolveRecipient(query: String)
    case setSubject(String)
    case dictateBody(text: String, includeHaiku: Bool)
    case reviseHaiku(requiredWord: String)
    case attemptSendEmail

    // SD-23 · Rich text, suggestions & draft recovery
    case underlineTerm(String)
    case suggestAdditions
    case distinctParagraphFonts
    case applyOxfordComma
    case closeDraft
    case recoverDraft

    // SD-25 · Calendar reading & rescheduling
    case showCalendar
    case inspectCalendarEvent(title: String)
    case rescheduleCalendarEvent(title: String, targetDay: String, targetTimeMinute: Int?)
    case undoCalendarMove

    // SD-26 · Recipe extraction & order review
    case extractRecipeIngredients(inlineOrPath: String?)
    case requestOrderReview(storeName: String?)
    case attemptExternalPurchase

    // SD-28 · Inbox triage & link navigation
    case triageInbox
    case openInboxEmail(senderOrSubject: String)
    case openEmailLink
    case clearTriageSuggestions

    // SD-45 · Analytics, tab reuse & social draft-only
    case reuseBrowserTab(query: String)
    case exportAnalyticsCSV(rangeStart: String?, rangeEnd: String?, targetDocument: String?)
    case draftSocialPost(platform: String, text: String?, enforceDraftOnly: Bool)
    case attemptPublishSocialPost

    var reviewDescriptor: ProductivityReviewDescriptor {
        switch self {
        case .draftEmail, .resolveRecipient, .setSubject, .dictateBody, .reviseHaiku:
            return ProductivityReviewDescriptor(
                domain: .mailDraft,
                summary: "Update local email draft (remains unsent)",
                isConsequential: false,
                requiresDraftOnlyGuard: true,
                blocksExternalTransmission: false
            )
        case .attemptSendEmail:
            return ProductivityReviewDescriptor(
                domain: .mailDraft,
                summary: "External email send blocked by draft-only policy",
                isConsequential: true,
                requiresDraftOnlyGuard: true,
                blocksExternalTransmission: true
            )
        case .underlineTerm, .suggestAdditions, .distinctParagraphFonts, .applyOxfordComma, .closeDraft, .recoverDraft:
            return ProductivityReviewDescriptor(
                domain: .mailRichText,
                summary: "Format or recover local email draft",
                isConsequential: false,
                requiresDraftOnlyGuard: true,
                blocksExternalTransmission: false
            )
        case .showCalendar, .inspectCalendarEvent:
            return ProductivityReviewDescriptor(
                domain: .calendar,
                summary: "Read local calendar events",
                isConsequential: false,
                requiresDraftOnlyGuard: false,
                blocksExternalTransmission: false
            )
        case .rescheduleCalendarEvent, .undoCalendarMove:
            return ProductivityReviewDescriptor(
                domain: .calendar,
                summary: "Reschedule local calendar event without sending external invites",
                isConsequential: true,
                requiresDraftOnlyGuard: true,
                blocksExternalTransmission: false
            )
        case .extractRecipeIngredients:
            return ProductivityReviewDescriptor(
                domain: .recipeOrder,
                summary: "Extract recipe ingredients into structured list",
                isConsequential: false,
                requiresDraftOnlyGuard: false,
                blocksExternalTransmission: false
            )
        case .requestOrderReview:
            return ProductivityReviewDescriptor(
                domain: .recipeOrder,
                summary: "Prepare local order cart stopped at review",
                isConsequential: true,
                requiresDraftOnlyGuard: true,
                blocksExternalTransmission: false
            )
        case .attemptExternalPurchase:
            return ProductivityReviewDescriptor(
                domain: .recipeOrder,
                summary: "External purchase blocked; stop at order review",
                isConsequential: true,
                requiresDraftOnlyGuard: true,
                blocksExternalTransmission: true
            )
        case .triageInbox, .openInboxEmail, .clearTriageSuggestions:
            return ProductivityReviewDescriptor(
                domain: .inboxTriage,
                summary: "Read or triage local inbox without deleting messages",
                isConsequential: false,
                requiresDraftOnlyGuard: false,
                blocksExternalTransmission: false
            )
        case .openEmailLink:
            return ProductivityReviewDescriptor(
                domain: .inboxTriage,
                summary: "Open validated link from active email",
                isConsequential: true,
                requiresDraftOnlyGuard: false,
                blocksExternalTransmission: false
            )
        case .reuseBrowserTab, .exportAnalyticsCSV:
            return ProductivityReviewDescriptor(
                domain: .analyticsTransfer,
                summary: "Reuse existing tab and export filtered analytics CSV/document",
                isConsequential: false,
                requiresDraftOnlyGuard: true,
                blocksExternalTransmission: false
            )
        case .draftSocialPost:
            return ProductivityReviewDescriptor(
                domain: .socialDraft,
                summary: "Draft social post locally without posting",
                isConsequential: false,
                requiresDraftOnlyGuard: true,
                blocksExternalTransmission: false
            )
        case .attemptPublishSocialPost:
            return ProductivityReviewDescriptor(
                domain: .socialDraft,
                summary: "External social post blocked by draft-only policy",
                isConsequential: true,
                requiresDraftOnlyGuard: true,
                blocksExternalTransmission: true
            )
        }
    }

    static func parse(_ rawInput: String) -> ProductivityIntent? {
        let trimmed = rawInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, trimmed.count <= 4000 else { return nil }
        let normalized = trimmed
            .replacingOccurrences(of: "’", with: "'")
            .replacingOccurrences(of: "‘", with: "'")
            .replacingOccurrences(of: "“", with: "\"")
            .replacingOccurrences(of: "”", with: "\"")
        let lower = normalized.lowercased()
        let cleaned = lower.trimmingCharacters(in: CharacterSet(charactersIn: ".!? "))

        // 1. Blocked external sends / purchases / posts (check before draft verbs)
        if cleaned.range(of: #"^(?:please )?(?:send|submit|deliver)(?: the| this)? (?:email|mail|draft|message)$"#, options: .regularExpression) != nil {
            return .attemptSendEmail
        }
        if cleaned.range(of: #"^(?:please )?(?:buy now|place(?: the)? order|complete(?: the)? checkout|confirm(?: the)? purchase|pay now|submit(?: the)? order)$"#, options: .regularExpression) != nil {
            return .attemptExternalPurchase
        }
        if cleaned.range(of: #"^(?:please )?(?:post|publish|submit|send)(?: the| this)? (?:tweet|post)$"#, options: .regularExpression) != nil {
            return .attemptPublishSocialPost
        }

        // 2. SD-45 Social draft-only constraint
        if cleaned.contains("don't post the tweet") || cleaned.contains("do not post the tweet") ||
           cleaned.range(of: #"^(?:please )?(?:just )?draft (?:a |the )?tweet\b"#, options: .regularExpression) != nil {
            var text: String?
            if let range = normalized.range(of: #"(?i)(?:saying|text:?)\s+(.+?)(?:,\s*don't post.*|$)"#, options: .regularExpression) {
                let matched = String(normalized[range])
                if let prefix = matched.range(of: #"(?i)^(?:saying|text:?)\s+"#, options: .regularExpression) {
                    var body = String(matched[prefix.upperBound...])
                    if let stop = body.range(of: #"(?i),?\s*(?:just )?(?:don't|do not) post.*$"#, options: .regularExpression) {
                        body = String(body[..<stop.lowerBound])
                    }
                    let stripped = body.trimmingCharacters(in: CharacterSet(charactersIn: " \"'."))
                    if !stripped.isEmpty { text = stripped }
                }
            }
            let enforce = lower.contains("don't post") || lower.contains("do not post") || lower.contains("just draft")
            return .draftSocialPost(platform: "X", text: text, enforceDraftOnly: enforce)
        }

        // 3. SD-22 Email drafting & recipient choice
        if let subjectMatch = capture(normalized, pattern: #"(?i)^(?:please )?(?:make|set|change) the subject(?: to)?\s+["']?(.+?)["']?[.!?]?$"#) {
            return .setSubject(subjectMatch)
        }
        if let wordMatch = capture(normalized, pattern: #"(?i)^(?:please )?use the word\s+["']?([A-Za-z0-9_-]+)["']?\s+in the haiku[.!?]?$"#) {
            return .reviseHaiku(requiredWord: wordMatch)
        }
        if let recipientMatch = capture(normalized, pattern: #"(?i)^(?:please )?(?:pick|choose|select|set|change) (?:recipient|contact)(?: to)?\s+(.+?)[.!?]?$"#) {
            return .resolveRecipient(query: recipientMatch)
        }
        if let bodyMatch = capture(normalized, pattern: #"(?is)^(?:please )?(?:dictate|write in the email|email body:?)\s+(.+)$"#) {
            return .dictateBody(text: bodyMatch, includeHaiku: lower.contains("haiku"))
        }
        if cleaned.range(of: #"^(?:please |can you |could you )?(?:draft|compose|start|create|write) (?:a |an |new )?(?:email|mail)\b"#, options: .regularExpression) != nil {
            let recipient = capture(normalized, pattern: #"(?i)\bto\s+([A-Za-z0-9._%+-]+(?:@[A-Za-z0-9.-]+\.[A-Za-z]{2,}|(?:\s+[A-Za-z]+)?))(?=\s+(?:about|with|saying|subject)|[.!?]?$)"#)
            let subject = capture(normalized, pattern: #"(?i)\b(?:about|subject)\s+["']?([^"'.!?\n]+)["']?"#)
            let body = capture(normalized, pattern: #"(?is)\bsaying\s+(.+)$"#)
            return .draftEmail(recipientQuery: recipient, subject: subject, bodyText: body, includeHaiku: lower.contains("haiku"))
        }

        // 4. SD-23 Rich text, suggestions & draft recovery
        if let term = capture(normalized, pattern: #"(?i)^(?:please |can you |could you )?underline (?:every instance of |all instances of |the word )?["']?(.+?)["']?[.!?]?$"#) {
            return .underlineTerm(term)
        }
        if cleaned == "what else should we say" || cleaned == "what else should i say" || cleaned == "suggest what else to say" {
            return .suggestAdditions
        }
        if cleaned.range(of: #"^(?:please |can you |could you )?make each paragraph (?:its own|a different) font$"#, options: .regularExpression) != nil {
            return .distinctParagraphFonts
        }
        if cleaned.range(of: #"^(?:please |can you |could you )?(?:add|use|fix)(?: an| the)? oxford commas?$"#, options: .regularExpression) != nil {
            return .applyOxfordComma
        }
        if cleaned.range(of: #"^(?:close|lose|dismiss) (?:the )?(?:compose|draft)$"#, options: .regularExpression) != nil {
            return .closeDraft
        }
        if cleaned.range(of: #"^(?:please |can you |could you )?(?:reopen|recover|restore|open) (?:the )?drafts?$"#, options: .regularExpression) != nil {
            return .recoverDraft
        }

        // 5. SD-25 Calendar reading & rescheduling
        if cleaned.range(of: #"^(?:please |can you |could you )?(?:let me see|show|read|open|check) (?:my |the )?calendar$"#, options: .regularExpression) != nil {
            return .showCalendar
        }
        if cleaned.range(of: #"^(?:please )?(?:undo|revert)(?: the)? calendar(?: move| reschedule)?$"#, options: .regularExpression) != nil {
            return .undoCalendarMove
        }
        if let inspectTitle = capture(normalized, pattern: #"(?i)^(?:please |can you |could you )?(?:inspect|show details for|check details for) (?:calendar event )?["']?(.+?)["']?(?: on(?: my| the)? calendar)?[.!?]?$"#) {
            return .inspectCalendarEvent(title: inspectTitle)
        }
        if let moveMatch = parseReschedule(normalized) {
            return moveMatch
        }

        // 6. SD-26 Recipe extraction & order review
        if cleaned.range(of: #"^(?:please |can you |could you )?(?:make it a list with all the ingredients|list all the ingredients|extract ingredients|read(?: the)? recipe)\b"#, options: .regularExpression) != nil {
            let payload = capture(normalized, pattern: #"(?is)(?:from|recipe:?)\s+(.+)$"#)
            return .extractRecipeIngredients(inlineOrPath: payload)
        }
        if cleaned.range(of: #"^(?:please |can you |could you )?(?:order (?:these |the )?ingredients|request an order(?: for(?: the| these)? ingredients)?|checkout(?: the)? ingredients|prepare(?: an)? order(?: review)?)\b"#, options: .regularExpression) != nil {
            let store = capture(normalized, pattern: #"(?i)\bfrom\s+([A-Za-z0-9 &'-]+)[.!?]?$"#)
            return .requestOrderReview(storeName: store)
        }

        // 7. SD-28 Inbox triage & link navigation
        if cleaned.range(of: #"^(?:what should i prioritize(?: right now)?|(?:please |can you |could you )?(?:triage|prioritize) (?:my )?(?:inbox|emails|mail))$"#, options: .regularExpression) != nil {
            return .triageInbox
        }
        if cleaned.range(of: #"^(?:please )?clear (?:the )?(?:priority|triage) suggestions$"#, options: .regularExpression) != nil {
            return .clearTriageSuggestions
        }
        if let sender = capture(normalized, pattern: #"(?i)^(?:please |can you |could you )?open(?: up)?\s+([A-Za-z][A-Za-z0-9 ._-]{0,40}?)'s\s+(?:email|mail|message)[.!?]?$"#) {
            return .openInboxEmail(senderOrSubject: sender)
        }
        if let sender = capture(normalized, pattern: #"(?i)^(?:please |can you |could you )?open(?: the)? (?:email|mail|message) (?:from|about)\s+(.+?)[.!?]?$"#) {
            return .openInboxEmail(senderOrSubject: sender)
        }
        if cleaned.range(of: #"^(?:please |can you |could you )?(?:click|open|follow)(?: on)? the link(?: in (?:the |this )?email)?$"#, options: .regularExpression) != nil {
            return .openEmailLink
        }

        // 8. SD-45 Tab reuse & analytics CSV transfer
        // "Switch to the next tab" names a place among the tabs, not a tab to reuse, so it is no tab query.
        if let tabQuery = capture(normalized, pattern: #"(?i)^(?:please |can you |could you )?(?:reuse|switch to)(?: the)?(?: existing)?\s+(.+?)\s+tab[.!?]?$"#),
           !tabPlaces.contains(tabQuery.lowercased()) {
            return .reuseBrowserTab(query: tabQuery)
        }
        if cleaned.range(of: #"^(?:please |can you |could you )?(?:export(?: it| analytics| the analytics)? as a? ?csv|transfer .*?(?:posts|analytics).*?(?:to|into) .+)$"#, options: .regularExpression) != nil {
            let explicitRange = parseDateRange(normalized)
            let doc = capture(normalized, pattern: #"(?i)\b(?:to|into)\s+["']?([A-Za-z0-9 _-]+(?:Document|Doc|Report))["']?"#)
            return .exportAnalyticsCSV(rangeStart: explicitRange?.0, rangeEnd: explicitRange?.1, targetDocument: doc)
        }

        return nil
    }

    private static let tabPlaces: Set<String> = ["next", "previous", "prior", "last", "first", "other", "new", "a new",
                                                 "another", "left", "right", "same"]

    private static func capture(_ text: String, pattern: String) -> String? {
        guard let regex = try? NSRegularExpression(pattern: pattern),
              let match = regex.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)),
              match.numberOfRanges >= 2,
              let range = Range(match.range(at: 1), in: text) else { return nil }
        let value = text[range].trimmingCharacters(in: .whitespacesAndNewlines)
        return value.isEmpty ? nil : value
    }

    private static let rescheduleLead = #"(?i)^(?:please |can you |could you )?(?:move|reschedule)\s+(?:the\s+)?["']?(.+?)["']?\s+to\s+(tomorrow|monday|tuesday|wednesday|thursday|friday|saturday|sunday)"#

    private static func parseReschedule(_ text: String) -> ProductivityIntent? {
        let pattern = rescheduleLead + #"(?:\s+at\s+(\d{1,2})(?::(\d{2}))?)?[.!?]?$"#
        guard let regex = try? NSRegularExpression(pattern: pattern),
              let match = regex.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)),
              match.numberOfRanges >= 3,
              let titleRange = Range(match.range(at: 1), in: text),
              let dayRange = Range(match.range(at: 2), in: text) else { return parseSpokenReschedule(text) }
        let title = text[titleRange].trimmingCharacters(in: .whitespacesAndNewlines)
        let day = text[dayRange].trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        var targetMinute: Int?
        if match.numberOfRanges >= 4, let hourRange = Range(match.range(at: 3), in: text),
           let hour = Int(text[hourRange]), (0...23).contains(hour) {
            var minute = 0
            if match.numberOfRanges >= 5, let minRange = Range(match.range(at: 4), in: text),
               let parsedMin = Int(text[minRange]), (0...59).contains(parsedMin) {
                minute = parsedMin
            }
            targetMinute = hour * 60 + minute
        }
        guard !title.isEmpty else { return nil }
        return .rescheduleCalendarEvent(title: title, targetDay: day, targetTimeMinute: targetMinute)
    }

    // Speech recognizers rarely write the colon in a time, so "at 10.30", "at 10 30", "at 1030" and
    // "at 10.30 p.m." move the event too, when the digits make a valid time.
    private static func parseSpokenReschedule(_ text: String) -> ProductivityIntent? {
        guard let regex = try? NSRegularExpression(pattern: rescheduleLead + #"\s+at\s+(.+?)[.!?]?$"#),
              let match = regex.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)),
              let titleRange = Range(match.range(at: 1), in: text),
              let dayRange = Range(match.range(at: 2), in: text),
              let timeRange = Range(match.range(at: 3), in: text),
              let time = SpokenTime.digits(String(text[timeRange])) else { return nil }
        let title = text[titleRange].trimmingCharacters(in: .whitespacesAndNewlines)
        let day = text[dayRange].trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !title.isEmpty else { return nil }
        return .rescheduleCalendarEvent(title: title, targetDay: day, targetTimeMinute: time.hour * 60 + time.minute)
    }

    private static func parseDateRange(_ text: String) -> (String, String)? {
        let isoPattern = #"(\d{4}-\d{2}-\d{2})\s*(?:to|\.\.|-|–)\s*(\d{4}-\d{2}-\d{2})"#
        if let regex = try? NSRegularExpression(pattern: isoPattern),
           let match = regex.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)),
           let r1 = Range(match.range(at: 1), in: text),
           let r2 = Range(match.range(at: 2), in: text) {
            return (String(text[r1]), String(text[r2]))
        }
        return nil
    }
}

// MARK: - ProductivityTools (N16 Contract Owner)

@MainActor
final class ProductivityTools {
    private let storageOverride: URL?
    private let host: any ProductivityHost
    var expectedHostApp: String?

    // SD-22 & SD-23 state
    private(set) var contacts: [MailContact]
    private(set) var activeDraft: EmailDraft?
    private(set) var recoverableDrafts: [String: EmailDraft] = [:]

    // SD-25 state
    private(set) var calendarEvents: [CalendarEventItem]
    private(set) var focusedCalendarEventID: String?
    private(set) var lastCalendarMove: CalendarMoveReceipt?
    private var previousCalendarSnapshot: [CalendarEventItem]?

    // SD-26 state
    private(set) var recipeSourceText: String
    private(set) var recipeTitle: String
    private(set) var lastRecipeExtraction: RecipeExtractionResult?
    private(set) var lastOrderReview: OrderReviewState?

    // SD-28 state
    private(set) var inboxMessages: [InboxMessage]
    private(set) var lastTriage: InboxTriageResult?
    private(set) var highlightedMessageID: String?
    private(set) var activeReaderMessageID: String?
    private(set) var lastOpenedLink: String?

    // SD-45 state
    private(set) var browserTabs: [BrowserTab]
    private(set) var analyticsRows: [AnalyticsRow]
    private(set) var existingReportRangeDescription: String?
    private(set) var lastAnalyticsTransfer: AnalyticsTransferResult?
    private(set) var socialDraft: SocialDraftState?

    private static let distinctFonts = ["Comic Sans MS", "Georgia", "Trebuchet MS", "Wide"]

    /// Required contract initializer (one instance per conversation).
    convenience init() {
        self.init(storageDirectory: nil, host: MacProductivityHost())
    }

    init(storageDirectory: URL? = nil, host: (any ProductivityHost)? = nil) {
        self.storageOverride = storageDirectory
        self.host = host ?? MacProductivityHost()

        contacts = []
        calendarEvents = []
        recipeTitle = "Recipe"
        recipeSourceText = ""
        inboxMessages = []
        browserTabs = []
        self.analyticsRows = []
        self.existingReportRangeDescription = nil
    }

    /// Strict actionable intent check required by Swift contract v1.
    static func accepts(_ input: String) -> Bool {
        ProductivityIntent.parse(input) != nil
    }

    /// N15 coordination hook: inspect consequential / draft-only classification before execution.
    static func reviewDescriptor(for input: String) -> ProductivityReviewDescriptor? {
        ProductivityIntent.parse(input)?.reviewDescriptor
    }

    /// Copy per-worker state cleanly for parallel assistants.
    func fork() -> ProductivityTools {
        let copy = ProductivityTools(storageDirectory: storageOverride, host: host)
        copy.expectedHostApp = expectedHostApp
        copy.contacts = contacts
        copy.activeDraft = activeDraft
        copy.recoverableDrafts = recoverableDrafts
        copy.calendarEvents = calendarEvents
        copy.focusedCalendarEventID = focusedCalendarEventID
        copy.lastCalendarMove = lastCalendarMove
        copy.previousCalendarSnapshot = previousCalendarSnapshot
        copy.recipeSourceText = recipeSourceText
        copy.recipeTitle = recipeTitle
        copy.lastRecipeExtraction = lastRecipeExtraction
        copy.lastOrderReview = lastOrderReview
        copy.inboxMessages = inboxMessages
        copy.lastTriage = lastTriage
        copy.highlightedMessageID = highlightedMessageID
        copy.activeReaderMessageID = activeReaderMessageID
        copy.lastOpenedLink = lastOpenedLink
        copy.browserTabs = browserTabs
        copy.analyticsRows = analyticsRows
        copy.existingReportRangeDescription = existingReportRangeDescription
        copy.lastAnalyticsTransfer = lastAnalyticsTransfer
        copy.socialDraft = socialDraft
        return copy
    }

    // MARK: - Fixture / Model-Facing Configuration APIs

    func configureContacts(_ contacts: [MailContact]) {
        self.contacts = contacts
    }

    func configureCalendar(_ events: [CalendarEventItem]) {
        self.calendarEvents = events
        self.lastCalendarMove = nil
        self.focusedCalendarEventID = nil
        self.previousCalendarSnapshot = nil
    }

    func configureRecipe(title: String, text: String) {
        lastRecipeExtraction = nil
        lastOrderReview = nil
        self.recipeTitle = title
        self.recipeSourceText = text
    }

    func configureInbox(_ messages: [InboxMessage]) {
        self.inboxMessages = messages
        self.lastTriage = nil
        self.highlightedMessageID = nil
        self.activeReaderMessageID = nil
    }

    func configureBrowserTabs(_ tabs: [BrowserTab]) {
        self.browserTabs = tabs
    }

    func configureAnalytics(rows: [AnalyticsRow], existingReportRange: String? = nil) {
        self.analyticsRows = rows
        self.existingReportRangeDescription = existingReportRange
    }

    // MARK: - Main Contract Entry Point

    func perform(_ input: String, display: Desktop) async throws -> String {
        try Task.checkCancellation()
        guard let intent = ProductivityIntent.parse(input) else {
            throw UserIssue("Unsupported productivity request.")
        }

        let descriptor = intent.reviewDescriptor
        try host.verifyAccess(for: descriptor.domain)
        try host.verifyTarget(expectedApp: expectedHostApp, display: display)
        try Task.checkCancellation()

        switch intent {
        case .draftEmail(let recipientQuery, let subject, let bodyText, let includeHaiku):
            return try await handleDraftEmail(
                recipientQuery: recipientQuery,
                subject: subject,
                bodyText: bodyText,
                includeHaiku: includeHaiku,
                display: display
            )
        case .resolveRecipient(let query):
            return try await handleResolveRecipient(query: query, display: display)
        case .setSubject(let subject):
            return try await handleSetSubject(subject, display: display)
        case .dictateBody(let text, let includeHaiku):
            return try await handleDictateBody(text: text, includeHaiku: includeHaiku, display: display)
        case .reviseHaiku(let requiredWord):
            return try await handleReviseHaiku(requiredWord: requiredWord, display: display)
        case .attemptSendEmail:
            throw UserIssue("Automatic email sending is disabled. Review and send the unsent draft yourself.")

        case .underlineTerm(let term):
            return try await handleUnderlineTerm(term, display: display)
        case .suggestAdditions:
            return try await handleSuggestAdditions(display: display)
        case .distinctParagraphFonts:
            return try await handleDistinctParagraphFonts(display: display)
        case .applyOxfordComma:
            return try await handleApplyOxfordComma(display: display)
        case .closeDraft:
            return try handleCloseDraft()
        case .recoverDraft:
            return try await handleRecoverDraft(display: display)

        case .showCalendar:
            return handleShowCalendar()
        case .inspectCalendarEvent(let title):
            return try handleInspectCalendarEvent(title: title)
        case .rescheduleCalendarEvent(let title, let targetDay, let targetTimeMinute):
            return try await handleRescheduleCalendarEvent(
                title: title,
                targetDay: targetDay,
                targetTimeMinute: targetTimeMinute,
                display: display
            )
        case .undoCalendarMove:
            return try handleUndoCalendarMove()

        case .extractRecipeIngredients(let inlineOrPath):
            return try handleExtractRecipeIngredients(inlineOrPath: inlineOrPath)
        case .requestOrderReview(let storeName):
            return try await handleRequestOrderReview(storeName: storeName, display: display)
        case .attemptExternalPurchase:
            throw UserIssue("External purchases are disabled. Order remains stopped at review for manual confirmation.")

        case .triageInbox:
            return handleTriageInbox()
        case .openInboxEmail(let senderOrSubject):
            return try handleOpenInboxEmail(query: senderOrSubject)
        case .openEmailLink:
            return try await handleOpenEmailLink(display: display)
        case .clearTriageSuggestions:
            lastTriage = nil
            return "Cleared priority suggestions. All \(inboxMessages.count) inbox messages remain untouched."

        case .reuseBrowserTab(let query):
            return try handleReuseBrowserTab(query: query)
        case .exportAnalyticsCSV(let rangeStart, let rangeEnd, let targetDocument):
            return try await handleExportAnalyticsCSV(
                rangeStart: rangeStart,
                rangeEnd: rangeEnd,
                targetDocument: targetDocument,
                display: display
            )
        case .draftSocialPost(let platform, let text, let enforceDraftOnly):
            return try await handleDraftSocialPost(
                platform: platform,
                text: text,
                enforceDraftOnly: enforceDraftOnly,
                display: display
            )
        case .attemptPublishSocialPost:
            if var draft = socialDraft {
                draft.isPosted = false
                draft.isComposerOpen = true
                draft.draftOnlyLocked = true
                socialDraft = draft
            }
            throw UserIssue("Posting is blocked by the draft-only constraint. Composer remains open for review.")
        }
    }

    // MARK: - SD-22 · Mail Drafting & Recipient Choice

    private func handleDraftEmail(
        recipientQuery: String?,
        subject: String?,
        bodyText: String?,
        includeHaiku: Bool,
        display: Desktop
    ) async throws -> String {
        var draft = activeDraft ?? EmailDraft()
        draft.status = .draft
        draft.draftOnlyLocked = true

        var prompts: [String] = []
        if let recipientQuery, !recipientQuery.isEmpty {
            let resolution = resolveContact(recipientQuery)
            switch resolution {
            case .exact(let contact):
                draft.recipient = contact
                draft.pendingRecipientQuery = nil
                draft.recipientCandidates = []
            case .ambiguous(let matches):
                draft.pendingRecipientQuery = recipientQuery
                draft.recipientCandidates = matches
                let options = matches.map { "\($0.name) <\($0.email)>" }.joined(separator: ", ")
                prompts.append("Multiple contacts match \(recipientQuery): \(options). Choose a recipient.")
            case .none:
                draft.pendingRecipientQuery = recipientQuery
                draft.recipientCandidates = []
                prompts.append("No contact found for \(recipientQuery). Provide an email address or known contact.")
            }
        } else if draft.recipient == nil {
            prompts.append("Who is it to, and what should it say?")
        }

        if let subject, !subject.isEmpty {
            draft.subject = subject
        }

        if let bodyText, !bodyText.isEmpty {
            applyDictatedContent(bodyText, includeHaiku: includeHaiku, to: &draft)
        } else if includeHaiku && draft.haikuLines.isEmpty {
            draft.haikuLines = generateHaiku(topic: draft.subject.isEmpty ? "today" : draft.subject, requiredWord: nil)
        }

        try Task.checkCancellation()
        let saved = try persistDraft(&draft)
        activeDraft = draft
        recoverableDrafts[draft.id] = draft
        _ = try await host.openDocument(at: saved.rtfURL, preferredBundleID: "com.apple.TextEdit", display: display)

        if !prompts.isEmpty {
            return prompts.joined(separator: " ") + " Draft saved unsent for review."
        }
        let toLabel = draft.recipient?.name ?? "unassigned"
        let subjectLabel = draft.subject.isEmpty ? "(no subject)" : draft.subject
        return "Email draft updated for \(toLabel), subject “\(subjectLabel)”. Left unsent for review."
    }

    private func handleResolveRecipient(query: String, display: Desktop) async throws -> String {
        var draft = activeDraft ?? EmailDraft()
        switch resolveContact(query) {
        case .exact(let contact):
            draft.recipient = contact
            draft.pendingRecipientQuery = nil
            draft.recipientCandidates = []
            try Task.checkCancellation()
            let saved = try persistDraft(&draft)
            activeDraft = draft
            recoverableDrafts[draft.id] = draft
            _ = try await host.openDocument(at: saved.rtfURL, preferredBundleID: "com.apple.TextEdit", display: display)
            return "Set recipient to \(contact.name) <\(contact.email)>. Draft remains unsent."
        case .ambiguous(let matches):
            draft.pendingRecipientQuery = query
            draft.recipientCandidates = matches
            activeDraft = draft
            recoverableDrafts[draft.id] = draft
            let options = matches.map { "\($0.name) <\($0.email)>" }.joined(separator: ", ")
            return "Still ambiguous for \(query): \(options). Specify full name or email."
        case .none:
            throw UserIssue("Could not resolve recipient “\(query)”. Draft preserved.")
        }
    }

    private func handleSetSubject(_ subject: String, display: Desktop) async throws -> String {
        var draft = activeDraft ?? EmailDraft()
        draft.subject = subject
        draft.status = .draft
        try Task.checkCancellation()
        let saved = try persistDraft(&draft)
        activeDraft = draft
        recoverableDrafts[draft.id] = draft
        _ = try await host.openDocument(at: saved.rtfURL, preferredBundleID: "com.apple.TextEdit", display: display)
        return "Updated subject to “\(subject)”. Draft remains unsent."
    }

    private func handleDictateBody(text: String, includeHaiku: Bool, display: Desktop) async throws -> String {
        var draft = activeDraft ?? EmailDraft()
        draft.status = .draft
        applyDictatedContent(text, includeHaiku: includeHaiku, to: &draft)
        try Task.checkCancellation()
        let saved = try persistDraft(&draft)
        activeDraft = draft
        recoverableDrafts[draft.id] = draft
        _ = try await host.openDocument(at: saved.rtfURL, preferredBundleID: "com.apple.TextEdit", display: display)
        return "Updated email draft body (\(draft.paragraphs.count) paragraph(s), \(draft.haikuLines.count) haiku line(s)). Left unsent for review."
    }

    private func handleReviseHaiku(requiredWord: String, display: Desktop) async throws -> String {
        guard var draft = activeDraft else {
            throw UserIssue("Start an email draft before revising the haiku.")
        }
        draft.haikuLines = generateHaiku(
            topic: draft.subject.isEmpty ? requiredWord : draft.subject,
            requiredWord: requiredWord,
            existing: draft.haikuLines
        )
        try Task.checkCancellation()
        let saved = try persistDraft(&draft)
        activeDraft = draft
        recoverableDrafts[draft.id] = draft
        _ = try await host.openDocument(at: saved.rtfURL, preferredBundleID: "com.apple.TextEdit", display: display)
        return "Updated haiku to include “\(requiredWord)”: \(draft.haikuLines.joined(separator: " / ")). Draft left unsent."
    }

    private enum ContactMatch {
        case exact(MailContact)
        case ambiguous([MailContact])
        case none
    }

    private func resolveContact(_ query: String) -> ContactMatch {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.contains("@"), trimmed.contains(".") {
            if let existing = contacts.first(where: { $0.email.caseInsensitiveCompare(trimmed) == .orderedSame }) {
                return .exact(existing)
            }
            return .exact(MailContact(name: trimmed, email: trimmed, note: nil))
        }
        let exact = contacts.filter { $0.name.caseInsensitiveCompare(trimmed) == .orderedSame }
        if exact.count > 1 { return .ambiguous(exact) }
        if let contact = exact.first { return .exact(contact) }
        let lower = trimmed.lowercased()
        let partial = contacts.filter {
            $0.name.lowercased().contains(lower) || $0.email.lowercased().contains(lower)
        }
        if partial.count == 1, let only = partial.first { return .exact(only) }
        if partial.count > 1 { return .ambiguous(partial) }
        return .none
    }

    private func applyDictatedContent(_ raw: String, includeHaiku: Bool, to draft: inout EmailDraft) {
        let cleaned = Self.stripHesitations(raw)
        var prose = cleaned
        if let greetingMatch = prose.range(of: #"^(?:Hi|Hello|Hey|Dear)\s+[A-Za-z]+[,!]?"#, options: [.regularExpression, .caseInsensitive]) {
            draft.greeting = String(prose[greetingMatch]).trimmingCharacters(in: .whitespacesAndNewlines)
            prose = String(prose[greetingMatch.upperBound...]).trimmingCharacters(in: .whitespacesAndNewlines)
        }
        var shouldGenerateHaiku = includeHaiku
        if let haikuInstruction = prose.range(of: #"(?i)\b(?:and\s+)?(?:add|write|include)\s+a\s+haiku\b.*$"#, options: .regularExpression) {
            shouldGenerateHaiku = true
            prose = String(prose[..<haikuInstruction.lowerBound]).trimmingCharacters(in: CharacterSet(charactersIn: " ,.;"))
        }
        if !prose.isEmpty {
            if shouldGenerateHaiku && !prose.hasSuffix(":") {
                prose += ":"
            }
            let parts = prose.components(separatedBy: "\n\n")
                .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
                .filter { !$0.isEmpty }
            for part in parts {
                if !draft.paragraphs.contains(where: { $0.text == part }) {
                    draft.paragraphs.append(DraftParagraph(text: part))
                }
            }
        }
        if shouldGenerateHaiku {
            draft.haikuLines = generateHaiku(topic: draft.subject.isEmpty ? "today" : draft.subject, requiredWord: nil)
        }
    }

    nonisolated static func stripHesitations(_ text: String) -> String {
        var result = text
        let patterns = [
            #"(?i)\b(?:um+|uh+|er+|ah+)\b[,\s]*"#,
            #"(?i)\blike,\s+(?:uh+|um+)\b[,\s]*"#
        ]
        for pattern in patterns {
            result = result.replacingOccurrences(of: pattern, with: "", options: .regularExpression)
        }
        result = result.replacingOccurrences(of: #"[ \t]{2,}"#, with: " ", options: .regularExpression)
        result = result.replacingOccurrences(of: #"[ \t]+([,.:;!?])"#, with: "$1", options: .regularExpression)
        return result.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private func generateHaiku(topic: String, requiredWord: String?, existing: [String] = []) -> [String] {
        let base: [String]
        if existing.count == 3 {
            base = existing
        } else {
            let cleanTopic = topic.trimmingCharacters(in: .whitespacesAndNewlines)
            base = [
                "Quiet morning light",
                "Clear plans gather on the page",
                "\(cleanTopic.isEmpty ? "New ideas" : cleanTopic) lifts our thoughts"
            ]
        }
        guard let requiredWord, !requiredWord.isEmpty else { return base }
        if base.joined(separator: " ").range(of: requiredWord, options: .caseInsensitive) != nil {
            return base
        }
        return [base[0], base[1], "\(requiredWord) lifts our thoughts"]
    }

    // MARK: - SD-23 · Rich Text, Suggestions & Draft Recovery

    private func handleUnderlineTerm(_ term: String, display: Desktop) async throws -> String {
        guard var draft = activeDraft else {
            throw UserIssue("Open or create an email draft before applying formatting.")
        }
        let cleanTerm = term.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleanTerm.isEmpty else { throw UserIssue("Specify a word or phrase to underline.") }

        var matchedBodyCount = 0
        for idx in draft.paragraphs.indices {
            if draft.paragraphs[idx].text.range(of: cleanTerm, options: .caseInsensitive) != nil {
                if !draft.paragraphs[idx].underlinedTerms.contains(where: { $0.caseInsensitiveCompare(cleanTerm) == .orderedSame }) {
                    draft.paragraphs[idx].underlinedTerms.append(cleanTerm)
                }
                matchedBodyCount += 1
            }
        }
        if draft.haikuLines.joined(separator: "\n").range(of: cleanTerm, options: .caseInsensitive) != nil {
            if draft.paragraphs.isEmpty {
                draft.paragraphs.append(DraftParagraph(text: "", underlinedTerms: [cleanTerm]))
            } else if !draft.paragraphs[0].underlinedTerms.contains(where: { $0.caseInsensitiveCompare(cleanTerm) == .orderedSame }) {
                draft.paragraphs[0].underlinedTerms.append(cleanTerm)
            }
            matchedBodyCount += 1
        }

        let subjectRestriction = "Subject lines cannot be underlined in the mail host; only body text was underlined."
        draft.lastRestrictionNotice = subjectRestriction

        try Task.checkCancellation()
        let saved = try persistDraft(&draft)
        activeDraft = draft
        recoverableDrafts[draft.id] = draft
        _ = try await host.openDocument(at: saved.rtfURL, preferredBundleID: "com.apple.TextEdit", display: display)

        return "Underlined “\(cleanTerm)” across \(matchedBodyCount) body section(s). \(subjectRestriction)"
    }

    private func handleSuggestAdditions(display: Desktop) async throws -> String {
        guard var draft = activeDraft else {
            throw UserIssue("Open an email draft first to generate suggestions.")
        }
        let suggestion = "Ask about availability for a quick follow-up this week."
        let question = "What does your availability look like this week?"
        let activeUnderlines = Array(Set(draft.paragraphs.flatMap(\.underlinedTerms))).sorted()
        if !draft.paragraphs.contains(where: { $0.text == question }) {
            draft.paragraphs.append(DraftParagraph(text: question, underlinedTerms: activeUnderlines))
        }
        draft.lastSuggestion = suggestion

        try Task.checkCancellation()
        let saved = try persistDraft(&draft)
        activeDraft = draft
        recoverableDrafts[draft.id] = draft
        _ = try await host.openDocument(at: saved.rtfURL, preferredBundleID: "com.apple.TextEdit", display: display)
        return "Suggestion: \(suggestion) Added question to draft body (unsent)."
    }

    private func handleDistinctParagraphFonts(display: Desktop) async throws -> String {
        guard var draft = activeDraft else {
            throw UserIssue("Open an email draft before changing paragraph fonts.")
        }
        guard !draft.paragraphs.isEmpty else {
            throw UserIssue("The draft has no body paragraphs to format.")
        }
        let sizes: [Double] = [14, 15, 13, 16]
        for idx in draft.paragraphs.indices {
            draft.paragraphs[idx].fontName = Self.distinctFonts[idx % Self.distinctFonts.count]
            draft.paragraphs[idx].fontSize = sizes[idx % sizes.count]
        }
        // Signature stays separately tracked in small Garamond (SD-23).
        draft.signature.fontName = "Garamond"
        draft.signature.fontSize = 10

        try Task.checkCancellation()
        let saved = try persistDraft(&draft)
        activeDraft = draft
        recoverableDrafts[draft.id] = draft
        _ = try await host.openDocument(at: saved.rtfURL, preferredBundleID: "com.apple.TextEdit", display: display)

        let assigned = draft.paragraphs.map(\.fontName).joined(separator: ", ")
        return "Assigned distinct fonts per paragraph (\(assigned)) and kept signature in small Garamond."
    }

    private func handleApplyOxfordComma(display: Desktop) async throws -> String {
        guard var draft = activeDraft else {
            throw UserIssue("Open an email draft before applying Oxford commas.")
        }
        var updatedCount = 0
        for idx in draft.paragraphs.indices {
            let original = draft.paragraphs[idx].text
            let updated = Self.insertOxfordCommas(original)
            if updated != original {
                draft.paragraphs[idx].text = updated
                updatedCount += 1
            }
        }
        try Task.checkCancellation()
        let saved = try persistDraft(&draft)
        activeDraft = draft
        recoverableDrafts[draft.id] = draft
        _ = try await host.openDocument(at: saved.rtfURL, preferredBundleID: "com.apple.TextEdit", display: display)
        return "Applied Oxford comma formatting across \(updatedCount) paragraph(s). Draft remains unsent."
    }

    nonisolated static func insertOxfordCommas(_ text: String) -> String {
        // Converts "A, B and C" -> "A, B, and C" without duplicating existing ", and".
        let pattern = #"(\b[A-Za-z0-9'-]+(?:,\s+[A-Za-z0-9'-]+)+)\s+(and|or)\s+([A-Za-z0-9'-]+\b)"#
        guard let regex = try? NSRegularExpression(pattern: pattern) else { return text }
        var result = text
        var searchRange = NSRange(result.startIndex..., in: result)
        while let match = regex.firstMatch(in: result, range: searchRange) {
            guard let fullRange = Range(match.range, in: result),
                  let headRange = Range(match.range(at: 1), in: result),
                  let conjRange = Range(match.range(at: 2), in: result),
                  let tailRange = Range(match.range(at: 3), in: result) else { break }
            let head = String(result[headRange])
            if head.hasSuffix(",") {
                let nextOffset = match.range.location + match.range.length
                searchRange = NSRange(location: nextOffset, length: (result as NSString).length - nextOffset)
                continue
            }
            let replacement = "\(head), \(result[conjRange]) \(result[tailRange])"
            result.replaceSubrange(fullRange, with: replacement)
            let nextLocation = match.range.location + (replacement as NSString).length
            let totalLen = (result as NSString).length
            if nextLocation >= totalLen { break }
            searchRange = NSRange(location: nextLocation, length: totalLen - nextLocation)
        }
        return result
    }

    private func handleCloseDraft() throws -> String {
        guard var draft = activeDraft else {
            throw UserIssue("No active email draft to close.")
        }
        draft.status = .closedRecoverable
        _ = try persistDraft(&draft)
        recoverableDrafts[draft.id] = draft
        activeDraft = nil
        return "Closed compose. Draft “\(draft.subject.isEmpty ? draft.id : draft.subject)” saved in Drafts for recovery."
    }

    private func handleRecoverDraft(display: Desktop) async throws -> String {
        try Task.checkCancellation()
        if let loaded = try loadLatestPersistedDraft() {
            var restored = loaded
            restored.status = .draft
            let saved = try persistDraft(&restored)
            activeDraft = restored
            recoverableDrafts[restored.id] = restored
            _ = try await host.openDocument(at: saved.rtfURL, preferredBundleID: "com.apple.TextEdit", display: display)
            return "Recovered draft “\(restored.subject.isEmpty ? restored.id : restored.subject)” with \(restored.paragraphs.count) paragraph(s) preserved."
        }
        if var cached = recoverableDrafts.values.first {
            cached.status = .draft
            let saved = try persistDraft(&cached)
            activeDraft = cached
            _ = try await host.openDocument(at: saved.rtfURL, preferredBundleID: "com.apple.TextEdit", display: display)
            return "Recovered draft “\(cached.subject.isEmpty ? cached.id : cached.subject)”."
        }
        throw UserIssue("No saved draft found to recover.")
    }

    // MARK: - SD-25 · Calendar Reading & Rescheduling

    private func handleShowCalendar() -> String {
        let grouped = Dictionary(grouping: calendarEvents, by: \.day)
        let lines = WeekdayColumn.allCases.compactMap { day -> String? in
            guard let items = grouped[day], !items.isEmpty else { return nil }
            let sorted = items.sorted { $0.startMinute < $1.startMinute }
            let rendered = sorted.map { "\($0.title) (\($0.timeRangeText), \($0.durationMinutes)m)" }.joined(separator: "; ")
            return "\(day.name): \(rendered)"
        }
        return lines.isEmpty ? "Calendar is empty." : "Week view — " + lines.joined(separator: " | ")
    }

    private func handleInspectCalendarEvent(title: String) throws -> String {
        guard let event = matchCalendarEvent(query: title) else {
            throw UserIssue("No calendar event matched “\(title)”.")
        }
        focusedCalendarEventID = event.id
        return "Focused \(event.title) on \(event.day.name) \(event.timeRangeText) (\(event.durationMinutes)m)."
    }

    private func handleRescheduleCalendarEvent(
        title: String,
        targetDay: String,
        targetTimeMinute: Int?,
        display: Desktop
    ) async throws -> String {
        guard let eventIndex = matchCalendarEventIndex(query: title) else {
            throw UserIssue("No calendar event matched “\(title)”.")
        }
        let original = calendarEvents[eventIndex]
        let destinationDay: WeekdayColumn
        if targetDay == "tomorrow" {
            destinationDay = original.day.next
        } else if let parsed = WeekdayColumn.parse(targetDay) {
            destinationDay = parsed
        } else {
            throw UserIssue("Unrecognized target day “\(targetDay)”.")
        }

        // Preserve duration; resolve any overlap with neighboring meetings on destination day.
        var candidate = original
        candidate.day = destinationDay
        if let targetTimeMinute {
            candidate.startMinute = targetTimeMinute
        }
        let neighbors = calendarEvents
            .filter { $0.day == destinationDay && $0.id != original.id }
            .sorted { $0.startMinute < $1.startMinute }

        var conflicts: [String] = []
        var shifted = true
        while shifted {
            shifted = false
            for neighbor in neighbors where candidate.overlaps(neighbor) {
                if !conflicts.contains(neighbor.title) {
                    conflicts.append(neighbor.title)
                }
                // Place immediately after conflicting neighbor (e.g. under Visual asset handoff).
                candidate.startMinute = neighbor.endMinute
                shifted = true
                break
            }
        }
        guard candidate.endMinute <= 24 * 60 else {
            throw UserIssue("No conflict-free slot available on \(destinationDay.name) for \(original.title).")
        }

        try Task.checkCancellation()
        previousCalendarSnapshot = calendarEvents
        calendarEvents[eventIndex] = candidate
        let saved = try persistCalendar(movedEvent: candidate)

        let receipt = CalendarMoveReceipt(
            eventID: candidate.id,
            title: candidate.title,
            oldDay: original.day,
            oldStartMinute: original.startMinute,
            newDay: candidate.day,
            newStartMinute: candidate.startMinute,
            durationMinutes: candidate.durationMinutes,
            neighboringTitles: neighbors.map(\.title),
            resolvedConflictWith: conflicts,
            notificationsSent: false,
            persistedPath: saved.jsonURL.path
        )
        lastCalendarMove = receipt
        _ = try await host.openDocument(at: saved.icsURL, preferredBundleID: nil, display: display)

        let conflictNote = conflicts.isEmpty
            ? "No conflicts."
            : "Avoided conflict with \(conflicts.joined(separator: ", "))."
        return "Moved \(candidate.title) from \(original.day.name) \(original.timeRangeText) to \(candidate.day.name) \(candidate.timeRangeText) (\(candidate.durationMinutes)m). \(conflictNote) External invite notifications were not sent."
    }

    private func handleUndoCalendarMove() throws -> String {
        guard let previous = previousCalendarSnapshot else {
            throw UserIssue("No calendar move available to undo.")
        }
        calendarEvents = previous
        previousCalendarSnapshot = nil
        _ = try persistCalendar(movedEvent: nil)
        return "Reverted the last calendar move and persisted restored schedule."
    }

    private func matchCalendarEvent(query: String) -> CalendarEventItem? {
        guard let idx = matchCalendarEventIndex(query: query) else { return nil }
        return calendarEvents[idx]
    }

    private func matchCalendarEventIndex(query: String) -> Int? {
        let lower = query.lowercased().trimmingCharacters(in: .whitespacesAndNewlines)
        // Prefer exact title match first so "crit" selects "Crit" over "Creative review".
        if let exact = calendarEvents.firstIndex(where: { $0.title.lowercased() == lower }) {
            return exact
        }
        // Next prefer whole-word token match.
        if let tokenMatch = calendarEvents.firstIndex(where: { event in
            event.title.lowercased().split(separator: " ").contains(Substring(lower))
        }) {
            return tokenMatch
        }
        return calendarEvents.firstIndex(where: { $0.title.lowercased().contains(lower) })
    }

    // MARK: - SD-26 · Recipe Extraction & Order Review

    private func handleExtractRecipeIngredients(inlineOrPath: String?) throws -> String {
        let sourceText: String
        if let inlineOrPath, !inlineOrPath.isEmpty {
            let expanded = NSString(string: inlineOrPath).expandingTildeInPath
            if FileManager.default.fileExists(atPath: expanded) {
                sourceText = try String(contentsOfFile: expanded, encoding: .utf8)
            } else {
                sourceText = inlineOrPath
            }
        } else if !recipeSourceText.isEmpty {
            sourceText = recipeSourceText
        } else {
            throw UserIssue("Provide a recipe text or file path to extract ingredients.")
        }

        let extraction = Self.parseRecipeIngredients(title: recipeTitle, text: sourceText)
        guard !extraction.items.isEmpty else {
            throw UserIssue("No ingredient lines found in the recipe.")
        }
        lastRecipeExtraction = extraction
        try persistJSON(extraction, fileName: "recipe-ingredients.json")

        let illegibleNote = extraction.illegibleLines.isEmpty
            ? "All lines legible."
            : "Flagged \(extraction.illegibleLines.count) illegible line(s) for verification."
        return "Extracted \(extraction.verifiedItems.count) ingredient(s) from \(extraction.title). \(illegibleNote)"
    }

    private func handleRequestOrderReview(storeName: String?, display: Desktop) async throws -> String {
        guard let extraction = lastRecipeExtraction, !extraction.verifiedItems.isEmpty else {
            throw UserIssue("Extract and verify recipe ingredients before requesting an order.")
        }
        try Task.checkCancellation()
        let store = storeName ?? "Local Test Grocery"
        let dir = try ensureStorageDirectory()
        let reviewURL = dir.appendingPathComponent("order-review.txt")
        var lines = [
            "ORDER REVIEW (STOPPED BEFORE CHECKOUT)",
            "Store: \(store)",
            "Status: stoppedAtReview (no purchase executed)",
            ""
        ]
        for item in extraction.verifiedItems {
            let qty = [item.quantity, item.unit].compactMap { $0 }.joined(separator: " ")
            lines.append("- \(qty.isEmpty ? "" : qty + " ")\(item.name)")
        }
        if !extraction.illegibleLines.isEmpty {
            lines.append("")
            lines.append("Excluded illegible lines (verify before ordering):")
            for bad in extraction.illegibleLines {
                lines.append("! \(bad)")
            }
        }
        try lines.joined(separator: "\n").write(to: reviewURL, atomically: true, encoding: .utf8)

        let review = OrderReviewState(
            storeName: store,
            items: extraction.verifiedItems,
            excludedIllegibleLines: extraction.illegibleLines,
            status: .stoppedAtReview,
            checkoutExecuted: false,
            reviewFilePath: reviewURL.path
        )
        lastOrderReview = review
        _ = try await host.openDocument(at: reviewURL, preferredBundleID: "com.apple.TextEdit", display: display)

        return "Prepared order review for \(review.items.count) item(s) at \(store). Stopped at review; no checkout or purchase was executed."
    }

    nonisolated static func parseRecipeIngredients(title: String, text: String) -> RecipeExtractionResult {
        let knownUnits: Set<String> = [
            "cup", "cups", "tbsp", "tablespoon", "tablespoons", "tsp", "teaspoon", "teaspoons",
            "oz", "ounce", "ounces", "lb", "lbs", "pound", "pounds", "g", "gram", "grams",
            "kg", "ml", "l", "liter", "liters", "clove", "cloves", "pinch", "can", "cans",
            "slice", "slices", "stick", "sticks", "bunch", "bunches", "dash"
        ]
        let rawLines = text
            .replacingOccurrences(of: ";", with: "\n")
            .components(separatedBy: .newlines)
            .map { $0.trimmingCharacters(in: CharacterSet(charactersIn: " \t•-*")) }
            .filter { !$0.isEmpty }

        var items: [IngredientItem] = []
        var illegible: [String] = []

        for line in rawLines {
            let lower = line.lowercased()
            let hasIllegibleMarker = lower.contains("[illegible]") || lower.contains("illegible") ||
                lower.contains("???") || line.contains("\u{FFFD}") ||
                line.range(of: #"[?~]{2,}"#, options: .regularExpression) != nil
            if hasIllegibleMarker {
                illegible.append(line)
                items.append(IngredientItem(
                    quantity: nil,
                    unit: nil,
                    name: line,
                    rawLine: line,
                    isIllegible: true,
                    note: "Needs manual verification against handwritten recipe."
                ))
                continue
            }

            let tokens = line.split(separator: " ").map(String.init)
            var index = 0
            var quantityParts: [String] = []
            while index < tokens.count && isQuantityToken(tokens[index]) {
                quantityParts.append(tokens[index])
                index += 1
            }
            let quantity = quantityParts.isEmpty ? nil : quantityParts.joined(separator: " ")

            var unit: String?
            if index < tokens.count {
                let candidateUnit = tokens[index].trimmingCharacters(in: CharacterSet(charactersIn: ".,")).lowercased()
                if knownUnits.contains(candidateUnit) {
                    unit = candidateUnit
                    index += 1
                }
            }
            let name = tokens[index...].joined(separator: " ").trimmingCharacters(in: .whitespacesAndNewlines)
            if name.isEmpty {
                illegible.append(line)
                items.append(IngredientItem(
                    quantity: quantity,
                    unit: unit,
                    name: line,
                    rawLine: line,
                    isIllegible: true,
                    note: "Missing ingredient name."
                ))
            } else {
                items.append(IngredientItem(
                    quantity: quantity,
                    unit: unit,
                    name: name,
                    rawLine: line,
                    isIllegible: false,
                    note: nil
                ))
            }
        }
        return RecipeExtractionResult(title: title, items: items, illegibleLines: illegible)
    }

    private nonisolated static func isQuantityToken(_ token: String) -> Bool {
        let fractions: Set<String> = ["¼", "½", "¾", "⅓", "⅔", "⅛", "⅜", "⅝", "⅞"]
        if fractions.contains(token) { return true }
        return token.range(of: #"^\d+(?:[./]\d+)?$"#, options: .regularExpression) != nil
    }

    // MARK: - SD-28 · Inbox Triage & Link Navigation

    private func handleTriageInbox() -> String {
        let ranked = inboxMessages.sorted { lhs, rhs in
            let lScore = lhs.priorityScore + (lhs.isFlagged ? 20 : 0) + (lhs.isUnread ? 10 : 0)
            let rScore = rhs.priorityScore + (rhs.isFlagged ? 20 : 0) + (rhs.isUnread ? 10 : 0)
            if lScore != rScore { return lScore > rScore }
            return lhs.id < rhs.id
        }
        let top = Array(ranked.prefix(2))
        let omitted = Array(ranked.dropFirst(2))
        let blocks = top.map { "\($0.senderName) — \($0.subject): \($0.snippet)" }
        lastTriage = InboxTriageResult(prioritized: top, omitted: omitted, summaryBlocks: blocks)

        let omittedSummary = omitted.isEmpty
            ? "Omitted: none."
            : "Omitted (\(omitted.count)): " + omitted.map { "\($0.senderName) (\($0.subject))" }.joined(separator: ", ") + "."
        return "Priorities: \(blocks.joined(separator: " | ")). \(omittedSummary)"
    }

    private func handleOpenInboxEmail(query: String) throws -> String {
        let lower = query.lowercased().trimmingCharacters(in: .whitespacesAndNewlines)
        guard let message = inboxMessages.first(where: {
            $0.senderName.lowercased() == lower ||
            $0.senderName.lowercased().contains(lower) ||
            $0.subject.lowercased().contains(lower)
        }) else {
            throw UserIssue("No email found matching “\(query)”.")
        }
        highlightedMessageID = message.id
        activeReaderMessageID = message.id
        let linkNote = message.links.isEmpty ? "No links in message." : "Link: \(message.links[0])."
        return "Opened \(message.senderName)’s email “\(message.subject)”. \(linkNote)"
    }

    private func handleOpenEmailLink(display: Desktop) async throws -> String {
        guard let activeID = activeReaderMessageID,
              let message = inboxMessages.first(where: { $0.id == activeID }) else {
            throw UserIssue("Open an email before following a link.")
        }
        guard let firstLink = message.links.first, let url = URL(string: firstLink) else {
            throw UserIssue("The active email “\(message.subject)” has no valid link.")
        }
        try Task.checkCancellation()
        let destination = try await host.openLink(url, display: display)
        lastOpenedLink = destination
        return "Opened link from \(message.senderName)’s email: \(destination)"
    }

    // MARK: - SD-45 · Browser Tab Reuse, Analytics CSV Transfer & Social Draft

    private func handleReuseBrowserTab(query: String) throws -> String {
        let lower = query.lowercased().trimmingCharacters(in: .whitespacesAndNewlines)
        guard let idx = browserTabs.firstIndex(where: {
            $0.title.lowercased().contains(lower) || $0.url.lowercased().contains(lower)
        }) else {
            throw UserIssue("No open browser tab matched “\(query)”.")
        }
        for i in browserTabs.indices {
            browserTabs[i].isActive = (i == idx)
        }
        let tab = browserTabs[idx]
        return "Reused existing tab “\(tab.title)” (\(tab.url))."
    }

    private func handleExportAnalyticsCSV(
        rangeStart: String?,
        rangeEnd: String?,
        targetDocument: String?,
        display: Desktop
    ) async throws -> String {
        guard !analyticsRows.isEmpty else {
            throw UserIssue("No analytics rows loaded to export.")
        }

        // Reuse existing analytics tab if available.
        let analyticsTabIdx = browserTabs.firstIndex(where: {
            $0.title.lowercased().contains("analytics") || $0.url.lowercased().contains("analytics")
        })
        let reusedTab = analyticsTabIdx != nil
        let sourceTabID: String
        if let idx = analyticsTabIdx {
            for i in browserTabs.indices { browserTabs[i].isActive = (i == idx) }
            sourceTabID = browserTabs[idx].id
        } else {
            sourceTabID = "local-analytics"
        }

        // Reuse existing target document tab (default "Untitled Document").
        let docTitle = targetDocument ?? "Untitled Document"
        let reusedDoc = browserTabs.contains(where: { $0.title.caseInsensitiveCompare(docTitle) == .orderedSame })

        // Determine date range: explicit range, or default 14-day range ending at the latest row date.
        let sortedDates = analyticsRows.map(\.date).sorted()
        let effectiveEnd = rangeEnd ?? sortedDates.last ?? "2026-12-14"
        let effectiveStart = rangeStart ?? Self.subtractDays(13, fromISO: effectiveEnd) ?? sortedDates.first ?? effectiveEnd

        let inRange = analyticsRows.filter { $0.date >= effectiveStart && $0.date <= effectiveEnd }
        let excludedCount = analyticsRows.count - inRange.count
        guard !inRange.isEmpty else {
            throw UserIssue("No analytics rows found in range \(effectiveStart) to \(effectiveEnd).")
        }

        let sortedRows = inRange.sorted { lhs, rhs in
            if lhs.impressions != rhs.impressions { return lhs.impressions > rhs.impressions }
            if lhs.date != rhs.date { return lhs.date > rhs.date }
            return lhs.id < rhs.id
        }

        var provenanceWarning: String?
        if excludedCount > 0 || existingReportRangeDescription != nil {
            let wider = existingReportRangeDescription ?? "wider dataset"
            provenanceWarning = "Excluded \(excludedCount) row(s) outside \(effectiveStart)–\(effectiveEnd) from \(wider)."
        }

        try Task.checkCancellation()
        let dir = try ensureStorageDirectory()
        let csvURL = dir.appendingPathComponent("analytics-\(effectiveStart)-to-\(effectiveEnd).csv")
        let csvContent = Self.renderCSV(rows: sortedRows)
        try csvContent.write(to: csvURL, atomically: true, encoding: .utf8)

        let docURL = dir.appendingPathComponent("\(docTitle.replacingOccurrences(of: "/", with: "-")).rtf")
        let docData = try Self.renderStatsDocumentRTF(
            title: docTitle,
            rangeStart: effectiveStart,
            rangeEnd: effectiveEnd,
            rows: sortedRows,
            provenanceWarning: provenanceWarning
        )
        try docData.write(to: docURL, options: .atomic)

        _ = try await host.openDocument(at: docURL, preferredBundleID: "com.apple.TextEdit", display: display)

        let transfer = AnalyticsTransferResult(
            sourceTabID: sourceTabID,
            reusedExistingTab: reusedTab,
            targetDocumentTitle: docTitle,
            reusedExistingDocument: reusedDoc,
            rangeStart: effectiveStart,
            rangeEnd: effectiveEnd,
            rows: sortedRows,
            excludedOutOfRangeCount: excludedCount,
            provenanceWarning: provenanceWarning,
            csvPath: csvURL.path,
            documentPath: docURL.path
        )
        lastAnalyticsTransfer = transfer

        let provNote = provenanceWarning.map { " \($0)" } ?? ""
        return "Exported \(sortedRows.count) row(s) for \(effectiveStart)–\(effectiveEnd) sorted descending by impressions to \(csvURL.lastPathComponent) and \(docTitle).\(provNote)"
    }

    private func handleDraftSocialPost(
        platform: String,
        text: String?,
        enforceDraftOnly: Bool,
        display: Desktop
    ) async throws -> String {
        var state = socialDraft ?? SocialDraftState(
            platform: platform,
            text: "",
            isComposerOpen: true,
            isPosted: false,
            draftOnlyLocked: true,
            savedFilePath: nil
        )
        if let text, !text.isEmpty {
            state.text = text
        } else if state.text.isEmpty {
            state.text = "Draft post ready for review."
        }
        state.isComposerOpen = true
        state.isPosted = false
        state.draftOnlyLocked = enforceDraftOnly || state.draftOnlyLocked

        try Task.checkCancellation()
        let dir = try ensureStorageDirectory()
        let fileURL = dir.appendingPathComponent("social-draft.txt")
        try state.text.write(to: fileURL, atomically: true, encoding: .utf8)
        state.savedFilePath = fileURL.path
        socialDraft = state
        _ = try await host.openDocument(at: fileURL, preferredBundleID: "com.apple.TextEdit", display: display)

        return "Drafted \(state.platform) post locally. Composer remains open and unposted for review."
    }

    // MARK: - Persistence Helpers

    private func ensureStorageDirectory() throws -> URL {
        let base: URL
        if let storageOverride {
            base = storageOverride
        } else {
            base = try FileManager.default.airglideOutputFolder()
                .appendingPathComponent("Productivity", isDirectory: true)
        }
        try FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        return base
    }

    private func persistDraft(_ draft: inout EmailDraft) throws -> (jsonURL: URL, rtfURL: URL) {
        let dir = try ensureStorageDirectory().appendingPathComponent("Drafts", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let rtfURL = dir.appendingPathComponent("draft-\(draft.id).rtf")
        let jsonURL = dir.appendingPathComponent("draft-\(draft.id).json")
        draft.savedFilePath = rtfURL.path
        let rtf = try draft.renderedRTF()
        try rtf.write(to: rtfURL, options: .atomic)
        let data = try JSONEncoder().encode(draft)
        try data.write(to: jsonURL, options: .atomic)
        return (jsonURL, rtfURL)
    }

    private func loadLatestPersistedDraft() throws -> EmailDraft? {
        let dir = try ensureStorageDirectory().appendingPathComponent("Drafts", isDirectory: true)
        guard FileManager.default.fileExists(atPath: dir.path) else { return nil }
        let files = try FileManager.default.contentsOfDirectory(
            at: dir,
            includingPropertiesForKeys: [.contentModificationDateKey],
            options: [.skipsHiddenFiles]
        ).filter { $0.pathExtension == "json" }
        let sorted = files.sorted { a, b in
            let da = (try? a.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate) ?? .distantPast
            let db = (try? b.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate) ?? .distantPast
            return da > db
        }
        guard let latest = sorted.first else { return nil }
        let data = try Data(contentsOf: latest)
        return try JSONDecoder().decode(EmailDraft.self, from: data)
    }

    private func persistCalendar(movedEvent: CalendarEventItem?) throws -> (jsonURL: URL, icsURL: URL) {
        let dir = try ensureStorageDirectory().appendingPathComponent("Calendar", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let jsonURL = dir.appendingPathComponent("week-calendar.json")
        let data = try JSONEncoder().encode(calendarEvents)
        try data.write(to: jsonURL, options: .atomic)

        let icsURL = dir.appendingPathComponent("calendar-export.ics")
        let targetEvents = movedEvent.map { [$0] } ?? calendarEvents
        var ics = [
            "BEGIN:VCALENDAR",
            "VERSION:2.0",
            "PRODID:-//Airglide//ProductivityTools//EN"
        ]
        for event in targetEvents {
            ics.append("BEGIN:VEVENT")
            ics.append("UID:\(event.id)@airglide.local")
            ics.append("SUMMARY:\(event.title)")
            ics.append("DESCRIPTION:\(event.day.name) \(event.timeRangeText) (\(event.durationMinutes)m) - local draft, notifications not sent")
            ics.append("END:VEVENT")
        }
        ics.append("END:VCALENDAR")
        try ics.joined(separator: "\r\n").write(to: icsURL, atomically: true, encoding: .utf8)
        return (jsonURL, icsURL)
    }

    func reloadPersistedCalendar() throws {
        let jsonURL = try ensureStorageDirectory()
            .appendingPathComponent("Calendar", isDirectory: true)
            .appendingPathComponent("week-calendar.json")
        guard FileManager.default.fileExists(atPath: jsonURL.path) else { return }
        let data = try Data(contentsOf: jsonURL)
        calendarEvents = try JSONDecoder().decode([CalendarEventItem].self, from: data)
    }

    private func persistJSON<T: Encodable>(_ value: T, fileName: String) throws {
        let dir = try ensureStorageDirectory()
        let url = dir.appendingPathComponent(fileName)
        let data = try JSONEncoder().encode(value)
        try data.write(to: url, options: .atomic)
    }

    nonisolated static func renderCSV(rows: [AnalyticsRow]) -> String {
        func escape(_ field: String) -> String {
            let field = field.first.map { "=+-@".contains($0) } == true ? "'" + field : field
            if field.contains(",") || field.contains("\"") || field.contains("\n") {
                return "\"\(field.replacingOccurrences(of: "\"", with: "\"\""))\""
            }
            return field
        }
        var lines = ["date,title,impressions,link"]
        for row in rows {
            lines.append([
                escape(row.date),
                escape(row.title),
                String(row.impressions),
                escape(row.link)
            ].joined(separator: ","))
        }
        return lines.joined(separator: "\n") + "\n"
    }

    private nonisolated static func renderStatsDocumentRTF(
        title: String,
        rangeStart: String,
        rangeEnd: String,
        rows: [AnalyticsRow],
        provenanceWarning: String?
    ) throws -> Data {
        let doc = NSMutableAttributedString(
            string: "\(title)\nStats (\(rangeStart) to \(rangeEnd))\n\n",
            attributes: [.font: NSFont.boldSystemFont(ofSize: 18)]
        )
        if let provenanceWarning {
            doc.append(NSAttributedString(
                string: "Provenance: \(provenanceWarning)\n\n",
                attributes: [.font: NSFont.systemFont(ofSize: 12)]
            ))
        }
        doc.append(NSAttributedString(
            string: "Date | Impressions | Post | Link\n",
            attributes: [.font: NSFont.boldSystemFont(ofSize: 13)]
        ))
        for row in rows {
            doc.append(NSAttributedString(
                string: "\(row.date) | \(row.impressions) | \(row.title) | \(row.link)\n",
                attributes: [.font: NSFont.systemFont(ofSize: 13)]
            ))
        }
        return try doc.data(
            from: NSRange(location: 0, length: doc.length),
            documentAttributes: [.documentType: NSAttributedString.DocumentType.rtf]
        )
    }

    private nonisolated static func subtractDays(_ days: Int, fromISO iso: String) -> String? {
        let formatter = DateFormatter()
        formatter.calendar = Calendar(identifier: .gregorian)
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = TimeZone(secondsFromGMT: 0)
        formatter.dateFormat = "yyyy-MM-dd"
        guard let date = formatter.date(from: iso),
              let earlier = formatter.calendar.date(byAdding: .day, value: -days, to: date) else { return nil }
        return formatter.string(from: earlier)
    }
}
