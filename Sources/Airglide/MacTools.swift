import AppKit
import SwiftUI

extension FileManager {
    func airglideOutputFolder() throws -> URL {
        let directory = homeDirectoryForCurrentUser.appendingPathComponent("Airglide", isDirectory: true)
        try createDirectory(at: directory, withIntermediateDirectories: true)
        return directory
    }
}

struct MacCommand: Codable {
    enum Kind: String, Codable {
        case bar, donut, pie, document, reveal, calculate, open, answer

        var progress: String {
            switch self {
            case .bar, .donut, .pie: return "Drawing chart in Preview"
            case .document: return "Writing in TextEdit"
            case .reveal: return "Opening files in Finder"
            case .calculate: return "Entering calculation"
            case .open: return "Opening app"
            case .answer: return "Answering"
            }
        }
    }

    let action: Kind
    var title: String?
    var labels: [String]?
    var values: [Double]?
    var text: String?

    static func direct(_ words: String) -> MacCommand? {
        if let prefix = words.range(of: #"(?i)^(?:please )?write a note (?:saying|that says) +"#, options: .regularExpression) {
            return MacCommand(action: .document, title: "Notes", text: String(words[prefix.upperBound...]))
        }
        let request = words.lowercased().trimmingCharacters(in: CharacterSet(charactersIn: ".!? "))
        let phrase = CommandPhrase.normalized(words)
        if let chart = chartRevision(phrase) { return MacCommand(action: chart) }
        switch phrase {
        case "show my files", "show the files", "show in finder", "show my files in finder":
            return MacCommand(action: .reveal)
        default:
            let expression = request.hasPrefix("calculate ") ? String(request.dropFirst(10)) : request
            guard let value = try? MacTools.expression(expression) else {
                // Spoken numbers draw a chart, and a sum said in words is answered, both with no model.
                if let chart = SpokenChart.command(words) { return chart }
                return (SpokenSum.answer(words) ?? SpokenSum.command(words)?.answer).map { MacCommand(action: .answer, text: $0) }
            }
            return MacCommand(action: .calculate, text: value)
        }
    }

    /// The kind a spoken change to the last chart asks for, as in "make it a pie chart", "change it back to a bar chart"
    /// or "make it a donut". Speech writes pie as "pi" and donut as "doughnut", and a pie or a donut is often named alone.
    private static func chartRevision(_ phrase: String) -> Kind? {
        guard let match = phrase.wholeMatch(of: #/(?:please )?(?:(?:make|turn) (?:it|this|that)(?: back)?(?: into)?|(?:change|switch) (?:it|this|that)(?: back)? to|(?:go )?back to) (?:a )?(bar|pie|pi|donut|doughnut)(?:[ -](chart|graph))?(?: again| instead)?/#)
        else { return nil }
        switch match.1 {
        case "pie": return .pie
        case "donut", "doughnut": return .donut
        case "pi": return match.2 == nil ? nil : .pie
        default: return match.2 == nil ? nil : .bar
        }
    }

    /// The command with the round chart the request names. A model can answer a donut for a pie or a pie for a donut,
    /// so words that name only one of the two decide.
    func roundChart(named request: String) -> MacCommand {
        guard action == .pie || action == .donut else { return self }
        let pie = request.range(of: #"(?i)\bpie\b|\bpi[ -](?:chart|graph)\b"#, options: .regularExpression) != nil
        let donut = request.range(of: #"(?i)\bdo(?:ugh)?nuts?\b"#, options: .regularExpression) != nil
        guard pie != donut else { return self }
        return MacCommand(action: pie ? .pie : .donut, title: title, labels: labels, values: values, text: text)
    }

    static let instructions = """
    You operate Mac apps. Choose ONE action based on the latest user request.
    Output only one JSON object matching one of the examples. Replace example content with user data.
    Bar chart: {"action":"bar","title":"Visitors","labels":["Mon","Tue"],"values":[40,90]}
    Pie chart: {"action":"pie","title":"Visits","labels":["North","South"],"values":[80,20]}
    Donut chart: {"action":"donut","title":"Visits","labels":["North","South"],"values":[80,20]}
    For a chart revision preserve the title, labels and values unless the user changes them.
    Write or summarize in TextEdit, only when asked to write: {"action":"document","title":"Title","text":"Actual complete prose for the requested document."}
    Use previous data for follow-ups. Include only supplied facts. Omit invented dates, signatures, placeholders and markdown.
    Show files or folder in Finder: {"action":"reveal"}
    Use Calculator: {"action":"calculate","text":"45*9"} (digits and + - * / only, no equals).
    Open or switch to an app by name: {"action":"open","text":"Calculator"}
    Press a shortcut in the front app instead of explaining it: {"action":"key","text":"cmd+t"}. Shortcuts: \(KeyShortcut.menu)
    An answer only talks: never say in it that you opened, clicked, typed or changed anything.
    Other: {"action":"answer","text":"Short reply"}
    """
}

@MainActor
final class MacTools {
    private(set) var context = ""
    private var folder: URL?
    private var lastChart: ChartData?
    private var chartFile: (url: URL, hash: String)?
    private(set) var lastChartDraft: DraftTransfer?
    private(set) var lastOutput: MacCommand?
    private var lastImage: NSImage?
    /// The newest file of this task: a chart or document saved here, or a file another tool saved.
    private(set) var lastSavedFile: URL?

    func fork() -> MacTools {
        let copy = MacTools()
        copy.context = context
        copy.folder = folder
        copy.lastChart = lastChart
        copy.chartFile = chartFile
        copy.lastOutput = lastOutput
        copy.lastImage = lastImage
        copy.lastSavedFile = lastSavedFile
        return copy
    }

    /// Keeps a file another tool saved, such as a diagram picture or a clock, so "show my files" opens its folder.
    func recordSaved(_ url: URL) {
        lastSavedFile = url
    }

    func draftChart(to recipient: String) throws -> DraftTransfer {
        guard let chartFile, let lastChart, let folder,
              let data = try? Data(contentsOf: chartFile.url),
              VisualGeometry.sha256Hex(data) == chartFile.hash else {
            throw UserIssue("Create a chart first, or render it again if the file changed.")
        }
        let draft = try MailDraftBuilder.writeUnsentDraft(
            recipient: recipient, subject: lastChart.title, body: "Here is the chart for review.",
            attachmentURL: chartFile.url, contentType: "image/png", inlineImage: true,
            quotedAttachmentHashes: [], draftDirectory: folder)
        guard draft.attachmentSHA256 == chartFile.hash else {
            try? FileManager.default.removeItem(at: draft.draftURL)
            throw UserIssue("Chart changed. Render it again.")
        }
        lastChartDraft = draft
        return draft
    }

    /// Checks a command against what this task has made, before anything is reviewed or opened. A chart change
    /// needs a chart to change and its data must draw, and "show my files" needs a saved file.
    func check(_ command: MacCommand) throws {
        switch command.action {
        case .bar, .donut, .pie:
            _ = try ChartData(command, previous: lastChart)
        case .reveal:
            guard lastSavedFile != nil else { throw UserIssue(Self.nothingSaved) }
        default:
            break
        }
    }

    /// What "show my files" says before this task has saved anything.
    private static let nothingSaved = "Create a chart, document, diagram or clock first."

    func showLast(on side: SideDesk, fallback: Reply?) throws -> String {
        if let lastOutput {
            try side.show(lastOutput, image: lastImage)
        } else if let fallback {
            try side.show(MacCommand(action: .answer, text: fallback.text))
        } else {
            throw UserIssue("Select a reply, document or chart to open on the other screen.")
        }
        return "Opened on the other screen"
    }

    func perform(_ command: MacCommand, display: Desktop, side: SideDesk? = nil, point: (Action) -> Void) async throws -> String {
        switch command.action {
        case .bar, .donut, .pie:
            let chart = try ChartData(command, previous: lastChart)
            let renderer = ImageRenderer(content: ChartArt(data: chart))
            renderer.scale = 1.5
            guard let bitmap = renderer.cgImage,
                  let bytes = NSBitmapImageRep(cgImage: bitmap).representation(using: .png, properties: [:])
            else { throw UserIssue("Could not render chart.") }
            let url = try save(bytes, name: chart.name, ext: "png")
            lastChart = chart
            chartFile = (url, VisualGeometry.sha256Hex(bytes))
            lastChartDraft = nil
            lastImage = NSImage(cgImage: bitmap, size: .zero)
            lastOutput = command
            context = String(decoding: try JSONEncoder().encode(chart), as: UTF8.self)
            if let side { return try showLast(on: side, fallback: nil) }
            let app = try await open(url, in: "com.apple.Preview")
            markWindow(app, on: display, point: point)
            return chart.previewReply
        case .document:
            guard let text = command.text, !text.isEmpty else { throw UserIssue("No document text received.") }
            let title = String((command.title ?? "Notes").prefix(80))
            let contents = NSMutableAttributedString(string: title + "\n\n", attributes: [
                .font: NSFont.boldSystemFont(ofSize: 28),
                .foregroundColor: NSColor.systemBlue
            ])
            contents.append(NSAttributedString(string: text, attributes: [.font: NSFont.systemFont(ofSize: 19)]))
            let bytes = try contents.data(from: NSRange(location: 0, length: contents.length),
                                          documentAttributes: [.documentType: NSAttributedString.DocumentType.rtf])
            let url = try save(bytes, name: "Notes", ext: "rtf")
            lastOutput = command
            lastImage = nil
            context = String((title + "\n" + text).prefix(1800))
            if let side { return try showLast(on: side, fallback: nil) }
            let app = try await open(url, in: "com.apple.TextEdit")
            markWindow(app, on: display, point: point)
            return "Opened \(title) in TextEdit"
        case .reveal:
            guard side == nil else { throw UserIssue("Finder requires foreground mode.") }
            guard let saved = lastSavedFile else { throw UserIssue(Self.nothingSaved) }
            let app = try await open(saved.deletingLastPathComponent(), in: "com.apple.finder")
            markWindow(app, on: display, point: point)
            return "Here are your files"
        case .calculate:
            guard side == nil else { throw UserIssue("Calculator requires foreground mode.") }
            let expression = try Self.expression(command.text ?? "")
            let result = try Calculator.evaluate(expression)
            context = expression
            lastOutput = nil
            lastImage = nil
            guard AXIsProcessTrusted() && CGPreflightPostEventAccess() else { return result }
            try await Calculator.enter(expression, display: display, point: point)
            return "Calculated \(expression)"
        case .open:
            guard side == nil else { throw UserIssue("Opening an app requires foreground mode.") }
            let target = try Self.app(command.text ?? "")
            let app = try await target.open(display: display)
            lastOutput = nil
            lastImage = nil
            markWindow(app, on: display, point: point)
            return "Opened \(target.name)"
        case .answer:
            lastOutput = command
            lastImage = nil
            try side?.show(command)
            return command.text ?? "Try a chart, a document or a calculation."
        }
    }

    static func app(_ name: String, catalog: AppCatalog? = nil) throws -> AppTarget {
        let name = name.replacingOccurrences(of: #"\.app$"#, with: "", options: [.regularExpression, .caseInsensitive])
            .trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty, let target = try AppTarget.resolveOrFail("open " + name, catalog: catalog) else {
            throw UserIssue("Say which app to open.")
        }
        return target
    }

    nonisolated static func expression(_ text: String) throws -> String {
        let expression = text.replacingOccurrences(of: " ", with: "")
        guard expression.count <= 32,
              expression.range(of: "^[0-9]+([+*/-][0-9]+)+$", options: .regularExpression) != nil
        else { throw UserIssue("Use whole numbers and +, −, × or ÷.") }
        return expression
    }

    private func save(_ bytes: Data, name: String, ext: String) throws -> URL {
        let manager = FileManager.default
        if folder == nil {
            let directory = try manager.airglideOutputFolder()
                .appendingPathComponent("Airglide \(UUID().uuidString.prefix(6))", isDirectory: true)
            try manager.createDirectory(at: directory, withIntermediateDirectories: false)
            folder = directory
        }
        guard let folder else { throw UserIssue("Could not create export directory.") }
        let url = folder.appendingPathComponent("\(name) \(UUID().uuidString.prefix(4)).\(ext)")
        try bytes.write(to: url, options: .withoutOverwriting)
        lastSavedFile = url
        return url
    }

    private func open(_ url: URL, in bundle: String) async throws -> NSRunningApplication {
        let workspace = NSWorkspace.shared
        guard let appURL = workspace.urlForApplication(withBundleIdentifier: bundle)
        else { throw UserIssue("Missing \(bundle).") }
        let app = try await workspace.open([url], withApplicationAt: appURL, configuration: .init())
        for _ in 0..<30 {
            if app.isActive && app.isFinishedLaunching { break }
            try await Task.sleep(for: .milliseconds(30))
        }
        return app
    }

    private func markWindow(_ app: NSRunningApplication, on display: Desktop, point: (Action) -> Void) {
        guard let list = CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID) as? [[String: Any]],
              let window = list.first(where: {
                  $0[kCGWindowOwnerPID as String] as? pid_t == app.processIdentifier &&
                  $0[kCGWindowLayer as String] as? Int == 0
              }),
              let dictionary = window[kCGWindowBounds as String] as? NSDictionary,
              let bounds = CGRect(dictionaryRepresentation: dictionary) else { return }
        let area = bounds.intersection(display.bounds)
        guard area.width > 60, area.height > 60 else { return }
        let box = area.insetBy(dx: 4, dy: 4)
        point(Action(action: .highlight,
                     x: (box.minX - display.bounds.minX) / display.bounds.width,
                     y: (box.minY - display.bounds.minY) / display.bounds.height,
                     width: box.width / display.bounds.width, height: box.height / display.bounds.height))
    }
}
