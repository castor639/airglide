import XCTest
@testable import Airglide

final class SetupCheckTests: XCTestCase {
    private func permissions(screen: Bool = true, access: Bool = true, mic: PermissionGrant = .granted,
                             speech: PermissionGrant = .granted, requestedScreen: Bool = false,
                             requestedControl: Bool = false) -> PermissionSnapshot {
        PermissionSnapshot(screenRecording: screen, accessibility: access, microphone: mic, speechRecognition: speech,
                           requestedScreen: requestedScreen, requestedControl: requestedControl)
    }

    /// A remote model with a saved key, screen context and desktop actions: nothing to fix.
    private let ready = Settings(provider: .gemini, endpoint: Provider.gemini.endpoint, model: "gemini-2.5-flash",
                                 allowActions: true, screenContext: true, keyScope: UUID())

    private func facts(_ permissions: PermissionSnapshot? = nil, settings: Settings? = nil, keyStored: Bool = true,
                       appleSpeech: Bool = true, probe: ProbeResult? = nil) -> SetupFacts {
        SetupFacts(permissions: permissions ?? self.permissions(), settings: settings ?? ready, keyStored: keyStored,
                   appleSpeech: appleSpeech, probe: probe)
    }

    private func probe(_ status: ProbeStatus, http: Int? = nil, settings: Settings? = nil) -> ProbeResult {
        let settings = settings ?? ready
        return ProbeResult(status: status, provider: settings.provider, endpoint: settings.endpoint, model: settings.model,
                           httpStatus: http, latencyMs: 40, message: "Fixture", verifiedStructuredAction: status == .verified,
                           provenance: .verifiedProbe)
    }

    func testEverythingSetUpSaysSoInOneLine() {
        XCTAssertEqual(SetupCheck.findings(facts()), [])
        XCTAssertEqual(SetupCheck.summary([]), "Everything is set up.")
        XCTAssertEqual(SetupCheck.findings(facts(probe: probe(.verified))), [])
        XCTAssertEqual(SetupCheck.findings(facts(probe: probe(.cancelled))), [])
    }

    func testEachPermissionAloneNamesWhatItStopsAndTheOneFix() {
        let notAsked: [(PermissionSnapshot, SetupFinding)] = [
            (permissions(access: false), SetupFinding(kind: .accessibility, title: "Accessibility is off",
                effect: "Airglide can’t click, type or press keys for you.", fix: .enable(.accessibility))),
            (permissions(screen: false), SetupFinding(kind: .screenRecording, title: "Screen Recording is off",
                effect: "Airglide can’t see your screen.", fix: .enable(.screenRecording))),
            (permissions(mic: .notDetermined), SetupFinding(kind: .microphone, title: "Microphone is off",
                effect: "Airglide can’t hear you. Typing still works.", fix: .enable(.microphone))),
            (permissions(speech: .notDetermined), SetupFinding(kind: .speechRecognition, title: "Speech Recognition is off",
                effect: "Airglide can’t understand what you say. Typing still works.", fix: .enable(.speechRecognition)))
        ]
        for (snapshot, expected) in notAsked {
            XCTAssertEqual(SetupCheck.findings(facts(snapshot)), [expected], expected.title)
        }

        // Once macOS has asked, the fix is the right Privacy & Security pane.
        let asked: [(PermissionSnapshot, SetupFix, String)] = [
            (permissions(access: false, requestedControl: true), .openSettings(.accessibility), "Accessibility"),
            (permissions(screen: false, requestedScreen: true), .openSettings(.screenRecording), "ScreenCapture"),
            (permissions(mic: .denied), .openSettings(.microphone), "Microphone"),
            (permissions(speech: .denied), .openSettings(.speechRecognition), "SpeechRecognition"),
            (permissions(mic: .restricted), .openSettings(.microphone), "Microphone")
        ]
        for (snapshot, fix, pane) in asked {
            let found = SetupCheck.findings(facts(snapshot))
            XCTAssertEqual(found.map(\.fix), [fix])
            guard case .openSettings(let kind) = fix else { return XCTFail("Expected a settings pane") }
            XCTAssertEqual(kind.settingsPane, pane)
            XCTAssertEqual(fix.button, "Open Settings")
        }
        XCTAssertEqual(SetupCheck.findings(facts(permissions(screen: false, requestedScreen: true))).first?.effect,
                       "Airglide can’t see your screen. After you turn it on, relaunch Airglide.")
        XCTAssertEqual(SetupFix.openSettings(.screenRecording).place,
                       "System Settings → Privacy & Security → Screen Recording")
        XCTAssertEqual(SetupFix.enable(.microphone).button, "Enable")
    }

    func testSpeechRecognitionIsNotNeededWithWhisper() {
        XCTAssertEqual(SetupCheck.findings(facts(permissions(speech: .denied), appleSpeech: false)), [])
        XCTAssertEqual(SetupCheck.findings(facts(permissions(mic: .denied, speech: .denied), appleSpeech: false)).map(\.kind),
                       [.microphone])
    }

    func testFreshInstallPutsTheModelFirstAndVoiceLast() {
        let fresh = facts(PermissionSnapshot.empty, settings: Settings(), keyStored: false)
        let found = SetupCheck.findings(fresh)
        XCTAssertEqual(found.map(\.kind), [.noModel, .accessibility, .screenRecording, .microphone, .speechRecognition])
        XCTAssertEqual(found.first, SetupFinding(kind: .noModel, title: "No model is chosen",
                                                 effect: "Only the built-in commands work, like opening an app.",
                                                 fix: .manageModels))
        XCTAssertEqual(SetupCheck.summary(found),
                       "No model is chosen. Only the built-in commands work, like opening an app. Setup shows 4 more things.")
        XCTAssertEqual(SetupCheck.summary(Array(found.prefix(2))),
                       "No model is chosen. Only the built-in commands work, like opening an app. Setup shows 1 more thing.")
        XCTAssertEqual(SetupCheck.summary([found[1]]), "Accessibility is off. Airglide can’t click, type or press keys for you.")
        XCTAssertFalse(SetupCheck.canTest(fresh))
        XCTAssertEqual(SetupFix.manageModels.button, "Manage Models…")
    }

    func testPermissionsTogetherKeepTheirOrder() {
        let none = permissions(screen: false, access: false, mic: .denied, speech: .denied)
        XCTAssertEqual(SetupCheck.findings(facts(none)).map(\.kind),
                       [.accessibility, .screenRecording, .microphone, .speechRecognition])
        let switchesOff = Settings(provider: .chat, endpoint: Provider.chat.endpoint, model: "gpt-4.1", keyScope: UUID())
        XCTAssertEqual(SetupCheck.findings(facts(none, settings: switchesOff)).map(\.kind),
                       [.accessibility, .screenRecording, .screenContext, .actions, .microphone, .speechRecognition])
    }

    func testKeyIsNeededOnlyForProvidersOnTheInternet() {
        // Every provider whose usual endpoint is on the internet, and Mac tools pointed at one.
        let remote = Provider.allCases.filter { $0 != .custom && $0.endpoint.hasPrefix("https://") }.map {
            Settings(provider: $0, endpoint: $0.endpoint, model: "model", allowActions: true, screenContext: true)
        } + [Settings(provider: .tools, endpoint: "https://api.example.com/v1/chat/completions", model: "planner")]
        XCTAssertEqual(remote.count, 4)
        for settings in remote {
            XCTAssertTrue(SetupCheck.needsKey(settings), settings.provider.rawValue)
            XCTAssertEqual(SetupCheck.findings(facts(settings: settings, keyStored: false)),
                           [SetupFinding(kind: .key, title: "No API key is saved for this model",
                                         effect: "Airglide can’t send your requests without one.", fix: .manageModels)],
                           settings.provider.rawValue)
            XCTAssertEqual(SetupCheck.findings(facts(settings: settings, keyStored: true)), [], settings.provider.rawValue)
            XCTAssertFalse(SetupCheck.canTest(facts(settings: settings, keyStored: false)))
            XCTAssertTrue(SetupCheck.canTest(facts(settings: settings, keyStored: true)))
        }
        let local: [Settings] = [
            .localLaunch,
            Settings(provider: .chat, endpoint: "http://localhost:11434/v1/chat/completions", model: "qwen2.5:7b-instruct",
                     allowActions: true, screenContext: true),
            Settings(provider: .custom, endpoint: Provider.custom.endpoint, allowActions: true, screenContext: true),
            Settings(provider: .custom, endpoint: "https://adapter.example.com/step", allowActions: true, screenContext: true)
        ]
        for settings in local {
            XCTAssertFalse(SetupCheck.needsKey(settings), settings.endpoint)
            XCTAssertEqual(SetupCheck.findings(facts(settings: settings, keyStored: false)), [], settings.endpoint)
            XCTAssertTrue(SetupCheck.canTest(facts(settings: settings, keyStored: false)), settings.endpoint)
        }
        XCTAssertTrue(SetupCheck.isLocal(.localLaunch))
        XCTAssertFalse(SetupCheck.isLocal(ready))
    }

    func testInvalidEndpointAndMissingModelIDSayWhich() {
        let endpoint = SetupFinding(kind: .endpoint, title: "Your model’s endpoint isn’t valid",
                                    effect: "Airglide can’t reach it. Use an https address, or http on this Mac.",
                                    fix: .manageModels)
        for address in ["http://api.example.com/v1/chat/completions", "invalid", "", "https://user:pass@api.example.com/v1"] {
            var settings = ready
            settings.endpoint = address
            XCTAssertEqual(SetupCheck.findings(facts(settings: settings)), [endpoint], address)
            XCTAssertFalse(SetupCheck.canTest(facts(settings: settings)), address)
        }
        var noModel = ready
        noModel.model = "  "
        XCTAssertEqual(SetupCheck.findings(facts(settings: noModel)),
                       [SetupFinding(kind: .modelID, title: "No model ID is set",
                                     effect: "Airglide can’t send your requests to a model.", fix: .manageModels)])
        // A Custom JSON adapter may leave the model out of its template.
        let custom = Settings(provider: .custom, endpoint: Provider.custom.endpoint, allowActions: true, screenContext: true)
        XCTAssertEqual(SetupCheck.findings(facts(settings: custom)), [])
        // A missing key is found only once the endpoint is valid, so each finding says one thing.
        var both = ready
        both.endpoint = "invalid"
        XCTAssertEqual(SetupCheck.findings(facts(settings: both, keyStored: false)).map(\.kind), [.endpoint])
    }

    func testEveryTestResultHasItsOwnFinding() {
        let local = Settings.localLaunch
        let expected: [(ProbeStatus, Int?, Settings, SetupFinding?)] = [
            (.verified, 200, ready, nil),
            (.cancelled, nil, ready, nil),
            (.reachableTextOnly, 200, ready, SetupFinding(kind: .textOnly, title: "Your model doesn’t reply in Airglide’s format",
                effect: "Some requests may fail. A model with structured replies works better.", fix: .manageModels)),
            (.accessDenied, 401, ready, SetupFinding(kind: .keyRefused, title: "Your API key was refused",
                effect: "Your requests won’t go through. Check the key in Manage Models.", fix: .manageModels)),
            (.modelUnavailable, 404, ready, SetupFinding(kind: .modelNotFound, title: "Your model wasn’t found",
                effect: "Your requests won’t go through. Check the model ID in Manage Models.", fix: .manageModels)),
            (.rateLimited, 429, ready, SetupFinding(kind: .rateLimited, title: "Your provider’s limit is reached",
                effect: "Requests won’t go through for now. Wait a little, then test again.", fix: .testAgain)),
            (.invalidResponse, 200, ready, SetupFinding(kind: .unreadableReply, title: "Your model’s reply can’t be read",
                effect: "Your requests will fail. Check the model settings in Manage Models.", fix: .manageModels)),
            (.connectionFailed, nil, ready, SetupFinding(kind: .unreachable, title: "Airglide can’t reach your model",
                effect: "Your requests won’t go through. Check your internet connection, then test again.", fix: .testAgain)),
            (.connectionFailed, nil, local, SetupFinding(kind: .localServer, title: "Your local model server isn’t answering",
                effect: "Airglide can’t reach it on this Mac. Start the server, then test again.", fix: .testAgain)),
            (.connectionFailed, 500, ready, SetupFinding(kind: .serverError, title: "Your model’s server reported an error",
                effect: "Your requests won’t go through right now. Wait a little, then test again.", fix: .testAgain)),
            (.connectionFailed, 502, local, SetupFinding(kind: .serverError, title: "Your model’s server reported an error",
                effect: "Your requests won’t go through right now. Wait a little, then test again.", fix: .testAgain))
        ]
        for (status, http, settings, finding) in expected {
            let result = probe(status, http: http, settings: settings)
            XCTAssertEqual(SetupCheck.findings(facts(settings: settings, probe: result)), finding.map { [$0] } ?? [],
                           "\(status) \(String(describing: http))")
        }
        XCTAssertEqual(SetupFix.testAgain.button, "Test Again")

        // A test result never hides a problem found without the network, and comes before the permissions.
        XCTAssertEqual(SetupCheck.findings(facts(settings: ready, keyStored: false, probe: probe(.accessDenied))).map(\.kind),
                       [.key])
        XCTAssertEqual(SetupCheck.findings(facts(permissions(access: false), probe: probe(.accessDenied))).map(\.kind),
                       [.keyRefused, .accessibility])
    }

    func testSwitchesOffSayWhatEachAllowsAndWhereItIs() {
        var textOnly = ready
        textOnly.screenContext = false
        textOnly.allowActions = false
        XCTAssertEqual(SetupCheck.findings(facts(settings: textOnly)), [
            SetupFinding(kind: .screenContext, title: "Screen context is off",
                         effect: "Airglide can only answer in words with this model. Turn on “Use screen context” in Manage Models, under Capabilities and permissions, so it can see your screen.",
                         fix: .manageModels),
            SetupFinding(kind: .actions, title: "Desktop actions are off",
                         effect: "This model won’t click or type for you. Turn on the desktop actions switch in Manage Models, under Capabilities and permissions.",
                         fix: .manageModels)
        ])

        var guideOnly = ready
        guideOnly.allowActions = false
        XCTAssertEqual(SetupCheck.findings(facts(settings: guideOnly)), [
            SetupFinding(kind: .actions, title: "Desktop actions are off",
                         effect: "This model can point and explain, but it won’t click or type for you. Turn on the desktop actions switch in Manage Models, under Capabilities and permissions.",
                         fix: .manageModels)
        ])

        // The two switches are separate facts: actions on without screen context names only screen context.
        var actionsOnly = ready
        actionsOnly.screenContext = false
        XCTAssertEqual(SetupCheck.findings(facts(settings: actionsOnly)), [
            SetupFinding(kind: .screenContext, title: "Screen context is off",
                         effect: "This model can’t see your screen. Turn on “Use screen context” in Manage Models, under Capabilities and permissions.",
                         fix: .manageModels)
        ])
        XCTAssertTrue(SetupCheck.findings(facts(settings: textOnly)).allSatisfy(\.isSwitch))

        // Mac tools and the offline preview have no such switches.
        XCTAssertEqual(SetupCheck.findings(facts(settings: Settings.localLaunch)), [])
        XCTAssertEqual(SetupCheck.findings(facts(settings: Settings())).map(\.kind), [.noModel])
    }

    func testPhrasesThatCheckTheSetup() {
        for phrase in ["check my setup", "Check my setup.", "Check my set up", "check setup", "Check the setup!",
                       "check my set-up", "Hey Airglide, check my setup", "Airglide check setup", "please check my setup",
                       "Check my setup, please", "run the setup check", "What's missing?", "What’s missing", "whats missing",
                       "What is missing?", "Why can't you do anything?", "Why can’t you do anything", "why cant you do anything",
                       "Why isn't it working?", "Why isn’t it working", "why is it not working", "Why isn't Airglide working?",
                       "Why doesn't it work?", "  check   my setup  "] {
            XCTAssertTrue(SetupCheck.matches(phrase), phrase)
        }
        for phrase in ["check my email", "check", "setup", "set up my email", "check my setup for the printer",
                       "check setup.py", "what's missing in this list", "what's missing from this form", "what's the weather",
                       "why can't you open Safari", "why can't you do anything about the noise", "why isn't my wifi working",
                       "why isn't the printer working", "check my spelling", "what is the setup", "can you hear me",
                       "explain why it isn't working", "open setup"] {
            XCTAssertFalse(SetupCheck.matches(phrase), phrase)
        }
    }

    func testReportForAFreshInstall() {
        let fresh = facts(PermissionSnapshot.empty, settings: Settings(), keyStored: false)
        XCTAssertEqual(SetupCheck.report(fresh, testRequested: false, fromShell: false), [
            "Airglide setup check",
            "Accessibility: Not enabled",
            "Screen Recording: Not enabled",
            "Microphone: Not enabled",
            "Speech Recognition: Not enabled",
            "Model: none (Offline preview)",
            "To fix, most important first:",
            "1. No model is chosen. Only the built-in commands work, like opening an app.",
            "   Fix: Airglide → Settings… (Manage Models)",
            "2. Accessibility is off. Airglide can’t click, type or press keys for you.",
            "   Fix: Airglide → Check Setup… → Enable",
            "3. Screen Recording is off. Airglide can’t see your screen.",
            "   Fix: Airglide → Check Setup… → Enable",
            "4. Microphone is off. Airglide can’t hear you. Typing still works.",
            "   Fix: Airglide → Check Setup… → Enable",
            "5. Speech Recognition is off. Airglide can’t understand what you say. Typing still works.",
            "   Fix: Airglide → Check Setup… → Enable"
        ])
    }

    func testReportForAFullSetup() {
        XCTAssertEqual(SetupCheck.report(facts(probe: probe(.verified)), testRequested: true, fromShell: false), [
            "Airglide setup check",
            "Accessibility: Enabled",
            "Screen Recording: Enabled",
            "Microphone: Enabled",
            "Speech Recognition: Enabled",
            "Model: Gemini",
            "API key: saved",
            "Screen context: on",
            "Desktop actions: on",
            "Connection: works",
            "Everything is set up."
        ])
        let untested = SetupCheck.report(facts(), testRequested: false, fromShell: false)
        XCTAssertTrue(untested.contains("Connection: not tested (add --test-connection to test it)"))
        XCTAssertEqual(untested.last, "Everything is set up.")
    }

    func testReportForALocalServerThatIsNotRunning() {
        let local = Settings.localLaunch
        let lines = SetupCheck.report(facts(permissions(access: false, requestedControl: true), settings: local,
                                            keyStored: false, probe: probe(.connectionFailed, settings: local)),
                                      testRequested: true, fromShell: true)
        XCTAssertEqual(lines, [
            "Airglide setup check",
            SetupCheck.shellNote,
            "Accessibility: Enable in Settings",
            "Screen Recording: Enabled",
            "Microphone: Enabled",
            "Speech Recognition: Enabled",
            "Model: Mac tools · Chat Completions, on this Mac",
            "API key: not needed",
            "Connection: problem found",
            "To fix, most important first:",
            "1. Your local model server isn’t answering. Airglide can’t reach it on this Mac. Start the server, then test again.",
            "   Fix: Airglide → Check Setup… → Test Again",
            "2. Accessibility is off. Airglide can’t click, type or press keys for you.",
            "   Fix: System Settings → Privacy & Security → Accessibility"
        ])
    }

    func testReportNeverShowsTheKeyEndpointModelIDOrHomeFolder() {
        let secret = "sk-fixture-never-printed-123456"
        let settings = Settings(provider: .chat, endpoint: "https://llm.acme-internal.example/v1/chat/completions",
                                model: "ft:gpt-4o:acme-corp:alex:abc123", allowActions: false, screenContext: false,
                                keyScope: UUID())
        let result = ProbeResult(status: .accessDenied, provider: .chat, endpoint: settings.endpoint, model: settings.model,
                                 httpStatus: 401, latencyMs: 30, message: "Rejected key \(secret) for \(NSHomeDirectory())",
                                 verifiedStructuredAction: false, provenance: .verifiedProbe)
        let text = SetupCheck.report(facts(settings: settings, probe: result), testRequested: true, fromShell: true)
            .joined(separator: "\n")
        for hidden in [secret, "acme", "alex", "abc123", "llm.", NSHomeDirectory()] {
            XCTAssertFalse(text.contains(hidden), hidden)
        }
        if NSUserName().count >= 5 { XCTAssertFalse(text.contains(NSUserName())) }
        XCTAssertTrue(text.contains("Your API key was refused"))
        XCTAssertTrue(text.contains("Screen context: off"))
        XCTAssertTrue(text.contains("Desktop actions: off"))
        XCTAssertTrue(SetupCheck.shellNote.contains("open -n -W --stdout \"$(tty)\" -a Airglide --args --check-setup"))
    }
}
