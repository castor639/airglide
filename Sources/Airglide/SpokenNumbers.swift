import Foundation

/// Numbers the way a speech recognizer writes them: as digits, such as "84", "2.5" or "1,000", or as words, such as
/// "eighty four", "twenty-three" or "one hundred and five".
enum SpokenNumbers {
    private static let units = ["zero": 0, "one": 1, "two": 2, "three": 3, "four": 4, "five": 5, "six": 6, "seven": 7,
                                "eight": 8, "nine": 9]
    private static let teens = ["ten": 10, "eleven": 11, "twelve": 12, "thirteen": 13, "fourteen": 14, "fifteen": 15,
                                "sixteen": 16, "seventeen": 17, "eighteen": 18, "nineteen": 19]
    private static let tens = ["twenty": 20, "thirty": 30, "forty": 40, "fifty": 50, "sixty": 60, "seventy": 70,
                               "eighty": 80, "ninety": 90]

    /// The words of a request as compared: lower case, words joined by a hyphen apart, and a comma its own word unless it
    /// groups the digits of one number, as in "1,000". A period, colon or question mark that ends a word goes.
    static func tokens(_ text: String) -> [String] {
        let spaced = text.lowercased()
            .replacingOccurrences(of: "’", with: "'")
            .replacingOccurrences(of: #"(?<=[a-z])-(?=[a-z])"#, with: " ", options: .regularExpression)
            .replacingOccurrences(of: #"(?<=\d),(?=\d{3}(?!\d))"#, with: "", options: .regularExpression)
            .replacingOccurrences(of: ",", with: " , ")
        return spaced.split(whereSeparator: \.isWhitespace).compactMap { raw in
            var word = String(raw)
            while let last = word.last, ".?!:;".contains(last), word.count > 1 { word.removeLast() }
            if word.count > 1, let first = word.first, "\"“(".contains(first) { word.removeFirst() }
            if word.count > 1, let last = word.last, "\"”)".contains(last) { word.removeLast() }
            return word.isEmpty ? nil : word
        }
    }

    /// True for a word that can be part of a number: digits, a number word, or "hundred" and "thousand".
    static func isNumberWord(_ word: String) -> Bool {
        numeral(word) != nil || units[word] != nil || teens[word] != nil || tens[word] != nil
            || word == "hundred" || word == "thousand"
    }

    /// A number written in digits, such as "84" or "2.5".
    static func numeral(_ word: String) -> Decimal? {
        guard word.wholeMatch(of: #/[0-9]{1,13}(?:\.[0-9]{1,6})?/#) != nil else { return nil }
        return Decimal(string: word, locale: Locale(identifier: "en_US_POSIX"))
    }

    private enum Last { case none, ones, teen, tens, hundred, thousand }

    /// The numbers the words say, in order, or nil when a word is no number and no separator. Words that make one
    /// number are read as one: "twenty three" is 23 and "one hundred and five" is 105. Others are read one by one,
    /// so "four eight" is 4 and 8. A comma, or an "and" that no hundred or thousand comes before, separates numbers.
    static func numbers(_ words: [String]) -> [Decimal]? {
        var found: [Decimal] = []
        var total = 0
        var group = 0
        var last = Last.none
        func flush() {
            if last != .none { found.append(Decimal(total + group)) }
            total = 0
            group = 0
            last = .none
        }
        func start(_ value: Int, _ kind: Last) {
            flush()
            group = value
            last = kind
        }
        var index = 0
        while index < words.count {
            let word = words[index]
            index += 1
            if word == "," || word == "then" {
                flush()
            } else if word == "and" {
                if last != .hundred && last != .thousand { flush() }
            } else if word == "a", index < words.count, ["hundred", "thousand"].contains(words[index]), last == .none {
                group = 1
                last = .ones
            } else if let value = numeral(word) {
                flush()
                found.append(value)
            } else if let value = units[word] {
                switch last {
                case .tens, .hundred: group += value; last = .ones
                case .thousand: group = value; last = .ones
                default: start(value, .ones)
                }
            } else if let value = teens[word] {
                switch last {
                case .hundred: group += value; last = .teen
                case .thousand: group = value; last = .teen
                default: start(value, .teen)
                }
            } else if let value = tens[word] {
                switch last {
                case .hundred: group += value; last = .tens
                case .thousand: group = value; last = .tens
                default: start(value, .tens)
                }
            } else if word == "hundred" {
                guard [.ones, .teen].contains(last), group < 100 else { return nil }
                group *= 100
                last = .hundred
            } else if word == "thousand" {
                guard [.ones, .teen, .tens, .hundred].contains(last), total == 0 else { return nil }
                total = group * 1000
                group = 0
                last = .thousand
            } else {
                return nil
            }
        }
        flush()
        return found
    }

    /// The number as said back, such as "3024" or "2.5", with no grouping marks.
    static func text(_ value: Decimal) -> String {
        "\(value)"
    }

    /// The words without a polite or filler start, such as "um,", "please" or "can you", and without the closers
    /// they end on, such as "please" or "thanks". The words are lower case.
    static func core(_ text: String) -> [String] {
        var words = tokens(CommandPhrase.droppingClosers(text))
        let leads: [[String]] = [["um"], ["uh"], ["hmm"], ["so"], ["ok"], ["okay"], ["hey", "airglide"], ["airglide"],
                                 ["please"], ["can", "you"], ["could", "you"], ["would", "you"], [","]]
        var changed = true
        while changed {
            changed = false
            for lead in leads where words.count > lead.count && Array(words.prefix(lead.count)) == lead {
                words.removeFirst(lead.count)
                changed = true
            }
        }
        return words
    }
}

/// A request that is a sum and nothing else, in spoken or written words: "what is 84 times 36", "what's 12 plus 30",
/// "84 x 36", "two plus two", "10 divided by 4" or "15 percent of 80". It is answered here, exactly, in a short
/// sentence that reads well aloud. Words that are not purely a sum are no sum, so they go on as before.
enum SpokenSum {
    private enum Operation: Hashable {
        case add, subtract, multiply, divide

        var spoken: String {
            switch self {
            case .add: return "plus"
            case .subtract: return "minus"
            case .multiply: return "times"
            case .divide: return "divided by"
            }
        }
    }

    private static let operations: [([String], Operation)] = [
        (["multiplied", "by"], .multiply), (["divided", "by"], .divide),
        (["plus"], .add), (["+"], .add), (["minus"], .subtract), (["-"], .subtract), (["−"], .subtract),
        (["times"], .multiply), (["x"], .multiply), (["×"], .multiply), (["*"], .multiply),
        (["over"], .divide), (["/"], .divide), (["÷"], .divide)
    ]

    private static let questions: [[String]] = [
        ["tell", "me"], ["what", "is"], ["what's"], ["whats"], ["how", "much", "is"], ["calculate"], ["compute"],
        ["work", "out"]
    ]

    /// The answer, such as "84 times 36 is 3024", or nil when the words are not a sum alone.
    static func answer(_ request: String) -> String? {
        let spaced = request.replacingOccurrences(of: #"(?<=\d)\s*([x×*/÷+−-])\s*(?=\d)"#, with: " $1 ",
                                                  options: .regularExpression)
            .replacingOccurrences(of: #"(?<=\d)%"#, with: " percent", options: .regularExpression)
        var words = SpokenNumbers.core(spaced)
        while let question = questions.first(where: { words.count > $0.count && Array(words.prefix($0.count)) == $0 }) {
            words.removeFirst(question.count)
        }
        guard !words.isEmpty, words.count <= 30, words.last != "and" else { return nil }
        // "15 percent of 80": "of" in any other place makes no sum.
        if let of = words.firstIndex(of: "of") {
            let marker = Array(words[..<of].suffix(2))
            let rateEnd: Int? = marker.last == "percent" ? of - 1 : marker == ["per", "cent"] ? of - 2 : nil
            guard let rateEnd, let rate = one(Array(words[..<rateEnd])),
                  let base = one(Array(words[(of + 1)...])) else { return nil }
            return "\(SpokenNumbers.text(rate)) percent of \(SpokenNumbers.text(base)) is \(said(rate * base / 100))"
        }
        var operands: [Decimal] = []
        var operators: [Operation] = []
        var part: [String] = []
        var index = 0
        while index < words.count {
            if let entry = operations.first(where: { entry in
                index + entry.0.count <= words.count && Array(words[index..<(index + entry.0.count)]) == entry.0
            }) {
                guard let value = one(part) else { return nil }
                operands.append(value)
                operators.append(entry.1)
                part = []
                index += entry.0.count
            } else {
                part.append(words[index])
                index += 1
            }
        }
        guard !operators.isEmpty, operators.count <= 8, let final = one(part) else { return nil }
        operands.append(final)
        return spoken(operands, operators)
    }

    /// The sum and its result as said, as "2 plus 2 is 4".
    private static func spoken(_ operands: [Decimal], _ operators: [Operation]) -> String {
        guard let result = evaluate(operands, operators) else {
            return "Dividing by zero has no answer."
        }
        var sentence = SpokenNumbers.text(operands[0])
        for (operation, value) in zip(operators, operands.dropFirst()) {
            sentence += " \(operation.spoken) \(SpokenNumbers.text(value))"
        }
        return sentence + " is " + said(result)
    }

    /// A sum said as a command, such as "add 2 and 2": what is said back, and what Calculator is given when it is in
    /// front. The expression is nil when Calculator cannot take it: a decimal, a division by zero or a long sum.
    struct Calculation: Equatable {
        let expression: String?
        let answer: String
    }

    /// "Add 2 and 2", "add 2 to 2", "add 2 plus 2", "add 12, 7 and 30", "subtract 3 from 10", "multiply 6 by 7",
    /// "multiply 6 and 7" or "divide 10 by 2", with numbers only, in digits or words. Nil for anything else, such as
    /// "add milk and eggs to my list" or "add 2 and 2 to the chart".
    static func command(_ request: String) -> Calculation? {
        let words = SpokenNumbers.core(request)
        guard words.count >= 3, words.count <= 30, let verb = words.first else { return nil }
        let rest = Array(words.dropFirst())
        /// The words on each side of a word said once.
        func sides(_ word: String) -> (Decimal, Decimal)? {
            guard let index = rest.firstIndex(of: word), rest.lastIndex(of: word) == index,
                  let left = one(Array(rest[..<index])), let right = one(Array(rest[(index + 1)...])) else { return nil }
            return (left, right)
        }
        /// Two or more numbers said as a list, as "12, 7 and 30".
        func list() -> [Decimal]? {
            guard let numbers = SpokenNumbers.numbers(rest), (2...9).contains(numbers.count),
                  numbers.allSatisfy({ $0 <= 1_000_000_000_000 }) else { return nil }
            return numbers
        }
        let operands: [Decimal]
        let operation: Operation
        switch verb {
        case "add":
            operation = .add
            if rest.contains("to") {
                guard let pair = sides("to") else { return nil }
                operands = [pair.0, pair.1]
            } else if rest.contains("plus") {
                guard let pair = sides("plus") else { return nil }
                operands = [pair.0, pair.1]
            } else {
                guard let numbers = list() else { return nil }
                operands = numbers
            }
        case "subtract":
            guard let pair = sides("from") else { return nil }
            operation = .subtract
            operands = [pair.1, pair.0]
        case "multiply":
            operation = .multiply
            if let pair = sides("by") ?? sides("times") {
                operands = [pair.0, pair.1]
            } else {
                guard !rest.contains("by"), !rest.contains("times"), let numbers = list() else { return nil }
                operands = numbers
            }
        case "divide":
            guard let pair = sides("by") else { return nil }
            operation = .divide
            operands = [pair.0, pair.1]
        default:
            return nil
        }
        let operators = Array(repeating: operation, count: operands.count - 1)
        let signs: [Operation: String] = [.add: "+", .subtract: "-", .multiply: "*", .divide: "/"]
        let whole = operands.allSatisfy { value in
            var source = value
            var rounded = Decimal()
            NSDecimalRound(&rounded, &source, 0, .plain)
            return rounded == value
        }
        let expression = operands.map(SpokenNumbers.text).joined(separator: signs[operation] ?? "+")
        let enterable = whole && evaluate(operands, operators) != nil && (try? MacTools.expression(expression)) != nil
        return Calculation(expression: enterable ? expression : nil, answer: spoken(operands, operators))
    }

    /// The one number the words say, or nil when they say none or several.
    private static func one(_ words: [String]) -> Decimal? {
        guard !words.isEmpty, let numbers = SpokenNumbers.numbers(words), numbers.count == 1,
              let value = numbers.first, value <= 1_000_000_000_000 else { return nil }
        return value
    }

    /// The sum with times and divided by first, as on a calculator. Nil when it divides by zero.
    private static func evaluate(_ operands: [Decimal], _ operators: [Operation]) -> Decimal? {
        var total = Decimal.zero
        var term = operands[0]
        for (operation, value) in zip(operators, operands.dropFirst()) {
            switch operation {
            case .multiply: term *= value
            case .divide:
                guard value != 0 else { return nil }
                term /= value
            case .add:
                total += term
                term = value
            case .subtract:
                total += term
                term = -value
            }
        }
        return total + term
    }

    /// The result as said: exact up to six decimal places, else "about" and four places.
    private static func said(_ value: Decimal) -> String {
        var source = value
        var exact = Decimal()
        NSDecimalRound(&exact, &source, 6, .plain)
        if exact == value { return SpokenNumbers.text(value) }
        var rounded = Decimal()
        NSDecimalRound(&rounded, &source, 4, .plain)
        return "about " + SpokenNumbers.text(rounded)
    }
}

/// A chart of spoken numbers: "make a bar chart of 4, 8, 15, 16 and 23", "draw a pie chart of 30 and 70", or with a
/// label before each number, "make a bar chart of Monday 40 Tuesday 90". Without labels the bars are numbered 1 to n.
enum SpokenChart {
    /// The chart command, or nil when the words are not two to eight numbers, each with or without a label.
    static func command(_ request: String) -> MacCommand? {
        let words = SpokenNumbers.core(request)
        guard words.count >= 6, words.count <= 60,
              ["make", "draw", "create", "plot", "show", "give"].contains(words[0]) else { return nil }
        var index = 1
        if index < words.count, words[index] == "me" { index += 1 }
        guard index < words.count, ["a", "an"].contains(words[index]) else { return nil }
        index += 1
        var kind = MacCommand.Kind.bar
        if index < words.count {
            switch words[index] {
            case "bar": index += 1
            case "pie", "pi": kind = .pie; index += 1
            case "donut", "doughnut": kind = .donut; index += 1
            default: break
            }
        }
        guard index + 1 < words.count, ["chart", "graph"].contains(words[index]),
              ["of", "for", "with", "showing"].contains(words[index + 1]) else { return nil }
        let body = Array(words[(index + 2)...])
        // Runs of number words and runs of other words, in order. Separators belong to the numbers.
        var runs: [(numbers: Bool, words: [String])] = []
        for word in body {
            let number = SpokenNumbers.isNumberWord(word) || [",", "and", "a"].contains(word)
            if let lastRun = runs.last, lastRun.numbers == number {
                runs[runs.count - 1].words.append(word)
            } else {
                runs.append((number, [word]))
            }
        }
        var labels: [String] = []
        var values: [Decimal] = []
        if runs.count == 1, runs[0].numbers {
            guard let numbers = SpokenNumbers.numbers(runs[0].words) else { return nil }
            values = numbers
            labels = values.indices.map { String($0 + 1) }
        } else {
            guard runs.count % 2 == 0 else { return nil }
            for pair in stride(from: 0, to: runs.count, by: 2) {
                let label = runs[pair].words
                guard !runs[pair].numbers, runs[pair + 1].numbers, label.count <= 3,
                      label.allSatisfy({ word in word.allSatisfy { $0.isLetter || $0 == "'" } }),
                      let numbers = SpokenNumbers.numbers(runs[pair + 1].words), numbers.count == 1 else { return nil }
                labels.append(label.map { String($0.prefix(1)).uppercased() + String($0.dropFirst()) }.joined(separator: " "))
                values.append(numbers[0])
            }
        }
        guard (2...8).contains(values.count), values.allSatisfy({ $0 >= 0 && $0 <= 1_000_000_000_000 }),
              values.contains(where: { $0 > 0 }) else { return nil }
        let named = runs.count == 1 ? values.map(SpokenNumbers.text) : labels
        let title = named.dropLast().joined(separator: ", ") + " and " + (named.last ?? "")
        return MacCommand(action: kind, title: title, labels: labels,
                          values: values.map { NSDecimalNumber(decimal: $0).doubleValue })
    }
}

/// Keys to press in Calculator, as "press 7, 8, 9", "press seven eight nine" or "enter 2 plus 2 equals" say them.
enum CalculatorKeys {
    private static let signs: [([String], Character)] = [
        (["multiplied", "by"], "*"), (["divided", "by"], "/"), (["plus"], "+"), (["+"], "+"), (["minus"], "-"),
        (["-"], "-"), (["times"], "*"), (["x"], "*"), (["×"], "*"), (["*"], "*"), (["/"], "/"), (["÷"], "/"),
        (["equals"], "="), (["equal"], "="), (["="], "=")
    ]

    /// The keys a "press", "enter", "hit", "tap" or "type" request names, in Calculator's own signs, such as "789" or
    /// "2+2=". Nil unless every word after the verb is a whole number, a sign or a separator, and a digit is among them.
    static func request(_ words: String) -> String? {
        let core = SpokenNumbers.core(words)
        guard core.count >= 2, ["press", "enter", "hit", "tap", "type"].contains(core[0]),
              let keys = keys(Array(core.dropFirst())), let last = keys.last else { return nil }
        // Keys that end on a sign are half a sum: "press 12 times" waits for the rest.
        return "+-*/".contains(last) ? nil : keys
    }

    /// The keys typed text names, as "7 8 9" or "2+2=".
    static func typed(_ text: String) -> String? {
        keys(SpokenNumbers.core(spacedSigns(text)))
    }

    private static func spacedSigns(_ text: String) -> String {
        text.replacingOccurrences(of: #"([x×*/÷+=−-])(?=\d|$|\s)|(?<=\d)([x×*/÷+=−-])"#, with: " $1$2 ",
                                  options: .regularExpression)
    }

    private static func keys(_ given: [String]) -> String? {
        var words = given
        if words.first == "the" { words.removeFirst() }
        var keys = ""
        var part: [String] = []
        func digits() -> Bool {
            guard !part.isEmpty else { return true }
            guard let numbers = SpokenNumbers.numbers(part) else { return false }
            for number in numbers {
                guard number >= 0, number < 1_000_000_000, isWhole(number) else { return false }
                keys += SpokenNumbers.text(number)
            }
            part = []
            return true
        }
        var index = 0
        while index < words.count {
            if let entry = signs.first(where: { entry in
                index + entry.0.count <= words.count && Array(words[index..<(index + entry.0.count)]) == entry.0
            }) {
                guard digits() else { return nil }
                keys.append(entry.1)
                index += entry.0.count
            } else {
                part.append(words[index])
                index += 1
            }
        }
        // Keys start with a digit, so a sign alone or words such as "x = 1" press nothing.
        guard digits(), keys.count <= 32, keys.first?.isNumber == true else { return nil }
        return keys
    }

    private static func isWhole(_ value: Decimal) -> Bool {
        var source = value
        var whole = Decimal()
        NSDecimalRound(&whole, &source, 0, .plain)
        return whole == value
    }
}
