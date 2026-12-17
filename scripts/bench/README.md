# Benchmark kit

How often does Airglide do a spoken request right at the first try? `requests.json` is a fixed list of
requests with the result each one must have. The same list is used by the tests, by a run of the built app,
and by a person scoring it by voice on a Mac, so every change can be judged by the same number.

## requests.json

`{"version": 1, "requests": [...]}`. Each request:

- `id`: stable, lowercase words joined by hyphens. Never reused or renamed. A new expectation changes `expect`, not the id.
- `category`: apps, tabs-windows, editing, keys, scroll, click, charts, drawing, files, answer, screen or multi-step.
- `source`: video (shown in a published clip), report (a failure a user reported, worded as reported) or everyday.
- `say`: the line as a person says it. Keep it short: listening ends after 0.8 seconds of silence.
- `variants`: what a speech recogniser plausibly writes for the same words (no punctuation, a final period,
  a filler such as "please", "and" heard for "in", number forms such as "ten ten" and "1010"). Each must be
  understood exactly like `say`.
- `setup`, all optional:
  - `front`: the app to bring to the front first.
  - `open`: apps that must be running.
  - `selection`: text to select first.
  - `after`: the id of a request that runs just before, for follow-ups such as "make it a pie chart".
  - `needs`: accessibility, screen or model, so a run without them can skip instead of failing.
  - `state`: one plain sentence about the window to set up, such as "Chrome has two tabs open".
- `expect`, all optional; every key given must hold. This is what the app must end up doing:
  - `front_app`: the app in front afterwards.
  - `input`: the input the app decides to post and the app it goes to:
    `{"kind": "shortcut" | "key" | "type" | "click" | "scroll", "value": "cmd+w" | "return" | "hello" | "Save" | "down", "app": "Safari"}`.
    A list means several inputs in that order.
  - `review`: true when an approval prompt must appear before anything is done.
  - `output_file`: a regular expression the name of a new file in the output folder must match.
  - `reply_contains`: lowercase words or phrases that must all be in the reply.
  - `reply`: "any" when any answer is right.
  - `reply_style`: red, bigger or dismissed, for requests that change the reply on screen.
  - `ask`: true when the right result is one short question instead of an action, or a question before the
    action it names, such as whether to close a window when the app has no tabs.
  - `status_contains`: phrases that must be in the status line.
  - `calls`: how many model calls the request should take (0 means decided on the Mac).
  - `not_running`: apps that must not be running afterwards.
  - `pointer_at`: where the mouse pointer must be afterwards, such as top-left.
  - `window_text`: lowercase text that must show in the front window afterwards, such as Calculator's display.
  - `drawing`: what Airglide must draw: `{"kind": "live-diagram"}`, `{"kind": "diagram-topic", "label": "speech", "parent": "voice control"}`,
    `{"kind": "clock"}`, `{"kind": "clock", "time": "10:10"}` or `{"kind": "clock-ticks"}`.
  - `window`: a window Airglide must show with the result: "drawing" (the diagram or clock as it is drawn) or
    "email draft" (the unsent draft with its address, subject and chart).
  - `recipient`: the exact address an email draft must go to, in the case written here.
  - `points_at`: the control Airglide must point at, such as Save.
- `model_expect`: null when no model should be needed. Otherwise the right first action for a model shown the
  screen and its list of controls: `{"action": "click", "control": "7"}`, `{"action": "key", "value": "return"}`,
  `{"action": "shortcut", "value": "cmd+w"}`, `{"action": "type", "value": "hello"}`, `{"action": "scroll", "value": "down"}`,
  `{"action": "point", "control": "Save"}`, `{"action": "done"}`, plus `{"action": "chart", "value": "bar"}` for a chart,
  `{"action": "move", "value": "top-left"}` for the mouse pointer, and `"contains": [...]` on `done` for words the answer
  must have. A list gives alternatives when more than one first action is right.
- `human`: one sentence a tester reads to judge the result by eye.
- `wrong`: what counts as wrong, as opposed to not done.
- `note`: where the line comes from, and anything still open about it.

Some requests describe results the app cannot produce yet. They stay in the list so the score shows the gap.

## Outcomes

- RIGHT: the expected result at the first try.
- WRONG: something else was done, or a valid request got an error that blames the user.
- REFUSED: it said it cannot, or only explained how.
- NEEDS MODEL: it was handed to a model where none is available.
- NOT DONE: nothing visible happened, or it timed out.
- SKIPPED: the run lacked something in `needs`.
- NOT REACHABLE: only in runs with a stand-in model. The instructions the app gives the model have no way to
  express the right result, so even the best reply cannot be right.

## The test run

`swift test` includes `FirstTryBenchmark`, which says every request and variant to the real app code with a fixed
list of apps and prints a table between the lines `BENCHMARK-BEGIN` and `BENCHMARK-END`. It never posts input:
each step is reported just before it would reach the desktop and is answered in its place. Model replies come
from a stand-in endpoint on 127.0.0.1 that answers with fixtures, not real model output: "ideal" is the best reply
the app's own instructions allow, and "messy" is the same reply wrapped the way models often wrap it (a code
fence, a `<think>` block, a sentence before it, plain prose that turns right when the app asks again more strictly,
or prose both times). A shortcut is read with the front app the request sets up, using the app's own rules for
which shortcut that app gets and when to ask or refuse first. The score never fails the test run.
Two outcomes exist only there: RIGHT DECISION (r) when the app decided the right step but the result also needs a
window these tests cannot see, and UNKNOWN STEP (?) when the app decided a kind of step the benchmark does not know
yet; such a step is listed by its description until the benchmark learns to score it.

## Model stand-in and replay

Two standard-library Python 3 scripts (3.9 or later, macOS or Linux, nothing to install) that measure the
cloud-model part of a request without the app: `model_stub.py` records the exact requests the app sends,
and `replay_openai.py` sends those recordings to a real OpenAI-compatible endpoint and times and judges
the replies.

### model_stub.py: a stand-in model that records

```sh
python3 scripts/bench/model_stub.py --port 8765 --record scripts/bench/fixtures/my-set \
  --captured-commit "$(git rev-parse --short HEAD)" --captured-os "macOS 15.5" --captured-display 1024x768
```

Then, in Airglide's Manage Models, add a profile with provider **OpenAI compatible**, endpoint
`http://127.0.0.1:8765/v1/chat/completions`, any model id and any key (for example `stub`). The Mac tools
provider works on the same path; the Messages API (`/v1/messages`) and Gemini
(`/v1beta/models/{model}:generateContent`) paths answer in their own shapes. The stub listens on
127.0.0.1 only, prints one line per call to standard error, and stops cleanly on SIGTERM or Ctrl-C.

- Replies are canned: `{"action":"done","message":"Stub reply"}` unless `--replies FILE` says otherwise
  (see `stub_replies.json` for the format: match by request text or id, content, refusal, finish reason,
  per-reply delay, HTTP error status with `Retry-After`).
- `--delay-ms` and `--chunk-ms` add simulated delays. Token counts in replies are made up. Nothing timed
  against the stub says anything about a real model.
- Streaming (`"stream": true`) is answered with chat completion chunks as server-sent events. Only the
  chat completions path streams.

**What a fixture holds** (`<request id>.<call>.json`, see the shared format): the request id (from the
`User request:` line of the instruction, matched against `say` and `variants` in `requests.json`; an
unlisted request gets a slug of its words), the call number, the provider, the path without its query
string, what `--captured-*` gave, the body size in bytes, and the exact JSON body with each inline image
replaced by `{"$image": "<file>"}` and written next to it byte for byte.

**What is never recorded or printed**: request headers (so no `Authorization`, `x-api-key` or
`x-goog-api-key` value), query strings (where a `key=` can hide), and any call whose body holds one of
those key values (it is answered but not saved). The body itself is kept as sent, including window
titles, app names and control labels, so capture only on a machine with nothing private on screen.

### replay_openai.py: replay recordings against a real endpoint

```sh
(umask 077; pbpaste > ~/.openai-key)      # once: the key from the clipboard into a private file
python3 scripts/bench/replay_openai.py --fixtures scripts/bench/fixtures/my-set \
  --models MODEL_A,MODEL_B --key-file ~/.openai-key --dry-run | head -1     # how many calls
python3 scripts/bench/replay_openai.py --fixtures scripts/bench/fixtures/my-set \
  --models MODEL_A,MODEL_B --key-file ~/.openai-key --max-requests 300 --out results.csv
```

Options: `--base-url` (default `https://api.openai.com/v1`; plain HTTP only on localhost), `--repeats`
(default 3), `--effort VALUE` (adds `"reasoning_effort": VALUE`, any value the endpoint accepts),
`--stream`, `--only id,id.call`, `--requests FILE` (default `requests.json` next to the script; a
fixture folder may also hold its own `requests.json`), `--timeout` (default 60 s without data, as the
app), `--max-requests` (default 100; a run that needs more is refused before anything is sent),
`--resume` (continue an interrupted CSV without repeating its calls), `--dry-run`.

- The key is read only from `--key-file` or `OPENAI_API_KEY`, sent only in the `Authorization` header to
  the `--base-url` host, and never printed or written. Error messages from the API are shown as type and
  message only, and withheld if they hold any part of the key.
- The body is the fixture's body with the image put back and `model` set. Nothing else changes unless
  `--effort` or `--stream` is given. Calls are made one at a time over one kept-alive connection, as the
  app's URLSession does; the time to open it is in `seconds_connect`, not in `seconds_total`.
- Every call is a row, written as soon as it ends. HTTP 429 is waited out (`Retry-After`, at most 120 s,
  three times) and the call is made again as a new row with the next `attempt` number. Nothing else is
  retried.
- The fixtures folder default skips the synthetic set; name a folder with `--fixtures` to replay it.

The CSV has the shared header
`id,call,model,effort,repeat,http_status,seconds_total,seconds_to_first_action,tokens_in,tokens_out,action,verdict,detail`
followed by `tokens_reasoning,tokens_cached,lenient_valid,stream,attempt,seconds_connect,seconds_to_first_token,finish_reason,fixture_set,host`
and, since the judging rules below, `strict_valid,rule,expressible,reply_text`. A CSV written before those
columns existed still reads, resumes with its own header, and can be judged again with `--summarize`.

- `seconds_total`: request sent to whole body received. `seconds_to_first_action`: with `--stream`, until
  the streamed text first holds one complete action that passes the app's checks; without it, the same
  as `seconds_total`. It is blank when the app would reject the reply.
- Replies are read as the app reads them today (`Client.payload`, `ModelReply.object`, `Action.validated`,
  `KeyShortcut.named`): reasoning blocks are dropped, and the one JSON object is recovered from the
  whole text, a code fence, or a sentence around exactly one action object. `strict_valid` says whether
  the older reading (one leading fence stripped, then exactly one JSON object) would also have accepted
  it; `lenient_valid` whether a forgiving reader finds an action at all; `reply_text` keeps the reply.
- `verdict`:
  - `invalid`: the app would reject the reply. That covers a cut-off or filtered reply, a refusal, no
    recoverable action, an action that fails `Action.validated()`, and a control id missing from the
    recorded list. It also covers a done answer that refuses or explains instead of acting when the
    request asks to act, a done answer that claims something was done when nothing could have been, and
    a place on the screen chosen without a picture.
  - `right` or `wrong`: judged against `model_expect` for the first call of a request.
  - `not-expressible`: the reply is valid, but the fixture's own instruction does not offer the expected
    action (for example a shortcut, in a set recorded before the app offered shortcuts), so no reply
    could have been right. A reply that does the expected thing anyway is still `right`.
  - `unjudged`: no `model_expect`, a later call, or geometry that cannot decide.
  - `error`: no reply to judge (HTTP error or no answer); `http_status` and `detail` say which.
- `expressible`: `yes` or `no` for the first call of a request with `model_expect`, `unknown` when the
  instruction does not settle it. The offered forms are read from the instruction text: the screen
  planner with actions offers point, highlight, click, scroll, type and key, plus shortcuts when it lists
  them (`from: cmd+w (close tab or window), ...`) and open when it shows `{"action":"open"...}`. Guide
  only offers point and highlight. The planner without sight offers controls by id, type, key and its
  shortcut list. Text only offers done. Mac tools offers the actions in its examples.
- `rule` says how a verdict was reached, so hard verdicts and geometric ones can be told apart:
  `control id`, `nearest centre` (geometric), `frame`, `answer text`, `key`, `shortcut`, `typed text`,
  `scroll direction`, `open app`, `action kind`, `not offered`, `reading`, `later call`, `no expectation`,
  `unsupported`, `http`.
- Answer text (`contains` or `reply_contains`): case, curly quotes, thousands separators (3,024, 3 024,
  3'024) and surrounding words or a trailing period do not matter. A number must appear as a number of
  the same value, so 30240, 13024 or 3024.5 never match 3024. Words must appear as whole words.
- Clicks and points by coordinates (`nearest centre`). The app's control list gives each control's centre
  and no size. Distances are measured in fractions of the screen width, with heights scaled by the
  screenshot's height over its width. A control's tolerance is half the distance from its centre to the
  nearest other listed centre, and never more than half the median of those nearest-neighbour distances
  over the whole list. On the recorded Calculator that is 0.022 of the width, half its 0.045 key spacing.
  Right: strictly within the expected control's tolerance and nearer to it than to any other listed
  centre. Wrong: strictly within another listed control's tolerance and nearer to that one. Anything
  else, an expected control that is not listed, or a list of one control is `unjudged`. A highlight is
  judged by its centre. A shortcut press of page down or page up counts as scrolling down or up.
- Exact frames: if a fixture carries the optional field `"control_frames": {"<id>": [x, y, w, h]}` (screen
  fractions, ids as in the control list), coordinates are judged against frames instead (`frame`). No
  capture records them yet. The smallest way to get them without changing what the app sends: in the
  app's benchmark mode, write each control list's frames, in list order, to a JSON-lines file next to the
  run, keyed by the SHA-256 of the exact control-list text that goes into the prompt. A step after the run
  then adds `control_frames` to each fixture whose prompt holds the list with that hash. Existing fixtures
  stay valid without it.
- The summary per model counts each call once. It gives outcomes at the first try, a judgeable line
  (right, wrong and invalid over calls whose expected action the fixture offers, leaving out unjudged
  and not-expressible ones), right out of judged per rule, and not-expressible calls by expected action.
  For times it gives median and worst, the share slower than twice the median, the five slowest calls
  with their tokens, and with `--stream` the medians of first token, first action and whole reply over
  the same calls. Then median tokens and HTTP errors by status. Later repeats of the same body can be
  served from the provider's prompt cache (see `tokens_cached`), which the app's changing screenshots
  would not get, so the summary also gives the median for repeat 1 alone.

Judge results again without calling anything (no key needed):

```sh
python3 scripts/bench/replay_openai.py --summarize results-a.csv results-b.csv \
  --fixtures scripts/bench/fixtures/runner-macos15 --requests scripts/bench/requests.json
```

Rows written with `reply_text` are read and judged again in full. Older rows keep their recorded
validity (an `invalid` row stays invalid), and their `action` column is judged again: the answer-text,
nearest-centre and not-expressible rules all apply. Answer texts there were cut at 60 characters and
coordinates rounded to three decimals, so a click within 0.0005 of a tolerance edge can land on either
side. A reply the older reading rejected cannot be read again, because its text was not kept. Rows
whose fixture is not found keep their verdict.

### Synthetic set

`fixtures/synthetic/` holds seven made-up calls written by `make_synthetic_fixtures.py`: instruction text
copied from the app's source, invented window and control lists, and a 64x40 grey JPEG made by the
script. Every file is marked `"synthetic": true`. Results on the synthetic set show only that the tools
work; they say nothing about any model.
