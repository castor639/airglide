import Foundation

/// Tab-separated text keeps commas in names and subjects intact. Parse every row
/// before replacing any of the worker's current data.
enum SelectionImport: String {
    case chart = "chart selected table"
    case contacts = "use selected contacts"
    case calendar = "use selected calendar"
    case recipe = "use selected recipe"
    case inbox = "use selected inbox"
    case analytics = "use selected analytics"

    /// The phrase typed or spoken, in any case and with the punctuation a speech recognizer adds.
    /// Whisper also writes "chart selected table" as "chart select a table". People say "chart the selected table",
    /// "please chart the selected table" or "make a chart of the selected table" too.
    init?(phrase: String) {
        let words = CommandPhrase.normalized(CommandPhrase.droppingClosers(phrase))
        if let exact = SelectionImport(rawValue: words) {
            self = exact
        } else if words.wholeMatch(of: #/(?:(?:please|can you|could you) )?(?:chart|(?:make|draw|create) a (?:bar )?chart (?:of|from)) (?:the |this |my )?select(?:ed)? (?:a |the )?tables?/#) != nil {
            self = .chart
        } else {
            return nil
        }
    }

    static func isEmail(_ value: String) -> Bool {
        value.wholeMatch(of: #/[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/#) != nil
    }

    /// A bar chart of selected rows, each a label and a value. A first row whose value is words without digits
    /// is the table's heading, such as "Day" and "Visitors": the chart takes the heading over the values as its
    /// title, the way a spreadsheet names a chart after its one series. Without a heading nothing in the
    /// selection names the values, so the title stays "Selected table".
    static func chartCommand(_ rows: [[String]]) throws -> MacCommand {
        var data = rows
        var title = "Selected table"
        if rows.count > 1, let first = rows.first, first.count == 2,
           first[1].rangeOfCharacter(from: .letters) != nil, first[1].rangeOfCharacter(from: .decimalDigits) == nil {
            data.removeFirst()
            title = first[1]
        }
        let values = try data.map { row -> Double in
            guard row.count == 2, !row[0].isEmpty, let number = Double(row[1]) else {
                throw UserIssue("Select two to eight rows of tab-separated labels and values, with or without a heading row.")
            }
            return number
        }
        return MacCommand(action: .bar, title: title, labels: data.map { $0[0] }, values: values)
    }

    @MainActor
    func load(_ text: String, worker: Worker, display: Desktop) async throws -> String {
        let rows = text.split(whereSeparator: \.isNewline).map { line in
            line.split(separator: "\t", omittingEmptySubsequences: false).map {
                $0.trimmingCharacters(in: .whitespaces)
            }
        }
        guard !rows.isEmpty else { throw UserIssue("Select some text first.") }
        let tools = worker.productivity
        switch self {
        case .recipe:
            tools.configureRecipe(title: "Selected recipe", text: text)
            return "Loaded the selection. Ask to extract the ingredients."
        case .chart:
            let command = try Self.chartCommand(rows)
            return try await worker.tools.perform(command, display: display) { action in
                worker.fly(action, in: display.bounds.size)
            }
        case .contacts:
            let contacts = try rows.map { row -> MailContact in
                guard row.count == 2, !row[0].isEmpty, Self.isEmail(row[1]) else {
                    throw UserIssue("Use one name and email address per row, separated by a tab.")
                }
                return MailContact(name: row[0], email: row[1], note: nil)
            }
            tools.configureContacts(contacts)
        case .calendar:
            let events = try rows.map { row -> CalendarEventItem in
                guard row.count == 4, !row[0].isEmpty, let day = WeekdayColumn.parse(row[1]),
                      let time = row[2].wholeMatch(of: #/([0-9]{1,2}):([0-9]{2})/#),
                      let hour = Int(time.1), hour < 24, let minute = Int(time.2), minute < 60,
                      let duration = Int(row[3]), (1...(1440 - hour * 60 - minute)).contains(duration) else {
                    throw UserIssue("Use title, weekday, HH:mm and duration in minutes separated by tabs.")
                }
                return CalendarEventItem(id: UUID().uuidString, title: row[0], day: day,
                    startMinute: hour * 60 + minute, durationMinutes: duration,
                    colorLabel: "", attendees: [], notes: "")
            }
            tools.configureCalendar(events)
        case .inbox:
            let messages = try rows.map { row -> InboxMessage in
                guard row.count == 5, Self.isEmail(row[1]), let score = Int(row[4]), (0...100).contains(score) else {
                    throw UserIssue("Use sender, email, subject, body and priority (0–100) separated by tabs.")
                }
                let links = row[3].split(whereSeparator: \.isWhitespace).compactMap { token -> String? in
                    guard let url = URL(string: String(token)), url.scheme == "https", url.host != nil,
                          url.user == nil, url.password == nil else { return nil }
                    return url.absoluteString
                }
                return InboxMessage(id: UUID().uuidString, senderName: row[0], senderEmail: row[1],
                    subject: row[2], snippet: String(row[3].prefix(160)), body: row[3], links: links,
                    isUnread: true, isFlagged: false, priorityScore: score)
            }
            tools.configureInbox(messages)
        case .analytics:
            let formatter = DateFormatter()
            formatter.locale = Locale(identifier: "en_US_POSIX")
            formatter.dateFormat = "yyyy-MM-dd"
            let records = try rows.map { row -> AnalyticsRow in
                guard row.count == 4, let date = formatter.date(from: row[0]), formatter.string(from: date) == row[0],
                      !row[1].isEmpty, let impressions = Int(row[2]), impressions >= 0,
                      let url = URL(string: row[3]), url.scheme == "https", url.host != nil else {
                    throw UserIssue("Use YYYY-MM-DD, title, impressions and HTTPS link separated by tabs.")
                }
                return AnalyticsRow(id: UUID().uuidString, date: row[0], title: row[1],
                                    impressions: impressions, link: url.absoluteString)
            }
            tools.configureAnalytics(rows: records)
        }
        return "Loaded \(rows.count) local rows for this task."
    }
}
