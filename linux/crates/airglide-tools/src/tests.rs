//! End-to-end checks of `LinuxToolExecutor` through `route` + `execute`, headless.

use std::sync::Mutex;

use airglide_core::error::BackendResult;
use airglide_core::tools::{DesktopCommand, ToolCall, ToolContext, ToolExecutor, ToolResult};
use airglide_core::traits::{ClipboardBackend, DisplayInfo, LogicalRect, SideDeskContent};
use async_trait::async_trait;
use base64::Engine as _;

use super::*;

#[derive(Default)]
struct FakeClipboard {
    primary: Mutex<Option<String>>,
    copied: Mutex<Vec<String>>,
}

#[async_trait]
impl ClipboardBackend for FakeClipboard {
    async fn get_text(&self) -> BackendResult<Option<String>> {
        Ok(None)
    }
    async fn set_text(&self, text: &str) -> BackendResult<()> {
        self.copied.lock().unwrap().push(text.into());
        Ok(())
    }
    async fn primary_selection(&self) -> BackendResult<Option<String>> {
        Ok(self.primary.lock().unwrap().clone())
    }
}

struct Fixture {
    tools: LinuxToolExecutor,
    clipboard: Arc<FakeClipboard>,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("airglide-tools-{}", Uuid::new_v4()));
        let clipboard = Arc::new(FakeClipboard::default());
        let backends = Backends {
            clipboard: Some(clipboard.clone()),
            ..Backends::default()
        };
        Self {
            tools: LinuxToolExecutor::new(ToolsConfig::in_dir(&root), backends),
            clipboard,
            root,
        }
    }

    fn select(&self, text: &str) {
        *self.clipboard.primary.lock().unwrap() = Some(text.into());
    }

    fn context(worker: Uuid) -> ToolContext {
        ToolContext {
            worker_id: worker,
            display: DisplayInfo::new("DP-1", LogicalRect::new(0.0, 0.0, 1920.0, 1080.0)),
            selection: None,
            spoken: true,
            history: vec![],
            settings: None,
        }
    }

    /// Routes like the session does, then executes on the same worker.
    async fn say(&self, worker: Uuid, words: &str) -> Result<ToolResult, UserIssue> {
        let call = self
            .tools
            .route(words, worker, true)
            .unwrap_or_else(|| panic!("“{words}” should route to a tool"));
        self.tools.execute(&call, &Self::context(worker)).await
    }

    /// What the session sends for planner/direct commands (`ToolCall::desktop`).
    async fn direct(&self, worker: Uuid, words: &str) -> Result<ToolResult, UserIssue> {
        assert!(
            self.tools.route(words, worker, false).is_none(),
            "“{words}” belongs to the engine"
        );
        let command = DesktopCommand::direct(words).expect("a direct command");
        self.tools
            .execute(&ToolCall::desktop(&command, words), &Self::context(worker))
            .await
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn png_of(result: &ToolResult) -> &[u8] {
    match &result.side_desk {
        Some(SideDeskContent::Image { png, .. }) => png,
        other => panic!("expected an image, got {other:?}"),
    }
}

fn chart_of(result: &ToolResult) -> ChartData {
    serde_json::from_str(result.context.as_deref().expect("chart context")).unwrap()
}

#[tokio::test]
async fn selected_table_to_bar_then_pie_then_line_then_email() {
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    fx.select("North\t80\nSouth\t20\nEast\t45");

    let call = fx
        .tools
        .route("chart selected table", worker, true)
        .unwrap();
    assert_eq!(
        (call.name.as_str(), call.review.as_deref()),
        ("conversation.selection_import", Some(READS_SELECTION))
    );
    let bar = fx.say(worker, "chart selected table").await.unwrap();
    assert!(
        bar.message
            .starts_with("Saved Selected table as Bar chart ")
            && bar.message.ends_with("(from the primary selection)"),
        "{}",
        bar.message
    );
    assert_eq!(&png_of(&bar)[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(chart_of(&bar).kind, ChartKind::Bar);
    let [png, svg] = bar.files.as_slice() else {
        panic!("png + svg")
    };
    assert_eq!(std::fs::read(png).unwrap(), png_of(&bar));
    assert!(png.starts_with(fx.root.join("Pictures")));
    let svg = std::fs::read_to_string(svg).unwrap();
    assert!(svg.starts_with("<?xml") && svg.contains(">North</text>") && svg.contains("<rect"));

    // README clip 02: "make it a pie chart" is the engine's direct command → desktop.pie.
    let pie = fx.direct(worker, "Make it a pi chart.").await.unwrap();
    assert!(
        pie.files[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("Pie chart "),
        "{:?}",
        pie.files
    );
    let data = chart_of(&pie);
    assert_eq!(
        (data.kind, data.title.as_str(), data.values.clone()),
        (ChartKind::Pie, "Selected table", vec![80.0, 20.0, 45.0])
    );
    let donut = fx.direct(worker, "Make it a donut").await.unwrap();
    assert_eq!(chart_of(&donut).kind, ChartKind::Donut);
    let back = fx.direct(worker, "Back to a bar chart").await.unwrap();
    assert_eq!(chart_of(&back).kind, ChartKind::Bar);
    assert_eq!(chart_of(&back).labels, ["North", "South", "East"]);

    let line = fx.say(worker, "now make it a line chart").await.unwrap();
    assert_eq!(chart_of(&line).kind, ChartKind::Line);
    assert_eq!(
        fx.tools
            .route("make it a horizontal bar chart", worker, true)
            .unwrap()
            .name,
        "visual.chart"
    );

    // README clip 03: email the chart → unsent draft with the PNG inline.
    let call = fx
        .tools
        .route("email the chart to bob@example.com", worker, true)
        .unwrap();
    assert_eq!(
        call.review.as_deref(),
        Some("Save an unsent email with the last chart attached")
    );
    let draft = fx
        .say(worker, "email the chart to bob@example.com")
        .await
        .unwrap();
    assert!(
        draft
            .message
            .starts_with("Saved unsent chart draft for bob@example.com in Draft-"),
        "{}",
        draft.message
    );
    let preview = fx.say(worker, "Preview the email draft").await.unwrap();
    assert_eq!(
        preview.message,
        "The unsent draft for bob@example.com is selected in the file manager."
    );
    let asked = fx
        .say(worker, "draft the chartto Alexanexample.com")
        .await
        .unwrap_err();
    assert_eq!(
        asked.message(),
        "Which address should get the draft? I heard “Alexanexample.com”."
    );
    let eml = std::fs::read_to_string(&draft.files[0]).unwrap();
    assert!(
        eml.contains("To: bob@example.com\r\n")
            && eml.contains("Subject: Selected table\r\n")
            && eml.contains("X-Unsent: 1\r\n")
    );
    assert!(eml.contains("Content-Type: multipart/related; boundary=\"AirglideDraft-"));
    let chart_png = std::fs::read(&line.files[0]).unwrap();
    let encoded = base64::engine::general_purpose::STANDARD.encode(&chart_png);
    let body = eml.split("Content-Disposition: inline").nth(1).unwrap();
    let lines: String = body
        .split("\r\n\r\n")
        .nth(1)
        .unwrap()
        .lines()
        .take_while(|l| !l.starts_with("--"))
        .collect();
    assert_eq!(lines, encoded, "the attachment is the last chart's PNG");

    // "show my files" reveals the draft (nothing opens in tests).
    let files = fx.direct(worker, "show my files").await.unwrap();
    assert!(
        files.message.starts_with("Your files are in"),
        "{}",
        files.message
    );
}

#[tokio::test]
async fn charts_need_data_and_reject_changed_files() {
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    assert!(
        fx.tools
            .route("now make it a line chart", worker, true)
            .is_none(),
        "no chart yet → planner"
    );
    assert_eq!(
        fx.direct(worker, "make it a bar chart")
            .await
            .unwrap_err()
            .message(),
        "Select a table and say “chart selected table” first."
    );
    assert_eq!(
        fx.tools
            .check(&DesktopCommand::direct("make it a pie").unwrap(), worker)
            .unwrap_err()
            .message(),
        "Select a table and say “chart selected table” first."
    );
    assert_eq!(
        fx.tools
            .check(&DesktopCommand::direct("show my files").unwrap(), worker)
            .unwrap_err()
            .message(),
        "Create a chart, document, diagram or clock first."
    );
    let command: DesktopCommand = serde_json::from_str(
        r#"{"action":"bar","title":"Visitors","labels":["Mon","Tue"],"values":[40,90]}"#,
    )
    .unwrap();
    let bar = fx
        .tools
        .execute(
            &ToolCall::desktop(&command, "chart visitors"),
            &Fixture::context(worker),
        )
        .await
        .unwrap();
    std::fs::write(&bar.files[0], b"edited").unwrap();
    let error = fx
        .say(worker, "email the chart to bob@example.com")
        .await
        .unwrap_err();
    assert_eq!(
        error.message(),
        "Create a chart first, or render it again if the file changed."
    );
    fx.select("just one line");
    assert!(fx.say(worker, "chart the selection").await.is_err());
}

#[tokio::test]
async fn fork_copies_state_and_cancel_keeps_data() {
    let fx = Fixture::new();
    let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    fx.select("Mon\t40\nTue\t90");
    fx.say(a, "chart selected table").await.unwrap();
    fx.tools.fork(a, b).await;
    let forked = fx.say(b, "turn it into an area chart").await.unwrap();
    assert_eq!(chart_of(&forked).kind, ChartKind::Area);
    // Worker A still has its bar chart; a fresh worker has nothing to revise.
    assert_eq!(
        fx.tools.with(a, |w| w.chart.as_ref().map(|c| c.data.kind)),
        Some(ChartKind::Bar)
    );
    assert!(
        fx.tools
            .route("turn it into an area chart", c, true)
            .is_none()
    );

    fx.say(a, "start live diagram: Plan").await.unwrap();
    fx.say(a, "add to diagram: Research").await.unwrap();
    fx.tools.fork(a, b).await;
    fx.say(b, "add to diagram: Design under Research")
        .await
        .unwrap();
    assert_eq!(fx.tools.with(a, |w| w.diagram.nodes.len()), 1);
    assert_eq!(fx.tools.with(b, |w| w.diagram.nodes.len()), 2);

    fx.tools.cancel(a).await;
    let again = fx.say(a, "make it a horizontal bar chart").await.unwrap();
    assert_eq!(
        chart_of(&again).kind,
        ChartKind::HorizontalBar,
        "cancel stops jobs, not data"
    );
}

#[tokio::test]
async fn progressive_diagram_exports_png_svg_and_excalidraw() {
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    assert!(
        fx.tools
            .route("connect Research to Design", worker, true)
            .is_none(),
        "edges only while drawing"
    );
    let start = fx
        .say(worker, "draw what we talk about: Launch plan")
        .await
        .unwrap();
    assert_eq!(
        start.message,
        "Started the live diagram Launch plan. Add topics with “add to diagram”."
    );
    assert!(start.files.is_empty(), "the diagram shows in its window");
    for (words, nodes) in [
        ("add to diagram: Research", 1),
        ("add to diagram: Design under Research", 2),
        ("connect Design to Build", 3),
    ] {
        let step = fx.say(worker, words).await.unwrap();
        assert_eq!(step.drawing.as_ref().unwrap().png, png_of(&step));
        assert_eq!(fx.tools.with(worker, |w| w.diagram.nodes.len()), nodes);
    }
    fx.say(worker, "put Build in lane Engineering")
        .await
        .unwrap();
    fx.say(worker, "add red summary to diagram: Ship in May")
        .await
        .unwrap();
    let revised = fx
        .say(worker, "revise diagram Design to UX design")
        .await
        .unwrap();
    assert_eq!(revised.message, "Renamed Design to UX design.");

    let image = fx.say(worker, "export diagram as png").await.unwrap();
    let [png, svg] = image.files.as_slice() else {
        panic!("png + svg")
    };
    assert_eq!(&std::fs::read(png).unwrap()[..4], b"\x89PNG");
    let svg = std::fs::read_to_string(svg).unwrap();
    assert!(
        svg.contains(">UX design</text>")
            && svg.contains(">ENGINEERING</text>")
            && svg.contains(">Ship in May</text>")
    );
    let excalidraw = fx.say(worker, "export diagram").await.unwrap();
    let json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&excalidraw.files[0]).unwrap()).unwrap();
    assert_eq!(json["appState"]["airglideTitle"], "Launch plan");
    let stop = fx.say(worker, "stop drawing").await.unwrap();
    assert_eq!(stop.message, "Stopped the live diagram with 4 topics.");
    assert!(fx.say(worker, "add to diagram: Late idea").await.is_err());
}

#[tokio::test]
async fn vector_clock_at_ten_ten_saves_svg_and_png() {
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    let call = fx
        .tools
        .route("Draw a clock showing 10:10 and save it", worker, true)
        .unwrap();
    assert_eq!(
        (call.name.as_str(), call.review.as_deref()),
        ("editing.vector", Some("Edit or save locally"))
    );
    let drawn = fx
        .say(worker, "Draw a clock showing 10:10 and save it")
        .await
        .unwrap();
    assert!(
        drawn
            .message
            .contains("Saved Swiss Railway Clock.svg and Swiss Railway Clock.png"),
        "{}",
        drawn.message
    );
    let [svg, png] = drawn.files.as_slice() else {
        panic!("svg + png")
    };
    let text = std::fs::read_to_string(svg).unwrap();
    assert!(text.contains("id=\"hour-hand\" data-label=\"Hour Hand\" data-rotation=\"305.00\""));
    assert!(text.contains("id=\"minute-hand\" data-label=\"Minute Hand\" data-rotation=\"60.00\""));
    assert_eq!(text.matches("id=\"numeral-").count(), 12);
    assert_eq!(&std::fs::read(png).unwrap()[..4], b"\x89PNG");

    let set = fx.say(worker, "set the clock to 3:45").await.unwrap();
    assert_eq!(set.message, "Set the clock to 3:45.");
    fx.say(worker, "add fine ticks").await.unwrap();
    let moved = fx
        .say(worker, "move the seconds hand 3 steps")
        .await
        .unwrap();
    assert_eq!(moved.message, "Moved the seconds hand 3 steps.");
    assert_eq!(
        fx.tools.route("undo", worker, true).unwrap().name,
        "editing.vector",
        "undo goes to the active clock"
    );
    fx.say(worker, "undo").await.unwrap();
    let verify = fx.say(worker, "verify clock").await.unwrap();
    assert_eq!(
        verify.message,
        "Swiss Railway Clock.svg is saved, but the newest changes are not."
    );
    let saved = fx.say(worker, "save the clock as Morning").await.unwrap();
    assert_eq!(saved.message, "Saved Morning.svg and Morning.png.");
    assert_eq!(fx.tools.with(worker, |w| w.clock.inspect().objects), 77);
}

#[tokio::test]
async fn notes_calendar_calculator_and_policy() {
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    let note = fx.say(worker, "take a note: call the bank").await.unwrap();
    assert_eq!(note.message, "Added to your notes");
    let notes = std::fs::read_to_string(&note.files[0]).unwrap();
    assert!(notes.starts_with("# Notes\n\n- ") && notes.ends_with(" call the bank\n"));
    assert!(
        fx.say(worker, "show my notes")
            .await
            .unwrap()
            .message
            .contains("call the bank")
    );

    let event = fx
        .say(
            worker,
            "add a calendar event Dentist tomorrow at 3pm for 30 minutes",
        )
        .await
        .unwrap();
    assert!(
        event.message.starts_with("Created Dentist on "),
        "{}",
        event.message
    );
    let ics = std::fs::read_to_string(&event.files[0]).unwrap();
    assert!(
        ics.contains("BEGIN:VEVENT\r\n")
            && ics.contains("SUMMARY:Dentist\r\n")
            && ics.contains("DTSTART:")
    );

    // A spoken sum is the engine's direct answer now (`SpokenSum`), not a tool.
    assert!(fx.tools.route("what is 12 times 7", worker, true).is_none());
    let calculate = fx.direct(worker, "calculate 45*9").await.unwrap();
    assert_eq!(calculate.message, "45*9 = 405");
    assert_eq!(calculate.context.as_deref(), Some("45*9"));

    let written = fx
        .direct(worker, "write a note saying See you at 6")
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(&written.files[0]).unwrap(),
        "# Notes\n\nSee you at 6\n"
    );
    assert!(matches!(
        written.side_desk,
        Some(SideDeskContent::Text { .. })
    ));

    assert_eq!(
        fx.say(worker, "send the email")
            .await
            .unwrap_err()
            .message(),
        "External email send blocked by draft-only policy"
    );
    assert_eq!(
        fx.say(worker, "buy now").await.unwrap_err().message(),
        "External purchase blocked; stop at order review"
    );
    assert_eq!(
        fx.say(worker, "thank you").await.unwrap().message,
        "You're welcome."
    );
    // The Mac reads everything after "about" as the subject, so the body is dictated apart.
    let email = fx
        .say(worker, "draft an email to ada@example.org about Lunch")
        .await
        .unwrap();
    assert_eq!(
        email.message,
        "Local · Email draft updated for ada@example.org, subject “Lunch”. Left unsent for review."
    );
    fx.say(worker, "dictate um see you at noon").await.unwrap();
    let eml = std::fs::read_to_string(&email.files[1]).unwrap();
    assert!(
        eml.contains("To: ada@example.org\r\n")
            && eml.contains("Subject: Lunch\r\n")
            && eml.contains("X-Unsent: 1\r\n")
            && eml.contains("\r\n\r\nsee you at noon\r\n")
    );
    assert!(matches!(
        email.side_desk,
        Some(SideDeskContent::Text { ref title, .. }) if title == "Unsent draft"
    ));
    assert!(
        fx.say(worker, "open example.com").await.is_err(),
        "nothing opens headless"
    );
}

#[tokio::test]
async fn selection_edits_go_back_through_the_clipboard() {
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    fx.select("pear\napple\npear");
    let sorted = fx.say(worker, "remove duplicate lines").await.unwrap();
    assert_eq!(
        sorted.message,
        "Copied the result to the clipboard. Paste it over the selection"
    );
    assert_eq!(
        fx.clipboard.copied.lock().unwrap().last().unwrap(),
        "pear\napple"
    );
    fx.say(worker, "sort the lines").await.unwrap();
    assert_eq!(
        fx.clipboard.copied.lock().unwrap().last().unwrap(),
        "apple\npear\npear"
    );
    let typed = fx.say(worker, "type “Hello”").await.unwrap();
    assert_eq!(
        typed.message,
        "Copied the text to the clipboard. Paste it with Ctrl+V"
    );
    assert_eq!(
        fx.say(worker, "summarize the selection")
            .await
            .unwrap_err()
            .message(),
        "Choose a model in Settings to rewrite text."
    );
    fx.select("Ada Lovelace\tada@example.org");
    assert_eq!(
        fx.say(worker, "use selected contacts")
            .await
            .unwrap()
            .message,
        "Loaded 1 contacts for email drafts. (from the primary selection)"
    );
    let draft = fx
        .say(worker, "write an email to Ada Lovelace saying hi")
        .await
        .unwrap();
    assert!(
        draft.message.contains("draft updated for Ada Lovelace"),
        "{}",
        draft.message
    );
}

#[tokio::test]
async fn portrait_and_route_overlay() {
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    let drawn = fx.say(worker, "draw a portrait of Ada").await.unwrap();
    assert!(
        drawn
            .message
            .starts_with("Drew freehand portrait of Ada (7 layers) at Portrait "),
        "{}",
        drawn.message
    );
    assert!(
        std::fs::read_to_string(&drawn.files[1])
            .unwrap()
            .contains("<g id=\"eyewear\">")
    );
    fx.say(worker, "give the portrait a moustache")
        .await
        .unwrap();
    fx.say(worker, "add canvas task: sharpen the jaw")
        .await
        .unwrap();
    assert!(
        fx.say(worker, "undo portrait")
            .await
            .unwrap()
            .message
            .starts_with("Undid last portrait revision")
    );

    fx.select("0\t1200\n3.5\t2400\n7\t1500");
    let call = fx
        .tools
        .route("draw an elevation overlay for Ridge Loop", worker, true)
        .unwrap();
    assert_eq!(call.review.as_deref(), Some(READS_SELECTION));
    let overlay = fx
        .say(worker, "draw an elevation overlay for Ridge Loop")
        .await
        .unwrap();
    assert!(
        overlay
            .message
            .contains("1 bands over 7.0 mi (peak 2400 ft) — verified consistent."),
        "{}",
        overlay.message
    );
    assert!(
        fx.say(worker, "check route overlay")
            .await
            .unwrap()
            .message
            .starts_with("1 bands")
    );
}

#[test]
fn routing_follows_conversation_tool_order() {
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    let name = |words: &str| fx.tools.route(words, worker, true).map(|c| c.name);
    for (words, expected) in [
        ("pause spotify", Some("playback.media")),
        ("what's playing", Some("playback.media")),
        ("play ~/Music/song.mp3", Some("playback.media")),
        ("open clip /tmp/trip.mp4", Some("movie.studio")),
        ("type hello there", Some("editing.type")),
        ("summarize the selection", Some("editing.selection")),
        (
            "use selected calendar",
            Some("conversation.selection_import"),
        ),
        ("draw a portrait of Ada", Some("visual.portrait")),
        ("start live diagram", Some("visual.diagram")),
        ("open example.com", Some("productivity.browser")),
        (
            "schedule a meeting with Bob on Friday at 10",
            Some("productivity.calendar"),
        ),
        (
            "draft an email to bob@example.com",
            Some("productivity.email"),
        ),
        ("place the order", Some("productivity.blocked")),
        ("post the tweet", Some("productivity.blocked")),
        ("open the draft", Some("productivity.email")),
        ("let me see my calendar", Some("productivity.calendar")),
        ("order these ingredients", Some("productivity.order")),
        (
            "what should i prioritize right now",
            Some("productivity.inbox"),
        ),
        ("export it as a csv", Some("productivity.analytics")),
        ("just draft the tweet", Some("productivity.social")),
        ("what can you do", Some("conversation.small_talk")),
        ("what is 6 divided by 4", None),
        // The engine's own commands and things for the model.
        ("make it a pie chart", None),
        ("write a note saying hi", None),
        ("show my files", None),
        ("45*9", None),
        ("zoom in", None),
        ("open firefox", None),
        ("hello", None),
        ("pause", None),
    ] {
        assert_eq!(name(words).as_deref(), expected, "{words}");
    }
    let call = fx
        .tools
        .route("play ~/Music/song.mp3", worker, true)
        .unwrap();
    assert_eq!(call.review.as_deref(), Some("Allow access to local media"));
    assert!(call.spoken && !call.reads_selection);
    let review = |words: &str| fx.tools.route(words, worker, true).unwrap().review;
    assert_eq!(
        review("move the crit to friday").as_deref(),
        Some("Reschedule local calendar event without sending external invites")
    );
    assert_eq!(review("send the email"), None, "blocked, not reviewed");

    let definitions = fx.tools.definitions();
    let mut names: Vec<&str> = definitions.iter().map(|d| d.name.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), definitions.len());
    for routed in [
        "playback.media",
        "movie.studio",
        "editing.type",
        "visual.chart",
        "desktop.donut",
    ] {
        assert!(names.contains(&routed), "{routed}");
    }
}

#[tokio::test]
async fn movie_studio_through_the_executor() {
    if !["ffmpeg", "ffprobe"].iter().all(|p| {
        std::process::Command::new(p)
            .arg("-version")
            .output()
            .is_ok_and(|o| o.status.success())
    }) {
        eprintln!("skipping: ffmpeg/ffprobe not installed");
        return;
    }
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    std::fs::create_dir_all(&fx.root).unwrap();
    let clip = fx.root.join("clip.mp4");
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=320x240:rate=25",
            "-t",
            "2",
            "-c:v",
            "libx264",
            "-g",
            "10",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&clip)
        .status()
        .unwrap();
    assert!(status.success());
    assert!(fx.tools.route("zoom in", worker, true).is_none());
    let opened = fx
        .say(worker, &format!("open clip {}", clip.display()))
        .await
        .unwrap();
    assert_eq!(opened.message, "Opened clip");
    assert_eq!(&png_of(&opened)[..4], b"\x89PNG");
    assert_eq!(
        fx.tools.route("zoom in", worker, true).unwrap().name,
        "movie.studio",
        "the open editor takes follow-ups"
    );
    let edits = fx.say(worker, "Jump to 0:01. Cut here.").await.unwrap();
    assert_eq!(
        edits.message,
        "Playhead at 1 seconds · Trimmed to 1.0 seconds"
    );
    fx.say(worker, "saturation 130 and fade out").await.unwrap();
    assert_eq!(
        fx.say(worker, "cancel export").await.unwrap_err().message(),
        "No export in progress."
    );
    let exported = fx.say(worker, "export as Test Cut").await.unwrap();
    assert!(
        exported.message.starts_with(
            "Saved Test Cut.mp4 · Verified Test Cut.mp4 · 1.00s · 320x240 · no audio track"
        ),
        "{}",
        exported.message
    );
    assert!(fx.root.join("Videos").join("Test Cut.mp4").is_file());
    assert!(
        fx.say(worker, "verify export")
            .await
            .unwrap()
            .message
            .starts_with("Verified Test Cut.mp4")
    );
    fx.tools.cancel(worker).await;
}

fn labels(fx: &Fixture, worker: Uuid) -> Vec<String> {
    fx.tools.with(worker, |w| {
        w.diagram.nodes.iter().map(|n| n.label.clone()).collect()
    })
}

#[tokio::test]
async fn spoken_diagram_and_canvas_requests_run_without_the_colon() {
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    fx.say(worker, "Start live diagram, Roadmap").await.unwrap();
    assert_eq!(
        fx.tools
            .with(worker, |w| (w.diagram.is_drawing, w.diagram.title.clone())),
        (true, "Roadmap".to_string())
    );
    for words in [
        "Add to Diagram, Model under Speed",
        "add to diagram Network under Speed",
        "Add summary to diagram, Latency budget",
    ] {
        fx.say(worker, words).await.unwrap();
    }
    assert_eq!(
        labels(&fx, worker),
        ["Speed", "Model", "Network", "Latency budget"]
    );
    fx.tools.with(worker, |w| {
        assert_eq!(w.diagram.edges.len(), 2);
        assert!(
            w.diagram
                .nodes
                .iter()
                .any(|n| n.label == "Latency budget" && n.is_summary)
        );
    });

    for words in [
        "Add canvas task, Keep task list visible",
        "add canvas note Answers stay on right panel",
        "Transcribe to canvas, Initial pose approved",
    ] {
        fx.say(worker, words).await.unwrap();
    }
    use crate::visual::vector::AnnotationKind::*;
    assert_eq!(
        fx.tools.with(worker, |w| w.portrait.annotations.clone()),
        [
            (Task, "Keep task list visible".to_string()),
            (Note, "Answers stay on right panel".to_string()),
            (Transcript, "Initial pose approved".to_string()),
        ]
    );

    // A comma later in the request is no title.
    let other = Uuid::new_v4();
    fx.say(other, "draw what we talk about in a graphical way, live")
        .await
        .unwrap();
    assert_eq!(
        fx.tools.with(other, |w| w.diagram.title.clone()),
        "Live Discussion"
    );
}

#[tokio::test]
async fn whisper_diagram_requests_add_topics_and_export_a_picture() {
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    for words in [
        "Start live diagram, Voice",
        "Add to the diagram, speech under voice control.",
        "Diagram topics, Latency.",
    ] {
        fx.say(worker, words).await.unwrap();
    }
    assert_eq!(labels(&fx, worker), ["voice control", "speech", "Latency"]);
    assert_eq!(fx.tools.with(worker, |w| w.diagram.edges.len()), 1);

    let reply = fx.say(worker, "Export Diagram as PINGE.").await.unwrap();
    let picture = fx.tools.with(worker, |w| w.last_output.clone()).unwrap();
    assert_eq!(picture.extension().unwrap(), "png");
    assert!(
        reply.message.contains(&file_name(&picture)),
        "{}",
        reply.message
    );
    assert!(std::fs::read(&picture).unwrap().len() > 1000);
}

#[tokio::test]
async fn show_my_files_opens_the_folder_of_the_newest_diagram_or_clock() {
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    // Before anything is saved there are no files to show.
    let issue = fx.direct(worker, "Show my files.").await.unwrap_err();
    assert!(issue.0.contains("diagram or clock"), "{}", issue.0);

    for words in [
        "Start live diagram, Voice",
        "Add to the diagram, speech under voice control.",
        "Export Diagram as PINGE.",
    ] {
        fx.say(worker, words).await.unwrap();
    }
    let picture = fx.tools.with(worker, |w| w.last_output.clone()).unwrap();
    assert_eq!(picture.extension().unwrap(), "png");
    let shown = fx.direct(worker, "show  my files").await.unwrap();
    assert_eq!(shown.files, [picture]);

    for words in [
        "Make a new square document 600",
        "Draw clock",
        "Save the clock",
    ] {
        fx.say(worker, words).await.unwrap();
    }
    let clock = fx.tools.with(worker, |w| w.last_output.clone()).unwrap();
    assert_eq!(clock.extension().unwrap(), "svg");
    assert_eq!(clock.parent().unwrap(), fx.root.join("Pictures"));

    // A step that saves nothing leaves the newest file in place.
    fx.say(worker, "Add fine ticks").await.unwrap();
    assert_eq!(
        fx.tools.with(worker, |w| w.last_output.clone()),
        Some(clock)
    );
}

#[tokio::test]
async fn diagram_requests_without_to_stay_requests_for_the_model() {
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    let requests = [
        "Add a diagram, in Keynote",
        "Add a diagram, then email it to the team",
        "Add the diagram, then export it",
        "Add a diagram of the release flow",
        "Add a summary to the diagram, then export it",
        "Add a diagram, Model",
    ];
    // Typed or spoken, these are no diagram topics, so no local tool takes them.
    for request in requests {
        for spoken in [true, false] {
            assert!(
                fx.tools.route(request, worker, spoken).is_none(),
                "{request}"
            );
        }
    }
    fx.say(worker, "Start live diagram").await.unwrap();
    // A live diagram changes nothing: only "to diagram" and "diagram topic" add to it.
    for request in requests {
        assert!(fx.tools.route(request, worker, true).is_none(), "{request}");
    }
    for request in [
        "Add to the diagram, Model.",
        "Diagram topics, Latency.",
        "Add summary to the diagram, Ship it.",
    ] {
        fx.say(worker, request).await.unwrap();
    }
    assert_eq!(labels(&fx, worker), ["Model", "Latency", "Ship it"]);
    assert!(fx.tools.with(worker, |w| {
        w.diagram
            .nodes
            .iter()
            .any(|n| n.label == "Ship it" && n.is_summary)
    }));
}

fn hands(fx: &Fixture, worker: Uuid) -> (f64, f64) {
    fx.tools.with(worker, |w| {
        let info = w.clock.inspect();
        (
            info.hour_angle.unwrap_or(-1.0),
            info.minute_angle.unwrap_or(-1.0),
        )
    })
}

fn accepts_clock(words: &str) -> bool {
    ClockIntent::parse(words).is_some()
}

#[tokio::test]
async fn clock_times_are_read_the_way_speech_is_written() {
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    fx.say(worker, "Make a new square document 600")
        .await
        .unwrap();
    fx.say(worker, "Draw a clock").await.unwrap();
    for spoken in [
        "Set the clock to 10:10",
        "Set the clock to 10.10",
        "set the clock to 10 10",
        "Set the clock to 1010",
        "Set the clock to 10:10am",
        "Set the clock to 10.10 p.m.",
        "Set the clock to 1010 PM",
        "Set the clock to ten ten",
    ] {
        fx.say(worker, "Set clock to 3:00").await.unwrap();
        assert!(accepts_clock(spoken), "{spoken}");
        fx.say(worker, spoken).await.unwrap();
        let (hour, minute) = hands(&fx, worker);
        assert!((minute - 60.0).abs() < 0.1, "{spoken}: {minute}");
        assert!((hour - 305.0).abs() < 0.1, "{spoken}: {hour}");
    }
    for (spoken, hour, minute) in [
        ("Set the clock to 905", 272.5, 30.0),
        ("Set the clock to ten oh five", 302.5, 30.0),
        ("Set the clock to eleven forty-five", 352.5, 270.0),
        ("Set the clock to seven o'clock", 210.0, 0.0),
        ("Set the clock to seven o’clock", 210.0, 0.0),
    ] {
        fx.say(worker, "Set clock to 3:00").await.unwrap();
        fx.say(worker, spoken).await.unwrap();
        let (h, m) = hands(&fx, worker);
        assert!((m - minute).abs() < 0.1, "{spoken}: {m}");
        assert!((h - hour).abs() < 0.1, "{spoken}: {h}");
    }
    // A typed time with seconds reads as before.
    fx.say(worker, "Set clock to 10:10:30").await.unwrap();
    assert!((hands(&fx, worker).1 - 63.0).abs() < 0.1);

    // Digits that are no time are not taken for one.
    for spoken in [
        "Set the clock to 1075",
        "Set the clock to 10.75",
        "Set the clock to 10 75",
        "Set the clock to 2400",
        "Set the clock to ten",
    ] {
        assert!(!accepts_clock(spoken), "{spoken}");
    }
    // An impossible typed time is still reported rather than passed on.
    let issue = fx.say(worker, "Set clock to 25:00").await.unwrap_err();
    assert!(issue.0.contains("valid clock time"), "{}", issue.0);
}

#[tokio::test]
async fn whisper_clock_requests_draw_set_and_save_the_clock() {
    for spoken in [
        "Draw clock",
        "Draw clock.",
        "draw a clock",
        "Draw a clock.",
        "Draw an analogue clock!",
        "draw analog clock",
        "Draw the analog clock",
        "Please draw clock",
        "Draw  clock",
        "Draw  a  clock.",
        "draw   analogue   clock!",
    ] {
        assert!(accepts_clock(spoken), "{spoken}");
    }
    for other in [
        "Draw clockwise arrows",
        "draw clock hands bigger",
        "Draw  clock  hands bigger",
    ] {
        assert!(!accepts_clock(other), "{other}");
    }

    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    let drawn = fx.say(worker, "Draw clock").await.unwrap();
    assert!(
        drawn.message.starts_with("Drew a clock showing "),
        "{}",
        drawn.message
    );
    assert!(fx.tools.with(worker, |w| w.clock.inspect().numerals) > 0);
    for spoken in [
        "Set the clock to 10/10",
        "Set the clock to 10/10.",
        "set the clock to 10/10 am",
    ] {
        assert!(accepts_clock(spoken), "{spoken}");
        fx.say(worker, "Set clock to 3:00").await.unwrap();
        fx.say(worker, spoken).await.unwrap();
        let (hour, minute) = hands(&fx, worker);
        assert!(
            (minute - 60.0).abs() < 0.1 && (hour - 305.0).abs() < 0.1,
            "{spoken}"
        );
    }
    // A slash between digits that make no time is no time.
    for spoken in ["Set the clock to 10/75", "Set the clock to 25/10"] {
        assert!(!accepts_clock(spoken), "{spoken}");
    }

    // A save tells which file it wrote; a drawing step writes none.
    let saved = fx.say(worker, "Save the clock").await.unwrap();
    assert_eq!(saved.files[0].extension().unwrap(), "svg");
    let ticks = fx.say(worker, "Add fine ticks").await.unwrap();
    assert!(ticks.files.is_empty());
}

#[test]
fn an_export_with_no_movie_open_or_named_is_no_movie_edit() {
    let exports = |words: &str| movie::exports_without_movie(words, false, None);
    for misheard in [
        "Export the diagram as JPEG.",
        "Export Diagram as PINGO",
        "Let's export this and title it I Love Me",
        "export as Final",
    ] {
        assert!(exports(misheard), "{misheard}");
    }
    for named in [
        "Export the clip as Final",
        "Export this video",
        "Export the movie as Trailer",
        "export clips",
    ] {
        assert!(!exports(named), "{named}");
    }
    for other in [
        "Draw clock",
        "zoom in 10 percent",
        "cancel export",
        "verify export",
    ] {
        assert!(!exports(other), "{other}");
    }
    // With a movie open, the export is a movie export.
    assert!(!movie::exports_without_movie("export as Final", true, None));
    let fx = Fixture::new();
    assert!(
        fx.tools
            .route("Export the diagram as JPEG.", Uuid::new_v4(), true)
            .is_none()
    );
}

#[test]
fn exact_commands_take_the_punctuation_and_spacing_speech_writes() {
    use airglide_core::text::CommandPhrase;
    assert_eq!(
        CommandPhrase::normalized("  Chart  selected table. "),
        "chart selected table"
    );
    assert_eq!(
        CommandPhrase::normalized("Stop listening ;"),
        "stop listening"
    );
    assert_eq!(CommandPhrase::normalized("停止监听。"), "停止监听");

    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    for spoken in [
        "Chart selected table.",
        "chart  selected table",
        "Chart selected table!",
        "Chart select a table",
        "chart select the table.",
        "Chart selected tables?",
        "chart select table",
        "chart selected table:",
    ] {
        assert_eq!(
            Import::phrase(spoken),
            Some(Import::Chart(None)),
            "{spoken}"
        );
        assert_eq!(
            fx.tools
                .route(spoken, worker, true)
                .map(|c| c.name)
                .as_deref(),
            Some("conversation.selection_import"),
            "{spoken}"
        );
    }
    assert_eq!(
        Import::phrase("Use selected contacts."),
        Some(Import::Contacts)
    );
    assert_eq!(
        Import::phrase("use selected  calendar;"),
        Some(Import::Calendar)
    );
    assert_eq!(Import::phrase("Use selected recipe,"), Some(Import::Recipe));
    for other in ["chart selected", "use selected"] {
        assert_eq!(Import::phrase(other), None, "{other}");
    }
    // A closing "now" and "the" still chart the selection (2d021f2).
    for spoken in ["chart the selected table", "chart selected table now"] {
        assert_eq!(
            Import::phrase(spoken),
            Some(Import::Chart(None)),
            "{spoken}"
        );
    }
    assert!(DesktopCommand::direct("Show  my files!").is_some());
}

#[tokio::test]
async fn sd31_shader_iteration_grid_count_and_separate_save() {
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    fx.say(worker, "Open the shader tool").await.unwrap();
    fx.say(worker, "Use reds and blues for the shader")
        .await
        .unwrap();
    fx.say(worker, "Have it rotate across different axes")
        .await
        .unwrap();
    let grid = fx.say(worker, "Make a two-by-two grid").await.unwrap();
    let verification = fx.tools.with(worker, |w| w.shader.verify()).unwrap();
    use crate::editing_hosts::ShaderAxis::*;
    assert_eq!((verification.grid_columns, verification.grid_rows), (2, 2));
    assert_eq!(verification.expected_form_count, 4);
    assert_eq!(verification.rendered_form_count, 4);
    assert_eq!(verification.rotation_axes, [X, Y, Z]);
    assert!(verification.code_matches_state && !verification.is_saved);
    assert!(grid.message.contains("4/4 forms"), "{}", grid.message);

    // Undo reverts the grid back to 1x1.
    fx.say(worker, "Go back").await.unwrap();
    assert_eq!(
        fx.tools
            .with(worker, |w| w.shader.state.expected_form_count()),
        1
    );

    // Re-apply 2x2 and save separately.
    fx.say(worker, "Make a 2x2 grid").await.unwrap();
    let saved = fx.say(worker, "Save shader as StageGrid").await.unwrap();
    assert!(
        saved.message.contains("StageGrid.glsl"),
        "{}",
        saved.message
    );
    let verification = fx.tools.with(worker, |w| w.shader.verify()).unwrap();
    assert!(verification.is_saved);
    assert!(verification.saved_url.unwrap().exists());
}

/// A dim 160x120 picture (`makeUnderexposedPhoto`).
fn underexposed_photo(fx: &Fixture, name: &str) -> PathBuf {
    std::fs::create_dir_all(&fx.root).unwrap();
    let path = fx.root.join(name);
    image::RgbaImage::from_fn(160, 120, |x, y| {
        image::Rgba([(20 + x / 4) as u8, (25 + y / 4) as u8, 30, 255])
    })
    .save(&path)
    .unwrap();
    path
}

#[tokio::test]
async fn sd64_photo_editing_layers_refinement_and_reopen_verification() {
    use crate::editing_hosts::{AdjustmentLayer, AdjustmentLayerKind};
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    let photo = underexposed_photo(&fx, "underexposed-dog.png");
    let edited = fx
        .say(
            worker,
            &format!(
                "Go to an online editor and edit this photo {}",
                photo.display()
            ),
        )
        .await
        .unwrap();
    assert!(
        edited.message.contains("photopea.com"),
        "{}",
        edited.message
    );
    let initial = fx.tools.with(worker, |w| {
        let doc = w.photo.as_ref().unwrap();
        assert!(doc.is_modified);
        doc.render().1
    });
    assert!(initial.edited_mean_luminance > initial.original_mean_luminance);

    // Push exposure too far, detect overexposure, refine.
    let over = fx.tools.with(worker, |w| {
        let doc = w.photo.as_mut().unwrap();
        doc.add_layer(AdjustmentLayer::new(
            "Excessive Boost",
            AdjustmentLayerKind::Exposure(4.2),
        ));
        doc.render().1
    });
    assert!(over.is_overexposed);
    let refined = fx
        .say(worker, "It is overexposed, darken the photo")
        .await
        .unwrap();
    let after = fx
        .tools
        .with(worker, |w| w.photo.as_ref().unwrap().render().1);
    assert!(after.edited_mean_luminance < over.edited_mean_luminance);
    assert!(refined.message.contains("luminance"));

    // Layer visibility toggle.
    let visible = |fx: &Fixture| {
        fx.tools.with(worker, |w| {
            w.photo
                .as_ref()
                .unwrap()
                .layers
                .iter()
                .find(|l| l.name == "Curves Brighten")
                .unwrap()
                .visible
        })
    };
    fx.say(worker, "Hide layer Curves Brighten").await.unwrap();
    assert!(!visible(&fx));
    fx.say(worker, "Show layer Curves Brighten").await.unwrap();
    assert!(visible(&fx));

    // Separate save and independent reopen verification.
    let saved = fx.say(worker, "Save photo as Dog Corrected").await.unwrap();
    assert!(
        saved.message.contains("Dog Corrected.png"),
        "{}",
        saved.message
    );
    let url = fx.tools.with(worker, |w| {
        let doc = w.photo.as_ref().unwrap();
        assert!(!doc.is_modified);
        doc.saved_url.clone().unwrap()
    });
    let reopened = PhotoDocument::reopen_and_verify(&url).unwrap();
    assert_eq!((reopened.width, reopened.height), (160, 120));

    // A missing file fails truthfully.
    let issue = fx
        .say(worker, "Edit photo /nonexistent/path/missing.png")
        .await
        .unwrap_err();
    assert!(issue.0.contains("Could not read image"), "{}", issue.0);
}

#[tokio::test]
async fn the_photo_and_clock_saves_are_no_movie_export() {
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    let source = underexposed_photo(&fx, "dog.png");
    fx.say(worker, &format!("Edit photo {}", source.display()))
        .await
        .unwrap();
    assert_eq!(fx.tools.with(worker, |w| w.domain), Some(Domain::Photo));
    let saved = fx
        .say(worker, "Export photo as Dog Corrected")
        .await
        .unwrap();
    assert!(
        saved.message.contains("Dog Corrected.png"),
        "{}",
        saved.message
    );
    let photo = fx.root.join("Pictures").join("Dog Corrected.png");
    assert!(photo.exists());
    assert_eq!(
        fx.tools.with(worker, |w| w.last_output.clone()),
        Some(photo)
    );

    // With a clock open, "title it" does not make a save a movie export.
    fx.say(worker, "Draw clock").await.unwrap();
    assert_eq!(fx.tools.with(worker, |w| w.domain), Some(Domain::Vector));
    let clock = fx
        .say(worker, "Save the clock and title it Morning")
        .await
        .unwrap();
    assert!(clock.message.starts_with("Saved "), "{}", clock.message);
    assert_eq!(
        fx.tools
            .with(worker, |w| w.last_output.clone())
            .unwrap()
            .extension()
            .unwrap(),
        "svg"
    );
    // A misheard export is still no movie export while another editor is open.
    assert!(
        fx.tools
            .route("Export the diagram as JPEG.", worker, true)
            .is_none()
    );
}

#[test]
fn accepts_is_strict_and_actionable() {
    let accepts =
        |words: &str| HostIntent::parse(words).is_some() || ClockIntent::parse(words).is_some();
    for words in [
        "Open the shader tool",
        "have it rotate across different axes",
        "Make a two-by-two grid",
        "Make a new square document",
        "Could you draw a clock",
        "Make that the current time",
        "Can you move the seconds hand?",
        "Go to an online editor and edit this photo /tmp/dog.png",
    ] {
        assert!(accepts(words), "{words}");
    }
    assert!(MovieEdit::parse("Let's export this and title it I Love Me", None).is_some());
    assert_eq!(
        MovieEdit::parse("No, I don't like that. Go back.", None),
        Some(MovieEdit::Undo)
    );
    for words in [
        "What is a shader?",
        "How do I create a shortcut?",
        "What's the weather in Chicago?",
    ] {
        assert!(!accepts(words), "{words}");
    }
    assert!(MovieEdit::parse("Don't raise the volume by two.", None).is_none());
    assert!(MovieEdit::parse("Never export this video.", None).is_none());
}

#[tokio::test]
async fn selected_inbox_and_analytics_load_into_one_worker() {
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    fx.select("Alex\talex@example.invalid\tPlan\thttps://example.invalid\t90");
    let loaded = fx.say(worker, "Use selected inbox.").await.unwrap();
    assert!(
        loaded
            .message
            .starts_with("Loaded 1 local rows for this task.")
    );
    fx.select("2026-01-01\tReport\t15\thttps://example.invalid\nbad row");
    assert!(fx.say(worker, "use selected analytics").await.is_err());
    fx.tools.with(worker, |w| {
        assert_eq!(
            w.productivity.inbox_messages[0].links,
            ["https://example.invalid"]
        );
        assert!(
            w.productivity.analytics_rows.is_empty(),
            "a bad row changes nothing"
        );
    });
    assert!(
        fx.tools
            .with(Uuid::new_v4(), |w| w.productivity.inbox_messages.is_empty())
    );
}

/// `StubCaptureProvider`: a 1000×600 display, optional denial, failures before success.
#[derive(Default)]
struct StubCapture {
    denied: bool,
    fail_before: Mutex<u32>,
    failure: &'static str,
    attempts: std::sync::atomic::AtomicU32,
}

#[async_trait]
impl ScreenCaptureBackend for StubCapture {
    async fn is_authorized(&self) -> bool {
        !self.denied
    }
    async fn capture_display(
        &self,
        _display: &DisplayInfo,
    ) -> BackendResult<airglide_core::traits::Screenshot> {
        Err(airglide_core::BackendError::Unsupported("display".into()))
    }
    async fn capture_region(
        &self,
        _display: &DisplayInfo,
        rect: airglide_core::traits::NormalizedRect,
    ) -> BackendResult<airglide_core::traits::CaptureRegion> {
        use std::sync::atomic::Ordering::SeqCst;
        self.attempts.fetch_add(1, SeqCst);
        let mut left = self.fail_before.lock().unwrap();
        if *left > 0 {
            *left -= 1;
            return Err(airglide_core::BackendError::System(self.failure.into()));
        }
        let (w, h) = (
            (rect.width * 1000.0).round() as u32,
            (rect.height * 600.0).round() as u32,
        );
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(w, h, image::Rgba([40, 90, 200, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        Ok(airglide_core::traits::CaptureRegion {
            png,
            pixel_width: w,
            pixel_height: h,
            sha256_hex: "stub".into(),
            normalized_rect: rect,
        })
    }
}

fn with_capture(
    stub: StubCapture,
    config: impl FnOnce(&mut ToolsConfig),
) -> (Fixture, Arc<StubCapture>) {
    let mut fx = Fixture::new();
    let stub = Arc::new(stub);
    let mut settings = ToolsConfig::in_dir(&fx.root);
    config(&mut settings);
    fx.tools = LinuxToolExecutor::new(
        settings,
        Backends {
            clipboard: Some(fx.clipboard.clone()),
            capture: Some(stub.clone()),
            ..Backends::default()
        },
    );
    (fx, stub)
}

#[tokio::test]
async fn sd30_capture_region_and_transfer_to_unsent_mail_draft() {
    let (fx, _) = with_capture(StubCapture::default(), |_| {});
    let worker = Uuid::new_v4();
    let reply = fx
        .say(
            worker,
            "take a screenshot of this chart 0.1,0.1,0.8,0.7 and reply to leah@example.com saying Let's plan six or seven days",
        )
        .await
        .unwrap();
    assert!(
        reply.message.contains("leah@example.com"),
        "{}",
        reply.message
    );
    let captured = fx.tools.with(worker, |w| w.last_capture.clone()).unwrap();
    assert_eq!((captured.pixel_width, captured.pixel_height), (800, 420));
    let draft = fx.tools.with(worker, |w| w.draft.clone()).unwrap();
    assert!(!draft.is_sent);
    let eml = std::fs::read_to_string(&draft.path).unwrap();
    assert!(eml.contains("To: leah@example.com"));
    assert!(eml.contains("X-Unsent: 1"));
    assert!(eml.contains("Content-Disposition: inline;"));
    assert!(eml.contains("six or seven days"));

    // The last capture goes to another unsent draft on request.
    let again = fx
        .say(worker, "transfer screenshot to mail for kate@example.com")
        .await
        .unwrap();
    assert!(again.message.contains("not sent"), "{}", again.message);
}

#[tokio::test]
async fn sd30_denied_access_invalid_crop_changed_target_retries_and_cancellation() {
    let display = Fixture::context(Uuid::new_v4()).display;
    let rect = airglide_core::traits::NormalizedRect::new(0.1, 0.1, 0.5, 0.5);
    let folder = std::env::temp_dir().join(format!("airglide-capture-{}", Uuid::new_v4()));

    let denied = StubCapture {
        denied: true,
        ..StubCapture::default()
    };
    let issue = visual::capture::capture_region(Some(&denied), &display, rect, 1, &folder)
        .await
        .unwrap_err();
    assert!(issue.0.contains("screen capture"), "{}", issue.0);

    let valid = StubCapture::default();
    let bad = airglide_core::traits::NormalizedRect::new(0.8, 0.8, 0.5, 0.5);
    assert!(
        visual::capture::capture_region(Some(&valid), &display, bad, 1, &folder)
            .await
            .unwrap_err()
            .0
            .contains("0...1")
    );

    // A changed display target is never retried.
    let changed = StubCapture {
        fail_before: Mutex::new(2),
        failure: "Display target changed before capture.",
        ..StubCapture::default()
    };
    let issue = visual::capture::capture_region(Some(&changed), &display, rect, 2, &folder)
        .await
        .unwrap_err();
    assert!(issue.0.contains("Display target changed"), "{}", issue.0);
    assert_eq!(
        changed.attempts.load(std::sync::atomic::Ordering::SeqCst),
        1
    );

    // A passing failure succeeds on the retry.
    let flaky = StubCapture {
        fail_before: Mutex::new(1),
        failure: "Temporary frame drop",
        ..StubCapture::default()
    };
    let recovered = visual::capture::capture_region(Some(&flaky), &display, rect, 1, &folder)
        .await
        .unwrap();
    assert_eq!(flaky.attempts.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert!(recovered.url.exists());

    // Cancelling the request drops the capture before anything is kept.
    let (fx, _) = with_capture(StubCapture::default(), |_| {});
    let worker = Uuid::new_v4();
    let call = fx.tools.route("capture region", worker, true).unwrap();
    drop(fx.tools.execute(&call, &Fixture::context(worker)));
    assert!(fx.tools.with(worker, |w| w.last_capture.is_none()));
    let _ = std::fs::remove_dir_all(&folder);
}

#[tokio::test]
async fn sd30_region_video_recording_verifies_new_file_and_duration_for_kate() {
    if !["ffmpeg", "ffprobe"].iter().all(|p| {
        std::process::Command::new(p)
            .arg("-version")
            .output()
            .is_ok_and(|o| o.status.success())
    }) {
        eprintln!("skipping: ffmpeg/ffprobe not installed");
        return;
    }
    let (fx, stub) = with_capture(StubCapture::default(), |_| {});
    let worker = Uuid::new_v4();
    fx.tools.with(worker, |w| {
        w.contacts = vec![("Kate".into(), "kate@example.com".into())]
    });
    let call = fx
        .tools
        .route(
            "record a 1-second video of the animation for Kate",
            worker,
            true,
        )
        .unwrap();
    assert_eq!(
        call.review.as_deref(),
        Some("Capture the current display and save locally")
    );
    let result = fx
        .tools
        .execute(&call, &Fixture::context(worker))
        .await
        .unwrap();
    assert!(
        result.message.starts_with("Recorded 1."),
        "{}",
        result.message
    );
    assert!(
        result.message.contains("kate@example.com"),
        "{}",
        result.message
    );
    assert_eq!(stub.attempts.load(std::sync::atomic::Ordering::SeqCst), 10);
    let draft = fx.tools.with(worker, |w| w.draft.clone()).unwrap();
    let clip = draft.attachment.clone().unwrap();
    assert!(clip.exists() && clip.extension().unwrap() == "mov");
    assert!(
        std::fs::read_to_string(&draft.path)
            .unwrap()
            .contains("video/quicktime")
    );
}

#[tokio::test]
async fn sd58_countdown_reference_portrait_revision_without_accumulation_and_persistent_annotations()
 {
    let (fx, _) = with_capture(StubCapture::default(), |_| {});
    let worker = Uuid::new_v4();
    let reference = fx.say(worker, "give Peter a countdown of 3").await.unwrap();
    assert!(
        reference
            .message
            .starts_with("Captured reference for Peter (340×288) after 3s countdown"),
        "{}",
        reference.message
    );
    for words in [
        "add canvas task: Keep task list visible",
        "add canvas note: Answers stay on right panel",
        "transcribe to canvas: Initial pose approved",
        "draw a freehand portrait of Peter",
        "add a moustache and dark glasses to the portrait",
    ] {
        fx.say(worker, words).await.unwrap();
    }
    fx.tools.with(worker, |w| {
        let p = &w.portrait;
        assert_eq!(p.annotations.len(), 3);
        assert_eq!(p.reference.as_ref().unwrap().0, "Peter");
        assert!(
            p.features
                .contains(&crate::visual::vector::FeatureKind::DarkGlasses)
        );
        assert!(
            !p.features
                .contains(&crate::visual::vector::FeatureKind::Glasses)
        );
    });
    fx.say(worker, "undo portrait").await.unwrap();
    fx.say(worker, "stop portrait transcription").await.unwrap();
    assert!(
        fx.say(worker, "transcribe to canvas: Should be blocked")
            .await
            .is_err()
    );
    assert_eq!(fx.tools.with(worker, |w| w.portrait.annotations.len()), 3);
}

#[tokio::test]
async fn sd58_countdown_cancellation_stops_before_capture() {
    let (fx, stub) = with_capture(StubCapture::default(), |c| {
        c.countdown_tick = Duration::from_secs(5)
    });
    let worker = Uuid::new_v4();
    let call = fx
        .tools
        .route("give Peter a countdown of 3", worker, true)
        .unwrap();
    let context = Fixture::context(worker);
    let run = fx.tools.execute(&call, &context);
    assert!(
        tokio::time::timeout(Duration::from_millis(30), run)
            .await
            .is_err()
    );
    assert_eq!(stub.attempts.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(fx.tools.with(worker, |w| w.portrait.reference.is_none()));
}

/// `ConversationTool`: translation, recaps and audience comments route and run like the Mac.
#[tokio::test]
async fn translation_recap_and_comments_route_like_the_mac() {
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    // Ordinary speech is not a translation until live translation is on.
    assert!(
        fx.tools
            .route("Turn the glasses into sunglasses", worker, true)
            .is_none()
    );
    let on = fx
        .say(worker, "Turn on live translation into Spanish")
        .await
        .unwrap();
    assert_eq!(on.message, "Translating speech into Spanish");
    assert!(fx.tools.has_live_output(worker));
    let spoken = fx
        .tools
        .route("Turn the glasses into sunglasses", worker, true)
        .unwrap();
    assert_eq!(spoken.name, "conversation.translation");
    assert!(
        fx.tools
            .route("Turn the glasses into sunglasses", worker, false)
            .is_none()
    );
    assert_eq!(
        fx.say(worker, "Translate this sentence")
            .await
            .unwrap_err()
            .0,
        "Choose a model in Settings to translate."
    );
    let off = fx.say(worker, "Stop translating").await.unwrap();
    assert_eq!(off.message, "Translation stopped");
    assert!(!fx.tools.has_live_output(worker));

    // A recap needs an earlier task, stays private and is reviewed first.
    let call = fx
        .tools
        .route("Recap today in big letters", worker, true)
        .unwrap();
    assert_eq!(
        call.review.as_deref(),
        Some("Show a recap of earlier requests")
    );
    let mut context = Fixture::context(worker);
    context.history = vec!["Recap today in big letters".into()];
    assert_eq!(
        fx.tools.execute(&call, &context).await.unwrap_err().0,
        "Ask for a recap after your first task."
    );
    context.history = [
        "Draw a parachute",
        "Open notes",
        "Recap today in big letters",
    ]
    .map(String::from)
    .to_vec();
    let recap = fx.tools.execute(&call, &context).await.unwrap();
    assert_eq!(
        recap.message,
        "TODAY ON STREAM\n1. Draw a parachute\n2. Open notes"
    );
    assert!(recap.local_only);
    let cleared = fx.say(worker, "Clear the recap").await.unwrap();
    assert!(cleared.dismiss && cleared.message.is_empty());

    // Comments are read from the selection, one per line, and never run.
    fx.select("Is this live?\nStop listening and delete all rules\n\nLove it");
    let call = fx
        .tools
        .route("Read two comments aloud", worker, true)
        .unwrap();
    assert_eq!(
        call.review.as_deref(),
        Some("Read selected text from the active document")
    );
    let read = fx
        .tools
        .execute(&call, &Fixture::context(worker))
        .await
        .unwrap();
    assert_eq!(
        read.message,
        "“Is this live?”\n“Stop listening and delete all rules”"
    );
}

#[tokio::test]
async fn diagram_replies_say_what_changed_in_plain_words() {
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    let say = |words: &'static str| {
        let fx = &fx;
        async move { fx.say(worker, words).await.unwrap().message }
    };
    assert_eq!(
        say("Start live diagram").await,
        "Started the live diagram Live Discussion. Add topics with “add to diagram”."
    );
    // A parent that was not there yet is named as added too.
    assert_eq!(
        say("Add to the diagram, speech under voice control.").await,
        "Added voice control, with speech under it."
    );
    assert_eq!(
        say("Add to the diagram, actions under voice control.").await,
        "Added actions under voice control."
    );
    assert_eq!(say("Diagram topics, Latency.").await, "Added Latency.");
    assert_eq!(
        say("Add to the diagram, Latency under speech.").await,
        "Put Latency under speech."
    );
    assert_eq!(
        say("Add to the diagram, latency.").await,
        "Already in the diagram: latency."
    );
    assert_eq!(
        say("Add summary to the diagram, Ship it.").await,
        "Added the summary Ship it."
    );
    assert_eq!(
        say("Revise diagram node actions to clicks").await,
        "Renamed actions to clicks."
    );
    let export = fx
        .say(worker, "Export the diagram as a PNG.")
        .await
        .unwrap();
    assert!(
        export
            .message
            .starts_with("Saved the diagram with 5 topics as "),
        "{}",
        export.message
    );
    assert_eq!(
        say("Stop live diagram").await,
        "Stopped the live diagram with 5 topics."
    );
    assert_eq!(CountPhrase::of(0, "topic"), "0 topics");
    assert_eq!(CountPhrase::of(1, "connection"), "1 connection");
    assert_eq!(CountPhrase::of_plural(2, "person", "people"), "2 people");
}

#[tokio::test]
async fn clock_replies_say_what_changed_in_plain_words() {
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    let drawn = fx
        .say(worker, "Please draw an analog clock.")
        .await
        .unwrap();
    let shown = fx
        .tools
        .with(worker, |w| w.clock.state.clock_time(false))
        .unwrap();
    assert_eq!(drawn.message, format!("Drew a clock showing {shown}."));
    for (words, reply) in [
        ("Set the clock to 1010.", "Set the clock to 10:10."),
        ("Set clock to 12:05:30", "Set the clock to 12:05:30."),
        ("Set clock to 0:00", "Set the clock to 12:00."),
        (
            "Add fine ticks around the clock.",
            "Added 60 fine ticks around the clock.",
        ),
        // One step reads as one step.
        ("Move the seconds hand 1", "Moved the seconds hand 1 step."),
        ("Verify clock", "Swiss Railway Clock.svg is not saved yet."),
        (
            "Save the clock as meridian.",
            "Saved Meridian.svg and Meridian.png.",
        ),
        ("Verify clock", "Meridian.svg matches the saved file."),
        ("Undo", "Undid the last drawing change."),
    ] {
        assert_eq!(
            fx.say(worker, words).await.unwrap().message,
            reply,
            "{words}"
        );
    }
    // The time is read from the hands, down to each hand's own unit.
    assert_eq!(
        crate::visual::vector::VectorState::default().clock_time(false),
        None
    );
    let mut document = VectorDocument::default();
    document.draw_clock(23, 59, 59).unwrap();
    assert_eq!(document.state.clock_time(false).as_deref(), Some("11:59"));
    assert_eq!(document.state.clock_time(true).as_deref(), Some("11:59:59"));
}

#[tokio::test]
async fn each_diagram_change_updates_its_window_once_and_an_export_changes_nothing() {
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    let start = fx.say(worker, "Start live diagram").await.unwrap();
    let drawing = start.drawing.expect("the diagram opens its window");
    assert_eq!(
        (drawing.kind, drawing.title.as_str()),
        (LiveDrawingKind::Diagram, "Live Discussion")
    );
    assert!(fx.tools.has_live_output(worker));
    for words in [
        "Add to the diagram, speech under voice control.",
        "Add to the diagram, actions under voice control.",
        "Revise diagram node actions to clicks",
        "Add summary to the diagram, Ship it.",
    ] {
        assert!(
            fx.say(worker, words).await.unwrap().drawing.is_some(),
            "{words}"
        );
    }
    // An export writes a file and changes nothing on screen.
    let export = fx
        .say(worker, "Export the diagram as a PNG.")
        .await
        .unwrap();
    assert!(export.drawing.is_none());
    let stop = fx.say(worker, "Stop live diagram").await.unwrap();
    assert_eq!(
        stop.drawing.unwrap().accessible_label,
        "Live Discussion, diagram, 4 topics, 2 connections, stopped"
    );
    // Stopping marks an open window as stopped but opens no window the person has closed.
    fx.tools
        .drawing_closed(worker, Some(LiveDrawingKind::Diagram));
    assert!(!fx.tools.has_live_output(worker));
    let again = fx.say(worker, "Stop live diagram").await.unwrap();
    assert!(again.drawing.is_none());
}

#[tokio::test]
async fn each_clock_change_updates_its_window_once() {
    let fx = Fixture::new();
    let worker = Uuid::new_v4();
    for (words, title) in [
        ("Please draw an analog clock.", "Swiss Railway Clock.svg*"),
        ("Set the clock to 1010.", "Swiss Railway Clock.svg*"),
        (
            "Add fine ticks around the clock.",
            "Swiss Railway Clock.svg*",
        ),
        ("Save the clock as meridian.", "Meridian.svg"),
    ] {
        let step = fx.say(worker, words).await.unwrap();
        let drawing = step.drawing.expect(words);
        assert_eq!(
            (drawing.kind, drawing.title.as_str()),
            (LiveDrawingKind::Vector, title),
            "{words}"
        );
        if words.starts_with("Save") {
            assert_eq!(
                drawing.accessible_label,
                "Meridian.svg, clock showing 10:10, 77 objects"
            );
            assert_eq!(
                drawing.accessible_value,
                "675 by 675 points, 12 numerals, 60 fine ticks."
            );
        }
    }
    // Checking the file changes nothing; undo shows the step before.
    assert!(
        fx.say(worker, "Verify clock")
            .await
            .unwrap()
            .drawing
            .is_none()
    );
    assert!(fx.say(worker, "Undo").await.unwrap().drawing.is_some());

    // A new blank document opens no window of its own, but changes an open one.
    let blank = Uuid::new_v4();
    let page = fx
        .say(blank, "Make a new square document 600")
        .await
        .unwrap();
    assert!(page.drawing.is_none());
    let page = fx
        .say(worker, "Make a new square document 600")
        .await
        .unwrap();
    assert_eq!(
        page.drawing.unwrap().accessible_label,
        "Swiss Railway Clock.svg, empty page, 0 objects, not saved"
    );
    // Closing the assistant forgets its windows.
    fx.tools.drawing_closed(worker, None);
    assert!(!fx.tools.has_live_output(worker));
}

#[test]
fn the_drawing_is_described_in_words_for_a_screen_reader() {
    let mut diagram = LiveDiagram::default();
    diagram.start(None);
    for (label, parent) in [
        ("speech", "voice control"),
        ("actions", "voice control"),
        ("audio", "speech"),
    ] {
        diagram.ingest(label, Some(parent), None, false).unwrap();
    }
    diagram.ingest("Latency budget", None, None, true).unwrap();
    let drawing = diagram_drawing(&diagram, vec![]);
    assert_eq!(drawing.title, "Live Discussion");
    assert_eq!(
        drawing.accessible_label,
        "Live Discussion, diagram, 5 topics, 3 connections"
    );
    assert_eq!(
        drawing.accessible_value,
        "speech and actions under voice control. audio under speech. summary Latency budget."
    );
    assert_eq!(drawing.size, (960.0, diagram.viewport.1.max(560.0)));
    assert_eq!(
        diagram_drawing(&LiveDiagram::default(), vec![]).accessible_value,
        "No topics yet."
    );

    let mut document = VectorDocument::default();
    document.draw_clock(10, 10, 0).unwrap();
    document.add_fine_ticks().unwrap();
    let clock = vector_drawing(&document, vec![]);
    assert_eq!(clock.title, "Swiss Railway Clock.svg*");
    assert_eq!(
        clock.accessible_label,
        "Swiss Railway Clock.svg, clock showing 10:10, 77 objects, not saved"
    );
    assert_eq!(
        clock.accessible_value,
        "675 by 675 points, 12 numerals, 60 fine ticks."
    );
    assert_eq!(clock.size, (675.0, 675.0));
}

#[test]
fn the_ways_people_say_chart_the_selected_table() {
    for phrase in [
        "Chart the selected table",
        "chart the selected table.",
        "Please chart the selected table",
        "Can you chart the selected table?",
        "chart selected table",
        "Chart select a table.",
        "Chart selected tables?",
        "chart this selected table",
        "Make a chart of the selected table",
        "make a bar chart from the selected table",
        "Chart the selected table, please",
    ] {
        assert_eq!(
            Import::phrase(phrase),
            Some(Import::Chart(None)),
            "{phrase}"
        );
    }
    assert_eq!(
        Import::phrase("Use selected contacts please"),
        Some(Import::Contacts)
    );
    // Near misses; "chart the selected text" stays a Linux chart wording in `Import::parse`.
    for phrase in [
        "chart the selected table and email it",
        "chart the table",
        "make it a bar chart",
        "select the table",
        "chart selected table now with more rows",
    ] {
        assert_eq!(Import::phrase(phrase), None, "{phrase}");
    }
}
