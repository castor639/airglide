import AppKit

/// An insertion is bound to the exact editable selection visible before review.
/// Never fall back to sending keystrokes when the selection is unavailable.
struct FocusedEdit {
    let text: String

    init?(_ prompt: String) {
        // A speech recognizer writes a comma where a typed lead-in has the colon, or nothing at all. Without either,
        // "the following" is still the lead-in, unless the word after it is one it describes, as in
        // "type the following day works".
        let described = "day|days|week|weeks|month|months|year|years|morning|afternoon|evening|night|weekend|time|page|pages|"
            + "line|lines|step|steps|item|items"
        let pattern = #"(?i)^(?:(?:please|can you|could you) )?type (?:the following(?:: |\s*,\s*(?=\S)|\s+(?!(?:"#
            + described + #")\b)(?=\S)))?"#
        guard let prefix = prompt.range(of: pattern, options: .regularExpression) else { return nil }
        // Only a "please" set off by a comma closes the request. Other closers can be part of the text, as in "type thanks".
        let value = CommandPhrase.droppingClosers(String(prompt[prefix.upperBound...]),
                                                  keeping: ["thanks", "thank you", "now", "for me"], afterComma: true)
        guard !value.isEmpty else { return nil }
        if value.count >= 2, (value.first == "“" && value.last == "”" || value.first == "\"" && value.last == "\"") {
            text = String(value.dropFirst().dropLast())
        } else {
            text = value
        }
    }

    struct Selection {
        let field: AXUIElement
        let value: String
        let range: NSRange

        private static func read(_ field: AXUIElement, _ attribute: String) -> CFTypeRef? {
            var result: CFTypeRef?
            guard AXUIElementCopyAttributeValue(field, attribute as CFString, &result) == .success else { return nil }
            return result
        }

        init(pid: pid_t) throws {
            guard AXIsProcessTrusted() else { throw UserIssue("Enable Accessibility in Airglide → Permissions.") }
            let app = AXUIElementCreateApplication(pid)
            AXUIElementSetMessagingTimeout(app, 0.25)
            let issue = UserIssue("Place the caret in an editable document or text field, then try again.")
            guard let item = Self.read(app, kAXFocusedUIElementAttribute),
                  CFGetTypeID(item) == AXUIElementGetTypeID() else { throw issue }
            let field = item as! AXUIElement
            var writable = DarwinBoolean(false)
            var selection = CFRange()
            guard let role = Self.read(field, kAXRoleAttribute) as? String,
                  [kAXTextAreaRole, kAXTextFieldRole].contains(role),
                  Self.read(field, kAXSubroleAttribute) as? String != kAXSecureTextFieldSubrole,
                  AXUIElementIsAttributeSettable(field, kAXSelectedTextAttribute as CFString, &writable) == .success,
                  writable.boolValue, let range = Self.read(field, kAXSelectedTextRangeAttribute),
                  CFGetTypeID(range) == AXValueGetTypeID(),
                  AXValueGetValue(range as! AXValue, .cfRange, &selection),
                  let value = Self.read(field, kAXValueAttribute) as? String,
                  selection.location >= 0, selection.length >= 0,
                  selection.location <= value.utf16.count,
                  selection.length <= value.utf16.count - selection.location else { throw issue }
            self.field = field
            self.value = value
            self.range = NSRange(location: selection.location, length: selection.length)
        }

        @MainActor
        func verify(pid: pid_t) throws {
            let current = try Selection(pid: pid)
            guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                  CFEqual(field, current.field), range == current.range,
                  value.utf16.elementsEqual(current.value.utf16) else {
                throw UserIssue("The selection changed. Check the document and try again.")
            }
        }

        @MainActor
        func insert(_ text: String, pid: pid_t) async throws {
            try verify(pid: pid)
            let expected = (value as NSString).replacingCharacters(in: range, with: text)
            try Task.checkCancellation()
            let uncertain = UserIssue("Couldn’t verify the edit. Check the document before retrying.")
            guard AXUIElementSetAttributeValue(field, kAXSelectedTextAttribute as CFString, text as CFString) == .success
            else { throw uncertain }
            for _ in 0..<10 {
                try Task.checkCancellation()
                if Self.read(field, kAXValueAttribute) as? String == expected { return }
                try await Task.sleep(for: .milliseconds(50))
            }
            throw uncertain
        }
    }
}
