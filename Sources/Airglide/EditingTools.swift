import AppKit
import Foundation

enum EditingDomain: String, Equatable {
    case movie, shader, vector, shortcut, photo
}

@MainActor
final class EditingTools {
    let studio: MovieStudio
    private(set) var shader = ShaderDocument()
    private(set) var vector = VectorDocument()
    private(set) var photo: PhotoDocument?
    private(set) var shortcut: ShortcutWorkflow?
    private(set) var activeDomain: EditingDomain?
    private(set) var lastShortcutOutcome: ShortcutRunOutcome?
    /// The file the latest request saved, if it saved one.
    private(set) var savedFile: URL?
    /// The windows that show this assistant's live diagram and vector document as they change.
    var drawings: DrawingDesk

    var outputDirectory: URL? {
        didSet { studio.outputDirectory = outputDirectory }
    }
    var headlessMovie: Bool
    var secondsHandStepInterval: Duration = .seconds(1)
    private let shortcutHost: any ShortcutHostAdapter

    convenience init() {
        self.init(outputDirectory: nil, shortcutHost: MacShortcutsAdapter(), headlessMovie: false)
    }

    /// Without a desk of drawings the editor keeps its drawings off screen, as tools made outside an assistant do.
    init(
        outputDirectory: URL? = nil,
        shortcutHost: any ShortcutHostAdapter = MacShortcutsAdapter(),
        headlessMovie: Bool = false,
        drawings: DrawingDesk? = nil
    ) {
        self.studio = MovieStudio()
        self.studio.outputDirectory = outputDirectory
        self.outputDirectory = outputDirectory
        self.shortcutHost = shortcutHost
        self.headlessMovie = headlessMovie
        self.drawings = drawings ?? DrawingDesk.offScreen()
    }

    func close() {
        studio.close()
        drawings.close()
        activeDomain = nil
    }

    /// Shows the vector document in its window once something is drawn on it, or while the window is open.
    /// A new blank document opens no window of its own.
    private func showVector(on display: Desktop) {
        guard !vector.state.objects.isEmpty || drawings.isShowing(.vector) else { return }
        drawings.show(.vector(title: vector.displayTitle, state: vector.state), on: display)
    }

    static func accepts(_ input: String) -> Bool {
        parseIntent(input) != nil
    }

    func canContinue(_ input: String) -> Bool {
        Self.parseIntent(input, activeDomain: activeDomain, lastMovieAdjustment: studio.state.last) != nil
    }

    /// True when the words read as a movie export with no movie to export: none is open and the words
    /// name no movie, video or clip. Such words are no movie edit, so a misheard "export the diagram
    /// as PNG" never reaches the movie export review.
    func exportsWithoutMovie(_ input: String) -> Bool {
        guard !studio.isOpen, !Self.namesMovie(input) else { return false }
        return Self.exports(MovieEdit.parseSequence(input, last: studio.state.last))
    }

    /// True when this editor would run the words as a movie export with no movie to export. The editor's
    /// own saves are no movie export, even when their words read as one: "export photo as Dog" saves the
    /// photo and "save the clock and title it Morning" saves the clock.
    func runsExportWithoutMovie(_ input: String) -> Bool {
        guard !studio.isOpen, !Self.namesMovie(input),
              case .movieEdits(let edits)? = Self.parseIntent(input, activeDomain: activeDomain,
                                                              lastMovieAdjustment: studio.state.last) else { return false }
        return Self.exports(edits)
    }

    private static func exports(_ edits: [MovieEdit]) -> Bool {
        edits.contains { edit in
            if case .export = edit { return true }
            return false
        }
    }

    private static func namesMovie(_ input: String) -> Bool {
        input.range(of: #"(?i)\b(?:movie|video|clip)s?\b"#, options: .regularExpression) != nil
    }

    func perform(_ input: String, display: Desktop) async throws -> String {
        try Task.checkCancellation()
        savedFile = nil
        guard let intent = Self.parseIntent(input, activeDomain: activeDomain, lastMovieAdjustment: studio.state.last) else {
            throw UserIssue("Unrecognized editing command.")
        }
        switch intent {
        case .movieOpenPath(let path):
            activeDomain = .movie
            let url = URL(fileURLWithPath: path)
            return try await studio.open(url: url, display: display, headless: headlessMovie)

        case .movieEdits(let edits):
            activeDomain = .movie
            var outputs = [String]()
            for edit in edits {
                try Task.checkCancellation()
                let reply = try await studio.perform(edit, display: display, point: { _ in })
                if case .export = edit { savedFile = studio.exported }
                outputs.append(reply)
            }
            return outputs.joined(separator: " · ")

        case .shaderOpen:
            activeDomain = .shader
            _ = try shader.renderPreview()
            return "Opened shader workspace · \(try shader.verify().summary)"

        case .shaderPalette(let palette):
            activeDomain = .shader
            try shader.update { $0.palette = palette }
            return try shader.verify().summary

        case .shaderAxes(let axes):
            activeDomain = .shader
            try shader.update { $0.rotationAxes = axes }
            return try shader.verify().summary

        case .shaderGrid(let cols, let rows):
            activeDomain = .shader
            try shader.update {
                $0.gridColumns = cols
                $0.gridRows = rows
            }
            return try shader.verify().summary

        case .shaderSave(let name):
            activeDomain = .shader
            let dir = try resolveOutputDirectory()
            let (shaderURL, previewURL) = try shader.save(to: dir, name: name)
            savedFile = shaderURL
            let verified = try shader.verify()
            return "Saved \(shaderURL.lastPathComponent) and \(previewURL.lastPathComponent) · \(verified.summary)"

        case .shaderVerify:
            activeDomain = .shader
            return try shader.verify().summary

        case .vectorNewSquare(let side):
            activeDomain = .vector
            vector.newDocument()
            try vector.makeSquare(side: side)
            showVector(on: display)
            let info = vector.inspectClock()
            return "Made a new square document, \(Int(info.width)) by \(Int(info.height)) points."

        case .vectorDrawClock:
            activeDomain = .vector
            try vector.drawAnalogClock()
            showVector(on: display)
            return vector.state.clockTime().map { "Drew a clock showing \($0)." } ?? "Drew a clock."

        case .vectorSetTime(let hour, let minute, let second):
            activeDomain = .vector
            let seconds: Int
            if let hour, let minute {
                seconds = second ?? 0
                try vector.setClockTime(hour: hour, minute: minute, second: seconds)
            } else {
                let comps = Calendar.current.dateComponents([.hour, .minute, .second], from: Date())
                seconds = 0
                try vector.setClockTime(hour: comps.hour ?? 12, minute: comps.minute ?? 0, second: comps.second ?? 0)
            }
            showVector(on: display)
            return vector.state.clockTime(withSeconds: seconds != 0).map { "Set the clock to \($0)." } ?? "Set the clock."

        case .vectorAddFineTicks:
            activeDomain = .vector
            try vector.addFineTicks()
            showVector(on: display)
            let info = vector.inspectClock()
            return "Added \(CountPhrase.of(info.fineTickCount, "fine tick")) around the clock."

        case .vectorMoveSecondsHand(let steps):
            activeDomain = .vector
            let records = try await vector.moveSecondsHand(steps: steps, interval: secondsHandStepInterval,
                                                           onStep: { [weak self] in self?.showVector(on: display) })
            return "Moved the seconds hand \(CountPhrase.of(records.count, "step"))."

        case .vectorSave(let name):
            activeDomain = .vector
            let dir = try resolveOutputDirectory()
            let url = try vector.save(to: dir, name: name)
            savedFile = url
            showVector(on: display)
            _ = try VectorDocument.reopenAndVerify(from: url)
            return "Saved \(url.lastPathComponent)."

        case .vectorVerify:
            activeDomain = .vector
            guard let url = vector.savedURL else {
                return "\(vector.state.title) is not saved yet."
            }
            _ = try VectorDocument.reopenAndVerify(from: url)
            return vector.isModified
                ? "\(url.lastPathComponent) is saved, but the newest changes are not."
                : "\(url.lastPathComponent) matches the saved file."

        case .shortcutCreateRSS(let name, let url, let limit):
            activeDomain = .shortcut
            var workflow = try ShortcutWorkflow.rssReader(name: name, feedURL: url, limit: limit)
            let dir = try resolveOutputDirectory()
            let saved = try workflow.exportPlist(to: dir)
            savedFile = saved
            let verified = try ShortcutWorkflow.verifyExportedPlist(at: saved)
            workflow.savedURL = saved
            shortcut = workflow
            return "Created shortcut \"\(verified.name)\" (\(CountPhrase.of(verified.actionIdentifiers.count, "action")), feed \(verified.feedURL ?? url.absoluteString)) at \(saved.lastPathComponent)"

        case .shortcutRun(let name):
            activeDomain = .shortcut
            let targetName = name ?? shortcut?.name
            guard let targetName, !targetName.isEmpty else {
                throw UserIssue("Specify which shortcut to run.")
            }
            let outcome = try await shortcutHost.runShortcut(named: targetName)
            lastShortcutOutcome = outcome
            switch outcome {
            case .permissionRequired(let prompt):
                return "Shortcut \"\(targetName)\" paused for system permission: \(prompt)"
            case .denied(let reason):
                throw UserIssue("Shortcut \"\(targetName)\" denied: \(reason)")
            case .unavailable(let reason):
                throw UserIssue(reason)
            case .completed(let items, _):
                return "Shortcut \"\(targetName)\" returned \(CountPhrase.of(items.count, "item"))"
            }

        case .shortcutList:
            activeDomain = .shortcut
            let names = try await shortcutHost.listInstalledShortcuts()
            return names.isEmpty ? "No installed shortcuts found." : "Installed shortcuts (\(names.count)): \(names.prefix(8).joined(separator: ", "))"

        case .photoOpen(let path, let webEditorURL):
            activeDomain = .photo
            let doc = try PhotoDocument(sourceURL: URL(fileURLWithPath: path))
            if let webEditorURL {
                try doc.setApprovedWebEditor(webEditorURL)
            }
            doc.addLayer(AdjustmentLayer(name: "Curves Brighten", kind: .curves(.brightenUnderexposed)))
            let (_, inspection) = try doc.render()
            photo = doc
            let handoffNote = doc.approvedWebEditorURL.map { " · approved editor \($0.host ?? $0.absoluteString)" } ?? ""
            return "\(inspection.summary)\(handoffNote)"

        case .photoBrighten:
            activeDomain = .photo
            guard let doc = photo else { throw UserIssue("Open a photo to edit first.") }
            doc.addLayer(AdjustmentLayer(name: "Curves Lift", kind: .curves(.brightenUnderexposed)))
            let (_, inspection) = try doc.render()
            return inspection.summary

        case .photoRefineOverexposure:
            activeDomain = .photo
            guard let doc = photo else { throw UserIssue("Open a photo to edit first.") }
            doc.refineOverexposure()
            let (_, inspection) = try doc.render()
            return inspection.summary

        case .photoSetLayerVisibility(let name, let visible):
            activeDomain = .photo
            guard let doc = photo else { throw UserIssue("Open a photo to edit first.") }
            try doc.setLayerVisibility(named: name, visible: visible)
            let (_, inspection) = try doc.render()
            return inspection.summary

        case .photoSave(let name):
            activeDomain = .photo
            guard let doc = photo else { throw UserIssue("Open a photo to edit first.") }
            let dir = try resolveOutputDirectory()
            let url = try doc.save(to: dir, name: name)
            savedFile = url
            let reopened = try PhotoDocument.reopenAndVerify(from: url)
            return "Saved \(url.lastPathComponent) · \(reopened.summary)"

        case .photoVerify:
            activeDomain = .photo
            guard let doc = photo else { throw UserIssue("Open a photo to edit first.") }
            if let url = doc.savedURL {
                let reopened = try PhotoDocument.reopenAndVerify(from: url)
                let note = doc.isModified ? "unsaved edits pending" : "matches saved file"
                return "Reopened \(url.lastPathComponent) · \(reopened.summary) · \(note)"
            }
            let (_, inspection) = try doc.render()
            return inspection.summary

        case .undoActive:
            switch activeDomain {
            case .movie:
                return try await studio.perform(.undo, display: display, point: { _ in })
            case .shader:
                try shader.undo()
                return "Undid shader edit · \(try shader.verify().summary)"
            case .vector:
                try vector.undo()
                showVector(on: display)
                return "Undid the last drawing change."
            case .photo:
                guard let doc = photo else { throw UserIssue("Nothing to undo.") }
                try doc.undo()
                let (_, inspection) = try doc.render()
                return "Undid photo edit · \(inspection.summary)"
            case .shortcut, nil:
                throw UserIssue("Nothing to undo.")
            }
        }
    }

    private func resolveOutputDirectory() throws -> URL {
        if let outputDirectory {
            try FileManager.default.createDirectory(at: outputDirectory, withIntermediateDirectories: true)
            return outputDirectory
        }
        return try FileManager.default.airglideOutputFolder()
    }

    // MARK: - Strict Intent Parsing

    private enum Intent {
        case movieOpenPath(String)
        case movieEdits([MovieEdit])
        case shaderOpen
        case shaderPalette(ShaderPalette)
        case shaderAxes([ShaderAxis])
        case shaderGrid(Int, Int)
        case shaderSave(String?)
        case shaderVerify
        case vectorNewSquare(Double?)
        case vectorDrawClock
        case vectorSetTime(Int?, Int?, Int?)
        case vectorAddFineTicks
        case vectorMoveSecondsHand(Int)
        case vectorSave(String?)
        case vectorVerify
        case shortcutCreateRSS(String, URL, Int)
        case shortcutRun(String?)
        case shortcutList
        case photoOpen(String, URL?)
        case photoBrighten
        case photoRefineOverexposure
        case photoSetLayerVisibility(String, Bool)
        case photoSave(String?)
        case photoVerify
        case undoActive
    }

    private static func parseIntent(
        _ raw: String,
        activeDomain: EditingDomain? = nil,
        lastMovieAdjustment: Adjustment? = nil
    ) -> Intent? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        let lower = trimmed.lowercased()

        // Reject casual informational questions that are not actionable editing commands.
        let questionPrefixes = ["what is ", "how do ", "how does ", "why ", "explain ", "tell me about "]
        if questionPrefixes.contains(where: { lower.hasPrefix($0) }) {
            return nil
        }

        // Check negated non-undo commands early.
        let isUndoWithRejection = MovieEdit.parse(trimmed, last: lastMovieAdjustment) == .undo
        let isCancelExport = MovieEdit.parse(trimmed, last: lastMovieAdjustment) == .cancelExport
        if !isUndoWithRejection && !isCancelExport {
            let tokens = lower.replacingOccurrences(of: #"[,!?."“”]"#, with: "", options: .regularExpression)
                .split(separator: " ").map(String.init)
            if ["don't", "dont", "never", "not"].contains(where: tokens.contains) {
                return nil
            }
        }

        // 1. Shortcuts workflow (SD-52)
        if lower.contains("shortcut") {
            if lower.contains("list shortcut") || lower == "list shortcuts" {
                return .shortcutList
            }
            if lower.hasPrefix("run shortcut") || lower.hasPrefix("run the shortcut") {
                let tail = extractSuffix(from: trimmed, after: ["run shortcut ", "run the shortcut "])
                return .shortcutRun(tail)
            }
            if lower.contains("create") || lower.contains("build") || lower.contains("make") {
                if let url = extractURL(from: trimmed) {
                    let name = lower.contains("macstories") ? "MacStories RSS" : "RSS Feed Reader"
                    return .shortcutCreateRSS(name, url, extractLimit(from: lower) ?? 5)
                }
                if lower.contains("macstories") && lower.contains("rss") {
                    if let url = URL(string: "https://www.macstories.net/feed/") {
                        return .shortcutCreateRSS("MacStories RSS", url, extractLimit(from: lower) ?? 5)
                    }
                }
            }
        }

        // 2. Photo editing (SD-64)
        if lower.contains("photo") || lower.contains("image") || lower.contains("online editor") || lower.contains("overexpos") || lower.contains("layer") {
            if let path = extractFilePath(from: trimmed),
               lower.contains("edit") || lower.contains("open") || lower.contains("photo") || lower.contains("image") {
                let webURL = lower.contains("online editor") || lower.contains("photopea")
                    ? URL(string: "https://www.photopea.com")
                    : nil
                return .photoOpen(path, webURL)
            }
            if lower.contains("save photo") || lower.contains("save the photo") || lower.contains("export photo") {
                let name = extractSuffix(from: trimmed, after: [" as ", " named "])
                return .photoSave(name)
            }
            if lower.contains("verify photo") || lower.contains("reopen photo") || lower.contains("inspect photo") {
                return .photoVerify
            }
            if lower.contains("overexpos") || lower.contains("too bright") || lower.contains("darken photo") || lower.contains("darken the photo") || lower.contains("reduce exposure") {
                return .photoRefineOverexposure
            }
            if lower.contains("brighten photo") || lower.contains("brighten the photo") || lower.contains("apply curves") || lower.contains("add curves layer") {
                return .photoBrighten
            }
            if lower.hasPrefix("hide layer ") {
                return .photoSetLayerVisibility(String(trimmed.dropFirst("hide layer ".count)).trimmingCharacters(in: .whitespacesAndNewlines), false)
            }
            if lower.hasPrefix("show layer ") {
                return .photoSetLayerVisibility(String(trimmed.dropFirst("show layer ".count)).trimmingCharacters(in: .whitespacesAndNewlines), true)
            }
        }

        // 3. Shader iteration (SD-31)
        if lower.contains("shader") || lower.contains("rotate across") || lower.contains("two-by-two grid") || lower.contains("2x2 grid") || lower.contains("reds and blues") {
            if lower.contains("open the shader") || lower == "open shader" || lower == "open shader tool" {
                return .shaderOpen
            }
            if lower.contains("save shader") || lower.contains("save the shader") {
                let name = extractSuffix(from: trimmed, after: [" as ", " named "])
                return .shaderSave(name)
            }
            if lower.contains("verify shader") || lower.contains("inspect shader") {
                return .shaderVerify
            }
            if lower.contains("reds and blues") || lower.contains("red and blue") {
                return .shaderPalette(.redsAndBlues)
            }
            if lower.contains("warm") && lower.contains("shader") {
                return .shaderPalette(.warm)
            }
            if lower.contains("cool") && lower.contains("shader") {
                return .shaderPalette(.cool)
            }
            if lower.contains("rotate across") || (lower.contains("rotate") && lower.contains("axes")) {
                return .shaderAxes([.x, .y, .z])
            }
            if lower.contains("two-by-two") || lower.contains("2x2") || lower.contains("two by two") {
                return .shaderGrid(2, 2)
            }
            if let (c, r) = extractGridDimensions(from: lower) {
                return .shaderGrid(c, r)
            }
        }

        // 4. Vector clock & timed repeated edits (SD-34, SD-36)
        if lower.contains("clock") || lower.contains("square document") || lower.contains("make a square") || lower.contains("fine ticks") || lower.contains("seconds hand") {
            if lower.contains("square") && (lower.contains("document") || lower.contains("make a square") || lower.contains("new square")) {
                return .vectorNewSquare(extractFirstPositiveNumber(from: lower))
            }
            // Whisper often drops the article: "Draw clock", "draw analogue clock". Those forms count only when the
            // clock ends the request, so "draw clock hands bigger" asks for no new clock. Any run of spaces counts as one.
            let spaced = lower.split(whereSeparator: \.isWhitespace).joined(separator: " ")
            if spaced.contains("draw a clock") || spaced.contains("draw an analog clock") || spaced.contains("draw the clock") ||
               spaced.range(of: #"\bdraw (?:an? |the )?(?:analog(?:ue)? )?clock[\s.,!?;:]*$"#, options: .regularExpression) != nil {
                return .vectorDrawClock
            }
            // Speech writes "fine ticks" as "fine takes"; with the clock named in the request it means the ticks.
            if lower.contains("fine ticks") || lower.contains("add ticks")
                || (lower.contains("clock") && (lower.contains("fine takes") || lower.contains("add takes"))) {
                return .vectorAddFineTicks
            }
            if lower.contains("move the seconds hand") || lower.contains("move seconds hand") {
                let steps = extractFirstPositiveNumber(from: lower).map { Int($0) } ?? 9
                return .vectorMoveSecondsHand(steps)
            }
            if lower.contains("save clock") || lower.contains("save the clock") || lower.contains("save vector") {
                let name = extractSuffix(from: trimmed, after: [" as ", " named "])
                return .vectorSave(name)
            }
            if lower.contains("reopen clock") || lower.contains("verify clock") || lower.contains("inspect clock") {
                return .vectorVerify
            }
            if lower.contains("set clock") || lower.contains("clock to") {
                if let (h, m, s) = extractClockTime(from: lower) {
                    return .vectorSetTime(h, m, s)
                }
            }
        }
        if lower.contains("make that the current time") || lower.contains("set to current time") || lower.contains("set it to the current time") {
            return .vectorSetTime(nil, nil, nil)
        }

        // 5. Explicit local movie open
        if (lower.hasPrefix("open clip ") || lower.hasPrefix("open movie ") || lower.hasPrefix("edit movie ")),
           let path = extractFilePath(from: trimmed) {
            return .movieOpenPath(path)
        }

        // 6. Undo routed to active non-movie domain when applicable
        if isUndoWithRejection, let activeDomain, activeDomain != .movie {
            return .undoActive
        }

        // 7. Movie edits (SD-41, SD-42)
        let edits = MovieEdit.parseSequence(trimmed, last: lastMovieAdjustment)
        if !edits.isEmpty {
            return .movieEdits(edits)
        }

        return nil
    }

    private static func extractFilePath(from text: String) -> String? {
        if let regex = try? NSRegularExpression(pattern: #"(/(?:[^\s"']+))"#) {
            let range = NSRange(text.startIndex..., in: text)
            if let match = regex.firstMatch(in: text, range: range),
               let r = Range(match.range(at: 1), in: text) {
                return String(text[r]).trimmingCharacters(in: CharacterSet(charactersIn: ".,;!?\"'"))
            }
        }
        return nil
    }

    private static func extractURL(from text: String) -> URL? {
        if let regex = try? NSRegularExpression(pattern: #"https?://[^\s"'>]+"#) {
            let range = NSRange(text.startIndex..., in: text)
            if let match = regex.firstMatch(in: text, range: range),
               let r = Range(match.range(at: 0), in: text) {
                let raw = String(text[r]).trimmingCharacters(in: CharacterSet(charactersIn: ".,;!?"))
                return URL(string: raw)
            }
        }
        return nil
    }

    private static func extractSuffix(from text: String, after markers: [String]) -> String? {
        let lower = text.lowercased()
        for marker in markers {
            if let range = lower.range(of: marker) {
                let value = String(text[range.upperBound...]).trimmingCharacters(in: CharacterSet.whitespacesAndNewlines.union(.punctuationCharacters))
                if !value.isEmpty { return value }
            }
        }
        return nil
    }

    private static func extractGridDimensions(from lower: String) -> (Int, Int)? {
        guard let regex = try? NSRegularExpression(pattern: #"(\d)\s*(?:x|by)\s*(\d)"#) else { return nil }
        let range = NSRange(lower.startIndex..., in: lower)
        guard let match = regex.firstMatch(in: lower, range: range),
              let r1 = Range(match.range(at: 1), in: lower),
              let r2 = Range(match.range(at: 2), in: lower),
              let c = Int(lower[r1]), let r = Int(lower[r2]) else { return nil }
        return (c, r)
    }

    private static func extractFirstPositiveNumber(from lower: String) -> Double? {
        guard let regex = try? NSRegularExpression(pattern: #"\b(\d+(?:\.\d+)?)\b"#) else { return nil }
        let range = NSRange(lower.startIndex..., in: lower)
        guard let match = regex.firstMatch(in: lower, range: range),
              let r = Range(match.range(at: 1), in: lower),
              let val = Double(lower[r]), val > 0 else { return nil }
        return val
    }

    private static func extractLimit(from lower: String) -> Int? {
        guard let regex = try? NSRegularExpression(pattern: #"\b(?:latest|top|last)\s+(\d+)\b"#) else { return nil }
        let range = NSRange(lower.startIndex..., in: lower)
        guard let match = regex.firstMatch(in: lower, range: range),
              let r = Range(match.range(at: 1), in: lower) else { return nil }
        return Int(lower[r])
    }

    // A typed "10:10" reads exactly as it always has. Speech recognizers rarely write that colon,
    // so a time without one is read the way they write it: "10.10", "10 10", "1010" or "ten ten".
    private static func extractClockTime(from lower: String) -> (Int, Int, Int?)? {
        guard let regex = try? NSRegularExpression(pattern: #"\b(\d{1,2}):(\d{2})(?::(\d{2}))?\b"#) else { return nil }
        let range = NSRange(lower.startIndex..., in: lower)
        guard let match = regex.firstMatch(in: lower, range: range),
              let r1 = Range(match.range(at: 1), in: lower),
              let r2 = Range(match.range(at: 2), in: lower),
              let h = Int(lower[r1]), let m = Int(lower[r2]) else {
            return SpokenTime.first(in: lower).map { ($0.hour, $0.minute, $0.second) }
        }
        let s: Int?
        if match.numberOfRanges > 3, let r3 = Range(match.range(at: 3), in: lower) {
            s = Int(lower[r3])
        } else {
            s = nil
        }
        return (h, m, s)
    }
}

/// A clock time the way speech recognizers write one. Neither Whisper nor Apple's speech recognition
/// reliably writes the colon: "10:10", "10.10", "10 10", "10/10", "1010", "10.10 p.m." and "ten ten" all count.
/// Digits without a separator, such as "905", count only when they make a valid time.
struct SpokenTime: Equatable {
    let hour: Int
    let minute: Int
    let second: Int?

    private static let half = #"(?:\s*([ap])\.?\s?m\.?)?"#
    private static let separated = #"([0-9]{1,2})[:./\s]([0-9]{2})(?:[:.]([0-9]{2}))?(?![0-9])"# + half
    private static let joined = #"([0-9]{1,2})([0-9]{2})(?![0-9])"# + half

    /// The first time in the text: digits with or without a separator, then number words.
    static func first(in text: String) -> SpokenTime? {
        let lower = text.lowercased()
        if let groups = capture(#"\b"# + separated, in: lower),
           let time = valid(groups, secondsAt: 2, halfAt: 3) { return time }
        if let groups = capture(#"\b"# + joined, in: lower),
           let time = valid(groups, secondsAt: nil, halfAt: 2) { return time }
        return spoken(lower)
    }

    /// Text that holds one time written in digits and nothing else, such as "10.30", "1030" or "10:30 p.m.".
    static func digits(_ text: String) -> SpokenTime? {
        let lower = text.lowercased().trimmingCharacters(in: .whitespacesAndNewlines)
        if let groups = capture("^" + separated + "$", in: lower) { return valid(groups, secondsAt: 2, halfAt: 3) }
        if let groups = capture("^" + joined + "$", in: lower) { return valid(groups, secondsAt: nil, halfAt: 2) }
        return nil
    }

    private static func capture(_ pattern: String, in text: String) -> [String?]? {
        guard let regex = try? NSRegularExpression(pattern: pattern),
              let match = regex.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)) else { return nil }
        return (1..<match.numberOfRanges).map { index in
            Range(match.range(at: index), in: text).map { String(text[$0]) }
        }
    }

    private static func valid(_ groups: [String?], secondsAt: Int?, halfAt: Int) -> SpokenTime? {
        guard let hourText = groups[0], let minuteText = groups[1],
              var hour = Int(hourText), let minute = Int(minuteText) else { return nil }
        let second = secondsAt.flatMap { groups[$0] }.flatMap { Int($0) }
        if let half = groups[halfAt], !half.isEmpty {
            guard (1...12).contains(hour) else { return nil }
            hour = half == "p" ? hour % 12 + 12 : hour % 12
        }
        guard (0...23).contains(hour), (0...59).contains(minute), (0...59).contains(second ?? 0) else { return nil }
        return SpokenTime(hour: hour, minute: minute, second: second)
    }

    private static let hourWords = ["twelve", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven"]
    private static let minuteWords: [String: Int] = [
        "one": 1, "two": 2, "three": 3, "four": 4, "five": 5, "six": 6, "seven": 7, "eight": 8, "nine": 9,
        "ten": 10, "eleven": 11, "twelve": 12, "thirteen": 13, "fourteen": 14, "fifteen": 15, "sixteen": 16,
        "seventeen": 17, "eighteen": 18, "nineteen": 19, "twenty": 20, "thirty": 30, "forty": 40, "fifty": 50
    ]

    // "ten ten", "ten oh five", "eleven forty-five", "seven o'clock".
    private static func spoken(_ lower: String) -> SpokenTime? {
        let words = lower.replacingOccurrences(of: "-", with: " ").replacingOccurrences(of: "’", with: "'")
            .split(whereSeparator: { !($0.isASCII && $0.isLetter) && $0 != "'" }).map(String.init)
        for i in words.indices.dropLast() {
            guard let index = hourWords.firstIndex(of: words[i]) else { continue }
            let hour = index == 0 ? 12 : index
            let next = words[i + 1]
            if next == "o'clock" || next == "oclock" { return SpokenTime(hour: hour, minute: 0, second: nil) }
            if next == "oh" || next == "o", i + 2 < words.count, let single = minuteWords[words[i + 2]], single < 10 {
                return SpokenTime(hour: hour, minute: single, second: nil)
            }
            guard var minute = minuteWords[next], minute >= 10 else { continue }
            if minute >= 20, i + 2 < words.count, let unit = minuteWords[words[i + 2]], unit < 10 { minute += unit }
            return SpokenTime(hour: hour, minute: minute, second: nil)
        }
        return nil
    }
}

extension VectorDocumentState {
    /// The time the clock hands show, such as "10:10", or nil when the document has no hour and minute hands.
    /// The hour hand also moves with the minutes and the minute hand with the seconds, so each hand is read
    /// down to its own whole unit.
    func clockTime(withSeconds: Bool = false) -> String? {
        func angle(_ id: String) -> Double? {
            objects.first { $0.id == id }.map { ($0.rotationDegrees.truncatingRemainder(dividingBy: 360) + 360).truncatingRemainder(dividingBy: 360) }
        }
        guard let hourAngle = angle("hour-hand"), let minuteAngle = angle("minute-hand") else { return nil }
        let hour = Int((hourAngle / 30 + 1e-6).rounded(.down)) % 12
        let minute = Int((minuteAngle / 6 + 1e-6).rounded(.down)) % 60
        var time = "\(hour == 0 ? 12 : hour):" + String(format: "%02d", minute)
        if withSeconds, let secondAngle = angle("second-hand") {
            time += ":" + String(format: "%02d", Int((secondAngle / 6).rounded()) % 60)
        }
        return time
    }
}
