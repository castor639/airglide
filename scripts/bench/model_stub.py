#!/usr/bin/env python3
"""A local stand-in for a model endpoint that records the requests Airglide sends.

Point a model profile in the app at this server over plain HTTP on 127.0.0.1:
  OpenAI compatible       http://127.0.0.1:PORT/v1/chat/completions
  Mac tools               http://127.0.0.1:PORT/v1/chat/completions
  Messages API            http://127.0.0.1:PORT/v1/messages
  Gemini                  http://127.0.0.1:PORT/v1beta/models/{model}:generateContent
Any key works; it is never stored or printed.

Every reply is canned, any delay is simulated and every token count is made up, so times measured
against this server say nothing about a real model.

With --record DIR each call is saved as DIR/<request id>.<call>.json holding the exact JSON body, with
each inline image moved to a file next to it and replaced by {"$image": "<file name>"}. Request headers
and query strings are never stored or printed.

Standard library only. Runs on Python 3.9 and later.
"""

import argparse
import base64
import binascii
import json
import os
import re
import signal
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HERE = Path(__file__).resolve().parent
DEFAULT_REQUESTS = HERE / "requests.json"
IMAGE_KEY = "$image"
MAX_BODY = 64 * 1024 * 1024

# Headers and query parameters that carry keys. Their values are only used to check that nothing
# written to disk contains them; they are never stored.
AUTH_HEADERS = ("authorization", "x-api-key", "x-goog-api-key", "api-key", "proxy-authorization")
AUTH_QUERY = ("key", "api_key", "api-key", "access_token")

DEFAULT_REPLY = {"content": '{"action":"done","message":"Stub reply"}'}
DEFAULT_TOOLS_REPLY = {"content": '{"action":"answer","text":"Stub reply"}'}


# Prompt and request id

def strings_in(node):
    """Yields every string in a decoded JSON value, depth first."""
    if isinstance(node, str):
        yield node
    elif isinstance(node, dict):
        for value in node.values():
            yield from strings_in(value)
    elif isinstance(node, list):
        for value in node:
            yield from strings_in(value)


def user_request(body):
    """Returns the spoken request inside the instruction the app sent, or None.

    Client.instruction ends with "User request: <request>"; Client.plan (Mac tools) ends with
    "\\nUser: <request>". Rule.modelRequest can wrap the request in standing instructions and put it
    after "Current request: ", and the planner can append retry hints on later lines.
    """
    texts = list(strings_in(body))
    raw = None
    for text in texts:
        if "User request: " in text:
            raw = text.rsplit("User request: ", 1)[1]
            break
    if raw is None:
        for text in texts:
            if "\nUser: " in text:
                raw = text.rsplit("\nUser: ", 1)[1]
                break
    if raw is None:
        return None
    if "Current request: " in raw:
        raw = raw.rsplit("Current request: ", 1)[1]
    line = raw.split("\n", 1)[0].strip()
    for prefix in ("Explain or point only. ",):
        if line.startswith(prefix):
            line = line[len(prefix):]
    return line.strip()


def normalized(text):
    text = text.lower().replace("\u2019", "'")
    text = re.sub(r"[^\w\s']", " ", text)
    text = text.replace("'", "")
    return " ".join(text.split())


def slug(text):
    words = normalized(text or "").replace("_", " ").split()
    value = "-".join(words)[:60].strip("-")
    return value or "unknown"


def load_request_ids(path, log=None):
    """Maps each normalised `say` and `variants` line of a request list to its id."""
    table = {}
    if not path:
        return table
    path = Path(path)
    if not path.is_file():
        if log:
            log("stub: no request list at %s; ids will be slugs of the request text" % path)
        return table
    with path.open(encoding="utf-8") as handle:
        data = json.load(handle)
    for entry in data.get("requests", []):
        rid = entry.get("id")
        if not rid:
            continue
        for line in [entry.get("say")] + list(entry.get("variants") or []):
            if isinstance(line, str) and line.strip():
                table.setdefault(normalized(line), rid)
    return table


def request_id(text, table):
    if text is None:
        return "unknown"
    return table.get(normalized(text)) or slug(text)


# Images

DATA_URL = re.compile(r"^data:(image/[A-Za-z0-9.+-]+);base64,(.*)$", re.S)
EXTENSIONS = {"image/jpeg": "jpg", "image/png": "png", "image/gif": "gif", "image/webp": "webp"}


def canonical_base64(text):
    """Decodes base64 only when encoding the bytes again gives back exactly the same text."""
    try:
        raw = base64.b64decode(text, validate=True)
    except (binascii.Error, ValueError):
        return None
    if not raw or base64.b64encode(raw).decode("ascii") != text:
        return None
    return raw


def image_in(text):
    """Returns (mime, bytes, form) for an inline image string, or None.

    form is "data_url" for "data:image/...;base64,..." (chat completions) and "base64" for bare
    base64 (Messages API, Gemini and custom templates).
    """
    match = DATA_URL.match(text)
    if match:
        raw = canonical_base64(match.group(2))
        return (match.group(1), raw, "data_url") if raw else None
    if len(text) >= 64 and " " not in text:
        raw = canonical_base64(text)
        if raw and raw.startswith(b"\xff\xd8\xff"):
            return ("image/jpeg", raw, "base64")
        if raw and raw.startswith(b"\x89PNG\r\n\x1a\n"):
            return ("image/png", raw, "base64")
    return None


def extract_images(body, stem):
    """Returns the body with each inline image replaced by a placeholder, and the files to write."""
    files = []

    def visit(node):
        if isinstance(node, dict):
            return {key: visit(value) for key, value in node.items()}
        if isinstance(node, list):
            return [visit(value) for value in node]
        if isinstance(node, str):
            found = image_in(node)
            if found:
                mime, raw, form = found
                extension = EXTENSIONS.get(mime, "img")
                name = "%s.%s" % (stem, extension) if not files else "%s.image%d.%s" % (stem, len(files) + 1, extension)
                files.append((name, raw))
                placeholder = {IMAGE_KEY: name}
                if form != "data_url":
                    placeholder["as"] = form
                if mime != "image/jpeg":
                    placeholder["mime"] = mime
                return placeholder
        return node

    return visit(body), files


# Replies

def load_replies(path):
    if not path:
        return {}
    with Path(path).open(encoding="utf-8") as handle:
        data = json.load(handle)
    if not isinstance(data, dict):
        raise ValueError("The replies file must hold a JSON object.")
    return data


def provider_for(path, body):
    """Names the app's provider (the Swift Provider case) that a path and body come from."""
    if "/chat/completions" in path:
        messages = body.get("messages") if isinstance(body, dict) else None
        first = messages[0] if isinstance(messages, list) and messages and isinstance(messages[0], dict) else {}
        content = first.get("content")
        if isinstance(content, str) and ("response_format" in body or content.startswith("You operate Mac apps")):
            return "tools"
        return "chat"
    if path.rstrip("/").endswith("/messages"):
        return "messages"
    if ":generateContent" in path or ":streamGenerateContent" in path:
        return "gemini"
    return "custom"


def estimate_usage(body, content):
    """Made-up token counts: about four characters a token and a fixed cost per image."""
    text = sum(len(s) for s in strings_in(body) if not image_in(s))
    images = sum(1 for s in strings_in(body) if image_in(s))
    return {"prompt_tokens": text // 4 + 85 * images, "completion_tokens": max(1, len(content or "") // 4)}


class Stub:
    """Shared state for one server: settings, call counters and the recording folder."""

    def __init__(self, record=None, requests=None, replies=None, delay_ms=0, chunk_ms=0, chunk_chars=6,
                 captured=None, synthetic=False, log=None):
        self.log = log or (lambda line: print(line, file=sys.stderr, flush=True))
        self.record = Path(record) if record else None
        self.ids = load_request_ids(requests, self.log) if requests else {}
        self.replies = replies or {}
        self.delay_ms = delay_ms
        self.chunk_ms = chunk_ms
        self.chunk_chars = max(1, chunk_chars)
        self.captured = captured or {}
        self.synthetic = synthetic
        self.lock = threading.Lock()
        self.calls = {}
        self.reply_uses = {}
        self.total = 0
        if self.record:
            self.record.mkdir(parents=True, exist_ok=True)
            for item in self.record.glob("*.json"):
                match = re.match(r"^(.+)\.(\d+)\.json$", item.name)
                if match:
                    rid, call = match.group(1), int(match.group(2))
                    self.calls[rid] = max(self.calls.get(rid, 0), call)

    def next_call(self, rid):
        with self.lock:
            self.total += 1
            self.calls[rid] = self.calls.get(rid, 0) + 1
            return self.calls[rid]

    def choose(self, text, rid, provider):
        lowered = (text or "").lower()
        with self.lock:
            for index, reply in enumerate(self.replies.get("replies") or []):
                if not isinstance(reply, dict):
                    continue
                hit = ("id" in reply and reply["id"] == rid) or (
                    isinstance(reply.get("match"), str) and reply["match"].lower() in lowered)
                if not hit:
                    continue
                times = reply.get("times")
                used = self.reply_uses.get(index, 0)
                if isinstance(times, int) and used >= times:
                    continue
                self.reply_uses[index] = used + 1
                return reply, reply.get("name") or reply.get("match") or reply.get("id") or "reply %d" % (index + 1)
        if provider == "tools":
            return self.replies.get("default_tools") or DEFAULT_TOOLS_REPLY, "default"
        return self.replies.get("default") or DEFAULT_REPLY, "default"

    def usage(self, reply, body):
        usage = reply.get("usage") or self.replies.get("usage")
        if isinstance(usage, dict):
            usage = {key: value for key, value in usage.items() if key != "note"}
        else:
            usage = estimate_usage(body, reply.get("content"))
        if "total_tokens" not in usage and isinstance(usage.get("prompt_tokens"), int) \
                and isinstance(usage.get("completion_tokens"), int):
            usage["total_tokens"] = usage["prompt_tokens"] + usage["completion_tokens"]
        return usage

    def save(self, rid, call, provider, path, body, raw_size, secrets):
        """Writes one fixture. Refuses when any key value would end up in a file."""
        stem = "%s.%d" % (rid, call)
        clean, files = extract_images(body, stem)
        record = {
            "id": rid,
            "call": call,
            "provider": provider,
            "path": path,
            "captured": {
                "app_commit": self.captured.get("app_commit"),
                "os": self.captured.get("os"),
                "display": self.captured.get("display"),
            },
        }
        if self.synthetic:
            record["synthetic"] = True
        record["body_bytes"] = raw_size
        record["body"] = clean
        text = json.dumps(record, indent=2, ensure_ascii=False) + "\n"
        for secret in secrets:
            if secret and (secret in text or any(secret.encode() in data for _, data in files)):
                return "not recorded: the body holds a key value"
        for name, data in files:
            atomic_write(self.record / name, data)
        atomic_write(self.record / (stem + ".json"), text.encode("utf-8"))
        return "recorded %s.json" % stem


def atomic_write(path, data):
    handle, temporary = tempfile.mkstemp(dir=str(path.parent), prefix=".partial-")
    try:
        with os.fdopen(handle, "wb") as out:
            out.write(data)
        os.replace(temporary, str(path))
    except BaseException:
        try:
            os.unlink(temporary)
        except OSError:
            pass
        raise


# Response bodies

def chat_completion(model, reply, usage, call):
    message = {"role": "assistant", "content": reply.get("content"), "refusal": reply.get("refusal")}
    if reply.get("refusal") is not None and "content" not in reply:
        message["content"] = None
    return {
        "id": "chatcmpl-stub-%d" % call,
        "object": "chat.completion",
        "created": int(time.time()),
        "model": model,
        "choices": [{"index": 0, "message": message, "logprobs": None,
                     "finish_reason": reply.get("finish_reason", "stop")}],
        "usage": usage,
    }


def chat_chunks(model, reply, usage, call, size, include_usage):
    """The same reply as server-sent chat.completion.chunk objects."""
    base = {"id": "chatcmpl-stub-%d" % call, "object": "chat.completion.chunk",
            "created": int(time.time()), "model": model}

    def chunk(delta, finish=None):
        item = dict(base, choices=[{"index": 0, "delta": delta, "logprobs": None, "finish_reason": finish}])
        if include_usage:
            item["usage"] = None
        return item

    chunks = [chunk({"role": "assistant", "content": "", "refusal": None})]
    refusal = reply.get("refusal")
    text = refusal if refusal is not None else (reply.get("content") or "")
    field = "refusal" if refusal is not None else "content"
    for start in range(0, len(text), size):
        chunks.append(chunk({field: text[start:start + size]}))
    chunks.append(chunk({}, reply.get("finish_reason", "stop")))
    if include_usage:
        chunks.append(dict(base, choices=[], usage=usage))
    return chunks


def messages_reply(model, reply, usage, call):
    return {
        "id": "msg_stub_%d" % call, "type": "message", "role": "assistant", "model": model,
        "content": [{"type": "text", "text": reply.get("content") or ""}],
        "stop_reason": reply.get("stop_reason", "end_turn"), "stop_sequence": None,
        "usage": {"input_tokens": usage.get("prompt_tokens"), "output_tokens": usage.get("completion_tokens")},
    }


def gemini_reply(model, reply, usage):
    prompt, completion = usage.get("prompt_tokens"), usage.get("completion_tokens")
    return {
        "candidates": [{"content": {"role": "model", "parts": [{"text": reply.get("content") or ""}]},
                        "finishReason": reply.get("finish_reason_gemini", "STOP"), "index": 0}],
        "usageMetadata": {"promptTokenCount": prompt, "candidatesTokenCount": completion,
                          "totalTokenCount": (prompt or 0) + (completion or 0)},
        "modelVersion": model,
    }


def error_reply(provider, status, reply):
    message = reply.get("error_message") or "Simulated error from the model stand-in."
    kind = reply.get("error_type") or ("rate_limit_error" if status == 429 else "server_error")
    if provider == "messages":
        return {"type": "error", "error": {"type": kind, "message": message}}
    if provider == "gemini":
        return {"error": {"code": status, "message": message, "status": kind.upper()}}
    return {"error": {"message": message, "type": kind, "param": None, "code": reply.get("error_code")}}


# HTTP

class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server_version = "model-stub"
    sys_version = ""
    # Headers and body go out in separate writes; without TCP_NODELAY a kept-alive connection adds
    # about 40 ms of delayed acknowledgement to every reply, which would distort simulated timings.
    disable_nagle_algorithm = True

    def log_message(self, format, *args):
        # The default access log prints the request line, whose query string can hold a key.
        pass

    def do_GET(self):
        self.send_json(200, {"stub": True, "note": "Canned replies, simulated delays, made-up token counts."})

    def do_POST(self):
        stub = self.server.stub
        path = self.path.split("?", 1)[0]
        secrets = self.secret_values()
        try:
            raw = self.read_body()
        except ValueError as error:
            stub.log("stub: POST %s rejected: %s" % (path, error))
            self.send_json(400, {"error": {"message": str(error), "type": "invalid_request_error"}})
            return
        try:
            body = json.loads(raw.decode("utf-8"))
        except (UnicodeDecodeError, ValueError):
            stub.log("stub: POST %s bytes=%d not JSON" % (path, len(raw)))
            self.send_json(400, {"error": {"message": "The body is not JSON.", "type": "invalid_request_error"}})
            return
        provider = provider_for(path, body)
        text = user_request(body)
        rid = request_id(text, stub.ids)
        if any(secret in rid or slug(secret) in rid for secret in secrets):
            rid = "unknown"
        call = stub.next_call(rid)
        has_image = any(image_in(s) for s in strings_in(body))
        note = ""
        if stub.record:
            try:
                note = " " + stub.save(rid, call, provider, path, body, len(raw), secrets)
            except OSError as error:
                note = " not recorded: %s" % error.strerror
        del secrets
        reply, name = stub.choose(text, rid, provider)
        status = int(reply.get("status", 200))
        delay = reply.get("delay_ms", stub.delay_ms) or 0
        if delay:
            time.sleep(delay / 1000.0)
        model = body.get("model") if isinstance(body, dict) else None
        if provider == "gemini":
            match = re.search(r"/models/([^/:]+):", path)
            model = match.group(1) if match else model
        model = model if isinstance(model, str) else "stub"
        stream = provider in ("chat", "tools", "custom") and isinstance(body, dict) and body.get("stream") is True
        stub.log("stub: POST %s id=%s call=%d bytes=%d image=%s reply=%s status=%d%s%s" % (
            path, rid, call, len(raw), "yes" if has_image else "no", name, status,
            " stream" if stream and status == 200 else "", note))
        if status != 200:
            headers = []
            if reply.get("retry_after") is not None:
                headers.append(("Retry-After", str(reply["retry_after"])))
            self.send_json(status, error_reply(provider, status, reply), headers)
            return
        usage = stub.usage(reply, body)
        if provider == "messages":
            self.send_json(200, messages_reply(model, reply, usage, call))
        elif provider == "gemini":
            self.send_json(200, gemini_reply(model, reply, usage))
        elif stream:
            options = body.get("stream_options") or {}
            include = isinstance(options, dict) and options.get("include_usage") is True
            self.send_events(chat_chunks(model, reply, usage, call, stub.chunk_chars, include), stub.chunk_ms)
        else:
            self.send_json(200, chat_completion(model, reply, usage, call))

    def secret_values(self):
        values = []
        for name in AUTH_HEADERS:
            for value in self.headers.get_all(name) or []:
                value = value.strip()
                values.append(value)
                if " " in value:
                    values.append(value.split(" ", 1)[1].strip())
        if "?" in self.path:
            for pair in self.path.split("?", 1)[1].split("&"):
                key, _, value = pair.partition("=")
                if key.lower() in AUTH_QUERY and value:
                    values.append(value)
        return [value for value in values if len(value) >= 4]

    def read_body(self):
        if "chunked" in (self.headers.get("Transfer-Encoding") or "").lower():
            parts, total = [], 0
            while True:
                line = self.rfile.readline(65537)
                try:
                    size = int(line.split(b";", 1)[0].strip() or b"0", 16)
                except ValueError:
                    raise ValueError("Malformed chunked body.")
                if size == 0:
                    while self.rfile.readline(65537) not in (b"\r\n", b"\n", b""):
                        pass
                    break
                total += size
                if total > MAX_BODY:
                    raise ValueError("The body is too large.")
                parts.append(self.rfile.read(size))
                self.rfile.readline(3)
            return b"".join(parts)
        length = int(self.headers.get("Content-Length") or 0)
        if length > MAX_BODY:
            raise ValueError("The body is too large.")
        return self.rfile.read(length) if length > 0 else b""

    def send_json(self, status, payload, headers=()):
        data = json.dumps(payload).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.send_header("X-Stub", "canned reply; simulated delay; made-up token counts")
        for name, value in headers:
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(data)

    def send_events(self, chunks, chunk_ms):
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Transfer-Encoding", "chunked")
        self.send_header("X-Stub", "canned reply; simulated delay; made-up token counts")
        self.end_headers()
        for index, chunk in enumerate(chunks):
            if index and chunk_ms:
                time.sleep(chunk_ms / 1000.0)
            self.write_chunk(b"data: " + json.dumps(chunk).encode("utf-8") + b"\n\n")
        self.write_chunk(b"data: [DONE]\n\n")
        self.wfile.write(b"0\r\n\r\n")

    def write_chunk(self, data):
        self.wfile.write(b"%X\r\n" % len(data) + data + b"\r\n")


class Server(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True

    def handle_error(self, request, client_address):
        # A traceback could quote request data; print only the kind of error.
        error = sys.exc_info()[1]
        self.stub.log("stub: request failed: %s" % type(error).__name__)


def make_server(stub, port=0, host="127.0.0.1"):
    server = Server((host, port), Handler)
    server.stub = stub
    return server


def main(argv=None):
    parser = argparse.ArgumentParser(description="Local stand-in for a model endpoint that records what the app sends.")
    parser.add_argument("--port", type=int, default=8765, help="port on 127.0.0.1 (0 picks a free one; default 8765)")
    parser.add_argument("--record", metavar="DIR", help="save each call as a fixture in DIR")
    parser.add_argument("--requests", metavar="FILE", default=str(DEFAULT_REQUESTS),
                        help="request list used to name fixtures (default: requests.json next to this script)")
    parser.add_argument("--replies", metavar="FILE", help="JSON file of canned replies (see stub_replies.json)")
    parser.add_argument("--delay-ms", type=int, default=0, help="simulated delay before each reply")
    parser.add_argument("--chunk-ms", type=int, default=0, help="simulated delay between streamed chunks")
    parser.add_argument("--chunk-chars", type=int, default=6, help="characters per streamed chunk")
    parser.add_argument("--captured-commit", help="app commit to note in each fixture")
    parser.add_argument("--captured-os", help="macOS version to note in each fixture")
    parser.add_argument("--captured-display", help="display size to note in each fixture, such as 1024x768")
    parser.add_argument("--synthetic", action="store_true", help="mark fixtures as synthetic, not captures")
    parser.add_argument("--port-file", metavar="FILE", help="write the port to FILE once listening")
    args = parser.parse_args(argv)

    def log(line):
        print(line, file=sys.stderr, flush=True)

    stub = Stub(record=args.record, requests=args.requests, replies=load_replies(args.replies),
                delay_ms=args.delay_ms, chunk_ms=args.chunk_ms, chunk_chars=args.chunk_chars,
                captured={"app_commit": args.captured_commit, "os": args.captured_os,
                          "display": args.captured_display},
                synthetic=args.synthetic, log=log)
    server = make_server(stub, args.port)
    port = server.server_address[1]
    stop = threading.Event()

    def request_stop(signum, frame):
        stop.set()

    signal.signal(signal.SIGTERM, request_stop)
    signal.signal(signal.SIGINT, request_stop)
    worker = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.2}, daemon=True)
    worker.start()
    log("stub: listening on http://127.0.0.1:%d (canned replies, simulated delay %d ms, made-up token counts)"
        % (port, args.delay_ms))
    if args.record:
        log("stub: recording to %s" % args.record)
    if args.port_file:
        Path(args.port_file).write_text("%d\n" % port)
    while not stop.wait(0.5):
        pass
    server.shutdown()
    server.server_close()
    log("stub: stopped after %d calls" % stub.total)
    return 0


if __name__ == "__main__":
    sys.exit(main())
