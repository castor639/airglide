import Foundation
@testable import Airglide

/// The kinds of planned step this version of the session adds, read for the first-try benchmark.
extension BenchRecorder {
    static func laterEffect(of step: PlannedStep, front: String?) -> BenchEffect {
        switch step {
        case .shortcut(let request, let asking):
            return shortcutEffect(request, asking: asking, front: front)
        case .calculatorKeys(let keys):
            var effect = BenchEffect("press \(keys) in Calculator")
            effect.input = .init(kind: "type", value: keys, app: "Calculator")
            effect.windowText = BenchText.shown(typing: keys)
            effect.review = true
            return effect
        case .calculation(let expression):
            var effect = BenchEffect("enter \(expression) in Calculator")
            effect.input = .init(kind: "type", value: expression + "=", app: "Calculator")
            effect.windowText = BenchText.shown(typing: expression + "=")
            effect.review = true
            return effect
        case .bringForward(let name):
            var effect = BenchEffect("bring \(name) forward")
            if let target = AppTarget.resolve("open " + name) {
                effect.openedApp = target.name
            } else {
                effect.error = AppTarget.resolveResult("open " + name).failureIssue?.localizedDescription
                    ?? "no app named \(name)"
            }
            return effect
        default:
            return BenchEffect.unknownStep(step)
        }
    }

    /// What follows a step in the same request: the words a find types into the search field it opened.
    static func followingEffects(of step: PlannedStep, after effect: BenchEffect) -> [BenchEffect] {
        guard case .shortcut(let request, _) = step, let words = request.typing, effect.refusal == nil else { return [] }
        var typed = BenchEffect("type “\(words)”")
        typed.input = .init(kind: "type", value: words, app: effect.input?.app)
        return [typed]
    }

    /// A shortcut request planned against the app it reaches: the app it names, brought forward first, or else
    /// the front app the request sets up. The front-app rules are the app's own: a question first where the app may
    /// not do what was said, and a plain refusal where it cannot.
    private static func shortcutEffect(_ request: ShortcutRequest, asking: Bool, front: String?) -> BenchEffect {
        let named = request.app.flatMap { AppTarget.resolve("open " + $0) }
        let target = named ?? front.flatMap { AppTarget.resolve("open " + $0) }
        let appName = target?.name ?? front ?? "the front app"
        var effect = BenchEffect("shortcut \(request.intent)")
        if let named { effect.openedApp = named.name }
        do {
            let (shortcut, question) = try request.plan(frontBundle: target?.bundle, frontName: appName)
            effect.label = "press \(shortcut.text) in \(appName)"
            effect.input = input(forKey: shortcut.text, app: appName)
            if let question = question ?? (asking ? "\(shortcut.label) in \(appName)?" : nil) {
                effect.asks = question
                effect.review = true
                effect.label += " after asking “\(question)”"
            }
        } catch {
            effect.refusal = error.localizedDescription
            effect.neutral = true
            effect.label = "refuses: \(error.localizedDescription)"
        }
        return effect
    }
}
