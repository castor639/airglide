import Foundation

/// `--request-report`: one line on standard error for each step a request takes through the session, so a run on a
/// real Mac shows where a request stopped: the request coming in, each return before a task, the task beginning and
/// how it ended, changes to what waits, and an assistant closing. Without the option it does nothing. Request words
/// are cut to 40 characters, and nothing else the person typed or said is written.
enum RequestReport {
    static let enabled = CommandLine.arguments.contains("--request-report")
    private static let start = ContinuousClock.now

    static func line(_ event: @autoclosure () -> String) {
        guard enabled else { return }
        let elapsed = ContinuousClock.now - start
        let seconds = Double(elapsed.components.seconds) + Double(elapsed.components.attoseconds) / 1e18
        FileHandle.standardError.write(Data("request report: \(String(format: "%.3f", seconds)) \(event())\n".utf8))
    }

    /// The first 40 characters of a request, quoted.
    static func words(_ text: String) -> String {
        "“" + String(text.prefix(40)) + "”"
    }

    /// The functions that led here, for a stop or a close whose cause is not known where it happens.
    static func callers() -> String {
        Thread.callStackSymbols.dropFirst(2).prefix(4)
            .map { $0.split(separator: " ", omittingEmptySubsequences: true).dropFirst(3).first.map(String.init) ?? "?" }
            .joined(separator: " < ")
    }
}
