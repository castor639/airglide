# Airglide for Windows

A native WPF tray assistant for x64 Windows 10 (2004 or later) and Windows 11. Built and tested on Windows Server 2022. This independent MIT port uses the original Airglide artwork and two animated strokes.

## Start

Extract the whole ZIP to a writable folder and run **Airglide.exe**. The unsigned portable release includes .NET 8, NAudio, and the whisper.cpp 1.7.6 runtime with the English base model in the `runtime` folder. On an English Windows, voice uses the bundled Whisper model; other languages use the Windows speech recognizer when one is installed. The `runtime` folder also carries the Visual C++ runtime DLLs Whisper needs, so nothing else has to be installed. Start Airglide with `--whisper <model>` to choose a model yourself. Windows SmartScreen warns about the unsigned app the first time: choose **More info**, then **Run anyway**. Smart App Control, when it is on, blocks unsigned apps without an override.

- The first launch opens one window: requests to try with no model or key, what Windows allows with a button to its Settings page, and an optional model. **Start** closes it. Open it again from the tray → **Permissions…**. Later launches open no window.
- Airglide starts as two floating strokes at the top center of the screen. Click the mark or press **Enter** or **Space** when focused to open the composer. **Esc** folds it away and keeps your draft. **Enter** sends a typed request and folds the composer back into the mark. Click again to start another task. Over a maximized browser the mark covers the middle of the tab strip and the address bar. Drag it out of the way and it stays there on that display, after a restart too, until **Reset Position** on its right-click menu.
- **Ctrl+Alt+G** hides the visible assistant and clears the session or reopens the composer on the pointer's display. Double-click the tray icon to toggle. Right-click it for profiles, settings, preview and quit. **Copy Last Status** puts a short note on the clipboard for a bug report: the version, Windows, the kind of model without its key, the words last heard, the status or reply and the time.
- **Ctrl+D** with Airglide focused or the microphone button starts listening. Allow desktop microphone access in Windows privacy settings. While Windows keeps it off, the bar names the exact switch, with a button to its Settings page, instead of listening. Whisper loads in the background once Airglide is on screen. Until it is ready the status counts “Preparing speech · loading the model”, and what you say meanwhile is kept. Wait for **Listening** and pause about half a second between commands. After each spoken request the status shows what the recognizer wrote, such as Heard “close this tab”, with the time, and how Airglide read the words when it read them another way, until the next request. Say “stop listening” to disconnect. The square stops work or listening. With the composer folded, **Esc** stops work, dismisses a reply or hides an idle assistant.
- Try `/demo` for a simulated highlight. In voice mode try “Can you hear me?”, “Write that in red”, “Make it way bigger”, “Get rid of that”. Other local styles include bold, underline, italic, smaller, blue, green and reset.
- A request made while a task runs waits its turn on that assistant (up to three wait; the status shows what is next). Say “Meanwhile…”, “While you are doing that, can u … too?”, “in parallel”, “on the side”, “separately”, “in the background” or use `/parallel` to run it alongside in a separate floating Airglide, up to three at once. Each has its own animated mark, drawn pointer, draft, reply, and copy of recent context and chart data. Click that mark for a follow-up. Its square stops just that task. A finished extra assistant closes itself after a few seconds; hover over it or click its mark to keep it open. The global shortcut clears the whole session.
- Several agents can plan and show guidance at once. Their visual pointers move independently. Windows has one physical cursor, so approved input and desktop changes run one at a time. Agents also share the movie timeline and a single microphone.
- The speaker button toggles spoken replies independently of listening. Go to **Models and voice → Voice** to save an ElevenLabs key, load or enter a voice ID, choose a model and preview it. When enabled, Airglide sends final replies to ElevenLabs. Recognition discards input during playback and briefly afterward to reduce feedback.

## Experimental live voice on Windows

The default speech path is unchanged. The following options are available when building this branch from source.

| Option | What changes |
|---|---|
| `--fast-loop` | Streams the model's response, uses a recent frame and checks for a settled screen after native actions. A complete, validated decision is required before input. |
| `--terra-live` | Enables the fast loop, streams detected speech to OpenAI for transcription and keeps the latest display frame locally while listening. |
| `--terra-preview` | With live mode, starts describing one to six visible buttons as speech begins. The app waits for the final transcript, checks the current screen and follows normal review before pressing a button. |
| `--terra-reuse` | With live preview, reuses recent button descriptions when the profile, window, display, controls and rendered button images match. Up to four sets are eligible for 45 seconds during the same listening session. Each action is reviewed independently. |

Select **OpenAI compatible** with the standard OpenAI Chat Completions endpoint, model `gpt-6.1-terra`, screen context and desktop control. Configure the key in **Models and voice**. Exit the existing tray app, start the build with the desired flags and select **Listen**.

~~~powershell
.\Airglide.exe --terra-live --terra-preview --terra-reuse
~~~

Try “Choose the blue button” in a window with a single matching button. Preview handles short English requests for one color or icon. Other instructions can use the regular planner. If you interrupt a request, the app may stop and ask you to repeat it. A short pause or background noise can also interrupt a turn. Restart without the flags to return to the standard speech path.

**Privacy and cost.** Live mode sends speech, including a short lead-in, to OpenAI's `gpt-live-transcribe`. The app samples the screen locally and sends individual images and UI context for visual requests. Preview can send an image as soon as it detects speech, even if you later cancel or the request turns out to be unrelated to the screen. Close sensitive content before listening. Both transcription and vision can incur charges. Use the square stop control to end listening.

### What we measured

One Windows Server 2022 run per build used identical synthesized audio, four short button commands, eight visible trials and four delayed trials. A separate app changed the colors of two native buttons. The test program cropped images to the test area, approved the test controls and timed the first native click from the end of speech. Each of the following builds clicked all 12 targets correctly.

| Build | Median | Mean |
|---|---:|---:|
| Original | 3.55 s | 3.78 s |
| Fast loop | 3.36 s | 3.40 s |
| Continuous audio and local capture | 3.22 s | 3.49 s |
| Live preview | 1.24 s | 1.86 s |
| Live preview with reuse | 1.19 s | 1.43 s |

On this small, repeated task, preview with reuse reduced median latency by 66.6% and mean latency by 62.0%. Eight trials reused descriptions. A new delayed appearance took 1.79 s to click, while three repeat appearances took 0.33–0.34 s. During a separate spoken correction the original followed the corrected instruction and live mode stopped without clicking. Earlier tuning runs missed targets during repaint and focus changes. These figures exclude human approval time and do not predict speed in other apps or with a physical microphone.

## Try it offline

Try “calculate 84 * 36”, “what is 84 times 36”, “open Calculator and add 2 and 2”, “write a note saying Hello”, “make a bar chart with Live 2, Fixture 44, Partial 20”, “make it a pie chart” or “make it a donut chart” after a chart, and “show my files”. A new bar, pie or donut chart is drawn offline when the request names each label and its number. Other requests, such as a summary, go to the selected model. Charts, calculations, live diagrams and clocks use native Airglide windows, and a diagram or clock changes in its window as you add to it or edit it. Notepad opens UTF-8 documents. Find PNG and text revisions in a new Airglide folder under your home Downloads directory. “Show my files” selects the newest file Airglide saved in File Explorer, and “show my charts”, “show my diagrams”, “show my clocks”, “show my drafts”, “show my movies”, “show my notes” or “show that file” the newest of one kind. Use “switch to Notepad” to restore an existing window. Offline and Windows tools profiles recognize exact launch requests for Notepad, File Explorer, Calculator, Paint, Chrome, Edge and VS Code when installed.

Exact commands such as “close this tab”, “open a new tab”, “reopen closed tab”, “next tab”, “go back”, “refresh the page”, “scroll down”, “scroll to the top”, “press enter”, “press escape”, “copy that”, “paste”, “cut”, “select all”, “undo”, “redo”, “save”, “delete the last word”, “close this window”, “minimize this window” and “type hello world” work with every profile and without a model. Each one goes to the app you were using. One that only moves around, such as scrolling, a new or next tab, copy, select all or minimize, runs at once; one that changes or can lose your work, such as paste, press enter, typing, undo, cut or closing a tab or window, shows a review that names the keys and the app, for example “Press Ctrl+W in Google Chrome to close this tab”. With a model whose desktop actions are off, every one asks. Tab commands go only to an app with tabs, such as a browser or Windows Terminal; for an app without them, such as classic Notepad, Airglide presses nothing and says “Notepad has no tabs. Say “close this window” to close it.” Undo and go back stay movie edits while a movie is open. Other wording goes to the model.

### Point and click by name

Focus a window, click the Airglide mark and ask “point to Edit in Notepad” or “click File in Notepad”. A click that names the control and the app runs without a review when that app is in front and exactly one control has that name. “Click File” with no app, words heard only after a fix such as “and Notepad” for “in Notepad”, and Send, Delete or similar controls show a review first: choose **Allow once** or **Decline**. The review takes the keyboard while it waits, with **Decline** focused, so Alt+A allows once, Alt+D declines, Esc cancels and Tab moves between the choices; the app you were using gets the keyboard back before anything is sent. For the first moment after the review takes the keyboard, keys can only decline or cancel, so keys you were typing for that app allow nothing; a click on **Allow once** works at once. These commands resolve locally using Windows UI Automation and skip screen capture and model requests. Spoken replies still use ElevenLabs when enabled.

Use the visible label and the app name or executable stem. “Click File” uses the current app. Whisper often writes “in” as “and”, so “Click 7 and Calculator” presses 7 in Calculator, unless a control is labelled “7 and Calculator”. A label with “and” in it, such as “Find and Replace”, works when that control is there. Airglide checks a named app against the foreground process remembered when the composer opened. It stops on missing or ambiguous controls, mismatched apps, or changed targets. Custom-drawn surfaces and some hosted apps may lack a matching control or process name.

### Work on a second monitor

Use Windows **Extend** mode. Try “open that on the other screen”, “on my second monitor, write a note saying Launch at noon”, then “append Bring lunch on the other screen”. Include the placement phrase with each request. Notes, charts, calculations and answers use a per-worker non-activating window with an animated visual pointer. The app updates its own content without injecting keystrokes or moving the system pointer. Third-party apps still use Windows' shared foreground input. The side panel requires a separate extended display.

### Voice replay and movie editing

With a terminal in the extracted folder, quit Airglide from the tray before changing launch options. The optional FFmpeg download installs a checksum-verified Gyan Windows build locally under runtime. You can also use ffmpeg, ffprobe and ffplay from PATH.

```powershell
powershell -ExecutionPolicy Bypass -File .\Get-Media.ps1 -Movie
.\Airglide.exe --movie "C:\Media\clip.mp4"
```

“Open the editor” selects a file if you omit the movie path. Try “move the playhead to four seconds”, “cut there”, “zoom in a little”, “go ten more”, “set saturation to 150”, “set exposure to one”, “actually go back”, “turn the volume up by two”, “export this as Solar Flare”, “play it”. Cut trims the beginning. Undo reverses the last edit. The preview is a processed still at the playhead. Play opens the latest export or renders a preview. MP4s go in the Airglide folder in your user profile and repeated names get numeric suffixes.

Replay a mono 16 kHz 16-bit PCM WAV through the same pause detector and Whisper decoder. Press **Ctrl+D** after launching. Omit the file option for the default microphone. Use `--whisper "C:\Models\ggml-base.en.bin"` to override the model. Use `--demo` for preview, `--animate` to force animation when Windows reduces motion, and `--recordable` to include the bar, pointer and overlays in screen recordings and screen captures.

```powershell
.\Airglide.exe --voice-file "C:\Media\commands.wav"
```

### Measure speed and cost

Start Airglide with `--timings` to write one line per step of every request to %LOCALAPPDATA%\Airglide\timings.log, or `--timings <file>` to choose the file. Each launch appends. It records in milliseconds when speech ended, the transcript and its recogniser, the plan and its route, the first review, your wait for **Allow once**, the first action and the reply, and for each model request its HTTP round trip, bytes and JPEG sent, and the tokens the provider reports, or “not reported”. Every request ends with a summary line, the one without `mark=`, that you can paste into a report. Keys and headers are never written, and words, what you typed or said, what the recognizer heard, even when it ran nothing, and the reply, are written only when you add `--timings-text`; otherwise only their lengths are. Without the flag nothing is measured and no file is written.

## Connect a model

Use the grid button or tray → **Models and voice**. Choose a provider and complete POST URL, enter a model ID and optional key, then **Save and use**. Switch profiles from the grid or tray. Switching clears conversations and cancels tasks. Profile metadata is in %LOCALAPPDATA%\Airglide\profiles.json. Keys are stored separately in Windows Credential Manager per profile and resolved URL. Leave the field blank to retain the key for that destination. Supply credentials through the key field. HTTPS is required outside loopback. Redirects are disabled.

- **OpenAI compatible** uses chat completions with JSON object responses and image URLs. For local vision models, set the complete URL such as `http://127.0.0.1:11434/v1/chat/completions`.
- **Anthropic Messages** uses Messages and **Gemini** uses generateContent with a {model} substitution.
- **Windows tools** uses a text-only Chat Completions endpoint. The planner can request chart, document, reveal, calculation and answer operations, which execute directly, and the reviewed actions below. Use `--local` for the loopback profile on port 8080 with model ID local.
- **Custom JSON** supports a header, optional Bearer prefix, nested template and dot-separated response path such as results.0.text. Whole-string placeholders are $model, $prompt, $jpeg and $dataURL. A blank path reads the root. Return an action object or a string containing it.

A model on this PC or the local network gets 180 s per request and a cloud model 90 s; the bar counts the seconds while it waits. A model that refuses the screenshot because it can't read pictures is asked once more without it, gets no screenshots until Airglide quits, and the reply says so once. Windows tools requests send `max_completion_tokens` to api.openai.com and `max_tokens` elsewhere; a server that refuses one of these, `temperature` or `response_format` gets the request again without it, and that shape is kept for the profile until Airglide quits.

Vision requests send the selected display as JPEG, app names, up to 48 visible front-window control labels and roles when available, recent context and this turn’s actions to the endpoint. Airglide asks Windows to leave its bar, pointer and overlays out of screen captures unless recordable, so the screenshots it sends show the desktop itself. Settings, the first-run window and Airglide's other windows can be captured like any window. Windows capture support varies, and some virtual machines capture everything. When a screenshot leaves the bar out, tray → **Copy Last Status** copies what it said. A model returns one JSON action at a time.

```json
{"action":"highlight","x":0.2,"y":0.35,"width":0.3,"height":0.12,"message":"Select this row."}
```

- Use point or click with a control number from the current request, e.g. `{"action":"click","control":6}`. Each capture gets fresh numbers. Airglide resolves the center and checks the control identity, label, bounds and hit target before sending a click.
- Point or click also accepts normalized x and y. For coordinate clicks inside a recognized control Airglide uses the center of the smallest matching control. Other coordinate clicks rely on window and position checks. Highlight adds width and height. Scroll adds signed pixels up to 1200 in magnitude, positive up.
- Use type with single-line text up to 240 UTF-16 units or key with text equal to return, tab, escape, left, right, up, down or delete.
- Use done with message and optional style fields color (#RRGGBB), scale (0.75–4), bold, italic and underline.
- Every provider, with or without screen context, may also return a listed shortcut such as `{"action":"shortcut","text":"close tab"}`, type into the focused field, click a control by its visible name with `{"action":"click","text":"Save"}`, open an app with `{"action":"open","text":"Notepad"}`, or a chart, note, files or calculation action. These need no screenshot and each one is reviewed as described below. A model without screen context returns `{"action":"screen"}` when a request needs the screen, and Airglide names the setting to turn on.
- A reply in words, or an action Airglide doesn't know, is asked for once more with the contract stated strictly. An action inside a code fence or a sentence is used when it is the only one. For a request to act on the PC, a done message or answer before Airglide did anything counts as words too. If the model answers in words again, the reply starts “Airglide did nothing on your PC.” and quotes the model, or says it only repeated your request.
- Enable **Allow desktop actions with individual approval** in a vision profile to let the model click, type, scroll and press keys. The first step of a request shows a review; **Allow once** also covers that request’s next clicks, typing, keys and scrolls in the same app. When the request named the app, **Allow for this app until I quit** covers the same kind of step there until Airglide quits or you switch models; the tray lists them under **Apps allowed until you quit**, where a click takes one back. Sending, deleting, terminals, the Run dialog, sign-in windows, password fields, Settings and system tools ask every time. The app rechecks foreground window, process, focused control, geometry and pointer destination before each step. Repeated unchanged attempts pause and a turn has a ten-step limit. Apps can reject synthetic input. A scroll amount is a Windows wheel delta, 120 for one notch of the wheel; how far a notch moves is up to each app.

## Build from source

Use a Windows x64 machine with the .NET 8 SDK and PowerShell. From the Windows directory run

```powershell
.\build.ps1
.\dist\Get-Media.ps1 -Whisper -Movie
.\dist\Airglide.exe
```

To build the zip of a release, clone the repository fresh, check out the release's commit and run

```powershell
.\release.ps1
```

It needs the .NET SDK version named in `global.json`, builds the app, adds Whisper, its model and the Visual C++ runtime with each download's SHA-256 checked, and writes `release\Airglide-Windows.zip` with its SHA-256. The same commit gives the same zip, byte for byte, on any x64 Windows, so the SHA-256 it prints can be compared with the one in the release notes.

For the debug integration checks, quit any running instance. The base suite opens temporary windows, checks display capture in memory and creates then removes an isolated fixture credential. The optional flags exercise the four-command WAV and a test movie longer than four seconds, and write an export under Downloads.

```powershell
dotnet build --no-restore
$env:PATH = "$PWD\dist\runtime;$env:PATH"
$exe = ".\bin\Debug\net8.0-windows\win-x64\Airglide.exe"
& $exe --test "$PWD\checks.txt" --animate --voice-file "C:\Media\commands.wav" --whisper "$PWD\dist\runtime\ggml-base.en.bin" --movie "C:\Media\clip.mp4"
```

## Components

Airglide uses the MIT license in LICENSE. Third-party components retain their respective licenses. The optional FFmpeg tools run as separate programs. [NAudio 2.2.1](https://github.com/naudio/NAudio) · [whisper.cpp 1.7.6](https://github.com/ggml-org/whisper.cpp/releases/tag/v1.7.6) · [OpenAI Whisper](https://github.com/openai/whisper) · [FFmpeg Windows builds](https://www.gyan.dev/ffmpeg/builds/) · [.NET](https://github.com/dotnet/runtime)
