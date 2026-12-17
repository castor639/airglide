import Foundation

/// An e-mail address the way it is typed or spoken.
enum EmailAddress {
    /// The one address the words hold, or nil when they hold none. Speech recognizers write a spoken address as
    /// "alex at example dot com", "alex at example.com" or "Alex@example.com.", so "at" and "dot" between words
    /// count as "@" and ".", and the mark that ends the sentence is no part of the address. The domain is
    /// lower-cased always. A spoken part before the "@" is lower-cased too, because its capitals come from the
    /// recognizer's sentence and name casing; a typed one keeps its case.
    static func parse(_ words: String, spoken: Bool) -> String? {
        var text = words.trimmingCharacters(in: .whitespacesAndNewlines)
            .replacingOccurrences(of: #"^(?i:mailto:)"#, with: "", options: .regularExpression)
            .trimmingCharacters(in: CharacterSet(charactersIn: "<>\"'“”‘’").union(.whitespacesAndNewlines))
            .replacingOccurrences(of: #"[.,;:!?]+$"#, with: "", options: .regularExpression)
        for (word, mark) in [("at", "@"), ("dot", "."), ("underscore", "_"), ("dash", "-"), ("hyphen", "-")] {
            text = text.replacingOccurrences(of: #"(?i)\s+"# + word + #"\s+"#, with: mark, options: .regularExpression)
        }
        text = text.replacingOccurrences(of: #"\s*([@._+-])\s*"#, with: "$1", options: .regularExpression)
        guard text.rangeOfCharacter(from: .whitespacesAndNewlines) == nil,
              text.filter({ $0 == "@" }).count == 1, SelectionImport.isEmail(text),
              let at = text.firstIndex(of: "@") else { return nil }
        let local = String(text[..<at])
        let domain = String(text[text.index(after: at)...])
        return (spoken ? local.lowercased() : local) + "@" + domain.lowercased()
    }

    /// An address a recognizer wrote without its "@", as "alex example.com": one name, then a domain, and nothing
    /// else. Anything less plain is no address, so nothing is guessed.
    static func withoutAt(_ words: String) -> String? {
        let parts = plain(words).split(whereSeparator: \.isWhitespace).map(String.init)
        guard parts.count == 2, parts[0].wholeMatch(of: #/[A-Za-z][A-Za-z0-9._-]{0,63}/#) != nil,
              isDomain(parts[1]) else { return nil }
        let address = parts[0].lowercased() + "@" + parts[1].lowercased()
        return SelectionImport.isEmail(address) ? address : nil
    }

    /// True when the words end in a domain but hold no "@" and no plain name before it, as "Alexanexample.com" for
    /// "alex at example.com": an address heard wrong, to ask about rather than guess.
    static func looksMisheard(_ words: String) -> Bool {
        let text = plain(words)
        guard !text.contains("@"), let last = text.split(whereSeparator: \.isWhitespace).last else { return false }
        return isDomain(String(last))
    }

    private static func plain(_ words: String) -> String {
        words.trimmingCharacters(in: .whitespacesAndNewlines)
            .replacingOccurrences(of: #"[.,;:!?]+$"#, with: "", options: .regularExpression)
    }

    private static func isDomain(_ word: String) -> Bool {
        word.lowercased().wholeMatch(of: #/[a-z0-9-]+(?:\.[a-z0-9-]+)*\.[a-z]{2,}/#) != nil
    }

    /// The value with the domain of its address lower-cased. A value that is no address, such as a name, stays as it is.
    static func lowercasingDomain(_ value: String) -> String {
        guard SelectionImport.isEmail(value), let at = value.lastIndex(of: "@") else { return value }
        return String(value[..<at]) + "@" + value[value.index(after: at)...].lowercased()
    }
}
