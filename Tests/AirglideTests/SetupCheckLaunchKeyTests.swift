import XCTest
@testable import Airglide

private let fakeKey = "test-key-not-real"

final class SetupCheckLaunchKeyTests: XCTestCase {
    private let granted = PermissionSnapshot(screenRecording: true, accessibility: true, microphone: .granted,
                                             speechRecognition: .granted, requestedScreen: true, requestedControl: true)

    private func keyFile() throws -> String {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("airglide-check-\(UUID().uuidString)")
        try Data(fakeKey.utf8).write(to: url)
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
        addTeardownBlock { try? FileManager.default.removeItem(at: url) }
        return url.path
    }

    /// The model `--provider openai --model gpt-test --screen --actions` chooses, with `--key-file` when asked.
    private func launch(withKey: Bool) throws -> LaunchModel {
        var options = ["Airglide", "--provider", "openai", "--model", "gpt-test", "--screen", "--actions"]
        if withKey { options += ["--key-file", try keyFile()] }
        return try XCTUnwrap(LaunchModel.parse(options, home: "/nonexistent-home").model)
    }

    private func facts(_ settings: Settings, launch: LaunchModel?, saved: Bool = false) -> SetupFacts {
        let launchKey = SetupCheck.launchHasKey(settings, launch: launch)
        return SetupFacts(permissions: granted, settings: settings, keyStored: launchKey ?? saved,
                          keyFromFile: launchKey == true)
    }

    func testLaunchKeyFromAKeyFileIsTheModelsKey() throws {
        let model = try launch(withKey: true)
        XCTAssertEqual(SetupCheck.launchHasKey(model.settings, launch: model), true)
        XCTAssertTrue(SetupCheck.needsKey(model.settings))
        XCTAssertEqual(SetupCheck.findings(facts(model.settings, launch: model)), [])
        // A step that runs without actions still uses the launch key.
        var textOnly = model.settings
        textOnly.allowActions = false
        XCTAssertEqual(SetupCheck.launchHasKey(textOnly, launch: model), true)

        let report = SetupCheck.report(facts(model.settings, launch: model), testRequested: false, fromShell: false)
        XCTAssertTrue(report.contains("API key: from the key file"))
        XCTAssertEqual(report.last, "Everything is set up.")
        XCTAssertFalse(report.joined(separator: "\n").contains(fakeKey))
    }

    func testLaunchModelWithoutAKeyFileStillNeedsOne() throws {
        let keyless = try launch(withKey: false)
        XCTAssertEqual(SetupCheck.launchHasKey(keyless.settings, launch: keyless), false)
        XCTAssertTrue(SetupCheck.needsKey(keyless.settings))
        XCTAssertEqual(SetupCheck.findings(facts(keyless.settings, launch: keyless, saved: true)), [
            SetupFinding(kind: .key, title: "No API key is saved for this model",
                         effect: "Airglide can’t send your requests without one.", fix: .manageModels)
        ])
        XCTAssertTrue(SetupCheck.report(facts(keyless.settings, launch: keyless), testRequested: false, fromShell: false)
            .contains("API key: not saved"))
    }

    func testSavedProfileKeepsItsSavedKey() throws {
        let model = try launch(withKey: true)
        // The same provider, endpoint and model saved in Manage Models has a key of its own.
        var saved = model.settings
        saved.keyScope = UUID()
        XCTAssertNil(SetupCheck.launchHasKey(saved, launch: model))
        XCTAssertNil(SetupCheck.launchHasKey(saved, launch: nil))
        XCTAssertEqual(SetupCheck.findings(facts(saved, launch: model, saved: true)), [])
        XCTAssertEqual(SetupCheck.findings(facts(saved, launch: model, saved: false)).map(\.kind), [.key])
        XCTAssertTrue(SetupCheck.report(facts(saved, launch: model, saved: true), testRequested: false, fromShell: false)
            .contains("API key: saved"))
    }

    @MainActor
    func testSetupViewUsesTheLaunchKeyWithoutTheKeychain() throws {
        let model = try launch(withKey: true)
        let view = SetupCheckModel(settings: { model.settings }, launch: { model }, keyLookup: { _ in
            XCTFail("The launch model's key needs no Keychain lookup")
            return false
        }, testAction: { _ in nil }, appleSpeech: false, dictationCheck: { .unknown })
        XCTAssertTrue(view.keyStored)
        XCTAssertEqual(SetupCheck.findings(view.facts(permissions: granted)), [])
        view.refresh()
        XCTAssertTrue(view.keyStored)
        XCTAssertTrue(SetupCheck.canTest(view.facts(permissions: granted)))

        let keyless = try launch(withKey: false)
        let missing = SetupCheckModel(settings: { keyless.settings }, launch: { keyless }, keyLookup: { _ in
            XCTFail("A launch model never reads the Keychain")
            return true
        }, testAction: { _ in nil }, appleSpeech: false, dictationCheck: { .unknown })
        XCTAssertEqual(SetupCheck.findings(missing.facts(permissions: granted)).map(\.kind), [.key])

        // A saved profile is looked up as before, whatever the launch model.
        var saved = model.settings
        saved.keyScope = UUID()
        var looked: [Settings] = []
        let profile = SetupCheckModel(settings: { saved }, launch: { model }, keyLookup: { settings in
            looked.append(settings)
            return true
        }, testAction: { _ in nil }, appleSpeech: false, dictationCheck: { .unknown })
        XCTAssertEqual(looked, [saved])
        XCTAssertEqual(SetupCheck.findings(profile.facts(permissions: granted)), [])
    }

    func testTestRequestSendsTheLaunchKey() async throws {
        let model = try launch(withKey: true)
        let client = try await SetupCheck.client(for: model.settings, launch: model)
        let request = try client.request(prompt: "Test", jpeg: Data())
        XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer " + fakeKey)
        XCTAssertFalse(String(describing: client).contains(fakeKey))
    }
}
