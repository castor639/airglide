# Airglide for Linux

Airglide is a desktop assistant you can talk or type to. This fork adds a native GTK 3 app for Linux with local tools, model chat, screen sharing, and reviewed desktop actions. It runs on X11 and Wayland. It shares the C# core with the Windows app.

**[Linux installation, dependencies, voice setup and desktop permissions](Linux/README.md)**

To build from source on Linux, install the .NET 10 SDK and the desktop dependencies in the guide, then run these commands from the repository root.

```sh
sh Linux/build.sh
./dist/airglide-linux-x64/airglide --demo
```

Use the directory ending in `linux-arm64` on ARM64. Alpine builds use `linux-musl-x64` or `linux-musl-arm64`. The packaged app includes its .NET runtime. The Linux workflow builds all four archives and exercises the x86-64 packages across seven distributions.

## Original Mac and Windows project

The following clips and download links are from [upstream Airglide](https://github.com/castor639/airglide). The Linux app has its own interface and [feature coverage](Linux/README.md#desktop-support).

site: [getairglide.pages.dev](https://getairglide.pages.dev)

https://github.com/user-attachments/assets/db482a0a-c138-4742-be3a-e120964447fd

## clips

click a row to play it.

### mac

<details>
<summary><b>voice</b> · talk to it and it answers out loud</summary>

https://github.com/user-attachments/assets/fb4fe962-3551-4ad7-9f56-78e79058f2a3

</details>
<details>
<summary><b>charts</b> · select a table, ask for a chart, then ask for a pie chart</summary>

https://github.com/user-attachments/assets/e5f19fd8-69f7-4cd6-aa09-286797088e5f

</details>
<details>
<summary><b>email drafts</b> · ask it to email the chart. it saves an unsent draft and shows you the file</summary>

https://github.com/user-attachments/assets/c4ca4cd6-019c-46cf-adae-cf3cc8e878a7

</details>
<details>
<summary><b>diagrams</b> · describe a diagram. it draws each part as you speak and saves a png</summary>

https://github.com/user-attachments/assets/2ae00f88-9058-44bc-9992-ee19097b15b1

</details>
<details>
<summary><b>vector clock</b> · ask for a clock. it draws one, sets the hands to 10:10 and saves an svg</summary>

https://github.com/user-attachments/assets/b290af98-03f5-4491-a446-9144837bf02b

</details>
<details>
<summary><b>app control</b> · tell it to switch apps. it opens a chrome tab, then calculator, and presses 7, 8, 9</summary>

https://github.com/user-attachments/assets/65cf0de7-9e23-48e2-8612-95cf951802ec

</details>

### windows

[Airglide-Windows.zip](https://github.com/castor639/airglide/releases/download/windows-v0.1.0/Airglide-Windows.zip) is a portable build for x64 windows 10 (2004 or later) and windows 11. unzip it and run `Airglide.exe`. setup and known limits are in the [release notes](https://github.com/castor639/airglide/releases/tag/windows-v0.1.0), and the source is in [Windows](Windows). every request in these clips is spoken. the chart and email clips come from an earlier build.

the mouse pointer doesn't show in these recordings because windows hides it on a vm with no mouse attached. the clicks are real.

<details>
<summary><b>full demo</b> · about two minutes, every request spoken</summary>

https://github.com/user-attachments/assets/44c906f0-b98b-44d3-9dab-5b6cf0524c9f

</details>
<details>
<summary><b>voice</b> · it answers on screen, turns the answer red, makes it bigger, clears it and opens calculator</summary>

https://github.com/user-attachments/assets/b2e2a065-8037-4344-a0d5-30e4bc674a65

</details>
<details>
<summary><b>charts</b> · a bar chart from five spoken numbers, then a pie chart, a bar chart again and a summary in notepad</summary>

https://github.com/user-attachments/assets/9af552f8-c7d0-4cfb-bc69-88f84e462108

</details>
<details>
<summary><b>email drafts</b> · it drafts the chart to an example.com address as an unsent .eml and opens the folder in file explorer</summary>

https://github.com/user-attachments/assets/1a6e8514-3721-4e1e-a36d-66f8c1a472e3

</details>
<details>
<summary><b>vector clock</b> · it sets a clock to the current time, adds fine ticks and saves it as meridian, opened in edge</summary>

https://github.com/user-attachments/assets/30b43386-9182-4a00-8805-42e29c87f1d7

</details>
<details>
<summary><b>app control</b> · it switches to edge, then calculator, and presses 7, 8, 9, asking you to approve each press</summary>

https://github.com/user-attachments/assets/c8e10f03-f303-41c4-b987-5f9c71821673

</details>

## parallel assistants

ask while airglide is busy and the request waits its turn on the same assistant. say "meanwhile…" or "in parallel…" to run something alongside in another assistant, up to three at once. a finished extra assistant closes by itself after a few seconds, unless it still shows or plays something, like a panel on the other screen, the movie editor or music. hover over it to keep it open, or close it sooner with ×.

## download

[Airglide-Mac.dmg](https://github.com/castor639/airglide/releases/latest/download/Airglide-Mac.dmg) for apple silicon macs on macos 14 or later. the build is ad hoc signed, so macos asks you to approve it the first time: system settings, privacy & security, open anyway.

[Airglide-Windows.zip](https://github.com/castor639/airglide/releases/download/windows-v0.1.0/Airglide-Windows.zip) for x64 windows 10 (2004 or later) and windows 11. the build is unsigned, so windows smartscreen warns you the first time: more info, run anyway.

## Mac build

you need macos 14 or later and xcode 16 or newer. the package has no third-party dependencies.

```sh
./build.sh
open dist/Airglide.app
```

no api key yet? run `open dist/Airglide.app --args --demo` for a short preview.

`swift test` runs the tests. the mp4 files are in [clips](clips).

mit license. airglide is independent and has no affiliation with openai.
