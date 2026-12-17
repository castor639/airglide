import Foundation

/// A count and the thing it counts, in the right number: "1 topic", "3 topics".
enum CountPhrase {
    static func of(_ count: Int, _ singular: String, plural: String? = nil) -> String {
        "\(count) " + (count == 1 ? singular : plural ?? singular + "s")
    }
}
