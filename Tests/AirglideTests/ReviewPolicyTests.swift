import XCTest
@testable import Airglide

final class ReviewPolicyTests: XCTestCase {
    // MARK: - SD-24: Consequential action and review

    func testConsequentialOutboundSendAlwaysRequiresReviewEvenWithAutomaticEnabled() {
        let fingerprint = TargetFingerprint(
            pid: 4242,
            appBundle: "com.apple.mail",
            windowID: 101,
            controlName: "Send",
            controlFrame: CGRect(x: 100, y: 200, width: 80, height: 32)
        )
        let context = ReviewContext(
            prompt: "Press Send",
            provider: .chat,
            appName: "Mail",
            bundleIdentifier: "com.apple.mail",
            windowTitle: "Compose - Skydive",
            recipient: "andrew@example.com",
            proposedChange: "Send email “Skydive”",
            targetFingerprint: fingerprint,
            automaticActionsEnabled: true
        )
        let step = Action(action: .click, x: 0.4, y: 0.5, message: "Send")
        let decision = ReviewPolicy.evaluate(action: step, controlName: "Send", context: context)

        guard case .requireReview(let request) = decision else {
            return XCTFail("Expected .requireReview for outbound Send, got \(decision)")
        }
        XCTAssertEqual(request.category, .outboundSend)
        XCTAssertEqual(request.recipient, "andrew@example.com")
        XCTAssertTrue(request.summary.contains("andrew@example.com"))
        XCTAssertTrue(request.requiresExplicitAffirmation)
        XCTAssertEqual(request.options, [.approveOnce, .dismiss])
        XCTAssertEqual(request.targetFingerprint, fingerprint)
        XCTAssertNotNil(request.shortcutHint)
        XCTAssertTrue(request.dataBoundary.hasActionableChoice)
        XCTAssertFalse(request.dataBoundary.isTransientBanner)
        XCTAssertFalse(request.dataBoundary.establishesConsent)
        XCTAssertFalse(request.dataBoundary.establishesDataRetention)
    }

    func testDraftOnlyConstraintBlocksOutboundSendAndNamedClick() throws {
        let context = ReviewContext(
            prompt: "Draft a reply to Leah but don't post the tweet or send it",
            provider: .chat,
            appName: "Google Chrome",
            recipient: "Leah",
            automaticActionsEnabled: true
        )
        XCTAssertTrue(context.draftOnly)

        let click = try XCTUnwrap(NamedClick("Click Send in Mail"))
        let decision = ReviewPolicy.evaluate(namedClick: click, resolvedControlName: "Send", context: context)

        guard case .block(let reason, let message, let narrowerOption, let notice) = decision else {
            return XCTFail("Expected .block for draft-only send, got \(decision)")
        }
        XCTAssertEqual(reason, .draftOnlyLimit)
        XCTAssertTrue(message.contains("draft-only"))
        XCTAssertEqual(narrowerOption, "Keep composer open as a draft")
        XCTAssertFalse(notice.hasActionableChoice)
        XCTAssertFalse(notice.establishesConsent)
    }

    func testMissingConsentIsDistinguishedFromReviewPending() {
        let noAccessibility = ReviewContext(
            prompt: "Click 7 in Calculator",
            provider: .chat,
            appName: "Calculator",
            hasAccessibility: false,
            allowActionsSetting: true
        )
        let click = Action(action: .click, x: 0.2, y: 0.3)
        let d1 = ReviewPolicy.evaluate(action: click, controlName: "7", context: noAccessibility)
        guard case .missingConsent(let req1, _) = d1 else {
            return XCTFail("Expected missing accessibility consent, got \(d1)")
        }
        XCTAssertEqual(req1, .accessibility)

        let actionsOff = ReviewContext(
            prompt: "Click 7 in Calculator",
            provider: .chat,
            appName: "Calculator",
            hasAccessibility: true,
            allowActionsSetting: false
        )
        let d2 = ReviewPolicy.evaluate(action: click, controlName: "7", context: actionsOff)
        guard case .missingConsent(let req2, _) = d2 else {
            return XCTFail("Expected missing in-app actions consent, got \(d2)")
        }
        XCTAssertEqual(req2, .inAppActionsDisabled)
    }

    func testNonInputActionsAreAllowedWithoutReview() {
        let context = ReviewContext(prompt: "Point to File", provider: .chat, hasAccessibility: false, allowActionsSetting: false)
        let point = Action(action: .point, x: 0.1, y: 0.2, message: "File menu")
        XCTAssertEqual(ReviewPolicy.evaluate(action: point, context: context), .allow(notice: nil))
    }

    @MainActor
    func testOneUseApprovalBlocksReplayOnRetryAndChangedTarget() async throws {
        let gate = ReviewGate(ticketLifetime: 60)
        let originalTarget = TargetFingerprint(pid: 500, appBundle: "com.apple.mail", windowID: 12, controlName: "Send")
        let request = ReviewRequest(
            category: .outboundSend,
            title: "Review send to andrew@example.com",
            summary: "Recipient: andrew@example.com",
            recipient: "andrew@example.com",
            appName: "Mail",
            actionLabel: "Click “Send” in Mail",
            targetFingerprint: originalTarget,
            dataBoundary: .actionableReview(provider: .chat)
        )

        let waitTask = Task { await gate.requestApproval(request) }
        await Task.yield()
        XCTAssertEqual(gate.activeRequest?.id, request.id)

        // Pointer hover over Approve MUST NOT approve (SD-69).
        XCTAssertFalse(gate.resolve(requestID: request.id, input: .pointerHover))
        XCTAssertEqual(gate.activeRequest?.id, request.id)

        // Ambiguous spoken assent MUST NOT approve consequential request.
        XCTAssertFalse(gate.resolve(requestID: request.id, input: .spokenUtterance("uh yeah maybe")))
        XCTAssertNotNil(gate.statusNote)
        XCTAssertEqual(gate.activeRequest?.id, request.id)

        // Explicit keyboard confirmation approves once (SD-24 Tab cue).
        XCTAssertTrue(gate.resolve(requestID: request.id, input: .explicitApprove(source: .keyboardShortcut)))
        let resolution = await waitTask.value
        guard case .approved(let ticket) = resolution else {
            return XCTFail("Expected .approved, got \(resolution)")
        }
        XCTAssertEqual(ticket.source, .keyboardShortcut)

        // First consume succeeds with matching target.
        try gate.consume(ticket, currentTarget: originalTarget)
        XCTAssertTrue(gate.isConsumed(ticket.requestID))

        // Retry with the same one-use ticket MUST fail.
        XCTAssertThrowsError(try gate.consume(ticket, currentTarget: originalTarget)) { error in
            XCTAssertTrue(error.localizedDescription.contains("already spent"))
        }

        // New approval invalidated when target changes before execution.
        let request2 = ReviewRequest(
            category: .outboundSend,
            title: "Review send to leah@example.com",
            summary: "Recipient: leah@example.com",
            recipient: "leah@example.com",
            appName: "Mail",
            actionLabel: "Click “Send” in Mail",
            targetFingerprint: originalTarget,
            dataBoundary: .actionableReview(provider: .chat)
        )
        let waitTask2 = Task { await gate.requestApproval(request2) }
        await Task.yield()
        XCTAssertTrue(gate.resolve(requestID: request2.id, input: .explicitApprove(source: .buttonClick)))
        guard case .approved(let ticket2) = await waitTask2.value else {
            return XCTFail("Expected second approval")
        }

        let changedTarget = TargetFingerprint(pid: 500, appBundle: "com.apple.mail", windowID: 99, controlName: "Send")
        XCTAssertThrowsError(try gate.consume(ticket2, currentTarget: changedTarget)) { error in
            XCTAssertTrue(error.localizedDescription.contains("changed after approval"))
        }
    }

    @MainActor
    func testReviewGateDenialCancellationAndLiveTargetInvalidation() async {
        let gate = ReviewGate()
        let workerID = UUID()
        let target = TargetFingerprint(pid: 700, appBundle: "com.google.Chrome", windowID: 3)
        let request = ReviewRequest(
            category: .settingOrPermissionChange,
            title: "Review setting change",
            summary: "Change: MIDI: Block → Ask (default)",
            appName: "Google Chrome",
            actionLabel: "Change MIDI in Google Chrome",
            targetFingerprint: target,
            dataBoundary: .actionableReview(provider: .chat)
        )

        // 1. Explicit denial.
        let denyTask = Task { await gate.requestApproval(request, workerID: workerID) }
        await Task.yield()
        XCTAssertTrue(gate.resolve(requestID: request.id, input: .spokenUtterance("dismiss")))
        let denyResult = await denyTask.value
        XCTAssertEqual(denyResult, .denied)

        // 2. Task cancellation cleanly resolves .cancelled.
        let requestCancel = ReviewRequest(
            category: .outboundSend,
            title: "Review send",
            summary: "Send message",
            actionLabel: "Click Send",
            dataBoundary: .actionableReview(provider: .chat)
        )
        let cancelTask = Task { await gate.requestApproval(requestCancel, workerID: workerID) }
        await Task.yield()
        cancelTask.cancel()
        let cancelResult = await cancelTask.value
        XCTAssertEqual(cancelResult, .cancelled)

        // 3. Target window change during pending review invalidates immediately.
        let requestMove = ReviewRequest(
            category: .outboundSend,
            title: "Review send",
            summary: "Send message",
            actionLabel: "Click Send",
            targetFingerprint: target,
            dataBoundary: .actionableReview(provider: .chat)
        )
        let moveTask = Task { await gate.requestApproval(requestMove, workerID: workerID) }
        await Task.yield()
        let differentTarget = TargetFingerprint(pid: 701, appBundle: "com.apple.TextEdit", windowID: 8)
        XCTAssertTrue(gate.invalidateIfTargetChanged(currentTarget: differentTarget))
        let moveResult = await moveTask.value
        guard case .invalidated(let reason) = moveResult else {
            return XCTFail("Expected .invalidated, got \(moveResult)")
        }
        XCTAssertTrue(reason.contains("changed"))
    }

    // MARK: - SD-40: Review, privacy and data boundaries

    func testMacCommandExportEmitsTransientShieldThatEstablishesNeitherConsentNorRetention() {
        let localContext = ReviewContext(prompt: "Make a bar chart", provider: .tools, automaticActionsEnabled: false)
        let command = MacCommand(action: .bar, title: "Visitors", labels: ["Mon", "Tue"], values: [10, 20])
        let decision = ReviewPolicy.evaluate(command: command, context: localContext)

        guard case .allow(let notice) = decision, let shield = notice else {
            return XCTFail("Expected .allow with transient safety shield, got \(decision)")
        }
        XCTAssertTrue(shield.isTransientBanner)
        XCTAssertFalse(shield.hasActionableChoice)
        XCTAssertFalse(shield.establishesConsent)
        XCTAssertFalse(shield.establishesDataRetention)

        // Non-local manual mode requires actionable review for file writes.
        let manualCloud = ReviewContext(prompt: "Write a note", provider: .chat, automaticActionsEnabled: false)
        let doc = MacCommand(action: .document, title: "Plan", text: "Hello")
        let manualDecision = ReviewPolicy.evaluate(command: doc, context: manualCloud)
        guard case .requireReview(let req) = manualDecision else {
            return XCTFail("Expected .requireReview for manual cloud file creation, got \(manualDecision)")
        }
        XCTAssertTrue(req.dataBoundary.hasActionableChoice)
        XCTAssertFalse(req.dataBoundary.isTransientBanner)
    }

    func testPieAndDonutChartsAreReviewedUnderTheirOwnNames() {
        let manualCloud = ReviewContext(prompt: "Make it a pie chart", provider: .chat, automaticActionsEnabled: false)
        let expected: [(command: MacCommand, change: String)] = [
            (MacCommand(action: .pie, title: "Visits"), "Create pie chart “Visits” in ~/Airglide"),
            (MacCommand(action: .pie), "Create pie chart “Pie chart” in ~/Airglide"),
            (MacCommand(action: .donut, title: "Visits"), "Create donut chart “Visits” in ~/Airglide"),
            (MacCommand(action: .donut), "Create donut chart “Donut chart” in ~/Airglide")
        ]
        for (command, change) in expected {
            guard case .requireReview(let request) = ReviewPolicy.evaluate(command: command, context: manualCloud) else {
                return XCTFail("Expected a review for \(change)")
            }
            XCTAssertEqual(request.proposedChange, change)
            XCTAssertEqual(request.actionLabel, "Drawing chart in Preview")
        }
        let local = ReviewContext(prompt: "Make it a pie chart", provider: .tools, automaticActionsEnabled: false)
        guard case .allow(let notice) = ReviewPolicy.evaluate(command: MacCommand(action: .pie), context: local) else {
            return XCTFail("Expected local tools to draw a pie behind the safety shield")
        }
        XCTAssertEqual(notice?.isTransientBanner, true)
    }

    // MARK: - SD-69: Task-history privacy and setting changes

    func testHistoryExposureWithholdsPrivateWorkAndOffersNarrowerOption() {
        let entries = [
            TaskHistoryEntry(title: "Private client roadmap", summary: "Drafted memo", isPrivate: true),
            TaskHistoryEntry(title: "Livestream paint demo", summary: "Drew circle", isPrivate: false)
        ]
        let context = ReviewContext(
            prompt: "Show my task history",
            provider: .chat,
            isScreenShared: true
        )
        let decision = ReviewPolicy.evaluateHistoryExposure(entries: entries, context: context)

        guard case .restricted(let message, let narrowerLabel, let narrowerEntries, let request, let notice) = decision else {
            return XCTFail("Expected .restricted history decision, got \(decision)")
        }
        XCTAssertTrue(message.contains("Automatic review blocked the list"))
        XCTAssertEqual(narrowerEntries.count, 1)
        XCTAssertEqual(narrowerEntries.first?.title, "Livestream paint demo")
        XCTAssertTrue(request.options.contains(.useNarrowerScope(narrowerLabel)))
        XCTAssertTrue(request.options.contains(.approveOnce))
        XCTAssertTrue(request.options.contains(.dismiss))
        XCTAssertFalse(notice.establishesConsent)
    }

    func testSettingChangeReviewAndFinalSettingVerification() {
        let context = ReviewContext(
            prompt: "Change MIDI setting in Chrome",
            provider: .chat,
            automaticActionsEnabled: true
        )
        let decision = ReviewPolicy.evaluateSettingChange(
            appName: "Google Chrome",
            settingName: "MIDI",
            from: "Block",
            to: "Ask (default)",
            context: context
        )
        guard case .requireReview(let request) = decision else {
            return XCTFail("Expected .requireReview for setting change, got \(decision)")
        }
        XCTAssertEqual(request.category, .settingOrPermissionChange)
        XCTAssertEqual(request.proposedChange, "MIDI: Block → Ask (default)")

        XCTAssertEqual(
            ReviewPolicy.verifySettingChange(expected: "Ask (default)", observed: "Ask (default)", previous: "Block", stillPending: false),
            .verified(finalValue: "Ask (default)")
        )
        XCTAssertEqual(
            ReviewPolicy.verifySettingChange(expected: "Ask (default)", observed: "Block", previous: "Block", stillPending: false),
            .unchanged(observed: "Block")
        )
        XCTAssertEqual(
            ReviewPolicy.verifySettingChange(expected: "Ask (default)", observed: "Allow", previous: "Block", stillPending: false),
            .unexpected(expected: "Ask (default)", observed: "Allow")
        )
        XCTAssertEqual(
            ReviewPolicy.verifySettingChange(expected: "Ask (default)", observed: "Block", previous: "Block", stillPending: true),
            .stillPending(observed: "Block")
        )
    }

    // MARK: - SD-39: Provider limits, sanitization, and usage allowance recovery

    func testProviderErrorSanitizationRedactsSecretsAndEmails() {
        let raw = "Invalid key sk-proj-ABCDEF1234567890XYZ for user alice@example.com with Bearer secret_token_999\nhttps://admin:hunter2@api.example.com/v1"
        let clean = ProviderLimitSanitizer.sanitize(raw)

        XCTAssertFalse(clean.contains("sk-proj-ABCDEF1234567890XYZ"))
        XCTAssertFalse(clean.contains("alice@example.com"))
        XCTAssertFalse(clean.contains("secret_token_999"))
        XCTAssertFalse(clean.contains("hunter2"))
        XCTAssertFalse(clean.contains("\n"))
        XCTAssertTrue(clean.contains("[redacted-key]"))
        XCTAssertTrue(clean.contains("[redacted-email]"))
        XCTAssertTrue(clean.contains("Bearer [redacted]"))
    }

    func testProviderLimitParserClassifiesQuotaRateLimitAuthAndTransportFailures() throws {
        let url = try XCTUnwrap(URL(string: "https://api.openai.com/v1/chat/completions"))

        // 1. OpenAI 429 rate limit with real headers.
        let rateResponse = try XCTUnwrap(HTTPURLResponse(
            url: url,
            statusCode: 429,
            httpVersion: "HTTP/1.1",
            headerFields: [
                "Retry-After": "12",
                "x-ratelimit-limit-requests": "100",
                "x-ratelimit-remaining-requests": "40",
                "x-ratelimit-reset-requests": "12s"
            ]
        ))
        let rateBody = Data(#"{"error":{"code":"rate_limit_exceeded","message":"Rate limit reached for key sk-live-1234567890abcdef"}}"#.utf8)
        let rateOutcome = ProviderLimitParser.classify(response: rateResponse, data: rateBody, provider: .chat)
        guard case .providerQuota(let rateState) = rateOutcome else {
            return XCTFail("Expected .providerQuota, got \(rateOutcome)")
        }
        XCTAssertEqual(rateState.kind, .rateLimited)
        XCTAssertEqual(rateState.retryAfterSeconds, 12)
        XCTAssertEqual(rateState.usagePercent, 60)
        XCTAssertFalse(rateState.message.contains("sk-live-1234567890abcdef"))

        // 2. Insufficient quota -> quotaExhausted.
        let quotaResponse = try XCTUnwrap(HTTPURLResponse(url: url, statusCode: 429, httpVersion: nil, headerFields: nil))
        let quotaBody = Data(#"{"error":{"code":"insufficient_quota","message":"You exceeded your current quota."}}"#.utf8)
        let quotaOutcome = ProviderLimitParser.classify(response: quotaResponse, data: quotaBody, provider: .chat)
        guard case .providerQuota(let quotaState) = quotaOutcome else {
            return XCTFail("Expected .providerQuota for insufficient_quota, got \(quotaOutcome)")
        }
        XCTAssertEqual(quotaState.kind, .quotaExhausted)
        XCTAssertEqual(quotaState.creditState, .exhausted)
        XCTAssertFalse(quotaState.canResumeWithContinue)

        // 3. Anthropic 401 authentication failure -> transportFailure(.authentication).
        let authResponse = try XCTUnwrap(HTTPURLResponse(url: url, statusCode: 401, httpVersion: nil, headerFields: nil))
        let authOutcome = ProviderLimitParser.classify(response: authResponse, data: Data(), provider: .anthropic)
        guard case .transportFailure(let authFailure) = authOutcome else {
            return XCTFail("Expected .transportFailure, got \(authOutcome)")
        }
        XCTAssertEqual(authFailure.kind, .authentication)
        XCTAssertFalse(authFailure.retryable)

        // 4. Network timeout & offline -> transportFailure.
        let timeoutOutcome = ProviderLimitParser.classify(error: URLError(.timedOut), provider: .gemini)
        guard case .transportFailure(let timeoutFailure) = timeoutOutcome else {
            return XCTFail("Expected .transportFailure for timeout, got \(timeoutOutcome)")
        }
        XCTAssertEqual(timeoutFailure.kind, .timeout)
        XCTAssertTrue(timeoutFailure.retryable)

        let cancelOutcome = ProviderLimitParser.classify(error: CancellationError(), provider: .chat)
        guard case .transportFailure(let cancelFailure) = cancelOutcome else {
            return XCTFail("Expected .transportFailure for cancellation, got \(cancelOutcome)")
        }
        XCTAssertEqual(cancelFailure.kind, .cancelled)
    }

    @MainActor
    func testUsageAllowanceThresholdsPauseOncePerBucketAndRecoverDraftAndVoice() {
        let tracker = UsageAllowanceTracker()

        // 10% and 40% emit 20s notices without pausing.
        XCTAssertNil(tracker.record(AllowanceSnapshot(bucket: .fiveHour, usagePercent: 10, creditState: .available),
                                    currentDraft: "Draft memo", isListening: true))
        XCTAssertEqual(tracker.activeNotice?.thresholdPercent, 10)
        XCTAssertEqual(tracker.activeNotice?.fadeAfterSeconds, 20)
        XCTAssertNil(tracker.activePause)

        XCTAssertNil(tracker.record(AllowanceSnapshot(bucket: .fiveHour, usagePercent: 40, creditState: .available),
                                    currentDraft: "Draft memo", isListening: true))
        XCTAssertEqual(tracker.activeNotice?.thresholdPercent, 40)

        // First >= 50% pauses work and listening, preserving draft and listening flag.
        let pauseState = tracker.record(AllowanceSnapshot(bucket: .fiveHour, usagePercent: 52, creditState: .available),
                                        currentDraft: "Draft memo", isListening: true)
        XCTAssertEqual(pauseState?.kind, .thresholdPaused)
        XCTAssertEqual(tracker.activePause?.preservedDraft, "Draft memo")
        XCTAssertEqual(tracker.activePause?.wasListening, true)

        // Continue / Return resumes with draft without automatically re-enabling mic.
        XCTAssertEqual(tracker.recover(via: .continueWork), .resumed(draft: "Draft memo", resumeListening: false))
        XCTAssertNil(tracker.activePause)

        // Subsequent 60% and 80% emit post-pause notices and do NOT pause the same bucket again.
        XCTAssertNil(tracker.record(AllowanceSnapshot(bucket: .fiveHour, usagePercent: 60, creditState: .available),
                                    currentDraft: "Draft memo", isListening: false))
        XCTAssertEqual(tracker.activeNotice?.thresholdPercent, 60)
        XCTAssertNil(tracker.activePause)

        // 100% with credits warns "Using credits" without ending session.
        let creditsState = tracker.record(AllowanceSnapshot(bucket: .fiveHour, usagePercent: 100, creditState: .available),
                                          currentDraft: "Draft memo", isListening: false)
        XCTAssertEqual(creditsState?.kind, .usingCreditsWarning)
        XCTAssertEqual(creditsState?.creditState, .usingCredits)
        XCTAssertFalse(tracker.sessionEndedOutOfUsage)

        // Independent weekly bucket can still pause once at >= 50% and recover via Command+D (voice).
        let weeklyPause = tracker.record(AllowanceSnapshot(bucket: .weekly, usagePercent: 55, creditState: .none),
                                         currentDraft: "Weekly report", isListening: true)
        XCTAssertEqual(weeklyPause?.kind, .thresholdPaused)
        XCTAssertEqual(tracker.recover(via: .resumeVoice), .resumed(draft: "Weekly report", resumeListening: true))

        // Weekly hitting 100% with no credits ends session out of usage without confirmation.
        let outState = tracker.record(AllowanceSnapshot(bucket: .weekly, usagePercent: 100, creditState: .none),
                                      currentDraft: "Weekly report", isListening: false)
        XCTAssertEqual(outState?.kind, .quotaExhausted)
        XCTAssertTrue(tracker.sessionEndedOutOfUsage)
        if case .blockedOutOfUsage = tracker.recover(via: .continueWork) {
            // Expected
        } else {
            XCTFail("Expected .blockedOutOfUsage")
        }

        // Reset clears pause and out-of-usage state without restarting.
        tracker.recordReset(for: .weekly)
        XCTAssertFalse(tracker.sessionEndedOutOfUsage)
        XCTAssertEqual(tracker.snapshots[.weekly]?.usagePercent, 0)
    }

    @MainActor
    func testUsageAllowanceJumpStraightTo100WithCreditsStillPromptsOnce() {
        let tracker = UsageAllowanceTracker()
        let state = tracker.record(AllowanceSnapshot(bucket: .fiveHour, usagePercent: 100, creditState: .available),
                                   currentDraft: "Hello", isListening: true)
        XCTAssertEqual(state?.kind, .thresholdPaused)
        XCTAssertEqual(state?.creditState, .usingCredits)
        XCTAssertNotNil(tracker.activePause)
    }
}
