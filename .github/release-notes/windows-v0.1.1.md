second windows build of airglide, still an early beta for x64 pcs on windows 10 (2004 or later) and windows 11. this one fixes what people ran into with 0.1.0: the pie chart that came out as a donut, everyday requests that did nothing, and too many prompts. tested on windows server 2022.

the mac app is in the [latest mac release](https://github.com/castor639/airglide/releases/latest).

**install**

1. download `Airglide-Windows.zip` and extract the whole zip to a folder you can write to.
2. run `Airglide.exe`. the build is unsigned, so smartscreen shows "windows protected your pc" the first time: more info, run anyway. if smart app control is on, windows blocks unsigned apps and there is no override.
3. the first run opens one window. it lists a few things to try right away and shows whether windows lets airglide use your microphone, with the switch to turn on if it doesn't.

the zip has `Airglide.exe` with .net 8 built in, and `runtime\` with whisper, its english model and the visual c++ files whisper needs, so nothing else has to be installed.

**fixed since 0.1.0**

- "make it a pie chart" draws a filled pie. "make it a donut chart" still draws the ring, and the reply says which one it made.
- "open a new tab" is no longer read as an app called "new tab".
- "close this tab", "open a new tab", "scroll down", "refresh the page", "go back", "press enter", "type hello world", "copy that", "paste", "select all", "undo", "close this window" and "minimize this window" work with no model. airglide names the keys and the app, like "press ctrl+w in microsoft edge to close this tab". in an app without tabs it says so instead of pressing anything.
- "what is 84 times 36" and "open calculator and add 2 and 2" work with no model.
- a chart from numbers you say works with no model again: "make a bar chart with live 2, fixture 44, partial 20, reference 3, blocked 1". pie and donut too.
- "chart selected table" makes the chart instead of stopping after allow once.
- typing and shortcuts reach the app you were in after you click allow once, and alt+a approves from the keyboard.
- for the first moment after a review appears, only a click can allow it, so keys you were typing for another app can't approve it by accident. declining works at once.
- diagrams and clocks open in a window and change there as you add to them. the files are still saved.
- "click 7 and calculator", which is how whisper often writes "click 7 in calculator", is read as "in calculator". labels with "and" in them, like "find and replace", can be clicked.
- the bar shows what it heard next to every spoken request, so you can tell a mishearing from a failure.
- "show my files" selects the newest file airglide saved in file explorer. "show my charts", "show my diagrams", "show my clocks", "show my drafts" and "show my notes" do the same for one kind. an email draft opens with the .eml selected.
- reading a selection has a time limit and says "couldn't read the selection in time. try again." instead of hanging.
- one first-run window instead of two. on windows server, where the microphone starts off for apps, it says so and names the switch.
- speech starts loading as soon as airglide is on screen. the microphone opens at once, and what you say while the model loads is kept.
- settings and the first-run window show up in screenshots. the bar itself is still left out of captures, so tray, copy last status copies what it said.

**fewer prompts**

- when you say the action and the app yourself, like "click 7 in calculator", it runs without asking. this is so with no model, and with a model once you turned desktop actions on for it.
- airglide's own files and windows never ask: charts, notes, diagrams, clocks, unsent email drafts, exports, and reading a selection you just asked it to use.
- a review has a third choice next to decline and allow once: "allow for this app until i quit". it is kept in memory only, and the tray lists the apps you allowed.
- one request with several steps asks once.
- still asks once: typing, pasting or pressing enter in an app you didn't name, closing a tab or a window, undo.
- still asks every time: anything that sends, deletes, pays, installs or runs, anything in a terminal, a password field, a sign-in or security window, and settings or system tools.

**models**

- every provider type (openai compatible, anthropic, gemini, windows tools, custom json, a local server) can press the listed shortcuts, type, scroll, click a control by its name, open an app and draw charts. before, only "windows tools" could draw a chart and no model could press ctrl+w.
- a model that answers in words is asked once more for one action. if it answers in words again, airglide says "airglide did nothing on your pc. the model only answered in words" and shows what it said. a model's claim is never shown as something done.
- a text-only model no longer fails with http 400 when screen context is on. airglide asks it again without the picture and tells you once.
- a model on your own pc gets 180 seconds to answer and the bar counts them. the timeout message no longer blames your connection.
- the windows tools provider sends `max_completion_tokens` to api.openai.com, which its current models need. a server that refuses a field gets the request once more without it.

**needs a model**

anything that has to read your screen, summaries, and charts from a description instead of numbers you say. pick a model from the grid button or the tray, under models and voice. keys stay in windows credential manager.

**measure it yourself**

start with `Airglide.exe --timings` and airglide writes how long each step took (end of speech, transcript, plan, first action, reply) and the tokens the provider reported to `%LOCALAPPDATA%\Airglide\timings.log`. add `--timings-text` to also write the words it heard. without that flag no words are written.

**known limits**

- small local models often answer in words. airglide asks once more and then says so. it can't make such a model act.
- "zoom in" with no model answers "open the editor first", because it is a movie editor command.
- the mark sits over the middle of a maximized browser's tabs. drag it somewhere else and it stays there.
- the first launch is slow while windows defender scans the app: about 3 to 4 seconds on a fast machine, longer on a slow one.
- the crash while a screen reader polls your windows was not reproduced. selection reading now runs on one thread with time limits, which should prevent it.
- "open that on the other screen" for a diagram or a clock was only tried with one display.
- the app is built on .net 8, which microsoft stopped supporting on november 10, 2026.
- spoken replies need an elevenlabs key, and with them on, airglide sends its replies to elevenlabs.
- on a non-english windows, voice uses the windows speech recognizer, which mishears more than whisper.
- after you turn the windows microphone switch on, windows can keep refusing the app that is already running. airglide tries again and then offers to restart itself.
- airglide can stop responding for a minute or two if a screen reader or another automation tool is reading its window while it works in another app.
- "open notepad and type …", "show me the draft" and "write a summary in notepad" need a model in this build. "show my drafts" works without one.
- the build is unsigned, so smartscreen warns before the first run.

**check the zip**

the zip is built from the `Windows` folder by `Windows\release.ps1`. the same sources give the same zip byte for byte on any x64 windows with the .net sdk 8.0.428, so you can clone the repository, run the script and compare.

sha256 of `Airglide-Windows.zip`: `df2e266d949ea867f7f9eee7db35531b888e5e9f799c59a0278fec24175661d3`
