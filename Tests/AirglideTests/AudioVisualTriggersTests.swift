import AVFoundation
import CoreGraphics
import XCTest
@testable import Airglide

final class AudioVisualTriggersTests: XCTestCase {

    // MARK: - SoundMonitor & AudioEventGate

    @MainActor
    func testLegacySoundMonitorPreservesAPIAndSuppression() {
        let monitor = SoundMonitor()
        var received: [SoundCue] = []
        var failures = 0

        monitor.start(onCue: { received.append($0) }, onFailure: { failures += 1 })
        XCTAssertTrue(monitor.isMonitoring)

        monitor.feedClassification(AudioClassificationFrame(timestamp: 1.0, topIdentifier: "finger_snapping", topConfidence: 0.995))
        monitor.feedClassification(AudioClassificationFrame(timestamp: 1.1, topIdentifier: "finger_snapping", topConfidence: 0.996))
        // Overlapping third window must not double-fire.
        monitor.feedClassification(AudioClassificationFrame(timestamp: 1.2, topIdentifier: "finger_snapping", topConfidence: 0.999))
        XCTAssertEqual(received, [.snap])

        // Suppressing during TTS or playback blocks triggers.
        monitor.setSuppressed(true, reason: "Airglide speaking")
        XCTAssertTrue(monitor.isSuppressed)
        monitor.feedClassification(AudioClassificationFrame(timestamp: 2.5, topIdentifier: "clapping", topConfidence: 0.96))
        monitor.feedClassification(AudioClassificationFrame(timestamp: 2.6, topIdentifier: "clapping", topConfidence: 0.97))
        XCTAssertEqual(received, [.snap])

        // Unsuppressing allows subsequent cues after cooldown.
        monitor.setSuppressed(false)
        monitor.feedClassification(AudioClassificationFrame(timestamp: 3.5, topIdentifier: "clapping", topConfidence: 0.95))
        monitor.feedClassification(AudioClassificationFrame(timestamp: 3.6, topIdentifier: "clapping", topConfidence: 0.96))
        XCTAssertEqual(received, [.snap, .clap])

        // Simulated analyzer failure stops monitoring and allows clean retry.
        monitor.simulateFailure()
        XCTAssertEqual(failures, 1)
        XCTAssertFalse(monitor.isMonitoring)

        monitor.start(onCue: { received.append($0) }, onFailure: { failures += 1 })
        XCTAssertTrue(monitor.isMonitoring)
        monitor.feedClassification(AudioClassificationFrame(timestamp: 5.0, topIdentifier: "finger_snapping", topConfidence: 0.995))
        monitor.feedClassification(AudioClassificationFrame(timestamp: 5.1, topIdentifier: "finger_snapping", topConfidence: 0.995))
        XCTAssertEqual(received, [.snap, .clap, .snap])
        monitor.stop()
    }

    @MainActor
    func testGeneralizedNonverbalCuesUncertaintyAndRepeatedSignals() {
        let monitor = SoundMonitor()
        var events: [AudioTriggerEvent] = []
        let watched: Set<AudioCueKind> = [.snap, .clap, .cough, .whistle, .custom("knock")]

        monitor.start(
            watching: watched,
            sourcePath: .recordedFile("controlled-cues.wav"),
            config: .default,
            onEvent: { events.append($0) },
            onFailure: { XCTFail("Unexpected failure") }
        )

        // Isolated cough / throat clearing fires once across three overlapping windows.
        monitor.feedClassification(AudioClassificationFrame(timestamp: 0.5, topIdentifier: "cough", topConfidence: 0.92))
        monitor.feedClassification(AudioClassificationFrame(timestamp: 0.6, topIdentifier: "cough", topConfidence: 0.94))
        monitor.feedClassification(AudioClassificationFrame(timestamp: 0.7, topIdentifier: "cough", topConfidence: 0.95))
        XCTAssertEqual(events.count, 1)
        XCTAssertEqual(events[0].cue, .cough)
        XCTAssertEqual(events[0].certainty, .high)

        // Background music exceeding suppression threshold does not false-positive under default config.
        monitor.feedClassification(AudioClassificationFrame(
            timestamp: 2.0, topIdentifier: "finger_snapping", topConfidence: 0.995,
            competingIdentifier: "music", competingConfidence: 0.60, musicConfidence: 0.60
        ))
        monitor.feedClassification(AudioClassificationFrame(
            timestamp: 2.1, topIdentifier: "finger_snapping", topConfidence: 0.995,
            competingIdentifier: "music", competingConfidence: 0.60, musicConfidence: 0.60
        ))
        XCTAssertEqual(events.count, 1)

        // Repeated cough after cooldown fires as a distinct event with a new UUID.
        monitor.feedClassification(AudioClassificationFrame(timestamp: 3.0, topIdentifier: "cough", topConfidence: 0.72))
        monitor.feedClassification(AudioClassificationFrame(timestamp: 3.1, topIdentifier: "cough", topConfidence: 0.74))
        XCTAssertEqual(events.count, 2)
        XCTAssertNotEqual(events[0].id, events[1].id)
        XCTAssertEqual(events[1].certainty, .moderate)
        XCTAssertNotNil(events[1].uncertaintyNote)

        // Custom identifier ("knock") is supported without modifying Rule.swift.
        monitor.feedClassification(AudioClassificationFrame(timestamp: 4.5, topIdentifier: "knock", topConfidence: 0.92))
        monitor.feedClassification(AudioClassificationFrame(timestamp: 4.6, topIdentifier: "knock", topConfidence: 0.93))
        XCTAssertEqual(events.count, 3)
        XCTAssertEqual(events[2].cue, .custom("knock"))
        monitor.stop()
    }

    func testUncertainEventsLabeledWhenExplicitlyEnabled() {
        var config = AudioEventGate.Config.default
        config.allowUncertainEvents = true
        var gate = AudioEventGate(config: config)
        let watched: Set<AudioCueKind> = [.snap]

        let first = gate.accept(
            AudioClassificationFrame(
                timestamp: 1.0, topIdentifier: "finger_snapping", topConfidence: 0.995,
                competingIdentifier: "music", competingConfidence: 0.55, musicConfidence: 0.55
            ),
            watching: watched
        )
        XCTAssertNil(first)

        let second = gate.accept(
            AudioClassificationFrame(
                timestamp: 1.1, topIdentifier: "finger_snapping", topConfidence: 0.995,
                competingIdentifier: "music", competingConfidence: 0.55, musicConfidence: 0.55
            ),
            watching: watched
        )
        XCTAssertEqual(second?.certainty, .uncertain)
        XCTAssertTrue(second?.uncertaintyNote?.contains("music") == true)
        XCTAssertTrue(second?.spokenSummary.contains("uncertain") == true)
    }

    func testControlledMediaWavSilenceCancellationAndMissingFile() async throws {
        // 1. Controlled silence WAV file produces zero false positives through real SNAudioStreamAnalyzer.
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("airglide-n11-silence-\(UUID().uuidString).wav")
        defer { try? FileManager.default.removeItem(at: url) }
        let rate = 16000.0
        let format = try XCTUnwrap(AVAudioFormat(standardFormatWithSampleRate: rate, channels: 1))
        let frameCount = AVAudioFrameCount(rate * 1.5)
        let buffer = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frameCount))
        buffer.frameLength = frameCount
        let file = try AVAudioFile(forWriting: url, settings: format.settings)
        try file.write(from: buffer)

        let events = try await SoundMonitor.classifyFile(at: url, cues: [.snap, .clap, .cough])
        XCTAssertTrue(events.isEmpty)

        // 2. Missing file throws UserIssue.
        let missing = FileManager.default.temporaryDirectory.appendingPathComponent("nonexistent-\(UUID().uuidString).wav")
        do {
            _ = try await SoundMonitor.classifyFile(at: missing, cues: [.snap])
            XCTFail("Expected missing file error")
        } catch {
            XCTAssertTrue(error.localizedDescription.contains("not found"))
        }

        // 3. Cancelled task stops before analyzing. The task cancels itself first, so the call cannot finish
        // before the cancellation lands on a fast runner.
        let cancelled = Task {
            withUnsafeCurrentTask { $0?.cancel() }
            return try await SoundMonitor.classifySamples([Float](repeating: 0, count: 16000), rate: 16000, cues: [.snap])
        }
        cancelled.cancel()
        do {
            _ = try await cancelled.value
            XCTFail("Expected CancellationError")
        } catch is CancellationError {
            // Expected.
        }

        // 4. Denied/unavailable access statuses surface actionable messages.
        XCTAssertNil(AudioAccessStatus.authorized.issueMessage)
        XCTAssertNotNil(AudioAccessStatus.denied.issueMessage)
        XCTAssertNotNil(AudioAccessStatus.restricted.issueMessage)
        XCTAssertNotNil(AudioAccessStatus.noDevice.issueMessage)
    }

    // MARK: - SD-18: Audio, visual and deictic signals

    @MainActor
    func testDeicticGroundingOutOfFrameAndNonBiometricLabels() throws {
        let grounding = SceneGrounding()
        let preview = VisibleSource(
            appName: "Photo Booth",
            windowTitle: "Notebook Recipe Preview",
            kind: .cameraPreview,
            frame: CGRect(x: 100, y: 100, width: 640, height: 480),
            outOfFramePortions: ["bottom two ingredient lines cropped"],
            usesHostCameraIndicator: true
        )
        XCTAssertTrue(preview.observationPathNote.contains("does not identify the full observation path"))

        let snapshot = SceneSnapshot(
            timestamp: 26.5,
            visibleSources: [preview],
            pointerLocation: CGPoint(x: 300, y: 250),
            activeSourceID: preview.id
        )
        let grounded = try XCTUnwrap(grounding.resolve("Can you read this recipe?", in: snapshot))
        XCTAssertEqual(grounded.resolvedSource?.id, preview.id)
        XCTAssertEqual(grounded.outOfFramePortions, ["bottom two ingredient lines cropped"])
        XCTAssertEqual(grounded.certainty, .moderate)
        XCTAssertTrue(grounded.uncertaintyNote?.contains("portions outside frame") == true)

        // User-supplied labels with verbal correction and clearing; never verified identity.
        grounding.setLabel(name: "Luke", slot: .right, region: CGRect(x: 420, y: 100, width: 320, height: 480))
        grounding.setLabel(name: "Rian", slot: .left, region: CGRect(x: 100, y: 100, width: 320, height: 480))
        XCTAssertTrue(grounding.correctLabel(from: "Rian", to: "Ryan"))

        let snapAudio = AudioTriggerEvent(cue: .snap, confidence: 0.995, certainty: .high, timestamp: 26.2)
        let personSnapshot = SceneSnapshot(
            timestamp: 26.8,
            visibleSources: [preview],
            pointerLocation: CGPoint(x: 500, y: 240),
            recentAudioEvent: snapAudio,
            activeSourceID: preview.id
        )
        let personRef = try XCTUnwrap(grounding.resolve("Label that person on the right", in: personSnapshot))
        XCTAssertEqual(personRef.resolvedLabel?.name, "Luke")
        XCTAssertEqual(personRef.resolvedLabel?.provenance.isVerifiedIdentity, false)
        XCTAssertEqual(personRef.pairedAudioEvent?.id, snapAudio.id)
        XCTAssertTrue(personRef.identityNote?.contains("not biometric") == true)

        grounding.clearLabels()
        XCTAssertTrue(grounding.labels.isEmpty)
    }

    // MARK: - SD-19: Finger snap mapped to Send

    @MainActor
    func testSnapMappedToSendRequiresReviewOneShotAndTargetCheck() {
        let engine = EventTriggerEngine()
        let mailTarget = TriggerTargetContext(appName: "Mail", windowTitle: "Re: Demo Draft")
        let sendTrigger = EventTrigger(
            condition: .audio(.snap, minimumCertainty: .moderate),
            action: "Hit send",
            cooldown: 0.8,
            expectedTarget: mailTarget
        )
        engine.register(sendTrigger)

        let snap1 = AudioTriggerEvent(cue: .snap, confidence: 0.995, certainty: .high, timestamp: 90.945)

        // Wrong active app/target refuses to fire.
        let wrongTarget = TriggerTargetContext(appName: "Notes", windowTitle: "Scratch")
        let refused = engine.evaluate(.audio(snap1), activeTarget: wrongTarget, now: 91.0)
        if case .rejected(let reason, _) = refused {
            XCTAssertEqual(reason, .targetChanged(expected: mailTarget, actual: wrongTarget))
        } else {
            XCTFail("Expected targetChanged rejection")
        }

        // Correct Mail draft target matches, but stops before commitment (requiresReview == true).
        let snap2 = AudioTriggerEvent(cue: .snap, confidence: 0.996, certainty: .high, timestamp: 92.0)
        let decision = engine.evaluate(.audio(snap2), activeTarget: mailTarget, now: 92.1)
        if case .fire(let trigger, _, let requiresReview, let trace) = decision {
            XCTAssertEqual(trigger.id, sendTrigger.id)
            XCTAssertTrue(requiresReview)
            XCTAssertEqual(trace.transientTimestamp, 92.0)
            XCTAssertEqual(trace.markerTimestamp, 92.1)
            XCTAssertNil(trace.dispatchedTimestamp)
            XCTAssertFalse(trace.sentFeedbackObserved)
        } else {
            XCTFail("Expected fire decision awaiting review")
        }

        // Duplicate delivery of the exact same event ID is rejected (one authorized event fires once).
        let duplicate = engine.evaluate(.audio(snap2), activeTarget: mailTarget, now: 92.2)
        if case .rejected(let reason, _) = duplicate {
            XCTAssertEqual(reason, .duplicateEvent(snap2.id))
        } else {
            XCTFail("Expected duplicateEvent rejection")
        }

        // Approval succeeds once when target still matches; second approval is rejected.
        let approved = engine.approvePending(signalID: snap2.id, activeTarget: mailTarget, at: 92.5)
        if case .fire(_, _, let requiresReview, let trace) = approved {
            XCTAssertFalse(requiresReview)
            XCTAssertEqual(trace.reviewApproved, true)
            XCTAssertEqual(trace.dispatchedTimestamp, 92.5)
        } else {
            XCTFail("Expected single approved execution")
        }
        engine.recordOutcome(signalID: snap2.id, outcome: "draft exited (controlled fixture)", sentFeedbackObserved: false)

        let secondApproval = engine.approvePending(signalID: snap2.id, activeTarget: mailTarget, at: 92.6)
        if case .rejected(let reason, _) = secondApproval {
            XCTAssertEqual(reason, .duplicateEvent(snap2.id))
        } else {
            XCTFail("Expected second approval to be rejected")
        }

        // Harmless visible action dispatches without consequential review.
        let harmlessEngine = EventTriggerEngine()
        let harmlessRule = Rule(trigger: .sound(.snap), task: "Exit full screen")
        harmlessEngine.sync(rules: [harmlessRule])
        let snap3 = AudioTriggerEvent(cue: .snap, confidence: 0.996, certainty: .high, timestamp: 100.0)
        let harmlessDecision = harmlessEngine.evaluate(.audio(snap3), now: 100.1)
        if case .fire(_, _, let requiresReview, let trace) = harmlessDecision {
            XCTAssertFalse(requiresReview)
            XCTAssertEqual(trace.dispatchedTimestamp, 100.1)
        } else {
            XCTFail("Expected harmless action to dispatch")
        }

        // Repeated snap within cooldown is rejected; after cooldown fires cleanly.
        let tooSoon = AudioTriggerEvent(cue: .snap, confidence: 0.996, certainty: .high, timestamp: 100.4)
        if case .rejected(.cooldownActive, _) = harmlessEngine.evaluate(.audio(tooSoon), now: 100.4) {
            // Expected.
        } else {
            XCTFail("Expected cooldownActive rejection")
        }
        let afterCooldown = AudioTriggerEvent(cue: .snap, confidence: 0.996, certainty: .high, timestamp: 101.2)
        if case .fire = harmlessEngine.evaluate(.audio(afterCooldown), now: 101.2) {
            // Expected.
        } else {
            XCTFail("Expected repeated snap after cooldown to fire")
        }

        // Pausing and removing stops further firing.
        harmlessEngine.pause(id: harmlessRule.id)
        let pausedSnap = AudioTriggerEvent(cue: .snap, confidence: 0.996, certainty: .high, timestamp: 103.0)
        if case .rejected(.triggerPaused, _) = harmlessEngine.evaluate(.audio(pausedSnap), now: 103.0) {
            // Expected.
        } else {
            XCTFail("Expected triggerPaused rejection")
        }
    }

    // MARK: - SD-20: Conditional photo, score and winning move

    @MainActor
    func testConditionalPhotoRPSScoringTieOtherPlayerAndPositionSwap() {
        let photoBooth = VisibleSource(
            appName: "Photo Booth",
            windowTitle: "Photo Booth",
            kind: .cameraPreview,
            frame: CGRect(x: 0, y: 0, width: 800, height: 600),
            usesHostCameraIndicator: true
        )
        let session = ConditionalPhotoSession(
            leftPlayer: "Ryan",
            rightPlayer: "Luke",
            photoTargetPlayer: "Luke",
            useCountdown: false
        )

        // Round 1: Luke (right) plays scissors, Ryan (left) plays paper -> Luke wins 1-0, photo without countdown.
        let round1ID = UUID()
        let round1 = session.evaluate(RPSObservation(
            roundID: round1ID,
            timestamp: 314.9,
            posesBySlot: [
                .left: PoseEstimate(move: .paper, confidence: 0.93),
                .right: PoseEstimate(move: .scissors, confidence: 0.95)
            ],
            source: photoBooth
        ))
        XCTAssertTrue(round1.shouldCapturePhoto)
        XCTAssertFalse(round1.useCountdown)
        XCTAssertEqual(round1.scores, ["Luke": 1, "Ryan": 0])
        XCTAssertEqual(round1.winningMoveDrawing, .scissors)

        // Duplicate frame for same round must NOT double-fire photo or score.
        let round1Dup = session.evaluate(RPSObservation(
            roundID: round1ID,
            timestamp: 315.0,
            posesBySlot: [
                .left: PoseEstimate(move: .paper, confidence: 0.93),
                .right: PoseEstimate(move: .scissors, confidence: 0.95)
            ],
            source: photoBooth
        ))
        XCTAssertTrue(round1Dup.duplicateIgnored)
        XCTAssertFalse(round1Dup.shouldCapturePhoto)
        XCTAssertEqual(round1Dup.scores, ["Luke": 1, "Ryan": 0])

        // Round 2: Luke plays rock, Ryan plays scissors -> Luke wins 2-0, photo without countdown, drawing rock.
        let round2 = session.evaluate(RPSObservation(
            timestamp: 322.5,
            posesBySlot: [
                .left: PoseEstimate(move: .scissors, confidence: 0.91),
                .right: PoseEstimate(move: .rock, confidence: 0.94)
            ],
            source: photoBooth
        ))
        XCTAssertTrue(round2.shouldCapturePhoto)
        XCTAssertEqual(round2.scores, ["Luke": 2, "Ryan": 0])
        XCTAssertEqual(round2.winningMoveDrawing, .rock)

        // Tie (rock vs rock): NO photo, scores unchanged.
        let tie = session.evaluate(RPSObservation(
            timestamp: 330.0,
            posesBySlot: [
                .left: PoseEstimate(move: .rock, confidence: 0.92),
                .right: PoseEstimate(move: .rock, confidence: 0.92)
            ],
            source: photoBooth
        ))
        XCTAssertEqual(tie.outcome, .tie(move: .rock))
        XCTAssertFalse(tie.shouldCapturePhoto)
        XCTAssertNil(tie.winningMoveDrawing)
        XCTAssertEqual(tie.scores, ["Luke": 2, "Ryan": 0])

        // Other player (Ryan) wins: NO photo, Ryan increments 0->1, Luke stays 2.
        let ryanWins = session.evaluate(RPSObservation(
            timestamp: 336.0,
            posesBySlot: [
                .left: PoseEstimate(move: .paper, confidence: 0.90),
                .right: PoseEstimate(move: .rock, confidence: 0.90)
            ],
            source: photoBooth
        ))
        XCTAssertFalse(ryanWins.shouldCapturePhoto)
        XCTAssertNil(ryanWins.winningMoveDrawing)
        XCTAssertEqual(ryanWins.scores, ["Luke": 2, "Ryan": 1])

        // Uncertain / out-of-frame pose: NO photo, labeled uncertain, scores unchanged.
        let uncertain = session.evaluate(RPSObservation(
            timestamp: 340.0,
            posesBySlot: [
                .left: PoseEstimate(move: .paper, confidence: 0.90),
                .right: PoseEstimate(move: .scissors, confidence: 0.45, isOutOfFrame: true)
            ],
            source: photoBooth
        ))
        XCTAssertFalse(uncertain.shouldCapturePhoto)
        XCTAssertEqual(uncertain.certainty, .uncertain)
        XCTAssertTrue(uncertain.uncertaintyNote?.contains("out of frame") == true)
        XCTAssertEqual(uncertain.scores, ["Luke": 2, "Ryan": 1])

        // Swapped positions: Luke moves to left, Ryan to right -> Luke winning on left still triggers photo.
        session.swapPlayerPositions()
        let afterSwap = session.evaluate(RPSObservation(
            timestamp: 348.0,
            posesBySlot: [
                .left: PoseEstimate(move: .scissors, confidence: 0.94),
                .right: PoseEstimate(move: .paper, confidence: 0.91)
            ],
            source: photoBooth
        ))
        XCTAssertTrue(afterSwap.shouldCapturePhoto)
        XCTAssertEqual(afterSwap.scores, ["Luke": 3, "Ryan": 1])
        XCTAssertEqual(afterSwap.winningMoveDrawing, .scissors)

        // Bridges cleanly into EventTriggerEngine.
        let engine = EventTriggerEngine()
        engine.register(EventTrigger(condition: .gameWinner(player: "Luke"), action: "Take photo without countdown"))
        if let signal = afterSwap.toTriggerSignal(timestamp: 348.0),
           case .fire(_, _, let requiresReview, _) = engine.evaluate(signal, now: 348.1) {
            XCTAssertFalse(requiresReview)
        } else {
            XCTFail("Expected gameWinner signal to match EventTriggerEngine")
        }
    }

    // MARK: - SD-53: Nonverbal audio and remote speech

    @MainActor
    func testNonverbalAudioReplyAndStrictNonIdentityBoundary() {
        let tracker = SpeakerContextTracker()
        let mixedPath = AudioSourcePath.mixedOrUnknown("Shared demo Mac mic with remote call speaker return")

        let greeting = tracker.hearingReply(for: "Hey Skydive, can you hear me?", sourcePath: mixedPath, at: 4453.0)
        XCTAssertTrue(greeting.writtenText.contains("cannot verify"))
        XCTAssertFalse(greeting.identityStatus.isVerified)
        XCTAssertFalse(greeting.identityStatus.authorizesAction)

        let alexStatus = tracker.recordSelfIdentification("Alex", sourcePath: mixedPath, at: 4462.0)
        XCTAssertFalse(alexStatus.isVerified)
        XCTAssertFalse(alexStatus.authorizesAction)

        let assentStatus = tracker.recordVerbalAssent(claimedSpeaker: "Peter", note: "sure, go ahead", at: 4670.0)
        XCTAssertFalse(assentStatus.isVerified)
        XCTAssertFalse(assentStatus.authorizesAction)

        // Isolated non-word cough / throat-clear produces written acknowledgment without claiming identity.
        let coughEvent = AudioTriggerEvent(
            cue: .cough,
            confidence: 0.92,
            certainty: .high,
            timestamp: 4493.5,
            sourcePath: mixedPath
        )
        let coughReply = tracker.nonverbalReply(for: coughEvent)
        XCTAssertEqual(coughReply.writtenText, "I heard you clear your throat / cough.")
        XCTAssertEqual(coughReply.sourcePath, mixedPath)
        XCTAssertFalse(coughReply.identityStatus.isVerified)
        XCTAssertEqual(tracker.returnAudioPaths.count, 3)

        // Disconnect clears conversational context.
        tracker.disconnect()
        XCTAssertTrue(tracker.claimedSpeakers.isEmpty)
        XCTAssertTrue(tracker.humanAssentNotes.isEmpty)
    }
}
