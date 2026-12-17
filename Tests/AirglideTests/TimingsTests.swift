import XCTest
@testable import Airglide

/// Request timings: token counts as each provider reports them, records built from fixed times,
/// the written line, and the recorder that follows requests through tasks and queues.
final class TimingsTests: XCTestCase {
    private let launch = TimingLaunch(id: "launch1", appVersion: "9.9.9", macOS: "Version 15.0 (Build 24A335)",
                                      hardware: "Mac15,3", chip: "Apple M3")
    private let origin = ContinuousClock.now
    private let wallClock = Date(timeIntervalSince1970: 1_800_000_000)

    private func at(_ milliseconds: Int) -> ContinuousClock.Instant {
        origin + .milliseconds(milliseconds)
    }

    private func marks(_ text: String, source: TimingMarks.Source = .typed, transcript: Int = 0) -> TimingMarks {
        TimingMarks(request: 1, wallClock: wallClock, text: text, source: source, transcript: at(transcript))
    }

    private func call(sent: Int, received: Int?, status: Int = 200, response: String? = nil,
                      screenshots: Int = 0) -> ModelCallMarks {
        var call = ModelCallMarks(provider: "chat", model: "test-model", sent: at(sent),
                                  bytesSent: 1_000 + screenshots * 400_000, screenshotBytes: screenshots * 400_000,
                                  screenshots: screenshots)
        if let received {
            call.received = at(received)
            call.status = status
            call.bytesReceived = 300
            if (200...299).contains(status) { call.response = Data((response ?? "{}").utf8) }
        }
        return call
    }

    private func usage(_ input: Int, _ output: Int) -> String {
        #"{"choices":[{"message":{"content":"{}"}}],"usage":{"prompt_tokens":\#(input),"completion_tokens":\#(output)}}"#
    }

    // MARK: Token counts

    func testOpenAIUsageCountsInputOutputCachedAndReasoningTokens() {
        let body = #"{"choices":[{"message":{"content":"{}"}}],"usage":{"prompt_tokens":1200,"completion_tokens":40,"total_tokens":1240,"prompt_tokens_details":{"cached_tokens":1024},"completion_tokens_details":{"reasoning_tokens":12}}}"#
        XCTAssertEqual(TokenUsage(Data(body.utf8)),
                       TokenUsage(input: 1200, output: 40, cachedInput: 1024, reasoning: 12, total: 1240))
    }

    func testMessagesUsageCountsInputOutputAndCacheTokens() {
        let body = #"{"content":[{"type":"text","text":"{}"}],"usage":{"input_tokens":310,"output_tokens":22,"cache_read_input_tokens":2048,"cache_creation_input_tokens":0}}"#
        XCTAssertEqual(TokenUsage(Data(body.utf8)),
                       TokenUsage(input: 310, output: 22, cachedInput: 2048, cacheWrite: 0))
    }

    func testGeminiUsageCountsPromptCandidatesThoughtsAndTotal() {
        let body = #"{"candidates":[{"content":{"parts":[{"text":"{}"}]}}],"usageMetadata":{"promptTokenCount":1500,"candidatesTokenCount":30,"thoughtsTokenCount":200,"totalTokenCount":1730,"promptTokensDetails":[{"modality":"IMAGE","tokenCount":1290}]}}"#
        XCTAssertEqual(TokenUsage(Data(body.utf8)),
                       TokenUsage(input: 1500, output: 30, reasoning: 200, total: 1730))
    }

    func testResponsesWithoutCountsReportNone() {
        // A local server or a custom endpoint that sends no counts.
        let local = #"{"choices":[{"finish_reason":"stop","message":{"content":"{}"}}]}"#
        XCTAssertNil(TokenUsage(Data(local.utf8)))
        XCTAssertNil(TokenUsage(Data(#"{"step":{"action":"done","message":"Ready"}}"#.utf8)))
        XCTAssertNil(TokenUsage(Data(#"{"usage":{}}"#.utf8)))
        XCTAssertNil(TokenUsage(Data("Ready".utf8)))
        XCTAssertNil(TokenUsage(Data(#"[{"usage":{"input_tokens":5}}]"#.utf8)))
        XCTAssertNil(TokenUsage(Data()))
    }

    func testMalformedCountsAreLeftOutNotGuessed() {
        XCTAssertNil(TokenUsage(Data(#"{"usage":{"prompt_tokens":"1200","completion_tokens":"40"}}"#.utf8)))
        let mixed = #"{"usage":{"input_tokens":-3,"output_tokens":7.5,"cache_read_input_tokens":true,"cache_creation_input_tokens":12}}"#
        XCTAssertNil(TokenUsage(Data(mixed.utf8)))
        let partial = #"{"usageMetadata":{"promptTokenCount":900,"candidatesTokenCount":null,"totalTokenCount":"lots"}}"#
        XCTAssertEqual(TokenUsage(Data(partial.utf8)), TokenUsage(input: 900))
        XCTAssertNil(TokenUsage(Data(#"{"usage":12}"#.utf8)))
        XCTAssertNil(TokenUsage(Data(#"{"usage":[1,2]}"#.utf8)))
    }

    func testAnyProviderIsReadForEveryKnownShape() {
        // A proxy or custom endpoint may answer in another provider's shape. Chat Completions counts come first.
        XCTAssertEqual(TokenUsage(Data(#"{"usage":{"input_tokens":5,"output_tokens":1}}"#.utf8)), TokenUsage(input: 5, output: 1))
        XCTAssertEqual(TokenUsage(Data(#"{"usageMetadata":{"promptTokenCount":8}}"#.utf8)), TokenUsage(input: 8))
        XCTAssertEqual(TokenUsage(Data(#"{"usage":{"prompt_tokens":3,"input_tokens":9}}"#.utf8)), TokenUsage(input: 3))
        XCTAssertEqual(TokenUsage(Data(#"{"usage":{"total_tokens":40}}"#.utf8)), TokenUsage(total: 40))
    }

    // MARK: Records from fixed times

    func testSpokenVisionRequestWithEveryMark() {
        var m = marks("click the blue button", source: .spoken, transcript: 2300)
        m.speechStart = at(0)
        m.lastWords = at(1500)
        m.endOfSpeech = at(2300)
        m.route = "model"
        m.started = at(2302)
        m.calls = [call(sent: 2600, received: 4900, response: usage(1500, 40), screenshots: 1),
                   call(sent: 5400, received: 7000, response: usage(1600, 30), screenshots: 1)]
        m.firstInput = at(5100)
        m.firstChange = at(5350)
        m.replyShown = at(7010)
        m.speechRequested = at(7011)
        m.speechStarted = at(7400)
        m.finished = at(7010)
        m.outcome = .done
        m.replyCharacters = 12
        let record = TimingRecord(m, launch: launch)
        XCTAssertEqual(record.route, "vision")
        XCTAssertEqual(record.source, "spoken")
        XCTAssertEqual(record.marks, TimingRecord.Marks(speechStart: 0, lastWords: 1500, endOfSpeech: 2300, transcript: 2300,
                                                        started: 2302, plan: 4900, firstAction: 5100, replyShown: 7010,
                                                        speechStarted: 7400, finished: 7010))
        XCTAssertEqual(record.firstActionKind, "input")
        let durations = record.durations
        XCTAssertEqual(durations.lastWordsToEndOfSpeech, 800)
        XCTAssertEqual(durations.endOfSpeechToTranscript, 0)
        XCTAssertEqual(durations.transcriptToStarted, 2)
        XCTAssertEqual(durations.transcriptToPlan, 2600)
        XCTAssertEqual(durations.planToFirstAction, 200)
        XCTAssertEqual(durations.planToFirstActionWithoutReview, 200)
        XCTAssertEqual(durations.endOfSpeechToFirstAction, 2800)
        XCTAssertEqual(durations.transcriptToFirstAction, 2800)
        XCTAssertEqual(durations.replyToSpeech, 390)
        XCTAssertEqual(durations.total, 4710)
        XCTAssertEqual(durations.totalWithoutReview, 4710)
        XCTAssertEqual(durations.startedToFirstCall, 298)
        XCTAssertEqual(durations.modelWait, 3900)
        XCTAssertEqual(durations.reviewWait, 0)
        XCTAssertNil(durations.queueWait)
        XCTAssertNil(durations.lastSoundToTranscript)
        XCTAssertEqual(record.screenshots, 2)
        XCTAssertEqual(record.tokens, TokenUsage(input: 3100, output: 70))
        XCTAssertEqual(record.usage, "reported")
        XCTAssertEqual(record.time, wallClock.addingTimeInterval(-2.3))
        XCTAssertEqual(record.summary, "timings: request 1 route=vision done · speech→transcript 0 ms, transcript→plan 2600 ms, plan→first action 200 ms, total 4710 ms · calls 2, screenshots 2, tokens in 3100 out 70")
    }

    func testTypedRequestHasNoSpeechMarks() {
        var m = marks("what time is it")
        m.route = "model"
        m.started = at(1)
        m.calls = [call(sent: 3, received: 1203,
                        response: #"{"usage":{"prompt_tokens":90,"completion_tokens":9,"total_tokens":99}}"#)]
        m.replyShown = at(1205)
        m.finished = at(1205)
        m.outcome = .done
        m.replyCharacters = 18
        let record = TimingRecord(m, launch: launch)
        XCTAssertEqual(record.source, "typed")
        XCTAssertEqual(record.route, "text_answer")
        XCTAssertNil(record.marks.speechStart)
        XCTAssertNil(record.marks.endOfSpeech)
        XCTAssertNil(record.durations.endOfSpeechToTranscript)
        XCTAssertNil(record.durations.endOfSpeechToFirstAction)
        XCTAssertEqual(record.durations.transcriptToPlan, 1203)
        XCTAssertEqual(record.durations.planToFirstAction, 2)
        XCTAssertEqual(record.durations.transcriptToFirstAction, 1205)
        XCTAssertEqual(record.durations.total, 1205)
        XCTAssertEqual(record.firstActionKind, "reply")
        XCTAssertEqual(record.time, wallClock)
        XCTAssertEqual(record.tokens, TokenUsage(input: 90, output: 9, total: 99))
        XCTAssertTrue(record.summary.contains("speech→transcript n/a, transcript→plan 1203 ms"))
    }

    func testMarksThatNeverHappenedLeaveTheirDurationsEmpty() {
        var m = marks("open safari")
        m.outcome = .cancelled
        let record = TimingRecord(m, launch: launch)
        XCTAssertEqual(record.marks, TimingRecord.Marks(transcript: 0))
        XCTAssertEqual(record.durations, TimingRecord.Durations(reviewWait: 0, keyRead: 0, catalogScan: 0))
        XCTAssertNil(record.firstActionKind)
        XCTAssertEqual(record.route, "built_in")
        XCTAssertEqual(record.outcome, "cancelled")
        XCTAssertEqual(record.usage, "none")
        XCTAssertEqual(record.summary, "timings: request 1 route=built_in cancelled · speech→transcript n/a, transcript→plan n/a, plan→first action n/a, total n/a · calls 0")
    }

    func testFailedRequestKeepsTheMessageShown() throws {
        var m = marks("summarize this page")
        m.route = "model"
        m.started = at(2)
        m.calls = [call(sent: 400, received: 900, status: 429)]
        m.outcome = .failed
        m.message = "Rate limit reached. Try again in 20 seconds."
        m.finished = at(905)
        let record = TimingRecord(m, launch: launch)
        XCTAssertEqual(record.outcome, "failed")
        XCTAssertEqual(record.message, "Rate limit reached. Try again in 20 seconds.")
        XCTAssertNil(record.marks.plan)
        XCTAssertNil(record.durations.transcriptToPlan)
        XCTAssertEqual(record.durations.total, 905)
        XCTAssertEqual(record.calls.first?.status, 429)
        XCTAssertEqual(record.usage, "none")
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(record.line.utf8)) as? [String: Any])
        let first = try XCTUnwrap((object["calls"] as? [[String: Any]])?.first)
        XCTAssertEqual(first["usage"] as? String, "no answer")
        XCTAssertTrue(first["input_tokens"] is NSNull)
    }

    func testCancelledRequestStopsAtItsLastMark() {
        var m = marks("open safari and play music")
        m.route = "open_app"
        m.started = at(1)
        m.firstChange = at(700)
        m.outcome = .cancelled
        m.finished = at(900)
        let record = TimingRecord(m, launch: launch)
        XCTAssertEqual(record.outcome, "cancelled")
        XCTAssertEqual(record.firstActionKind, "desktop_change")
        XCTAssertEqual(record.marks.plan, 1)
        XCTAssertEqual(record.durations.planToFirstAction, 699)
        XCTAssertEqual(record.durations.total, 900)
        XCTAssertNil(record.durations.modelWait)
    }

    func testSeveralCallsSumTheirTokensAndPlanOnTheLastAnswerBeforeTheFirstAction() {
        // The first answer could not be used and a second call was made before anything happened on screen.
        var m = marks("open the downloads folder")
        m.route = "model"
        m.started = at(1)
        m.calls = [call(sent: 10, received: 1000, response: usage(100, 10), screenshots: 1),
                   call(sent: 1100, received: 1900, response: usage(120, 12), screenshots: 1),
                   call(sent: 3000, received: 3500, screenshots: 1)]
        m.firstInput = at(2000)
        m.replyShown = at(3600)
        m.outcome = .done
        m.finished = at(3600)
        let record = TimingRecord(m, launch: launch)
        XCTAssertEqual(record.marks.plan, 1900)
        XCTAssertEqual(record.durations.transcriptToPlan, 1900)
        XCTAssertEqual(record.durations.planToFirstAction, 100)
        XCTAssertEqual(record.durations.modelWait, 990 + 800 + 500)
        XCTAssertEqual(record.tokens, TokenUsage(input: 220, output: 22))
        XCTAssertEqual(record.usage, "partly reported")
        XCTAssertEqual(record.calls.map(\.usage), [TokenUsage(input: 100, output: 10), TokenUsage(input: 120, output: 12), nil])
        XCTAssertEqual(record.screenshots, 3)
        XCTAssertTrue(record.summary.hasSuffix("calls 3, screenshots 3, tokens in 220 out 22 (partly reported)"))
    }

    func testCallsThatSendNoCountsAreNotReported() {
        var m = marks("write a note saying hello")
        m.route = "tools_planner"
        m.started = at(1)
        m.calls = [call(sent: 2, received: 800, response: #"{"choices":[]}"#)]
        m.firstChange = at(1200)
        m.outcome = .done
        m.finished = at(1300)
        let record = TimingRecord(m, launch: launch)
        XCTAssertEqual(record.usage, "not reported")
        XCTAssertEqual(record.tokens, TokenUsage())
        XCTAssertTrue(record.summary.hasSuffix("calls 1, tokens not reported"))
    }

    func testBuiltInCommandPlansWhenItStarts() {
        var m = marks("listen in mandarin")
        m.started = at(3)
        m.finished = at(3)
        m.outcome = .done
        m.message = "普通话"
        let record = TimingRecord(m, launch: launch)
        XCTAssertEqual(record.route, "built_in")
        XCTAssertEqual(record.marks.plan, 3)
        XCTAssertEqual(record.durations.transcriptToPlan, 3)
        XCTAssertNil(record.durations.planToFirstAction)
        XCTAssertEqual(record.usage, "none")
    }

    func testQueuedRequestCountsItsWait() {
        var m = marks("open safari")
        m.queued = true
        m.route = "open_app"
        m.started = at(4000)
        m.firstChange = at(4600)
        m.reviews = [at(4100)...at(4400), at(4450)...at(5650)]
        m.outcome = .done
        m.finished = at(4700)
        let record = TimingRecord(m, launch: launch)
        XCTAssertEqual(record.durations.queueWait, 4000)
        XCTAssertEqual(record.durations.reviewWait, 1500)
        XCTAssertEqual(record.durations.transcriptToPlan, 4000)
        XCTAssertEqual(record.durations.planToFirstActionWithoutReview, 600 - 300 - 150)
        XCTAssertEqual(record.reviews, 2)
        XCTAssertEqual(record.marks.reviewShown, 4100)
        XCTAssertEqual(record.marks.reviewResolved, 5650)
    }

    func testReviewTimeIsLeftOutWhereAsked() {
        var m = marks("press the save button", source: .spoken, transcript: 1800)
        m.speechStart = at(0)
        m.lastWords = at(1000)
        m.lastSound = at(1100)
        m.deadline = at(1900)
        m.endOfSpeech = at(1800)
        m.route = "model"
        m.started = at(1802)
        m.calls = [call(sent: 1900, received: 3000, response: usage(900, 20), screenshots: 1)]
        m.pointerShown = at(3100)
        m.reviews = [at(3200)...at(7200)]
        m.firstInput = at(7400)
        m.outcome = .done
        m.finished = at(9000)
        let record = TimingRecord(m, launch: launch)
        let durations = record.durations
        XCTAssertEqual(record.marks.pointerShown, 3100)
        XCTAssertEqual(record.marks.reviewShown, 3200)
        XCTAssertEqual(record.marks.reviewResolved, 7200)
        XCTAssertEqual(durations.reviewWait, 4000)
        XCTAssertEqual(durations.planToFirstAction, 4400)
        XCTAssertEqual(durations.planToFirstActionWithoutReview, 400)
        XCTAssertEqual(durations.endOfSpeechToFirstAction, 5600)
        XCTAssertEqual(durations.endOfSpeechToFirstActionWithoutReview, 1600)
        XCTAssertEqual(durations.lastSoundToTranscript, 700)
        XCTAssertEqual(durations.lastSoundToFirstAction, 6300)
        XCTAssertEqual(durations.lastSoundToFirstActionWithoutReview, 2300)
        XCTAssertEqual(durations.lastWordsToDeadline, 900)
        XCTAssertEqual(durations.deadlineToTranscript, -100)
        XCTAssertEqual(durations.total, 7200)
        XCTAssertEqual(durations.totalWithoutReview, 3200)
    }

    func testFrameSizeIsReadFromTheJPEGHeader() {
        let baseline = Timings.jpegSize(Self.jpeg(width: 1440, height: 900))
        XCTAssertEqual(baseline?.width, 1440)
        XCTAssertEqual(baseline?.height, 900)
        let progressive = Timings.jpegSize(Self.jpeg(width: 1600, height: 1034, frame: 0xC2))
        XCTAssertEqual(progressive?.width, 1600)
        XCTAssertEqual(progressive?.height, 1034)
        XCTAssertNil(Timings.jpegSize(Data("not a picture".utf8)))
        XCTAssertNil(Timings.jpegSize(Data([0xFF, 0xD8, 0xFF, 0xE0, 0x00])))
        XCTAssertNil(Timings.jpegSize(Data()))
    }

    /// A JPEG header with a JFIF segment, a table and a frame of this size, followed by filler.
    static func jpeg(width: Int, height: Int, frame: UInt8 = 0xC0) -> Data {
        var bytes: [UInt8] = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00,
                              0x00, 0x48, 0x00, 0x48, 0x00, 0x00, 0xFF, 0xDB, 0x00, 0x04, 0x00, 0x00]
        bytes += [0xFF, frame, 0x00, 0x11, 0x08, UInt8(height >> 8), UInt8(height & 0xFF), UInt8(width >> 8),
                  UInt8(width & 0xFF), 0x03]
        bytes += [UInt8](repeating: 0x2A, count: 600)
        return Data(bytes)
    }

    func testRouteFollowsTheOrderRunRequestUses() {
        enum Sample { case translation(String) }
        func route(secondary: Bool = false, tool: Any? = nil, edit: Bool = false, click: Bool = false, open: Bool = false,
                   locate: Bool = false, calculate: Bool = false, direct: Bool = false, local: Bool = false,
                   native: Bool = false, movie: Bool = false) -> String {
            Timings.route(secondary: secondary, tool: tool, edit: edit, click: click, open: open, locate: locate,
                          calculate: calculate, direct: direct, local: local, native: native, movie: movie)
        }
        XCTAssertEqual(route(), "model")
        XCTAssertEqual(route(secondary: true, open: true), "other_screen")
        XCTAssertEqual(route(tool: Sample.translation("hola"), edit: true), "tool:translation")
        XCTAssertEqual(route(edit: true, click: true), "focused_edit")
        XCTAssertEqual(route(click: true, open: true), "named_click")
        XCTAssertEqual(route(open: true, locate: true), "open_app")
        XCTAssertEqual(route(locate: true, local: true), "locate_control")
        XCTAssertEqual(route(calculate: true, direct: true), "calculator")
        XCTAssertEqual(route(calculate: true, direct: true, local: true), "mac_command")
        XCTAssertEqual(route(local: true), "tools_planner")
        XCTAssertEqual(route(local: true, movie: true), "movie_edit")
        XCTAssertEqual(route(direct: true, native: true), "mac_command")
        XCTAssertEqual(route(direct: true), "model")
    }

    // MARK: The written line

    func testSpokenRequestsSayWhichPauseApplied() {
        var spoken = marks("scroll down", source: .spoken, transcript: 1000)
        spoken.pause = .milliseconds(400)
        spoken.commandPause = true
        let quick = TimingRecord(spoken, launch: launch)
        XCTAssertEqual(quick.pause, "command")
        XCTAssertEqual(quick.pauseMs, 400)
        spoken.pause = .milliseconds(800)
        spoken.commandPause = false
        XCTAssertEqual(TimingRecord(spoken, launch: launch).pause, "normal")
        XCTAssertEqual(TimingRecord(spoken, launch: launch).pauseMs, 800)
        // A typed request had no pause.
        let typed = TimingRecord(marks("scroll down"), launch: launch)
        XCTAssertNil(typed.pause)
        XCTAssertNil(typed.pauseMs)
    }

    func testLineKeepsItsKeysInAFixedOrder() throws {
        var m = marks("click the blue button", source: .spoken, transcript: 2300)
        m.speechStart = at(0)
        m.lastWords = at(1500)
        m.endOfSpeech = at(2300)
        m.route = "model"
        m.started = at(2302)
        m.calls = [call(sent: 2600, received: 4900, response: usage(1500, 40), screenshots: 1)]
        m.firstInput = at(5100)
        m.replyShown = at(5600)
        m.finished = at(5600)
        m.outcome = .done
        m.replyCharacters = 12
        m.actionPace = "Standard"
        m.lastSound = at(1450)
        m.deadline = at(2300)
        m.finals = [RecognizerFinal(at: at(1200), changed: true), RecognizerFinal(at: at(1700), changed: false)]
        m.automaticActions = false
        m.calls[0].host = "api.example.com"
        m.pause = .milliseconds(800)
        let line = TimingRecord(m, launch: launch).line
        let expected = #"{"request":1,"launch":"launch1","time":"2027-01-15T07:59:57.700Z","source":"spoken","text":"click the blue button","route":"vision","outcome":"done","message":null,"reply_characters":12,"first_action_kind":"input","marks_ms":{"speech_start":0,"last_words":1500,"last_sound":1450,"deadline":2300,"judge_start":null,"judge_end":null,"end_of_speech":2300,"decode_start":null,"decode_end":null,"transcript":2300,"started":2302,"plan":4900,"pointer_shown":null,"review_shown":null,"review_resolved":null,"first_action":5100,"reply_shown":5600,"speech_started":null,"finished":5600},"durations_ms":{"last_words_to_end_of_speech":800,"last_words_to_deadline":800,"deadline_to_transcript":0,"judge":null,"decode":null,"end_of_speech_to_transcript":0,"last_sound_to_transcript":850,"transcript_to_started":2,"transcript_to_plan":2600,"plan_to_first_action":200,"plan_to_first_action_without_review":200,"end_of_speech_to_first_action":2800,"end_of_speech_to_first_action_without_review":2800,"last_sound_to_first_action":3650,"last_sound_to_first_action_without_review":3650,"transcript_to_first_action":2800,"reply_to_speech":null,"total":3300,"total_without_review":3300,"started_to_first_call":298,"model_wait":2300,"review_wait":0,"queue_wait":null,"key_read":0,"catalog_scan":0},"finals":[{"at_ms":1200,"text_changed":true},{"at_ms":1700,"text_changed":false}],"audio_ms":null,"catalog_scanned_while_judging":false,"reviews":0,"provider":"chat","model":"test-model","host":"api.example.com","model_calls":1,"screenshots":1,"captures":0,"ax_scans":0,"key_reads":0,"bytes_sent":401000,"screenshot_bytes_sent":400000,"bytes_received":300,"tokens":{"usage":"reported","input":1500,"output":40,"cached_input":null,"cache_write":null,"reasoning":null,"total":null},"calls":[{"sent_ms":2600,"received_ms":4900,"duration_ms":2300,"status":200,"bytes_sent":401000,"screenshot_bytes_sent":400000,"bytes_received":300,"instruction_characters":null,"build_ms":null,"key_read_ms":null,"capture_ms":null,"capture_width":null,"capture_height":null,"capture_jpeg_bytes":null,"scan_ms":null,"scan_controls":null,"first_byte_ms":null,"http_ms":null,"dns_ms":null,"connect_ms":null,"tls_ms":null,"reused_connection":null,"protocol":null,"usage":"reported","input_tokens":1500,"output_tokens":40,"cached_input_tokens":null,"cache_write_tokens":null,"reasoning_tokens":null,"total_tokens":null}],"action_pace":"Standard","automatic_actions":false,"speech_engine":"apple","pause":"normal","pause_ms":800,"options":[],"app_version":"9.9.9","macos":"Version 15.0 (Build 24A335)","hardware":"Mac15,3","chip":"Apple M3"}"#
        XCTAssertEqual(line, expected)
        XCTAssertNotNil(try JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any])
    }

    func testTextIsEscapedAndTheHomeFolderLeftOut() throws {
        let home = NSHomeDirectory()
        var m = marks("say \"hi\"\tthen open \(home)/Documents/plan.txt\n")
        m.outcome = .failed
        m.message = "Couldn’t open \(home)/Documents/plan.txt."
        let line = TimingRecord(m, launch: launch).line
        XCTAssertFalse(line.contains(home + "/"))
        XCTAssertTrue(line.contains(#""text":"say \"hi\"\tthen open ~/Documents/plan.txt\n""#))
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any])
        XCTAssertEqual(object["text"] as? String, "say \"hi\"\tthen open ~/Documents/plan.txt\n")
        XCTAssertEqual(object["message"] as? String, "Couldn’t open ~/Documents/plan.txt.")
    }

    func testOtherHomeFoldersAreLeftOut() throws {
        let homes = (NSHomeDirectory() as NSString).deletingLastPathComponent
        try XCTSkipIf(homes.count <= 1, "This home folder has no folder of homes around it.")
        let other = homes + "/someone"
        var m = marks("open \(other)/notes.txt and “\(other)”")
        m.outcome = .done
        let record = TimingRecord(m, launch: launch)
        XCTAssertEqual(record.text, "open ~/notes.txt and “~”")
        XCTAssertFalse(record.line.contains(other))
    }

    func testScreenshotBytesAreCountedInEveryBodyShape() throws {
        let jpeg = Data([0xFF, 0xD8, 0xFF, 0xE0] + [UInt8](repeating: 0x2A, count: 900))
        let base64 = jpeg.base64EncodedString()
        XCTAssertTrue(base64.hasPrefix("/9j/"))
        let parts: [[String: Any]] = [["inlineData": ["data": base64]], ["text": "is /9j/ in this text an image?"]]
        let body = try JSONSerialization.data(withJSONObject: ["contents": [["parts": parts]]])
        let written = String(decoding: body, as: UTF8.self)
        let image = written.contains(#"\/9j"#) ? base64.replacingOccurrences(of: "/", with: #"\/"#) : base64
        XCTAssertEqual(Timings.screenshots(in: body).count, 1)
        XCTAssertEqual(Timings.screenshots(in: body).bytes, image.utf8.count)
        let two = #"{"a":"data:image/jpeg;base64,\#(base64)","b":"\#(base64)"}"#
        XCTAssertEqual(Timings.screenshots(in: Data(two.utf8)).count, 2)
        XCTAssertEqual(Timings.screenshots(in: Data(two.utf8)).bytes, base64.utf8.count * 2)
        let escaped = two.replacingOccurrences(of: "/", with: #"\/"#)
        XCTAssertEqual(Timings.screenshots(in: Data(escaped.utf8)).count, 2)
        XCTAssertEqual(Timings.screenshots(in: Data(#"{"text":"\/9j\/4AAQ is short"}"#.utf8)).count, 0)
        XCTAssertEqual(Timings.screenshots(in: Data()).count, 0)
    }

    // MARK: The recorder

    @MainActor
    func testSpokenRequestKeepsItsFinalsJudgementAndCatalogScan() async throws {
        let recorder = TimingRecorder(launch: launch, output: Lines().output)
        recorder.final(RecognizerFinal(at: at(150), changed: true))
        recorder.final(RecognizerFinal(at: at(1200), changed: true))
        recorder.final(RecognizerFinal(at: at(1600), changed: false))
        recorder.judge(started: true, at: at(2300))
        XCTAssertTrue(recorder.scannedWhileJudging(.milliseconds(40)))
        recorder.judge(started: false, at: at(2345))
        XCTAssertFalse(recorder.scannedWhileJudging(.milliseconds(5)))
        recorder.heard(VoiceMarks(start: at(200), lastWords: at(1500), lastSound: at(1450), deadline: at(2300), end: at(2346)))
        recorder.submitted("open safari", spoken: true, status: { "" }, at: at(2347))
        let first = recorder.start("open safari", spoken: true, rule: false, queued: false, route: "open_app",
                                   automatic: true, at: at(2349))
        let record = TimingRecord(first.snapshot, launch: launch)
        XCTAssertEqual(record.finals.map(\.at), [1000, 1400])
        XCTAssertEqual(record.finals.map(\.changed), [true, false])
        XCTAssertEqual(record.marks.lastSound, 1250)
        XCTAssertEqual(record.marks.judgeStart, 2100)
        XCTAssertEqual(record.durations.judge, 45)
        XCTAssertEqual(record.durations.lastWordsToDeadline, 800)
        XCTAssertEqual(record.durations.deadlineToTranscript, 47)
        XCTAssertEqual(record.durations.lastSoundToTranscript, 897)
        XCTAssertEqual(record.durations.catalogScan, 40)
        XCTAssertTrue(record.catalogScannedWhileJudging)
        XCTAssertEqual(record.automaticActions, true)
        // The next words have their own marks: an old judgement and a last sound from before them stay out.
        recorder.heard(VoiceMarks(start: at(5000), lastWords: at(5600), lastSound: at(100), end: at(6400)))
        recorder.submitted("open notes", spoken: true, status: { "" }, at: at(6401))
        let second = recorder.start("open notes", spoken: true, rule: false, queued: false, route: "open_app")
        XCTAssertNil(second.snapshot.lastSound)
        XCTAssertNil(second.snapshot.judgeStart)
        XCTAssertTrue(second.snapshot.finals.isEmpty)
    }

    @MainActor
    func testWhisperUtteranceKeepsItsDecoding() async throws {
        let recorder = TimingRecorder(launch: launch, output: Lines().output)
        recorder.decode(started: true, at: at(100))
        recorder.decode(started: false, at: at(900))
        recorder.heard(VoiceMarks(start: at(180), lastWords: at(2200), end: at(3000), audio: .milliseconds(2820)))
        recorder.decode(started: true, at: at(3001))
        recorder.decode(started: false, at: at(3900))
        recorder.judge(started: true, at: at(3905))
        recorder.judge(started: false, at: at(3910))
        recorder.submitted("open safari", spoken: true, status: { "" }, at: at(3911))
        let timing = recorder.start("open safari", spoken: true, rule: false, queued: false, route: "open_app")
        let record = TimingRecord(timing.snapshot, launch: launch)
        XCTAssertEqual(record.audio, 2820)
        XCTAssertEqual(record.marks.decodeStart, 2821)
        XCTAssertEqual(record.durations.decode, 899)
        XCTAssertEqual(record.durations.judge, 5)
        XCTAssertEqual(record.durations.endOfSpeechToTranscript, 911)
    }

    @MainActor
    func testEachCallTakesItsCaptureScanKeyReadAndInstruction() async throws {
        let lines = Lines()
        let recorder = TimingRecorder(launch: launch, output: lines.output)
        let timing = recorder.start("what is in the front window", spoken: false, rule: false, queued: false, route: "model")
        let picture = Self.jpeg(width: 1440, height: 900)
        timing.keyRead(.milliseconds(12))
        timing.scanned(31, duration: .milliseconds(240))
        timing.captured(picture, duration: .milliseconds(180))
        timing.instruction(2073)
        let body = Data(#"{"image":"\#(picture.base64EncodedString())"}"#.utf8)
        let first = timing.call(body, provider: .chat, model: "test-model", host: "api.example.com")
        let response = HTTPURLResponse(url: URL(string: "https://api.example.com")!, statusCode: 200, httpVersion: nil,
                                       headerFields: nil)!
        first.received(Data(usage(900, 20).utf8), response: response)
        timing.measured(first.index, NetworkMarks(firstByte: 900, total: 1300, dns: 0, reusedConnection: true,
                                                  protocolName: "h2"))
        timing.captured(picture, duration: .milliseconds(170))
        timing.instruction(869)
        let second = timing.call(Data(#"{"text":"no image"}"#.utf8), provider: .chat, model: "test-model",
                                 host: "api.example.com")
        second.received(Data(usage(300, 9).utf8), response: response)
        timing.replied("A text editor")
        timing.ended()
        recorder.flush()
        let record = try XCTUnwrap(lines.records().first)
        XCTAssertEqual(record["host"] as? String, "api.example.com")
        XCTAssertEqual(record["captures"] as? Int, 2)
        XCTAssertEqual(record["ax_scans"] as? Int, 1)
        XCTAssertEqual(record["key_reads"] as? Int, 1)
        XCTAssertEqual((record["durations_ms"] as? [String: Any])?["key_read"] as? Int, 12)
        let calls = try XCTUnwrap(record["calls"] as? [[String: Any]])
        XCTAssertEqual(calls.count, 2)
        XCTAssertEqual(calls[0]["instruction_characters"] as? Int, 2073)
        XCTAssertNotNil(calls[0]["build_ms"] as? Int)
        XCTAssertEqual(calls[0]["key_read_ms"] as? Int, 12)
        XCTAssertEqual(calls[0]["capture_ms"] as? Int, 180)
        XCTAssertEqual(calls[0]["capture_width"] as? Int, 1440)
        XCTAssertEqual(calls[0]["capture_height"] as? Int, 900)
        XCTAssertEqual(calls[0]["capture_jpeg_bytes"] as? Int, picture.count)
        XCTAssertEqual(calls[0]["scan_ms"] as? Int, 240)
        XCTAssertEqual(calls[0]["scan_controls"] as? Int, 31)
        XCTAssertEqual(calls[0]["first_byte_ms"] as? Int, 900)
        XCTAssertEqual(calls[0]["http_ms"] as? Int, 1300)
        XCTAssertEqual(calls[0]["dns_ms"] as? Int, 0)
        XCTAssertTrue(calls[0]["connect_ms"] is NSNull)
        XCTAssertEqual(calls[0]["reused_connection"] as? Bool, true)
        XCTAssertEqual(calls[0]["protocol"] as? String, "h2")
        // The second call sent no image, so no capture goes with it, and nothing was read for it.
        XCTAssertEqual(calls[1]["instruction_characters"] as? Int, 869)
        XCTAssertTrue(calls[1]["capture_ms"] is NSNull)
        XCTAssertTrue(calls[1]["key_read_ms"] is NSNull)
        XCTAssertTrue(calls[1]["scan_ms"] is NSNull)
        XCTAssertTrue(calls[1]["reused_connection"] is NSNull)
        XCTAssertEqual((record["tokens"] as? [String: Any])?["input"] as? Int, 1200)
    }

    @MainActor
    func testRequestThatStartsNoTaskIsWrittenAtTheEndOfItsTurn() async throws {
        let lines = Lines()
        let recorder = TimingRecorder(launch: launch, output: lines.output)
        var status = ""
        recorder.submitted("listen in mandarin", spoken: false) { status }
        status = "普通话"
        try await Task.sleep(for: .milliseconds(50))
        recorder.flush()
        let records = try lines.records()
        XCTAssertEqual(records.count, 1)
        XCTAssertEqual(records.first?["route"] as? String, "built_in")
        XCTAssertEqual(records.first?["outcome"] as? String, "done")
        XCTAssertEqual(records.first?["message"] as? String, "普通话")
        XCTAssertEqual(records.first?["source"] as? String, "typed")
        XCTAssertNil(recorder.openTiming)
    }

    @MainActor
    func testQueuedRequestKeepsItsSubmitTimeAndCountsItsWait() async throws {
        let lines = Lines()
        let recorder = TimingRecorder(launch: launch, output: lines.output)
        recorder.submitted("open safari", spoken: false) { "" }
        let waiting = try XCTUnwrap(recorder.queued())
        try await Task.sleep(for: .milliseconds(50))
        recorder.flush()
        XCTAssertTrue(lines.all.isEmpty)
        recorder.resume(waiting)
        let timing = recorder.start("open safari", spoken: false, rule: false, queued: true, route: "open_app")
        XCTAssertTrue(timing === waiting)
        timing.acted(.desktopChange)
        timing.replied("Safari is in front")
        timing.ended()
        try await Task.sleep(for: .milliseconds(50))
        recorder.flush()
        let records = try lines.records()
        XCTAssertEqual(records.count, 1)
        let record = try XCTUnwrap(records.first)
        XCTAssertEqual(record["source"] as? String, "typed")
        XCTAssertEqual(record["route"] as? String, "open_app")
        XCTAssertEqual(record["reply_characters"] as? Int, 18)
        XCTAssertNotNil((record["durations_ms"] as? [String: Any])?["queue_wait"] as? Int)
    }

    @MainActor
    func testRequestDroppedFromItsQueueIsWrittenAsDropped() async throws {
        let lines = Lines()
        let recorder = TimingRecorder(launch: launch, output: lines.output)
        recorder.submitted("open safari", spoken: false) { "" }
        var waiting = recorder.queued()
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertNotNil(waiting)
        waiting = nil
        XCTAssertNil(waiting)
        recorder.flush()
        let records = try lines.records()
        XCTAssertEqual(records.count, 1)
        XCTAssertEqual(records.first?["outcome"] as? String, "dropped")
    }

    @MainActor
    func testSpokenRequestTakesTheSpeechMarksAndATypedOneDoesNot() async throws {
        let recorder = TimingRecorder(launch: launch, output: Lines().output)
        recorder.heard(VoiceMarks(start: at(0), lastWords: at(1500), end: at(2300)))
        recorder.submitted("open safari", spoken: true, status: { "" }, at: at(2301))
        let spoken = recorder.start("open safari", spoken: true, rule: false, queued: false, route: "open_app")
        XCTAssertEqual(spoken.snapshot.source, .spoken)
        XCTAssertEqual(spoken.snapshot.speechStart, at(0))
        XCTAssertEqual(spoken.snapshot.lastWords, at(1500))
        XCTAssertEqual(spoken.snapshot.endOfSpeech, at(2300))
        XCTAssertEqual(spoken.snapshot.transcript, at(2301))
        recorder.heard(VoiceMarks(start: at(5000), lastWords: at(5500), end: at(6300)))
        recorder.submitted("what time is it", spoken: false) { "" }
        let typed = recorder.start("what time is it", spoken: false, rule: false, queued: false, route: "model")
        XCTAssertEqual(typed.snapshot.source, .typed)
        XCTAssertNil(typed.snapshot.endOfSpeech)
        recorder.submitted("open notes", spoken: true) { "" }
        XCTAssertEqual(recorder.openTiming?.snapshot.endOfSpeech, at(6300))
        let rule = recorder.start("open notes", spoken: true, rule: true, queued: false, route: "open_app")
        XCTAssertEqual(rule.snapshot.source, .spoken)
        let fired = recorder.start("dim the screen", spoken: true, rule: true, queued: false, route: "model")
        XCTAssertEqual(fired.snapshot.source, .rule)
        XCTAssertEqual(fired.snapshot.request, 4)
    }

    @MainActor
    func testTaskWritesOneRecordWhenItEnds() async throws {
        let lines = Lines()
        let recorder = TimingRecorder(launch: launch, output: lines.output)
        let timing = recorder.start("what time is it", spoken: false, rule: false, queued: false, route: "model")
        let task = Timings.task(timing) {
            XCTAssertTrue(Timings.current === timing)
            Timings.pointerShown()
            Timings.reviewStarted()
            Timings.reviewEnded()
            Timings.acted(.input)
            Timings.acted(.desktopChange)
            Timings.replied("It is noon")
            Timings.failed("This comes after the reply and changes nothing.")
        }
        await task.value
        recorder.flush()
        let records = try lines.records()
        XCTAssertEqual(records.count, 1)
        XCTAssertEqual(records.first?["first_action_kind"] as? String, "input")
        XCTAssertEqual(records.first?["outcome"] as? String, "done")
        XCTAssertEqual(records.first?["reply_characters"] as? Int, 10)
        XCTAssertEqual(records.first?["reviews"] as? Int, 1)
        XCTAssertNotNil((records.first?["marks_ms"] as? [String: Any])?["pointer_shown"] as? Int)
        XCTAssertTrue(records.first?["message"] is NSNull)
        XCTAssertEqual(lines.all.first?.summary.hasPrefix("timings: request 1 route=text_answer done"), true)
    }

    @MainActor
    func testWorkStartedInsideAFinishedRequestDoesNotCountForIt() async throws {
        let lines = Lines()
        let recorder = TimingRecorder(launch: launch, output: lines.output)
        let timing = recorder.start("what time is it", spoken: false, rule: false, queued: false, route: "model")
        var later: Task<Void, Never>?
        let task = Timings.task(timing) {
            Timings.replied("It is noon")
            later = Task {
                try? await Task.sleep(for: .milliseconds(50))
                Timings.acted(.input)
                Timings.failed("This belongs to no request.")
            }
        }
        await task.value
        // A built-in answer given where the finished request is still inherited goes to the request just submitted.
        recorder.submitted("can you hear me", spoken: false) { "" }
        Timings.$current.withValue(timing) { Timings.replied("Yes, I can hear you") }
        await later?.value
        try await Task.sleep(for: .milliseconds(50))
        recorder.flush()
        let records = try lines.records()
        XCTAssertEqual(records.count, 2)
        XCTAssertEqual(records.first?["text"] as? String, "what time is it")
        XCTAssertEqual(records.first?["first_action_kind"] as? String, "reply")
        XCTAssertEqual(records.first?["reply_characters"] as? Int, 10)
        XCTAssertEqual(records.last?["text"] as? String, "can you hear me")
        XCTAssertEqual(records.last?["outcome"] as? String, "done")
        XCTAssertEqual(records.last?["reply_characters"] as? Int, 19)
        XCTAssertTrue(records.last?["message"] is NSNull)
    }

    @MainActor
    func testStoppedTaskIsWrittenAsCancelled() async throws {
        let lines = Lines()
        let recorder = TimingRecorder(launch: launch, output: lines.output)
        let timing = recorder.start("open safari", spoken: false, rule: false, queued: false, route: "open_app")
        let task = Timings.task(timing) {
            Timings.reviewStarted()
            try? await Task.sleep(for: .seconds(10))
        }
        task.cancel()
        await task.value
        recorder.flush()
        XCTAssertEqual(try lines.records().first?["outcome"] as? String, "cancelled")
        XCTAssertEqual(try lines.records().first?["reviews"] as? Int, 1)
    }

    @MainActor
    func testFailedTaskKeepsTheMessageShown() async throws {
        let lines = Lines()
        let recorder = TimingRecorder(launch: launch, output: lines.output)
        let timing = recorder.start("open safari", spoken: false, rule: false, queued: false, route: "open_app")
        let task = Timings.task(timing) {
            Timings.failed("Couldn’t verify a Safari window on this display.")
        }
        await task.value
        recorder.flush()
        let record = try XCTUnwrap(lines.records().first)
        XCTAssertEqual(record["outcome"] as? String, "failed")
        XCTAssertEqual(record["message"] as? String, "Couldn’t verify a Safari window on this display.")
    }

    @MainActor
    func testParallelRequestsKeepTheirOwnMarks() async throws {
        let lines = Lines()
        let recorder = TimingRecorder(launch: launch, output: lines.output)
        let first = recorder.start("open safari", spoken: false, rule: false, queued: false, route: "open_app")
        let second = recorder.start("in parallel, what time is it", spoken: false, rule: false, queued: false, route: "model")
        let third = recorder.start("in parallel, open notes", spoken: false, rule: false, queued: false, route: "open_app")
        let a = Timings.task(first) {
            await Task.yield()
            Timings.acted(.desktopChange)
            await Task.yield()
            Timings.replied("Safari is in front")
        }
        let b = Timings.task(second) {
            await Task.yield()
            Timings.replied("It is noon")
        }
        let c = Timings.task(third) {
            await Task.yield()
            Timings.failed("Couldn’t verify a Notes window on this display.")
        }
        await a.value
        await b.value
        await c.value
        recorder.flush()
        let records = try lines.records().sorted { ($0["request"] as? Int ?? 0) < ($1["request"] as? Int ?? 0) }
        XCTAssertEqual(records.map { $0["text"] as? String },
                       ["open safari", "in parallel, what time is it", "in parallel, open notes"])
        XCTAssertEqual(records.map { $0["first_action_kind"] as? String }, ["desktop_change", "reply", nil])
        XCTAssertEqual(records.map { $0["outcome"] as? String }, ["done", "done", "failed"])
    }

    @MainActor
    func testSpokenReplyIsWrittenOnceItStartsToPlay() async throws {
        let lines = Lines()
        let recorder = TimingRecorder(launch: launch, speechWait: 5, output: lines.output)
        let timing = recorder.start("what time is it", spoken: true, rule: false, queued: false, route: "model")
        let task = Timings.task(timing) {
            Timings.speechRequested()
            Timings.replied("It is noon")
        }
        await task.value
        recorder.flush()
        XCTAssertTrue(lines.all.isEmpty)
        timing.speech(started: true)
        timing.speech(started: true)
        recorder.flush()
        let records = try lines.records()
        XCTAssertEqual(records.count, 1)
        XCTAssertNotNil((records.first?["marks_ms"] as? [String: Any])?["speech_started"] as? Int)
        XCTAssertNotNil((records.first?["durations_ms"] as? [String: Any])?["reply_to_speech"] as? Int)
    }

    @MainActor
    func testReplyThatNeverPlaysIsWrittenAfterTheWait() async throws {
        let lines = Lines()
        let recorder = TimingRecorder(launch: launch, speechWait: 0.05, output: lines.output)
        let timing = recorder.start("what time is it", spoken: true, rule: false, queued: false, route: "model")
        let task = Timings.task(timing) {
            Timings.speechRequested()
            Timings.replied("It is noon")
        }
        await task.value
        try await Task.sleep(for: .milliseconds(300))
        recorder.flush()
        let records = try lines.records()
        XCTAssertEqual(records.count, 1)
        XCTAssertTrue((records.first?["marks_ms"] as? [String: Any])?["speech_started"] is NSNull)
    }
}

// MARK: - Model calls and the option left off

extension TimingsTests {
    private func fixtureSession() -> URLSession {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [TimingFixture.self]
        return URLSession(configuration: config, delegate: RedirectPolicy(), delegateQueue: nil)
    }

    private static let answer = #"{"choices":[{"finish_reason":"stop","message":{"content":"{\"action\":\"done\",\"message\":\"Top right\"}"}}],"usage":{"prompt_tokens":1830,"completion_tokens":9,"total_tokens":1839}}"#

    func testModelCallInATimedRequestIsRecordedWithoutTheKeyOrTheScreenshot() async throws {
        TimingFixture.answer = Data(Self.answer.utf8)
        let lines = Lines()
        let recorder = TimingRecorder(launch: launch, output: lines.output)
        let timing = recorder.start("where is the wi-fi menu", spoken: false, rule: false, queued: false, route: "model")
        let settings = Settings(provider: .chat, endpoint: Provider.chat.endpoint, model: "test-model")
        let client = try Client(settings, key: "sk-test-secret-123", session: fixtureSession())
        let jpeg = Data([0xFF, 0xD8, 0xFF, 0xE0] + [UInt8](repeating: 0x2A, count: 2000))
        let action = try await Timings.$current.withValue(timing) {
            try await client.next(prompt: "where is the wi-fi menu", jpeg: jpeg, previous: [], history: [])
        }
        XCTAssertEqual(action.message, "Top right")
        XCTAssertEqual(TimingFixture.key, "Bearer sk-test-secret-123")
        timing.replied(action.message)
        timing.ended()
        recorder.flush()
        let line = try XCTUnwrap(lines.all.first?.line)
        XCTAssertFalse(line.contains("sk-test-secret-123"))
        XCTAssertFalse(line.contains("Bearer"))
        XCTAssertFalse(line.lowercased().contains("authorization"))
        XCTAssertFalse(line.contains("/9j/"))
        XCTAssertFalse(line.contains(String(jpeg.base64EncodedString().dropFirst(8).prefix(32))))
        XCTAssertFalse(line.contains(NSHomeDirectory() + "/"))
        let record = try XCTUnwrap(lines.records().first)
        XCTAssertEqual(record["route"] as? String, "vision")
        XCTAssertEqual(record["provider"] as? String, "chat")
        XCTAssertEqual(record["model"] as? String, "test-model")
        XCTAssertEqual(record["model_calls"] as? Int, 1)
        XCTAssertEqual(record["screenshots"] as? Int, 1)
        let tokens = try XCTUnwrap(record["tokens"] as? [String: Any])
        XCTAssertEqual(tokens["usage"] as? String, "reported")
        XCTAssertEqual(tokens["input"] as? Int, 1830)
        XCTAssertEqual(tokens["output"] as? Int, 9)
        XCTAssertEqual(tokens["total"] as? Int, 1839)
        let sent = try XCTUnwrap((record["calls"] as? [[String: Any]])?.first)
        XCTAssertEqual(sent["status"] as? Int, 200)
        XCTAssertEqual(sent["bytes_received"] as? Int, Self.answer.utf8.count)
        let image = try XCTUnwrap(sent["screenshot_bytes_sent"] as? Int)
        XCTAssertGreaterThanOrEqual(image, jpeg.base64EncodedString().utf8.count)
        XCTAssertGreaterThan(try XCTUnwrap(sent["bytes_sent"] as? Int), image)
        XCTAssertNotNil((record["marks_ms"] as? [String: Any])?["plan"] as? Int)
        XCTAssertNotNil(sent["instruction_characters"] as? Int)
        XCTAssertNotNil(sent["build_ms"] as? Int)
        XCTAssertEqual(record["host"] as? String, "api.openai.com")
        for key in ["first_byte_ms", "http_ms", "dns_ms", "connect_ms", "tls_ms", "reused_connection", "protocol"] {
            XCTAssertNotNil(sent[key], key)
        }
    }

    @MainActor
    func testNothingIsRecordedWithoutTheOption() async throws {
        XCTAssertNil(Timings.recorder)
        XCTAssertNil(Timings.current)
        XCTAssertNil(Timings.start("open safari", spoken: false, rule: false, queued: false, route: Self.unexpectedRoute()))
        XCTAssertNil(Timings.queued())
        XCTAssertNil(QueuedRequest(input: "open safari", spoken: false).timing)
        XCTAssertNil(Timings.modelCall(URLRequest(url: URL(string: "https://example.com")!), provider: .chat, model: "m"))
        Timings.acted(.input)
        Timings.replied("Done")
        Timings.failed("Stopped.")
        Timings.speechEnded(VoiceMarks())
        Timings.recognizerFinal(changed: Self.unexpectedComparison(), at: .now)
        Timings.judgeStarted()
        Timings.catalogScanned(since: .now)
        Timings.judgeEnded()
        Timings.whisperEnded(audioSeconds: 1, leadInSeconds: 0.18, pauseSeconds: 0.8)
        Timings.decodeStarted()
        Timings.decodeEnded()
        Timings.keyRead(since: .now)
        Timings.instruction(Self.unexpectedCount())
        Timings.scanned(3, since: .now)
        Timings.pointerShown()
        XCTAssertEqual(Timings.captured((Data([1]), []), since: .now).jpeg, Data([1]))
        let task = Timings.task(nil) { XCTAssertNil(Timings.current) }
        await task.value
        TimingFixture.answer = Data(Self.answer.utf8)
        let settings = Settings(provider: .chat, endpoint: Provider.chat.endpoint, model: "test-model")
        let client = try Client(settings, key: "sk-test-secret-123", session: fixtureSession())
        let action = try await client.next(prompt: "where is the wi-fi menu", jpeg: Data(), previous: [], history: [])
        XCTAssertEqual(action.message, "Top right")
    }

    private static func unexpectedRoute() -> String {
        XCTFail("The route is worked out only with --timings")
        return ""
    }

    private static func unexpectedComparison() -> Bool {
        XCTFail("Finals are compared only with --timings")
        return false
    }

    private static func unexpectedCount() -> Int {
        XCTFail("The instruction is counted only inside a timed request")
        return 0
    }
}

private final class TimingFixture: URLProtocol {
    private static let lock = NSLock()
    private static var _answer = Data()
    private static var _key: String?

    static var answer: Data {
        get { lock.withLock { _answer } }
        set { lock.withLock { _answer = newValue } }
    }

    static var key: String? { lock.withLock { _key } }

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        let answer = Self.lock.withLock { () -> Data in
            Self._key = request.value(forHTTPHeaderField: "Authorization")
            return Self._answer
        }
        let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: answer)
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

// MARK: - Helpers

/// Collects what a recorder writes.
private final class Lines: @unchecked Sendable {
    private let lock = NSLock()
    private var items: [(line: String, summary: String)] = []

    var output: TimingRecorder.Output {
        { [self] line, summary in
            lock.lock()
            items.append((line, summary))
            lock.unlock()
        }
    }

    var all: [(line: String, summary: String)] {
        lock.lock()
        defer { lock.unlock() }
        return items
    }

    func records() throws -> [[String: Any]] {
        try all.map { item in
            try XCTUnwrap(JSONSerialization.jsonObject(with: Data(item.line.utf8)) as? [String: Any])
        }
    }
}
