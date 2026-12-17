import Foundation

/// A model chosen with launch options for this run only, the way `--local` chooses Mac tools.
/// Its key is read once from a key file and stays in memory: it is never written to the Keychain,
/// to defaults or to any file, never printed and never encoded. Choosing another model drops it.
struct LaunchModel {
    let settings: Settings
    /// The reasoning effort from `--effort`, or nil for the model's default. It is never saved with a profile.
    let effort: String?
    private let key: String

    init(settings: Settings, key: String, effort: String? = nil) {
        self.settings = settings
        self.key = key
        self.effort = effort
    }

    /// The key for requests made with the launch model's settings, empty without a key file,
    /// and nil for any other model. Like a saved key it belongs to the provider and endpoint,
    /// so a request that turns actions off for one step still uses it.
    func key(for config: Settings) -> String? {
        guard let account = try? settings.account(), (try? config.account()) == account else { return nil }
        return key
    }

    /// The reasoning effort for requests made with the launch model's settings, and nil for any other model.
    func effort(for config: Settings) -> String? {
        key(for: config) == nil ? nil : effort
    }
}

/// Descriptions name the model and leave the key out.
extension LaunchModel: CustomStringConvertible, CustomDebugStringConvertible, CustomReflectable {
    private var keyLabel: String { key.isEmpty ? "none" : "redacted" }

    var description: String {
        "LaunchModel(provider: \(settings.provider.rawValue), model: \(settings.model), key: \(keyLabel))"
    }

    var debugDescription: String { description }

    var customMirror: Mirror {
        Mirror(self, children: ["settings": settings, "key": keyLabel], displayStyle: .struct)
    }
}

/// A client holds the key for its requests, so its descriptions leave the key out too.
extension Client: CustomStringConvertible, CustomDebugStringConvertible, CustomReflectable {
    var description: String {
        "Client(provider: \(settings.provider.rawValue), model: \(settings.model), key: redacted)"
    }

    var debugDescription: String { description }

    var customMirror: Mirror {
        Mirror(self, children: ["settings": settings, "key": "redacted"], displayStyle: .struct)
    }
}

/// What the launch options ask for.
enum LaunchChoice {
    /// No option asks for a launch model.
    case notRequested
    /// A launch model, and a warning to print when other users can read the key file.
    case chosen(LaunchModel, warning: String?)
    /// The options cannot be used. The message never holds any part of the key file.
    case rejected(String)

    var model: LaunchModel? {
        if case .chosen(let model, _) = self { return model }
        return nil
    }

    var warning: String? {
        if case .chosen(_, let warning) = self { return warning }
        return nil
    }

    var issue: String? {
        if case .rejected(let message) = self { return message }
        return nil
    }
}

extension LaunchModel {
    /// The names `--provider` accepts, one per provider a model can use. A provider without
    /// a name of its own takes the last word of its label in Manage Models, such as messages.
    static let providers: [(name: String, provider: Provider)] = Provider.allCases.compactMap { provider in
        switch provider {
        case .demo: return nil
        case .chat: return ("openai", provider)
        case .tools: return ("tools", provider)
        case .gemini: return ("gemini", provider)
        case .custom: return ("custom", provider)
        default: return (provider.rawValue.split(separator: " ").last.map { $0.lowercased() } ?? "", provider)
        }
    }
    /// Other names people type for a provider.
    static let otherNames = ["anthropic": "messages"]
    /// API keys are far shorter. A larger file is not a key file.
    static let keyFileLimit = 4096
    static let valueOptions = ["--provider", "--model", "--endpoint", "--key-file", "--effort"]
    /// The levels `--effort` takes for each provider name. Other providers take no effort.
    static let effortLevels: [String: [String]] = [
        "openai": ["none", "low", "medium", "high", "xhigh", "max"],
        "messages": ["low", "medium", "high", "xhigh", "max"]
    ]
    static let switchOptions = ["--screen", "--actions"]

    /// Reads the launch model options. A key is taken only from a file named by `--key-file`:
    /// a key given as a command-line value or in an environment variable can be read by other
    /// processes on the Mac, for example with `ps`, so neither is ever accepted.
    static func parse(_ arguments: [String], home: String = NSHomeDirectory()) -> LaunchChoice {
        do {
            return try choose(Array(arguments.dropFirst()), home: home)
        } catch {
            return .rejected(error.localizedDescription)
        }
    }

    private static func choose(_ options: [String], home: String) throws -> LaunchChoice {
        for option in valueOptions where options.contains(where: { $0.hasPrefix(option + "=") }) {
            throw UserIssue("Put a space between \(option) and its value.")
        }
        for option in valueOptions + switchOptions where options.filter({ $0 == option }).count > 1 {
            throw UserIssue("Use \(option) only once.")
        }
        // Values are never repeated in messages, so a key typed by mistake never reaches the screen.
        func value(_ option: String) throws -> String? {
            guard let index = options.firstIndex(of: option) else { return nil }
            let next = index + 1
            guard next < options.count, !options[next].hasPrefix("--"),
                  !options[next].trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
                throw UserIssue("Add a value after \(option).")
            }
            return options[next].trimmingCharacters(in: .whitespacesAndNewlines)
        }
        guard let name = try value("--provider") else {
            if let option = (valueOptions + switchOptions).first(where: { options.contains($0) }) {
                throw UserIssue("Add --provider to use \(option).")
            }
            return .notRequested
        }
        if options.contains("--local") { throw UserIssue("Use either --local or --provider, not both.") }
        let wanted = otherNames[name.lowercased()] ?? name.lowercased()
        guard let provider = providers.first(where: { $0.name == wanted })?.provider else {
            let names = providers.map { $0.name }
            throw UserIssue("Unknown provider. Use \(names.dropLast().joined(separator: ", ")) or \(names.last ?? "").")
        }
        let model = try value("--model") ?? ""
        if model.isEmpty && provider != .custom { throw UserIssue("Add --model with the model ID.") }
        let endpoint = try value("--endpoint") ?? provider.endpoint
        var settings = Settings(provider: provider, endpoint: endpoint, model: model, keyScope: UUID())
        // The same check as saving a model in Manage Models, without any key.
        _ = try Client(settings, key: "").request(prompt: "Test", jpeg: Data())
        let screen = options.contains("--screen")
        let actions = options.contains("--actions")
        if provider == .tools && (screen || actions) { throw UserIssue("Mac tools do not use --screen or --actions.") }
        // Without the switches the model is text only, as a new model is in Manage Models.
        // With --actions alone it acts through the controls an app names, without a picture of the screen.
        settings.screenContext = screen
        settings.allowActions = actions
        let effort = try value("--effort")?.lowercased()
        if let effort {
            guard let levels = effortLevels[wanted] else {
                throw UserIssue("Only the openai and messages providers take --effort.")
            }
            guard levels.contains(effort) else {
                throw UserIssue("Use \(levels.dropLast().joined(separator: ", ")) or \(levels.last ?? "") after --effort.")
            }
        }
        guard let path = try value("--key-file") else {
            return .chosen(LaunchModel(settings: settings, key: "", effort: effort), warning: nil)
        }
        let file = expand(path, home: home)
        let key = try readKey(at: file)
        let warning = readableByOthers(file)
            ? "The key file can be read by other users. Restrict it to your account with chmod 600." : nil
        return .chosen(LaunchModel(settings: settings, key: key, effort: effort), warning: warning)
    }

    /// A leading `~` stands for the home folder.
    static func expand(_ path: String, home: String) -> String {
        if path == "~" { return home }
        if path.hasPrefix("~/") { return home + String(path.dropFirst()) }
        return path
    }

    /// Reads a key file that holds only the key, on one line. Surrounding spaces and line breaks are dropped.
    static func readKey(at path: String) throws -> String {
        var directory: ObjCBool = false
        guard FileManager.default.fileExists(atPath: path, isDirectory: &directory) else {
            throw UserIssue("The key file was not found.")
        }
        guard !directory.boolValue, let handle = FileHandle(forReadingAtPath: path) else {
            throw UserIssue("The key file could not be read.")
        }
        defer { try? handle.close() }
        let data: Data
        do {
            data = try handle.read(upToCount: keyFileLimit + 1) ?? Data()
        } catch {
            throw UserIssue("The key file could not be read.")
        }
        guard data.count <= keyFileLimit else {
            throw UserIssue("The key file is larger than 4 KB. Put only the API key in it.")
        }
        let unusable = UserIssue("The key file must hold only the API key, on one line without spaces.")
        guard let text = String(data: data, encoding: .utf8) else { throw unusable }
        let key = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !key.isEmpty else { throw UserIssue("The key file is empty.") }
        let unexpected = CharacterSet.whitespacesAndNewlines.union(.controlCharacters)
        guard !key.unicodeScalars.contains(where: { unexpected.contains($0) }) else { throw unusable }
        return key
    }

    /// Whether the group or other users may read the file, from its POSIX permissions.
    static func readableByOthers(_ path: String) -> Bool {
        let resolved = URL(fileURLWithPath: path).resolvingSymlinksInPath().path
        guard let attributes = try? FileManager.default.attributesOfItem(atPath: resolved),
              attributes[.type] as? FileAttributeType == .typeRegular,
              let mode = attributes[.posixPermissions] as? NSNumber else { return false }
        return mode.intValue & 0o044 != 0
    }
}

extension Session {
    /// Starts on the model the launch options ask for. Rejected options print their message,
    /// leave no launch model, not even `--local`, and return the message for the status line.
    func applyLaunchOptions(_ arguments: [String] = CommandLine.arguments) -> String? {
        let choice = LaunchModel.parse(arguments)
        if let model = choice.model {
            useLaunchModel(model)
        } else if choice.issue != nil {
            launchSettings = nil
        }
        if let line = choice.warning ?? choice.issue {
            FileHandle.standardError.write(Data(("Airglide: " + line + "\n").utf8))
        }
        return choice.issue
    }
}
