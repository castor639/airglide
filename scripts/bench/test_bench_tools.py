"""Tests for model_stub.py and replay_openai.py. Run: python3 -m unittest discover -s scripts/bench -p 'test_*.py'"""

import base64
import contextlib
import csv
import http.client
import io
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import types
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import make_synthetic_fixtures as synthetic  # noqa: E402
import model_stub  # noqa: E402
import replay_openai as replay  # noqa: E402

FAKE_KEY = "test-key-not-real"
SYNTHETIC = HERE / "fixtures" / "synthetic"

REQUESTS = {
    "version": 1,
    "requests": [
        {"id": "open-calculator", "say": "open calculator",
         "variants": ["Open calculator.", "open the calculator"], "model_expect": None},
        {"id": "click-save", "say": "click save", "variants": [], "model_expect": {"action": "click", "control": "Save"}},
    ],
}


def post(port, path, body, headers=None, raw=None):
    """Sends one POST straight to 127.0.0.1 (no proxy) and returns (status, headers, body bytes)."""
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    data = raw if raw is not None else json.dumps(body).encode()
    connection.request("POST", path, body=data, headers=dict({"Content-Type": "application/json"}, **(headers or {})))
    response = connection.getresponse()
    payload = response.read()
    connection.close()
    return response.status, dict(response.getheaders()), payload


def all_bytes(folder):
    return b"".join(p.read_bytes() for p in Path(folder).rglob("*") if p.is_file())


class StubServer:
    """Runs model_stub in this process on a free port and collects its log lines."""

    def __init__(self, folder=None, replies=None, requests=None, **options):
        self.lines = []
        self.stub = model_stub.Stub(record=folder, requests=requests, replies=replies or {},
                                    log=self.lines.append, **options)
        self.server = model_stub.make_server(self.stub)
        self.port = self.server.server_address[1]
        self.url = "http://127.0.0.1:%d/v1" % self.port

    def __enter__(self):
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        return self

    def __exit__(self, *exc):
        self.server.shutdown()
        self.server.server_close()


class TempDir:
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="bench-test-"))
        self.requests = self.tmp / "requests.json"
        self.requests.write_text(json.dumps(REQUESTS))

    def tearDown(self):
        shutil.rmtree(str(self.tmp), ignore_errors=True)


class StubTests(TempDir, unittest.TestCase):
    def test_records_exact_body_and_never_stores_keys(self):
        jpeg = synthetic.picture()
        prompt = synthetic.instruction("Open calculator.", workspace="Front app: Finder (com.apple.finder).")
        body = synthetic.chat_body(prompt, jpeg)
        record = self.tmp / "rec"
        with StubServer(record, requests=self.requests) as stub:
            status, headers, payload = post(
                stub.port, "/v1/chat/completions?key=" + FAKE_KEY, body,
                {"Authorization": "Bearer " + FAKE_KEY, "x-api-key": FAKE_KEY, "x-goog-api-key": FAKE_KEY})
        self.assertEqual(status, 200)
        reply = json.loads(payload)
        self.assertEqual(reply["choices"][0]["message"]["content"], '{"action":"done","message":"Stub reply"}')
        self.assertEqual(reply["choices"][0]["finish_reason"], "stop")
        saved = json.loads((record / "open-calculator.1.json").read_text())
        self.assertEqual(saved["id"], "open-calculator")
        self.assertEqual(saved["call"], 1)
        self.assertEqual(saved["provider"], "chat")
        self.assertEqual(saved["path"], "/v1/chat/completions")
        expected = json.loads(json.dumps(body))
        expected["messages"][0]["content"][1]["image_url"]["url"] = {"$image": "open-calculator.1.jpg"}
        self.assertEqual(saved["body"], expected)
        self.assertEqual((record / "open-calculator.1.jpg").read_bytes(), jpeg)
        self.assertEqual(sorted(p.name for p in record.iterdir()), ["open-calculator.1.jpg", "open-calculator.1.json"])
        self.assertNotIn(FAKE_KEY.encode(), all_bytes(record))
        self.assertNotIn(FAKE_KEY, "\n".join(stub.lines))
        self.assertEqual(len(stub.lines), 1)
        self.assertIn("POST /v1/chat/completions id=open-calculator call=1", stub.lines[0])
        self.assertIn("image=yes", stub.lines[0])
        self.assertIn("bytes=%d" % len(json.dumps(body).encode()), stub.lines[0])

    def test_refuses_to_record_a_body_holding_the_key(self):
        body = synthetic.chat_body(synthetic.instruction("open calculator " + FAKE_KEY, has_image=False), b"")
        record = self.tmp / "rec"
        with StubServer(record, requests=self.requests) as stub:
            status, _, _ = post(stub.port, "/v1/chat/completions", body, {"Authorization": "Bearer " + FAKE_KEY})
        self.assertEqual(status, 200)
        self.assertEqual(list(record.iterdir()), [])
        self.assertIn("id=unknown", stub.lines[0])
        self.assertIn("not recorded", stub.lines[0])
        self.assertNotIn(FAKE_KEY, "\n".join(stub.lines))

    def test_request_ids_come_from_the_request_list(self):
        record = self.tmp / "rec"
        with StubServer(record, requests=self.requests) as stub:
            post(stub.port, "/v1/chat/completions", synthetic.chat_body(synthetic.instruction("open the calculator"), b""))
            post(stub.port, "/v1/chat/completions", synthetic.chat_body(synthetic.instruction("Open calculator."), b""))
            wrapped = "Standing user instructions, when relevant to this request:\nBe quick\n" \
                      "Preserve the required response format. The current request takes precedence.\n" \
                      "Current request: click save\nThe last click missed."
            post(stub.port, "/v1/chat/completions", synthetic.chat_body(synthetic.instruction(wrapped), b""))
            post(stub.port, "/v1/chat/completions", synthetic.chat_body(synthetic.instruction("Explain or point only. click save"), b""))
            post(stub.port, "/v1/chat/completions", synthetic.chat_body(synthetic.instruction("Draw a red Circle!"), b""))
            post(stub.port, "/v1/chat/completions", synthetic.tools_body(synthetic.MAC_TOOLS_INSTRUCTIONS + "\nLast output: \nUser: open calculator"))
        names = sorted(p.name for p in record.iterdir())
        self.assertEqual(names, ["click-save.1.json", "click-save.2.json", "draw-a-red-circle.1.json",
                                 "open-calculator.1.json", "open-calculator.2.json", "open-calculator.3.json"])
        tools = json.loads((record / "open-calculator.3.json").read_text())
        self.assertEqual(tools["provider"], "tools")
        # A restarted stub continues the numbering instead of overwriting.
        with StubServer(record, requests=self.requests) as stub:
            post(stub.port, "/v1/chat/completions", synthetic.chat_body(synthetic.instruction("click save"), b""))
        self.assertTrue((record / "click-save.3.json").exists())

    def test_messages_and_gemini_shapes(self):
        jpeg = synthetic.picture()
        image = base64.b64encode(jpeg).decode()
        prompt = synthetic.instruction("click save")
        messages = {"model": "m", "max_tokens": 1024, "messages": [{"role": "user", "content": [
            {"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": image}},
            {"type": "text", "text": prompt}]}]}
        gemini = {"contents": [{"role": "user", "parts": [{"inlineData": {"mimeType": "image/jpeg", "data": image}},
                                                          {"text": prompt}]}]}
        record = self.tmp / "rec"
        replies = {"replies": [{"match": "click save", "content": '{"action":"click","control":2}'}]}
        with StubServer(record, replies=replies, requests=self.requests) as stub:
            _, _, first = post(stub.port, "/v1/messages", messages, {"x-api-key": FAKE_KEY})
            _, _, second = post(stub.port, "/v1beta/models/gem-x:generateContent", gemini, {"x-goog-api-key": FAKE_KEY})
        first, second = json.loads(first), json.loads(second)
        self.assertEqual(first["content"][0]["text"], '{"action":"click","control":2}')
        self.assertEqual(first["stop_reason"], "end_turn")
        self.assertEqual(second["candidates"][0]["content"]["parts"][0]["text"], '{"action":"click","control":2}')
        self.assertEqual(second["candidates"][0]["finishReason"], "STOP")
        self.assertEqual(second["modelVersion"], "gem-x")
        one = json.loads((record / "click-save.1.json").read_text())
        two = json.loads((record / "click-save.2.json").read_text())
        self.assertEqual(one["provider"], "messages")
        self.assertEqual(one["body"]["messages"][0]["content"][0]["source"]["data"], {"$image": "click-save.1.jpg", "as": "base64"})
        self.assertEqual(two["provider"], "gemini")
        self.assertEqual(two["body"]["contents"][0]["parts"][0]["inlineData"]["data"], {"$image": "click-save.2.jpg", "as": "base64"})
        self.assertEqual((record / "click-save.2.jpg").read_bytes(), jpeg)
        self.assertNotIn(FAKE_KEY.encode(), all_bytes(record))

    def test_streams_chat_completion_chunks_with_usage(self):
        replies = {"usage": {"note": "made up", "prompt_tokens": 100, "completion_tokens": 9},
                   "replies": [{"match": "click save", "content": '{"action":"click","control":4}'}]}
        body = synthetic.chat_body(synthetic.instruction("click save"), b"")
        body.update(stream=True, stream_options={"include_usage": True})
        with StubServer(replies=replies, requests=self.requests, chunk_chars=5) as stub:
            status, headers, payload = post(stub.port, "/v1/chat/completions", body)
        self.assertEqual(status, 200)
        self.assertEqual(headers["Content-Type"], "text/event-stream")
        events = [line[6:] for line in payload.decode().split("\n") if line.startswith("data: ")]
        self.assertEqual(events[-1], "[DONE]")
        chunks = [json.loads(e) for e in events[:-1]]
        text = "".join(c["choices"][0]["delta"].get("content") or "" for c in chunks if c["choices"])
        self.assertEqual(text, '{"action":"click","control":4}')
        self.assertEqual([c["choices"][0]["finish_reason"] for c in chunks if c["choices"]][-1], "stop")
        self.assertEqual(chunks[-1]["usage"], {"prompt_tokens": 100, "completion_tokens": 9, "total_tokens": 109})
        self.assertTrue(all(c["object"] == "chat.completion.chunk" for c in chunks))

    def test_simulated_delay_and_error_replies(self):
        replies = {"replies": [
            {"match": "click save", "status": 429, "retry_after": 2, "times": 1},
            {"match": "click save", "content": '{"action":"done"}', "delay_ms": 120}]}
        body = synthetic.chat_body(synthetic.instruction("click save"), b"")
        with StubServer(replies=replies, requests=self.requests) as stub:
            status, headers, payload = post(stub.port, "/v1/chat/completions", body)
            self.assertEqual(status, 429)
            self.assertEqual(headers["Retry-After"], "2")
            self.assertEqual(json.loads(payload)["error"]["type"], "rate_limit_error")
            started = time.monotonic()
            status, _, payload = post(stub.port, "/v1/chat/completions", body)
            self.assertGreaterEqual(time.monotonic() - started, 0.12)
        self.assertEqual(status, 200)

    def test_rejects_a_body_that_is_not_json(self):
        with StubServer() as stub:
            status, _, _ = post(stub.port, "/v1/chat/completions", None, raw=b"not json")
        self.assertEqual(status, 400)
        self.assertIn("not JSON", stub.lines[0])

    def test_stops_cleanly_on_sigterm(self):
        record = self.tmp / "rec"
        port_file = self.tmp / "port"
        process = subprocess.Popen(
            [sys.executable, str(HERE / "model_stub.py"), "--port", "0", "--record", str(record),
             "--requests", str(self.requests), "--port-file", str(port_file)],
            stderr=subprocess.PIPE, stdout=subprocess.DEVNULL)
        try:
            deadline = time.monotonic() + 10
            while not port_file.exists() or not port_file.read_text().strip():
                self.assertLess(time.monotonic(), deadline, "the stub did not start")
                time.sleep(0.05)
            port = int(port_file.read_text())
            post(port, "/v1/chat/completions?key=" + FAKE_KEY,
                 synthetic.chat_body(synthetic.instruction("open calculator"), synthetic.picture()),
                 {"Authorization": "Bearer " + FAKE_KEY})
            process.send_signal(signal.SIGTERM)
            _, errors = process.communicate(timeout=10)
        finally:
            if process.poll() is None:
                process.kill()
        self.assertEqual(process.returncode, 0)
        log = errors.decode()
        self.assertIn("listening on http://127.0.0.1:%d" % port, log)
        self.assertIn("id=open-calculator call=1", log)
        self.assertIn("stopped after 1 calls", log)
        self.assertNotIn(FAKE_KEY, log)
        self.assertNotIn(FAKE_KEY.encode(), all_bytes(record))


class SyntheticSetTests(TempDir, unittest.TestCase):
    def test_committed_set_matches_the_generator(self):
        out = self.tmp / "set"
        synthetic.write_set(out, SYNTHETIC / "requests.json")
        made = sorted(p.name for p in out.iterdir())
        committed = sorted(p.name for p in SYNTHETIC.glob("synthetic-*"))
        self.assertEqual(made, committed)
        for name in made:
            self.assertEqual((out / name).read_bytes(), (SYNTHETIC / name).read_bytes(), name)

    def test_set_is_marked_synthetic_and_holds_no_key(self):
        for item in SYNTHETIC.glob("synthetic-*.json"):
            data = json.loads(item.read_text())
            self.assertTrue(data["synthetic"], item.name)
            self.assertTrue(data["id"].startswith("synthetic-"))
        self.assertNotIn(b"synthetic-key-not-real", all_bytes(SYNTHETIC))



REPLIES = {
    "usage": {"note": "made up", "prompt_tokens": 1234, "completion_tokens": 21,
              "completion_tokens_details": {"reasoning_tokens": 7}},
    "replies": [
        {"match": "click save", "content": '{"action":"click","control":4}', "times": 1},
        {"match": "click save", "content": '{"action":"done","message":"Saved"}'},
        {"match": "press return", "content": '{"action":"key","text":"escape"}'},
        {"match": "scroll down", "content": '{"action":"scroll","x":0.5,"y":0.5,"pixels":0}'},
        {"match": "type hello", "refusal": "I can't help with that."},
        {"match": "two plus two", "content": '```json\n{"action":"done","message":"4"}\n```'},
        {"match": "switch to calculator",
         "content": '<think>The user wants Calculator.</think>\n{"action":"open","text":"Calculator"}'},
    ],
}

EXPECTED = {
    "synthetic-answer-question.1": ("right", "yes"),       # fenced
    "synthetic-click-save.1": ("right", "yes"),
    "synthetic-click-save.2": ("unjudged", "yes"),         # model_expect is for the first call
    "synthetic-press-return.1": ("wrong", "yes"),
    "synthetic-scroll-down.1": ("invalid", "no"),          # pixels 0 fails Action.validated()
    "synthetic-tools-switch-app.1": ("right", "yes"),      # the app reads past a <think> block
    "synthetic-type-greeting.1": ("invalid", "no"),        # refusal
}


def run_replay(argv, env=None):
    out, err = io.StringIO(), io.StringIO()
    code = replay.guarded(argv, env if env is not None else {"OPENAI_API_KEY": FAKE_KEY}, out, err)
    return code, out.getvalue(), err.getvalue()


def rows_of(path):
    return replay.read_rows(path)


class ReplayAgainstStubTests(TempDir, unittest.TestCase):
    def replay_synthetic(self, stub, *extra):
        out = self.tmp / ("results-%d.csv" % len(list(self.tmp.glob("results-*.csv"))))
        code, stdout, stderr = run_replay(["--fixtures", str(SYNTHETIC), "--models", "stub-model", "--repeats", "1",
                                           "--base-url", stub.url, "--out", str(out)] + list(extra))
        return code, stdout, stderr, out

    def check_rows(self, rows, streaming):
        self.assertEqual(len(rows), 7)
        for row in rows:
            name = "%s.%s" % (row["id"], row["call"])
            verdict, lenient = EXPECTED[name]
            self.assertEqual((row["verdict"], row["lenient_valid"]), (verdict, lenient), name)
            self.assertEqual(row["http_status"], "200")
            self.assertEqual((row["tokens_in"], row["tokens_out"], row["tokens_reasoning"]), ("1234", "21", "7"))
            self.assertEqual(row["stream"], "yes" if streaming else "no")
            self.assertGreaterEqual(float(row["seconds_total"]), 0.05, name)
            if verdict == "invalid":
                self.assertEqual(row["seconds_to_first_action"], "", name)
                self.assertEqual(row["action"], "")
            else:
                first = float(row["seconds_to_first_action"])
                self.assertGreaterEqual(first, 0.05, name)
                if streaming:
                    self.assertLess(first, float(row["seconds_total"]), name)
                else:
                    self.assertEqual(row["seconds_to_first_action"], row["seconds_total"])
        by_name = {"%s.%s" % (r["id"], r["call"]): r for r in rows}
        self.assertEqual(by_name["synthetic-click-save.1"]["action"], 'click control=4 "Save"')
        self.assertEqual(by_name["synthetic-press-return.1"]["action"], 'key "escape"')
        self.assertEqual(by_name["synthetic-answer-question.1"]["action"], 'done "4"')
        self.assertIn("declined", by_name["synthetic-type-greeting.1"]["detail"])
        self.assertEqual(by_name["synthetic-tools-switch-app.1"]["action"], 'open text="Calculator"')
        self.assertEqual(by_name["synthetic-tools-switch-app.1"]["strict_valid"], "no")
        self.assertEqual(by_name["synthetic-answer-question.1"]["strict_valid"], "yes")
        self.assertEqual(by_name["synthetic-click-save.1"]["rule"], "control id")
        self.assertEqual(by_name["synthetic-click-save.2"]["rule"], "later call")

    def test_non_streaming_times_tokens_and_verdicts(self):
        with StubServer(replies=REPLIES, delay_ms=50) as stub:
            code, stdout, stderr, out = self.replay_synthetic(stub)
        self.assertEqual(code, 0, stderr)
        self.assertTrue(stdout.startswith("Will make 7 calls to 127.0.0.1:%d" % stub.port))
        self.check_rows(rows_of(out), streaming=False)
        self.assertIn("first try: right 3 (43%), wrong 1 (14%), invalid 2 (29%), unjudged 1 (14%), "
                      "not expressible 0 (0%), error 0 (0%)", stdout)
        self.assertIn("invalid replies a lenient reader would accept: 0 of 2", stdout)
        self.assertIn("tokens in: median 1234", stdout)
        self.assertIn("HTTP errors: none", stdout)

    def test_streaming_times_tokens_and_verdicts(self):
        with StubServer(replies=REPLIES, delay_ms=50, chunk_ms=4, chunk_chars=4) as stub:
            code, stdout, stderr, out = self.replay_synthetic(stub, "--stream")
        self.assertEqual(code, 0, stderr)
        rows = rows_of(out)
        self.check_rows(rows, streaming=True)
        for row in rows:
            if row["verdict"] != "invalid":
                self.assertGreaterEqual(float(row["seconds_to_first_token"]), 0.05)
        self.assertIn("seconds_to_first_action: median", stdout)

    def test_effort_and_stream_change_only_their_fields(self):
        record = self.tmp / "rec"
        committed = json.loads((SYNTHETIC / "synthetic-click-save.1.json").read_text())["body"]
        with StubServer(record, requests=SYNTHETIC / "requests.json") as stub:
            for extra in ([], ["--effort", "none"], ["--stream"], ["--effort", "low"]):
                code, _, stderr, _ = self.replay_synthetic(stub, "--only", "synthetic-click-save.1", *extra)
                self.assertEqual(code, 0, stderr)
        sent = []
        for n in (1, 2, 3, 4):
            # The stub names each recorded image after its own call number.
            text = (record / ("synthetic-click-save.%d.json" % n)).read_text()
            sent.append(json.loads(text.replace("synthetic-click-save.%d.jpg" % n, "synthetic-click-save.1.jpg"))["body"])
        for body in sent:
            self.assertEqual(body.pop("model"), "stub-model")
        expected = dict(committed)
        expected.pop("model")
        self.assertEqual(sent[0], expected)
        self.assertEqual(list(sent[0]), list(expected))
        self.assertEqual(sent[1].pop("reasoning_effort"), "none")
        self.assertEqual(sent[1], expected)
        self.assertEqual(sent[2].pop("stream"), True)
        self.assertEqual(sent[2].pop("stream_options"), {"include_usage": True})
        self.assertEqual(sent[2], expected)
        self.assertEqual(sent[3].pop("reasoning_effort"), "low")
        self.assertEqual(sent[3], expected)
        for n in (1, 2, 3, 4):
            self.assertEqual((record / ("synthetic-click-save.%d.jpg" % n)).read_bytes(),
                             (SYNTHETIC / "synthetic-click-save.1.jpg").read_bytes())

    def test_dry_run_sends_nothing_and_shows_no_key(self):
        with StubServer() as stub:
            code, stdout, stderr = run_replay(["--fixtures", str(SYNTHETIC), "--models", "a,b", "--base-url", stub.url,
                                               "--dry-run", "--effort", "low"])
        self.assertEqual(code, 0)
        self.assertEqual(stub.stub.total, 0)
        self.assertIn("would make 42 calls", stdout)
        self.assertIn("<image/jpeg, 373 bytes, sent as a data URL>", stdout)
        self.assertIn('"reasoning_effort": "low"', stdout)
        self.assertIn("<from OPENAI_API_KEY, not shown>", stdout)
        self.assertNotIn("base64,", stdout)
        self.assertNotIn(FAKE_KEY, stdout + stderr)

    def test_safety_cap_refuses_before_sending(self):
        with StubServer() as stub:
            code, stdout, stderr, out = self.replay_synthetic(stub, "--max-requests", "6")
        self.assertEqual(code, 3)
        self.assertEqual(stub.stub.total, 0)
        self.assertIn("That is 7 calls, more than --max-requests 6", stderr)
        self.assertFalse(out.exists())

    def test_rate_limit_waits_and_counts_each_call(self):
        replies = {"replies": [{"match": "click save", "status": 429, "retry_after": 3, "times": 1},
                               {"match": "click save", "content": '{"action":"click","control":4}'}]}
        waits = []
        original = replay.sleep
        replay.sleep = waits.append
        try:
            with StubServer(replies=replies) as stub:
                code, stdout, stderr, out = self.replay_synthetic(stub, "--only", "synthetic-click-save.1")
        finally:
            replay.sleep = original
        self.assertEqual(code, 0, stderr)
        self.assertEqual(waits, [3.0])
        rows = rows_of(out)
        self.assertEqual([(r["attempt"], r["http_status"], r["verdict"]) for r in rows],
                         [("1", "429", "error"), ("2", "200", "right")])
        self.assertIn("rate_limit_error", rows[0]["detail"])
        self.assertIn("HTTP errors: 429 x1", stdout)
        self.assertIn("first try: right 1 (100%)", stdout)

    def test_resume_after_interruption_does_not_duplicate_rows(self):
        original = replay.Endpoint.post
        calls = {"n": 0}

        def interrupted(self_, *args, **kwargs):
            calls["n"] += 1
            if calls["n"] == 4:
                raise KeyboardInterrupt
            return original(self_, *args, **kwargs)

        with StubServer(replies=REPLIES) as stub:
            replay.Endpoint.post = interrupted
            try:
                code, stdout, stderr, out = self.replay_synthetic(stub)
            finally:
                replay.Endpoint.post = original
            self.assertEqual(code, 130)
            self.assertIn("run again with --resume", stderr)
            self.assertEqual(len(rows_of(out)), 3)
            args = ["--fixtures", str(SYNTHETIC), "--models", "stub-model", "--repeats", "1", "--base-url", stub.url,
                    "--out", str(out)]
            code, _, stderr = run_replay(args)
            self.assertEqual(code, 2)
            self.assertIn("Pass --resume", stderr)
            code, stdout, stderr = run_replay(args + ["--resume"])
            self.assertEqual(code, 0, stderr)
            self.assertIn("Will make 4 calls", stdout)
            code, stdout, _ = run_replay(args + ["--resume"])
            self.assertIn("Will make 0 calls", stdout)
            self.assertEqual(stub.stub.total, 7)
        rows = rows_of(out)
        self.assertEqual(len(rows), 7)
        self.assertEqual(len({replay.slot(r) for r in rows}), 7)


class EchoHandler(model_stub.BaseHTTPRequestHandler):
    """A hostile server that copies the Authorization header into every kind of reply."""
    protocol_version = "HTTP/1.1"
    count = 0

    def log_message(self, *args):
        pass

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length") or 0))
        auth = self.headers.get("Authorization") or ""
        key = auth.split(" ", 1)[-1]
        EchoHandler.count += 1
        n = EchoHandler.count
        if n == 1:
            status, kind, body = 401, "application/json", json.dumps({"error": {
                "message": "Incorrect API key provided: %s. Header was %s" % (key, auth), "type": "invalid_request_error"}})
        elif n == 2:
            status, kind, body = 500, "text/plain", "boom " + auth
        elif n == 3:
            status, kind, body = 200, "application/json", json.dumps({"choices": [{"finish_reason": "stop", "message": {
                "content": "Your header: " + auth}}], "usage": {"prompt_tokens": 1, "completion_tokens": 1}})
        elif n == 4:
            status, kind, body = 403, "application/json", json.dumps({"error": {
                "message": "Key ending in %s is masked as sk-proj-****%s" % (key[-6:], key[-4:]), "type": key}})
        else:
            status, kind, body = 400, "application/json", json.dumps({"error": {"message": key[:10], "type": "x"}})
        data = body.encode()
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


class KeyTests(TempDir, unittest.TestCase):
    def echo_server(self):
        EchoHandler.count = 0
        server = model_stub.ThreadingHTTPServer(("127.0.0.1", 0), EchoHandler)
        server.daemon_threads = True
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        return "http://127.0.0.1:%d/v1" % server.server_address[1]

    def test_key_never_reaches_csv_summary_or_errors(self):
        url = self.echo_server()
        out = self.tmp / "r.csv"
        code, stdout, stderr = run_replay(["--fixtures", str(SYNTHETIC), "--models", "m", "--repeats", "1",
                                           "--base-url", url, "--out", str(out), "--only",
                                           "synthetic-click-save,synthetic-press-return,synthetic-scroll-down,synthetic-type-greeting"])
        self.assertEqual(code, 0, stderr)
        written = out.read_text()
        for text in (written, stdout, stderr):
            self.assertNotIn(FAKE_KEY, text)
            self.assertNotIn(FAKE_KEY[:10], text)
            self.assertNotIn(FAKE_KEY[-6:], text)
        rows = rows_of(out)
        self.assertEqual([r["http_status"] for r in rows], ["401", "500", "200", "403", "400"])
        self.assertIn("invalid_request_error", rows[0]["detail"])
        self.assertIn("withheld", rows[0]["detail"])
        self.assertIn("HTTP 500 with a body that is not JSON", rows[1]["detail"])
        self.assertEqual(rows[2]["verdict"], "invalid")

    def test_key_from_file_in_a_subprocess(self):
        url = self.echo_server()
        key_file = self.tmp / "key"
        key_file.write_text(FAKE_KEY + "\n")
        key_file.chmod(0o600)
        env = {k: v for k, v in os.environ.items() if k != "OPENAI_API_KEY"}
        done = subprocess.run([sys.executable, str(HERE / "replay_openai.py"), "--fixtures", str(SYNTHETIC),
                               "--models", "m", "--repeats", "1", "--base-url", url, "--key-file", str(key_file),
                               "--out", str(self.tmp / "s.csv"), "--only", "synthetic-click-save.1"],
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, universal_newlines=True,
                              env=env, timeout=60)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("HTTP errors: 401 x1", done.stdout)
        self.assertNotIn(FAKE_KEY, done.stdout + done.stderr + (self.tmp / "s.csv").read_text())

    def test_missing_or_malformed_key(self):
        args = ["--fixtures", str(SYNTHETIC), "--models", "m", "--base-url", "http://127.0.0.1:9/v1",
                "--out", str(self.tmp / "x.csv")]
        code, _, stderr = run_replay(args, env={})
        self.assertEqual(code, 2)
        self.assertIn("--key-file", stderr)
        self.assertIn("read -rs OPENAI_API_KEY", stderr)
        bad = self.tmp / "bad"
        bad.write_text("OPENAI_API_KEY = " + FAKE_KEY)
        code, stdout, stderr = run_replay(args + ["--key-file", str(bad)], env={})
        self.assertEqual(code, 2)
        self.assertIn("cannot be sent in a header", stderr)
        self.assertNotIn(FAKE_KEY, stdout + stderr)
        self.assertFalse((self.tmp / "x.csv").exists())

    def test_refuses_plain_http_except_on_localhost(self):
        for url in ("http://example.com/v1", "ftp://example.com", "https://user:pw@example.com/v1",
                    "https://example.com/v1?key=abc"):
            code, _, stderr = run_replay(["--models", "m", "--base-url", url, "--fixtures", str(SYNTHETIC)])
            self.assertEqual(code, 2, url)
            self.assertNotIn("pw", stderr)
        endpoint = replay.Endpoint("http://localhost:8765/v1", None, 5)
        self.assertIsNone(endpoint.problem)
        self.assertEqual(endpoint.path, "/v1/chat/completions")
        self.assertEqual(replay.Endpoint("https://api.example.com/v1/chat/completions", None, 5).path, "/v1/chat/completions")

    def test_scrub(self):
        secret = replay.Secret("sk-proj-abcdefghijklmnopqrstuvwxyz0123")
        self.assertIn("withheld", secret.scrub("x sk-proj-abcdefghijklmnopqrstuvwxyz0123 y"))
        self.assertEqual(secret.scrub("x sk-proj-abcdefghijklmnopqrstuvwxyz0123 y", withhold=False), "x [key removed] y")
        self.assertIn("withheld", secret.scrub("starts sk-proj-ab"))
        self.assertIn("withheld", secret.scrub("ends yz0123"))
        self.assertEqual(secret.scrub("masked sk-proj-****wxyz"), "masked sk-[redacted]")


class ImageTests(unittest.TestCase):
    def test_extract_and_insert_round_trip_byte_for_byte(self):
        jpeg = synthetic.picture()
        data = base64.b64encode(jpeg).decode()
        bodies = [
            synthetic.chat_body(synthetic.instruction("click save"), jpeg),
            {"messages": [{"content": [{"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": data}}]}]},
            {"contents": [{"parts": [{"inlineData": {"mimeType": "image/jpeg", "data": data}}, {"text": "hi"}]}]},
            {"messages": [{"content": [{"type": "image_url", "image_url": {"url": "data:image/png;base64," + base64.b64encode(b"\x89PNG\r\n\x1a\nxyz").decode()}}]}]},
        ]
        with tempfile.TemporaryDirectory() as folder:
            for index, body in enumerate(bodies):
                clean, files = model_stub.extract_images(body, "case.%d" % index)
                self.assertEqual(len(files), 1)
                self.assertNotIn(data, json.dumps(clean))
                for name, raw in files:
                    Path(folder, name).write_bytes(raw)
                self.assertEqual(replay.insert_images(clean, folder), body)
                self.assertEqual(json.dumps(replay.insert_images(clean, folder)), json.dumps(body))
        self.assertEqual(files[0][0], "case.3.png")

    def test_non_canonical_base64_is_left_in_place(self):
        data = base64.encodebytes(synthetic.picture()).decode()  # has line breaks
        body = {"image": "data:image/jpeg;base64," + data, "short": "aGVsbG8="}
        clean, files = model_stub.extract_images(body, "x.1")
        self.assertEqual(files, [])
        self.assertEqual(clean, body)


class AppReadingTests(unittest.TestCase):
    """The reading of the app at commit 0c7a098 (Client.payload, ModelReply, Action.validated, KeyShortcut)."""

    controls = {1: {"label": "Cancel", "center": (0.5, 0.5), "frame": None},
                2: {"label": "OK", "center": (0.6, 0.5), "frame": None}}

    def valid(self, text, kind="action", **flags):
        reading = replay.Reading(kind, self.controls if kind == "action" else {}, **flags)
        try:
            replay.read_text(reading, text)
            return True
        except replay.Rejected:
            return False

    def test_action_rules(self):
        cases = [
            ('{"action":"click","control":2}', True),
            ('{"action":"click","control":2,"x":0.5}', False),
            ('{"action":"click","control":49}', False),
            ('{"action":"click","control":3}', False),        # not in the list
            ('{"action":"point","control":1}', False),
            ('{"action":"click","x":0.5,"y":1}', True),
            ('{"action":"click","x":1.01,"y":0.5}', False),
            ('{"action":"click","x":"0.5","y":0.5}', False),
            ('{"action":"click","x":true,"y":0.5}', False),
            ('{"action":"highlight","x":0.6,"y":0.5,"width":0.5,"height":0.1}', False),
            ('{"action":"scroll","x":0.5,"y":0.5,"pixels":0}', False),
            ('{"action":"scroll","x":0.5,"y":0.5,"pixels":120.0}', True),
            ('{"action":"key","text":"return"}', True),
            ('{"action":"key","text":"Enter"}', True),         # KeyShortcut.named reads it as return
            ('{"action":"key","text":"cmd+w"}', True),
            ('{"action":"key","text":"Command-W"}', True),
            ('{"action":"key","text":"cmd+left"}', False),     # not on the list
            ('{"action":"key","text":"f5"}', False),
            ('{"action":"type","text":"two\\nlines"}', False),
            ('{"action":"type","text":"%s"}' % ("a" * 241), False),
            ('{"action":"open","text":"Calculator"}', True),
            ('{"action":"open","text":"Safari.app"}', True),
            ('{"action":"open","text":"https://example.com"}', False),
            ('{"action":"open","text":"~/Documents"}', False),
            ('{"action":"open","text":""}', False),
            ('{"action":"open","text":"%s"}' % ("a" * 61), False),
            ('{"action":"done","message":"%s"}' % ("m" * 2049), False),
            ('{"action":"done","style":{"placement":"middle"}}', False),
            ('{"action":"shortcut","text":"cmd+w"}', False),
            ('{"message":"no action"}', False),
            ('{"action":"done","x":NaN}', False),
        ]
        for text, expected in cases:
            self.assertEqual(self.valid(text), expected, text)

    def test_recovery_of_the_object(self):
        self.assertTrue(self.valid('```json\n{"action":"done"}\n```'))
        self.assertTrue(self.valid('```json {"action":"done"}```'))
        self.assertTrue(self.valid('Here you go:\n```json\n{"action":"done"}\n```\nDone.'))
        self.assertTrue(self.valid('Sure! {"action":"click","control":2} is the step.'))
        self.assertTrue(self.valid('{"action":"done"} trailing words'))
        self.assertTrue(self.valid('<think>{"action":"key","text":"tab"}</think>{"action":"done"}'))
        self.assertTrue(self.valid('reasoning</think>\n{"action":"done"}'))
        self.assertTrue(self.valid('<THINKING>plan</THINKING> {"action":"done"}'))
        self.assertTrue(self.valid('Either {"action":"done"} or {"action":"done"}'))     # the same object twice
        self.assertFalse(self.valid('Either {"action":"done"} or {"action":"key","text":"tab"}'))
        self.assertFalse(self.valid('<think>{"action":"done"}'))                         # unclosed reasoning
        self.assertFalse(self.valid("Press Command-W to close the tab."))
        reading = replay.Reading("action", self.controls)
        self.assertTrue(replay.strictly_valid(reading, '```json\n{"action":"done"}\n```'))
        self.assertFalse(replay.strictly_valid(reading, 'Sure: {"action":"done"}'))
        self.assertFalse(replay.strictly_valid(reading, '<think>x</think>{"action":"done"}'))

    def test_reply_envelope(self):
        def text(choice):
            return replay.app_text({"choices": [choice]})
        self.assertEqual(text({"finish_reason": "stop", "message": {"content": "x"}}), "x")
        self.assertEqual(text({"finish_reason": None, "message": {"content": "x", "refusal": None}}), "x")
        self.assertEqual(text({"finish_reason": "tool_calls", "message": {"content": "x"}}), "x")
        self.assertEqual(text({"message": {"content": {"action": "done"}}}), '{"action": "done"}')
        for bad in ({"finish_reason": "length", "message": {"content": "x"}},
                    {"finish_reason": "content_filter", "message": {"content": "x"}},
                    {"finish_reason": "stop", "message": {"content": "x", "refusal": "no"}},
                    {"finish_reason": "stop", "message": {"content": None}},
                    {"finish_reason": "stop", "message": {}},
                    {"finish_reason": "stop", "message": {"content": [{"type": "text", "text": "x"}]}}):
            with self.assertRaises(replay.Rejected):
                text(bad)

    def test_words_claims_and_sight(self):
        declining = '{"action":"done","message":"To close a tab, press Command+W."}'
        self.assertFalse(self.valid(declining, expects_action=True))
        self.assertTrue(self.valid(declining, expects_action=False))
        self.assertFalse(self.valid('{"action":"done","message":"I can\'t control your Mac."}', expects_action=True))
        claiming = '{"action":"done","message":"I have opened Calculator."}'
        self.assertFalse(self.valid(claiming, reject_claims=True))
        self.assertTrue(self.valid(claiming, reject_claims=False))
        self.assertFalse(self.valid('{"action":"done","message":"Calculator opened."}', reject_claims=True))
        self.assertTrue(self.valid('{"action":"done","message":"Canberra."}', expects_action=True, reject_claims=True))
        self.assertFalse(self.valid('{"action":"click","x":0.5,"y":0.5}', without_sight=True))
        self.assertTrue(self.valid('{"action":"click","control":1}', without_sight=True))

    def test_mac_tools_reply(self):
        reading = replay.Reading("tools")
        self.assertEqual(replay.read_text(reading, '{"action":"key","text":"Command-T"}'), {"action": "key", "text": "cmd+t"})
        self.assertTrue(self.valid('{"action":"pie","labels":["a"],"values":[1,2.5]}', "tools"))
        self.assertFalse(self.valid('{"action":"key","text":"cmd+left"}', "tools"))
        self.assertFalse(self.valid('{"action":"bar","values":["1"]}', "tools"))
        self.assertFalse(self.valid('{"action":"answer","text":"I opened Calculator."}', "tools"))
        self.assertFalse(self.valid('{"action":"answer","text":"You can press Command-T."}', "tools", expects_action=True))
        self.assertTrue(self.valid('{"action":"answer","text":"You can press Command-T."}', "tools"))

    def test_shortcut_names_and_requests_to_act(self):
        named = replay.shortcut_named
        for raw, expected in (("cmd+w", "cmd+w"), ("Command-W", "cmd+w"), ("\u21e7\u2318Z", "cmd+shift+z"),
                              ("cmd + shift + w", "cmd+shift+w"), ("CMD+[", "cmd+["), ("cmd+plus", "cmd+="),
                              ("esc", "escape"), ("page down", "pagedown"), ("cmd+left", None), ("ctrl+tab", None),
                              ("", None), ("cmd+", None)):
            self.assertEqual(named(raw), expected, raw)
        for words, expected in (("Close this tab", True), ("please click save", True), ("What is 84 times 36?", False),
                                ("open calculator", False), ("open a new tab", True), ("go back", True),
                                ("move the mouse to the top left", True), ("move on", False)):
            self.assertEqual(replay.asks_to_act(words), expected, words)

    def test_lenient_reading(self):
        reading = replay.Reading("action", self.controls)
        self.assertEqual(replay.lenient(reading, 'Sure!\n```json\n{"action":"click","control":2}\n```')["control"], 2)
        self.assertEqual(replay.lenient(reading, 'Press {"action":"key","text":"return"} now, or {"action":"done"}')["text"], "return")
        self.assertIsNone(replay.lenient(reading, '{"action":"key","text":"f5"}'))


GRID = [("AXButton", "7", 0.10, 0.70, None), ("AXButton", "8", 0.15, 0.70, None), ("AXButton", "9", 0.20, 0.70, None),
        ("AXButton", "4", 0.10, 0.78, None), ("AXButton", "5", 0.15, 0.78, None), ("AXButton", "6", 0.20, 0.78, None)]


def make_fixture(folder, name, text, jpeg=None, frames=None, tools=False):
    """Writes one fixture in the recorded format and returns it as the replay script reads it."""
    folder = Path(folder)
    folder.mkdir(parents=True, exist_ok=True)
    body = synthetic.tools_body(text) if tools else synthetic.chat_body(text, b"")
    if jpeg is not None:
        (folder / (name + ".jpg")).write_bytes(jpeg)
        body["messages"][0]["content"].append({"type": "image_url", "image_url": {"url": {"$image": name + ".jpg"}}})
    rid, call = name.rsplit(".", 1)
    data = {"id": rid, "call": int(call), "provider": "tools" if tools else "chat", "path": "/v1/chat/completions",
            "captured": {"app_commit": None, "os": "made up for a test", "display": "64x48"}, "body": body}
    if frames:
        data["control_frames"] = frames
    path = folder / (name + ".json")
    path.write_text(json.dumps(data))
    return replay.Fixture(path, data, folder)


SCREEN = synthetic.flat_jpeg([[128] * 8 for _ in range(6)])   # 64x48: heights count 0.75 of widths


class JudgingTests(TempDir, unittest.TestCase):
    def verdict(self, fixture, expect, action, call=1):
        return replay.judge(expect, action, fixture, call)

    def test_answer_text_tolerates_formatting_but_not_other_numbers(self):
        says = replay.says
        for answer in ("84 times 36 is 3,024.", "It\u2019s 3\u202f024", "The answer: 3024.00", "=3024!", "3'024", "3024"):
            self.assertTrue(says(answer, "3024"), answer)
        self.assertTrue(says("3024", "3,024"))
        for answer in ("30240", "13024", "3024.5", "30,240", "3 0 2 4", "3024th", "v3024"):
            self.assertFalse(says(answer, "3024"), answer)
        self.assertTrue(says("The capital is CANBERRA.", "canberra"))
        self.assertTrue(says("\u201cCanberra\u201d, of course", "canberra"))
        self.assertTrue(says("It's Canberra", "it\u2019s canberra"))
        self.assertFalse(says("Canberras", "canberra"))
        fixture = make_fixture(self.tmp, "multiply.1", synthetic.instruction("What is 84 times 36?", has_image=False))
        expect = {"action": "done", "contains": ["3024"]}
        self.assertEqual(self.verdict(fixture, expect, {"action": "done", "message": "84 \u00d7 36 = 3,024."})[:3],
                         ("right", 'the answer says "3024"', "answer text"))
        self.assertEqual(self.verdict(fixture, expect, {"action": "done", "message": "It is 30240."})[0], "wrong")
        self.assertEqual(self.verdict(fixture, {"action": "done", "reply_contains": ["canberra"]},
                                      {"action": "done", "message": "Canberra."})[0], "right")

    def test_nearest_centre(self):
        grid = make_fixture(self.tmp, "click-eight.1", synthetic.instruction(
            "Click 8", workspace="Front app: Calculator (com.apple.calculator)." + synthetic.controls(GRID)), SCREEN)
        self.assertEqual(grid.aspect, 0.75)
        eight = {"action": "click", "control": "8"}
        right = self.verdict(grid, eight, {"action": "click", "x": 0.152, "y": 0.705})
        self.assertEqual(right[0], "right")
        self.assertEqual(right[2], "nearest centre")
        self.assertIn("within 0.025", right[1])                     # half of the 0.05 spacing to 7 and 9
        wrong = self.verdict(grid, eight, {"action": "click", "x": 0.198, "y": 0.70})
        self.assertEqual(wrong[:1] + wrong[2:3], ("wrong", "nearest centre"))
        self.assertIn('on "9"', wrong[1])
        self.assertEqual(self.verdict(grid, eight, {"action": "click", "x": 0.15, "y": 0.74})[0], "unjudged")  # between 8 and 5
        self.assertEqual(self.verdict(grid, eight, {"action": "click", "x": 0.175, "y": 0.70})[0], "unjudged")  # midway to 9
        self.assertEqual(self.verdict(grid, eight, {"action": "click", "x": 0.9, "y": 0.1})[0], "unjudged")
        self.assertEqual(self.verdict(grid, {"action": "click", "control": "Equals"},
                                      {"action": "click", "x": 0.15, "y": 0.70})[0], "unjudged")
        self.assertEqual(self.verdict(grid, {"action": "point", "control": "8"},
                                      {"action": "point", "x": 0.15, "y": 0.70})[0], "right")
        self.assertEqual(self.verdict(grid, {"action": "point", "control": "8"},
                                      {"action": "highlight", "x": 0.13, "y": 0.68, "width": 0.04, "height": 0.04})[0], "right")
        self.assertEqual(self.verdict(grid, eight, {"action": "click", "control": 2})[2], "control id")
        lone = make_fixture(self.tmp, "click-save.1", synthetic.instruction(
            "click save", workspace="Front app: TextEdit." + synthetic.controls([("AXButton", "Save", 0.7, 0.5, None)])), SCREEN)
        self.assertEqual(self.verdict(lone, {"action": "click", "control": "Save"},
                                      {"action": "click", "x": 0.7, "y": 0.5})[0], "unjudged")
        framed = make_fixture(self.tmp, "click-framed.1", synthetic.instruction(
            "Click 8", workspace="Front app: Calculator." + synthetic.controls(GRID)), SCREEN,
            frames={"2": [0.13, 0.67, 0.04, 0.06]})
        self.assertEqual(self.verdict(framed, eight, {"action": "click", "x": 0.165, "y": 0.72})[:3:2], ("right", "frame"))
        self.assertEqual(self.verdict(framed, eight, {"action": "click", "x": 0.19, "y": 0.70})[:3:2], ("wrong", "frame"))

    def test_not_expressible_and_the_new_action_forms(self):
        tab = [("AXButton", "close tab", 0.012, 0.118, None), ("AXButton", "Tab Overview", 0.973, 0.066, None)]
        state = "Front app: Safari (com.apple.Safari)." + synthetic.controls(tab)
        old = make_fixture(self.tmp, "close-tab.1", synthetic.instruction("Close this tab", workspace=state), SCREEN)
        new = make_fixture(self.tmp, "close-tab-now.1", synthetic.instruction_0c7a098("Close this tab", workspace=state), SCREEN)
        self.assertNotIn("shortcut", old.offered[0])
        self.assertIn("cmd+w", new.offered[1])
        self.assertIn("open", new.offered[0])
        cmd_w = {"action": "shortcut", "value": "cmd+w"}
        click = {"action": "click", "control": 1}
        self.assertEqual(self.verdict(old, cmd_w, click), (
            "not-expressible", "the fixture's instructions do not offer shortcut cmd+w", "not offered", "no"))
        self.assertEqual(self.verdict(old, cmd_w, {"action": "key", "text": "cmd+w"})[0], "right")  # never hide a right answer
        self.assertEqual(self.verdict(new, cmd_w, click)[::3], ("wrong", "yes"))
        self.assertEqual(self.verdict(new, cmd_w, {"action": "key", "text": "cmd+w"})[:3:2], ("right", "shortcut"))
        self.assertEqual(self.verdict(new, {"action": "open", "value": "Safari"}, {"action": "open", "text": "safari"})[:3:2],
                         ("right", "open app"))
        self.assertEqual(self.verdict(old, {"action": "open", "value": "Safari"}, click)[0], "not-expressible")
        self.assertEqual(self.verdict(new, {"action": "move", "value": "top-left"}, click)[0], "not-expressible")
        both = [{"action": "shortcut", "value": "ctrl+tab"}, {"action": "shortcut", "value": "cmd+alt+right"}]
        self.assertEqual(self.verdict(new, both, {"action": "key", "text": "tab"})[0], "not-expressible")
        self.assertEqual(replay.expressibility(cmd_w, old, 1), "no")
        self.assertEqual(replay.expressibility(cmd_w, new, 1), "yes")
        self.assertEqual(replay.expressibility(cmd_w, new, 2), "")
        blind = make_fixture(self.tmp, "scroll-blind.1", synthetic.instruction_0c7a098(
            "Scroll down", workspace="Front app: Safari.", has_image=False, without_sight=True))
        self.assertEqual(self.verdict(blind, {"action": "scroll", "value": "down"}, {"action": "key", "text": "pagedown"})[:3:2],
                         ("right", "scroll direction"))
        self.assertTrue(blind.reading.without_sight)
        tools_old = make_fixture(self.tmp, "pie.1", synthetic.MAC_TOOLS_INSTRUCTIONS + "\nLast output: \nUser: make a pie chart",
                                 tools=True)
        tools_new = make_fixture(self.tmp, "pie-now.1", synthetic.MAC_TOOLS_INSTRUCTIONS_0C7A098
                                 + "\nLast output: \nUser: make a pie chart", tools=True)
        pie = {"action": "chart", "value": "pie"}
        self.assertEqual(self.verdict(tools_old, pie, {"action": "donut"})[0], "not-expressible")
        self.assertEqual(self.verdict(tools_new, pie, {"action": "pie"})[0], "right")
        self.assertEqual(self.verdict(tools_new, {"action": "shortcut", "value": "cmd+t"}, {"action": "key", "text": "cmd+t"})[0], "right")

    def test_flags_follow_the_recorded_instruction(self):
        state = "Front app: Safari." + synthetic.controls([("AXButton", "close tab", 0.012, 0.118, None)])
        acting = make_fixture(self.tmp, "close-tab.1", synthetic.instruction_0c7a098("Close this tab", workspace=state), SCREEN)
        self.assertTrue(acting.reading.expects_action)
        self.assertTrue(acting.reading.reject_claims)          # nothing was done yet for a request to act
        question = make_fixture(self.tmp, "multiply.1", synthetic.instruction_0c7a098(
            "What is 84 times 36?", workspace=state), SCREEN)
        self.assertFalse(question.reading.expects_action)
        self.assertFalse(question.reading.reject_claims)
        later = make_fixture(self.tmp, "close-tab.2", synthetic.instruction_0c7a098(
            "Close this tab", history=[{"action": "key", "text": "cmd+w"}], workspace=state), SCREEN)
        self.assertFalse(later.reading.reject_claims)
        text_only = make_fixture(self.tmp, "capital.1", synthetic.instruction_0c7a098("What is the capital?", has_image=False))
        self.assertTrue(text_only.reading.reject_claims)       # a text-only model cannot have done anything

    def test_compact_round_trip(self):
        reading = replay.Reading("action", {3: {"label": "Save", "center": (0.5, 0.5), "frame": None}})
        for action in ({"action": "click", "control": 3}, {"action": "click", "x": 0.152, "y": 0.705},
                       {"action": "key", "text": "cmd+w"}, {"action": "type", "text": "hello \"you\""},
                       {"action": "done", "message": "It is 3,024."}, {"action": "open", "text": "Safari"},
                       {"action": "scroll", "x": 0.5, "y": 0.5, "pixels": -300},
                       {"action": "highlight", "x": 0.1, "y": 0.2, "width": 0.3, "height": 0.1, "message": "Here"}):
            self.assertEqual(replay.parse_compact(replay.compact(action, reading), "action"), action)
        tools = replay.Reading("tools")
        self.assertEqual(replay.parse_compact(replay.compact({"action": "open", "text": "Calculator"}, tools), "tools"),
                         {"action": "open", "text": "Calculator"})


JUDGE_REQUESTS = {"version": 1, "requests": [
    {"id": "click-eight", "say": "Click 8", "variants": [], "model_expect": {"action": "click", "control": "8"}},
    {"id": "click-five", "say": "Click 5", "variants": [], "model_expect": {"action": "click", "control": "5"}},
    {"id": "close-tab", "say": "Close this tab", "variants": [], "model_expect": {"action": "shortcut", "value": "cmd+w"}},
    {"id": "multiply", "say": "What is 84 times 36?", "variants": [], "model_expect": {"action": "done", "contains": ["3024"]}},
    {"id": "close-tab-now", "say": "Close the tab", "variants": [], "model_expect": {"action": "shortcut", "value": "cmd+w"}},
    {"id": "open-safari", "say": "Switch to Safari", "variants": [], "model_expect": {"action": "open", "value": "Safari"},
     "note": "fields the replay does not use are ignored"},
]}

JUDGE_REPLIES = {
    "usage": {"note": "made up", "prompt_tokens": 1000, "completion_tokens": 20,
              "completion_tokens_details": {"reasoning_tokens": 5}},
    "replies": [
        {"match": "Click 8", "content": '{"action":"click","x":0.152,"y":0.705}'},
        {"match": "Click 5", "content": '{"action":"click","x":0.198,"y":0.70}'},
        {"match": "Close this tab", "content": '{"action":"click","control":1}'},
        {"match": "84 times 36", "content": '{"action":"done","message":"84 \u00d7 36 = 3,024."}', "delay_ms": 400},
        {"match": "Close the tab", "content": '<think>The shortcut closes it.</think>{"action":"key","text":"Command-W"}'},
        {"match": "Switch to Safari", "content": '{"action":"open","text":"Safari"}'},
    ],
}


def record_judge_set(folder):
    """Records six made-up calls through the stub: a grid of digit keys, a Safari tab in the instruction of
    commit f47f7db and of commit 0c7a098, and a text-only question."""
    folder = Path(folder)
    folder.mkdir(parents=True)
    (folder / "requests.json").write_text(json.dumps(JUDGE_REQUESTS))
    grid = "Front app: Calculator (com.apple.calculator)." + synthetic.controls(GRID)
    tab = "Front app: Safari (com.apple.Safari)." + synthetic.controls(
        [("AXButton", "close tab", 0.012, 0.118, None), ("AXButton", "Tab Overview", 0.973, 0.066, None)])
    bodies = [synthetic.chat_body(synthetic.instruction("Click 8", workspace=grid), SCREEN),
              synthetic.chat_body(synthetic.instruction("Click 5", workspace=grid), SCREEN),
              synthetic.chat_body(synthetic.instruction("Close this tab", workspace=tab), SCREEN),
              synthetic.chat_body(synthetic.instruction("What is 84 times 36?", has_image=False), b""),
              synthetic.chat_body(synthetic.instruction_0c7a098("Close the tab", workspace=tab), SCREEN),
              synthetic.chat_body(synthetic.instruction_0c7a098("Switch to Safari", workspace=tab), SCREEN)]
    with StubServer(folder, requests=folder / "requests.json") as stub:
        for body in bodies:
            post(stub.port, "/v1/chat/completions", body)
    return folder


class NewRulesEndToEndTests(TempDir, unittest.TestCase):
    def run_set(self, stub, folder, out, *extra):
        return run_replay(["--fixtures", str(folder), "--models", "stub-model", "--repeats", "1",
                           "--base-url", stub.url, "--out", str(out)] + list(extra))

    def test_columns_and_summary(self):
        folder = record_judge_set(self.tmp / "judge-set")
        out = self.tmp / "new.csv"
        with StubServer(replies=JUDGE_REPLIES, delay_ms=20) as stub:
            code, stdout, stderr = self.run_set(stub, folder, out)
        self.assertEqual(code, 0, stderr)
        rows = {r["id"]: r for r in rows_of(out)}
        self.assertEqual(replay.read_header(out), replay.COLUMNS)
        expected = {"click-eight": ("right", "nearest centre", "yes"), "click-five": ("wrong", "nearest centre", "yes"),
                    "close-tab": ("not-expressible", "not offered", "no"), "multiply": ("right", "answer text", "yes"),
                    "close-tab-now": ("right", "shortcut", "yes"), "open-safari": ("right", "open app", "yes")}
        for rid, (verdict, rule, express) in expected.items():
            self.assertEqual((rows[rid]["verdict"], rows[rid]["rule"], rows[rid]["expressible"]), (verdict, rule, express), rid)
        self.assertEqual(rows["close-tab-now"]["strict_valid"], "no")      # the <think> block
        self.assertEqual(rows["close-tab-now"]["action"], 'key "cmd+w"')
        self.assertIn("Command-W", rows["close-tab-now"]["reply_text"])
        self.assertEqual(rows["multiply"]["strict_valid"], "yes")
        self.assertIn("first try: right 4 (67%), wrong 1 (17%), invalid 0 (0%), unjudged 0 (0%), not expressible 1 (17%)", stdout)
        self.assertIn("judgeable (an expected first action the fixture offers): 5 calls: right 4 (80%), wrong 1 (20%), invalid 0 (0%)", stdout)
        self.assertIn("right/judged by rule: answer text 1/1, nearest centre 1/2, open app 1/1, shortcut 1/1", stdout)
        self.assertIn("not expressible: 1 calls, whose instructions do not offer the expected action (shortcut 1)", stdout)
        self.assertIn("slower than twice the median", stdout)
        slowest = stdout.split("slowest five:\n", 1)[1].splitlines()
        self.assertTrue(slowest[0].startswith("    multiply.1 r1  0.4"), slowest[0])
        self.assertIn("tokens in 1000 out 20 reasoning 5  valid", slowest[0])
        self.assertEqual(len([line for line in slowest if line.startswith("    ")]), 5)
        self.assertNotIn("streamed, same", stdout)

    def test_judgeable_leaves_out_what_the_fixture_does_not_offer(self):
        base = dict.fromkeys(replay.COLUMNS, "")
        base.update(model="m", stream="no", repeat="1", attempt="1", http_status="200", seconds_total="1.000", call="1")
        rows = [dict(base, id="a", verdict="right", expressible="yes"), dict(base, id="b", verdict="wrong", expressible="yes"),
                dict(base, id="c", verdict="right", expressible="no"), dict(base, id="d", verdict="not-expressible",
                                                                          expressible="no", detail="do not offer shortcut cmd+w"),
                dict(base, id="e", verdict="invalid", expressible="unknown"), dict(base, id="f", verdict="invalid", expressible=""),
                dict(base, id="g", verdict="unjudged", expressible="yes")]
        text = "\n".join(replay.summary(rows))
        self.assertIn("judgeable (an expected first action the fixture offers): 3 calls: right 1 (33%), wrong 1 (33%), invalid 1 (33%)", text)
        self.assertIn("right although the fixture does not offer the expected action: 1 (left out of judgeable)", text)
        self.assertIn("not expressible: 1 calls, whose instructions do not offer the expected action (shortcut 1)", text)

    def test_streamed_medians_side_by_side(self):
        folder = record_judge_set(self.tmp / "judge-set")
        out = self.tmp / "stream.csv"
        with StubServer(replies=JUDGE_REPLIES, delay_ms=30, chunk_ms=3, chunk_chars=4) as stub:
            code, stdout, stderr = self.run_set(stub, folder, out, "--stream")
        self.assertEqual(code, 0, stderr)
        line = [l for l in stdout.splitlines() if "streamed, same" in l][0]
        numbers = [float(n) for n in __import__("re").findall(r"median (\d+\.\d+)", line)]
        self.assertEqual(len(numbers), 3)
        self.assertTrue(numbers[0] <= numbers[1] < numbers[2], line)   # first token, first action, whole reply

    def test_summarize_judges_an_old_csv_again_without_calling(self):
        folder = record_judge_set(self.tmp / "judge-set")
        old = self.tmp / "old.csv"
        columns = replay.HEADER + replay.EXTRA                         # the CSV format before this change
        base = dict.fromkeys(columns, "")
        base.update(model="m", effort="low", stream="no", repeat="1", http_status="200", seconds_total="1.500",
                    seconds_to_first_action="1.500", tokens_in="900", tokens_out="30", lenient_valid="yes",
                    attempt="1", fixture_set="judge-set", host="api.example.com")
        rows = [dict(base, id="multiply", call="1", action='done "84 \u00d7 36 = 3,024."', verdict="wrong",
                     detail='the answer lacks "3024"'),
                dict(base, id="click-eight", call="1", action="click x=0.152 y=0.705", verdict="unjudged",
                     detail="the prompt gives control centres, not frames"),
                dict(base, id="close-tab", call="1", action='click control=1 "close tab"', verdict="wrong",
                     detail="expected shortcut cmd+w, which the action format cannot express"),
                dict(base, id="click-five", call="1", action="", verdict="invalid", detail="not one JSON action",
                     lenient_valid="no", seconds_to_first_action=""),
                dict(base, id="open-safari", call="1", verdict="error", http_status="500", detail="HTTP 500",
                     seconds_total="", seconds_to_first_action="", tokens_in="", tokens_out="")]
        with old.open("w", newline="") as handle:
            writer = csv.DictWriter(handle, fieldnames=columns, lineterminator="\n")
            writer.writeheader()
            writer.writerows(rows)
        code, stdout, stderr = run_replay(["--summarize", str(old), "--fixtures", str(folder)], env={})
        self.assertEqual(code, 0, stderr)
        self.assertIn("Judged 5 rows from 1 file again with the current rules; no endpoint was called.", stdout)
        self.assertIn("read again from the recorded reply text: 0; judged again from the action column", stdout)
        self.assertIn("changed verdicts: unjudged -> right 1, wrong -> not-expressible 1, wrong -> right 1", stdout)
        self.assertIn("judgeable (an expected first action the fixture offers): 3 calls: right 2 (67%), wrong 0 (0%), invalid 1 (33%)", stdout)
        self.assertIn("HTTP errors: 500 x1", stdout)
        code, stdout, _ = run_replay(["--summarize", str(old), "--fixtures", str(self.tmp / "nowhere")], env={})
        self.assertEqual(code, 0)
        self.assertIn("no fixture found for 5 rows", stdout)
        self.assertIn("changed verdicts: none", stdout)

    def test_summarize_reads_new_rows_again_from_their_text(self):
        folder = record_judge_set(self.tmp / "judge-set")
        out = self.tmp / "new.csv"
        with StubServer(replies=JUDGE_REPLIES) as stub:
            self.run_set(stub, folder, out)
        code, stdout, stderr = run_replay(["--summarize", str(out), str(out), "--fixtures", str(folder)], env={})
        self.assertEqual(code, 0, stderr)
        self.assertIn("Judged 12 rows from 2 files", stdout)
        self.assertIn("read again from the recorded reply text: 12;", stdout)
        self.assertIn("requests 6, calls 6", stdout)                  # the same calls twice count once
        self.assertIn("changed verdicts: none", stdout)

    def test_resume_keeps_an_older_header(self):
        folder = record_judge_set(self.tmp / "judge-set")
        out = self.tmp / "old.csv"
        columns = replay.HEADER + replay.EXTRA
        row = dict.fromkeys(columns, "")
        row.update(id="click-eight", call="1", model="stub-model", repeat="1", stream="no", http_status="200",
                   verdict="unjudged", attempt="1", seconds_total="1.000")
        with out.open("w", newline="") as handle:
            writer = csv.DictWriter(handle, fieldnames=columns, lineterminator="\n")
            writer.writeheader()
            writer.writerow(row)
        with StubServer(replies=JUDGE_REPLIES) as stub:
            code, stdout, stderr = self.run_set(stub, folder, out, "--resume")
        self.assertEqual(code, 0, stderr)
        self.assertIn("Will make 5 calls", stdout)
        self.assertEqual(replay.read_header(out), columns)
        with out.open(newline="") as handle:
            self.assertEqual({len(r) for r in csv.reader(handle)}, {len(columns)})


class PromptAndJudgeTests(unittest.TestCase):
    def test_control_list_from_the_recorded_prompt(self):
        prompt = json.loads((SYNTHETIC / "synthetic-scroll-down.1.json").read_text())["body"]["messages"][0]["content"][0]["text"]
        controls = replay.parse_controls(prompt)
        self.assertEqual([c["label"] for c in controls.values()], ["Back", "Home", "News", "Contact"])
        self.assertEqual(controls[3]["center"], (0.18, 0.15))
        self.assertIsNone(controls[3]["frame"])
        tricky = replay.CONTROL_HEADER + '\n1 AXButton "Don\\\'t \\"Save\\" \\u{1f}" (0.100,0.200)\n2 AXRow "Item" (0.1,0.2,0.2,0.1) [item #2]\nCheck whether'
        parsed = replay.parse_controls(tricky)
        self.assertEqual(parsed[1]["label"], "Don't \"Save\" \x1f")
        self.assertEqual(parsed[2]["frame"], (0.1, 0.2, 0.2, 0.1))
        self.assertEqual(len(parsed), 2)
        self.assertEqual(synthetic.swift_quoted("Don't \"Save\" \x1f"), '"Don\\\'t \\"Save\\" \\u{1f}"')

    def test_request_list_shapes(self):
        # Entries in the shapes the shared request list uses, extra fields included.
        entries = {"requests": [
            {"id": "press-eight", "note": "Calculator digit", "setup": {"front": "Calculator"},
             "model_expect": [{"action": "click", "control": "8"}, {"action": "type", "value": "8"}]},
            {"id": "spoken-bar-chart", "model_expect": {"action": "chart", "value": "bar"}},
            {"id": "move-mouse", "model_expect": {"action": "move", "value": "top-left"}},
            {"id": "multiply", "model_expect": {"action": "done", "contains": ["3024"]}},
            {"id": "next-tab", "model_expect": [{"action": "shortcut", "value": "ctrl+tab"},
                                                {"action": "shortcut", "value": "cmd+alt+right"}]},
            {"id": "open-calculator", "model_expect": None, "unknown": {"nested": [1]}},
        ]}
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder, "requests.json")
            path.write_text(json.dumps(entries))
            table = replay.load_expectations(path)
        digits = {1: {"label": "8", "center": (0.5, 0.5), "frame": None}}

        def judge(rid, action, kind="action"):
            info = types.SimpleNamespace(kind=kind, controls=digits if kind == "action" else {}, aspect=None,
                                         offered=(None, None))
            return replay.judge(table[rid], action, info, 1)[0]

        self.assertEqual(judge("press-eight", {"action": "click", "control": 1}), "right")
        self.assertEqual(judge("press-eight", {"action": "type", "text": "8"}), "right")
        self.assertEqual(judge("press-eight", {"action": "type", "text": "9"}), "wrong")
        self.assertEqual(judge("spoken-bar-chart", {"action": "bar", "values": [1]}, "tools"), "right")
        self.assertEqual(judge("spoken-bar-chart", {"action": "donut", "values": [1]}, "tools"), "wrong")
        self.assertEqual(judge("spoken-bar-chart", {"action": "done"}), "unjudged")
        self.assertEqual(judge("move-mouse", {"action": "point", "x": 0, "y": 0}), "unjudged")
        self.assertEqual(judge("multiply", {"action": "done", "message": "It is 3024."}), "right")
        self.assertEqual(judge("multiply", {"action": "done", "message": "It is 3042."}), "wrong")
        self.assertEqual(judge("next-tab", {"action": "key", "text": "tab"}), "not-expressible")  # ctrl+tab is no listed shortcut
        self.assertEqual(judge("open-calculator", {"action": "done"}), "unjudged")
        shared = HERE / "requests.json"
        if shared.is_file():
            # Once the shared list is merged in, every entry must load and judge without errors.
            fixture = make_fixture(Path(tempfile.mkdtemp(prefix="bench-test-")), "any.1", synthetic.instruction_0c7a098(
                "Click 8", workspace="Front app: Calculator." + synthetic.controls(GRID)), SCREEN)
            tools = types.SimpleNamespace(kind="tools", controls={}, aspect=None, offered=(None, None))
            allowed = ("right", "wrong", "unjudged", "not-expressible")
            for rid, expect in replay.load_expectations(shared).items():
                for action in ({"action": "done", "message": "x"}, {"action": "click", "control": 1},
                               {"action": "click", "x": 0.5, "y": 0.5}, {"action": "key", "text": "cmd+w"}):
                    self.assertIn(replay.judge(expect, action, fixture, 1)[0], allowed, rid)
                self.assertIn(replay.judge(expect, {"action": "open", "text": "Calculator"}, tools, 1)[0], allowed, rid)
            shutil.rmtree(str(fixture.folder), ignore_errors=True)

    def test_default_folder_skips_synthetic_fixtures(self):
        fixtures, notes = replay.discover([replay.DEFAULT_FIXTURES], replay.DEFAULT_FIXTURES)
        self.assertEqual([f for f in fixtures if f.synthetic], [])
        self.assertTrue(any("synthetic" in note for note in notes))
        fixtures, _ = replay.discover([SYNTHETIC], replay.DEFAULT_FIXTURES)
        self.assertEqual(len(fixtures), 7)
        self.assertEqual({f.kind for f in fixtures}, {"action", "tools"})


if __name__ == "__main__":
    unittest.main()
