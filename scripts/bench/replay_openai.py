#!/usr/bin/env python3
"""Replays recorded Airglide planning requests against an OpenAI-compatible chat completions endpoint.

Each fixture body is sent as the app sent it, with only the model id changed (plus reasoning_effort with
--effort, and stream fields with --stream). Every call is timed, its tokens are read from usage, and its
reply is read the way the app reads it and judged against model_expect in the request list.
--summarize judges the rows of earlier CSVs again with the current rules without calling anything.

The key is read only from OPENAI_API_KEY or from the file named by --key-file. It is sent only in the
Authorization header to the host of --base-url and is never printed, logged or written.

Standard library only. Runs on Python 3.9 and later.
"""

import argparse
import base64
import copy
import csv
import http.client
import json
import math
import os
import re
import socket
import ssl
import statistics
import struct
import sys
import time
import traceback
import unicodedata
import urllib.parse
import urllib.request
from decimal import Decimal
from email.utils import parsedate_to_datetime
from pathlib import Path

HERE = Path(__file__).resolve().parent
DEFAULT_FIXTURES = HERE / "fixtures"
DEFAULT_REQUESTS = HERE / "requests.json"
IMAGE_KEY = "$image"
LOOPBACK = ("localhost", "127.0.0.1", "::1")
HEADER = ["id", "call", "model", "effort", "repeat", "http_status", "seconds_total", "seconds_to_first_action",
          "tokens_in", "tokens_out", "action", "verdict", "detail"]
EXTRA = ["tokens_reasoning", "tokens_cached", "lenient_valid", "stream", "attempt", "seconds_connect",
         "seconds_to_first_token", "finish_reason", "fixture_set", "host"]
# Added later; an older CSV without them still reads, and is resumed with its own header.
LATER = ["strict_valid", "rule", "expressible", "reply_text"]
COLUMNS = HEADER + EXTRA + LATER
REPLY_LIMIT = 8000
MAX_429_WAITS = 3

sleep = time.sleep
clock = time.perf_counter


class Rejected(Exception):
    """The app would reject this reply. The message says why."""


# Reading a reply the way the app does.
#
# The functions below mirror the app at commit 0c7a098:
#   Client.content(_:) and Client.payload(_:)   Sources/Airglide/Client.swift lines 543-608
#   Client.decode(_:expectsAction:rejectClaims:)   Client.swift lines 527-541; its flags as nextOnce sets them, 144-146
#   Client.macPlan(from:expectsAction:)   Client.swift lines 173-191
#   ModelReply.object(in:), withoutReasoning, declinesToAct, claimsAction   Sources/Airglide/ModelReply.swift lines 36-162
#   DesktopRequest.asksToAct   ModelReply.swift lines 166-208
#   PlannerCapabilities.blindStep   ModelReply.swift lines 239-243
#   Action and Action.validated()   Sources/Airglide/Action.swift lines 32-100
#   KeyShortcut.all and KeyShortcut.named(_:)   Sources/Airglide/Shortcuts.swift lines 27-94
#   MacCommand   Sources/Airglide/MacTools.swift lines 12-32
#   NativeControl.context and .target   Sources/Airglide/NativeControls.swift lines 685-708
# strict_valid keeps the reading of commit f47f7db: one leading code fence stripped, then exactly one JSON action.

ACTION_KINDS = ("point", "highlight", "click", "scroll", "type", "key", "done", "open")
KEYS = ("return", "tab", "escape", "left", "right", "up", "down", "delete")
MAC_KINDS = ("bar", "donut", "pie", "document", "reveal", "calculate", "open", "answer")
PLACEMENTS = ("top", "bottom", "left", "right", "center", "top-left", "top-right", "bottom-left", "bottom-right")
# CharacterSet.whitespacesAndNewlines and CharacterSet.newlines.
NEWLINES = "\n\x0b\x0c\r\x85\u2028\u2029"
INT64 = (-(1 << 63), (1 << 63) - 1)
# KeyShortcut.all as (text, key, command, shift).
SHORTCUTS = [
    ("cmd+w", "w", True, False), ("cmd+shift+w", "w", True, True), ("cmd+q", "q", True, False),
    ("cmd+s", "s", True, False), ("cmd+t", "t", True, False), ("cmd+n", "n", True, False),
    ("cmd+c", "c", True, False), ("cmd+v", "v", True, False), ("cmd+x", "x", True, False),
    ("cmd+z", "z", True, False), ("cmd+shift+z", "z", True, True), ("cmd+a", "a", True, False),
    ("cmd+f", "f", True, False), ("cmd+r", "r", True, False), ("cmd+[", "leftbracket", True, False),
    ("cmd+]", "rightbracket", True, False), ("cmd+=", "equal", True, False), ("cmd+-", "minus", True, False),
    ("cmd+0", "0", True, False), ("pagedown", "pagedown", False, False), ("pageup", "pageup", False, False),
    ("home", "home", False, False), ("end", "end", False, False),
] + [(key, key, False, False) for key in KEYS]
KEY_NAMES = {"[": "leftbracket", "]": "rightbracket", "=": "equal", "plus": "equal", "equals": "equal",
             "-": "minus", "enter": "return", "esc": "escape", "backspace": "delete", "uparrow": "up",
             "downarrow": "down", "leftarrow": "left", "rightarrow": "right", "pgdn": "pagedown", "pgup": "pageup",
             "zero": "0"}
BLIND = "You act on a Mac desktop for the user without seeing it."


def shortcut_named(raw):
    """KeyShortcut.named(_:): the listed key or shortcut a text names, written the app's one way, or None."""
    if not isinstance(raw, str):
        return None
    text = raw.lower().replace("\u2318", "cmd+").replace("\u21e7", "shift+").replace("command", "cmd")
    text = "".join(ch for ch in text if not ch.isspace())
    text = re.sub(r"(cmd|shift)-(?=.)", r"\1+", text)
    parts = text.split("+")
    last = parts.pop()
    if not last:
        return None
    command = shift = False
    for part in parts:
        if part == "cmd":
            command = True
        elif part == "shift":
            shift = True
        else:
            return None
    key = KEY_NAMES.get(last, last)
    for name, listed, needs_command, needs_shift in SHORTCUTS:
        if listed == key and needs_command == command and needs_shift == shift:
            return name
    return None


def swift_trim(text):
    """text.trimmingCharacters(in: .whitespacesAndNewlines)."""
    def space(ch):
        return ch == "\t" or ch in NEWLINES or unicodedata.category(ch).startswith("Z")
    start, end = 0, len(text)
    while start < end and space(text[start]):
        start += 1
    while end > start and space(text[end - 1]):
        end -= 1
    return text[start:end]


def strip_one_fence(text):
    """The reading of commit f47f7db: trim, and when the text starts with a fence drop its first and last line."""
    text = swift_trim(text)
    if text.startswith("~~~") or text.startswith("```"):
        lines = re.split("[" + NEWLINES + "]", text)
        text = "\n".join(lines[1:-1])
    return text


def strict_json(text):
    """JSONDecoder input: one JSON document; NaN and Infinity are not JSON."""
    def refuse(name):
        raise ValueError("%s is not JSON" % name)
    return json.loads(text, parse_constant=refuse)


def is_number(value):
    return isinstance(value, (int, float)) and not isinstance(value, bool)


def as_int(value):
    """Swift Int from a JSON number. Whole numbers written with a fraction (120.0) are taken as Int,
    which is how Foundation's JSONDecoder reads them as far as can be told without a Mac."""
    if isinstance(value, bool) or not is_number(value):
        return None
    if isinstance(value, float):
        if not value.is_integer():
            return None
        value = int(value)
    return value if INT64[0] <= value <= INT64[1] else None


def swift_count(text):
    """String.count counts grapheme clusters. This approximates it: combining marks, variation
    selectors, emoji modifiers and joined emoji do not add to the count."""
    count, joined = 0, False
    for ch in text:
        code = ord(ch)
        if joined:
            joined = False
            continue
        if code == 0x200D:
            joined = True
            continue
        if unicodedata.category(ch) in ("Mn", "Me", "Mc") or 0xFE00 <= code <= 0xFE0F or 0x1F3FB <= code <= 0x1F3FF:
            continue
        count += 1
    return count - text.count("\r\n")


def control_characters(text):
    """CharacterSet.controlCharacters: general categories Cc and Cf."""
    return any(unicodedata.category(ch) in ("Cc", "Cf") for ch in text)


def decode_action(obj):
    """JSONDecoder().decode(Action.self, from:) on a decoded JSON value. Returns a plain dict."""
    if not isinstance(obj, dict):
        raise Rejected("not a JSON object")
    kind = obj.get("action")
    if kind not in ACTION_KINDS:
        raise Rejected("unknown action %s" % json.dumps(kind)[:40])
    action = {"action": kind}
    for key in ("x", "y", "width", "height"):
        value = obj.get(key)
        if value is not None:
            if not is_number(value):
                raise Rejected("%s is not a number" % key)
            action[key] = float(value)
    for key in ("text", "message"):
        value = obj.get(key)
        if value is not None:
            if not isinstance(value, str):
                raise Rejected("%s is not a string" % key)
            action[key] = value
    for key in ("pixels", "control"):
        value = obj.get(key)
        if value is not None:
            number = as_int(value)
            if number is None:
                raise Rejected("%s is not a whole number" % key)
            action[key] = number
    for key in ("restyle", "dismiss"):
        value = obj.get(key)
        if value is not None and not isinstance(value, bool):
            raise Rejected("%s is not true or false" % key)
    style = obj.get("style")
    if style is not None:
        if not isinstance(style, dict):
            raise Rejected("style is not an object")
        for key, test in (("color", lambda v: isinstance(v, str)), ("background", lambda v: isinstance(v, str)),
                          ("scale", is_number), ("bold", lambda v: isinstance(v, bool)),
                          ("italic", lambda v: isinstance(v, bool)), ("placement", lambda v: v in PLACEMENTS)):
            if style.get(key) is not None and not test(style[key]):
                raise Rejected("style %s has the wrong type" % key)
    return action


def validate_action(a):
    """Action.validated(). A key or shortcut comes back written the app's one way, as in "cmd+w"."""
    if "message" in a and swift_count(a["message"]) > 2048:
        raise Rejected("message longer than 2048 characters")
    if "control" in a:
        if a["action"] != "click" or not 1 <= a["control"] <= 48 or "x" in a or "y" in a:
            raise Rejected("a control id needs a click with no x or y, and an id from 1 to 48")
        return a
    kind = a["action"]
    if kind in ("point", "highlight", "click", "scroll"):
        if "x" not in a or "y" not in a or not 0 <= a["x"] <= 1 or not 0 <= a["y"] <= 1:
            raise Rejected("x and y must be fractions from 0 to 1")
        if kind == "highlight":
            if "width" not in a or "height" not in a or a["width"] <= 0 or a["height"] <= 0 \
                    or a["x"] + a["width"] > 1 or a["y"] + a["height"] > 1:
                raise Rejected("the highlight is empty or leaves the screen")
        if kind == "scroll":
            if "pixels" not in a or a["pixels"] == 0 or not -1200 <= a["pixels"] <= 1200:
                raise Rejected("scroll pixels must be 1 to 1200 up or down")
    elif kind == "key":
        named = shortcut_named(a.get("text"))
        if named is None:
            raise Rejected("key must be one of the listed keys or shortcuts")
        a["text"] = named
    elif kind == "type":
        text = a.get("text")
        if not text or len(text.encode("utf-16-le")) // 2 > 240 or control_characters(text):
            raise Rejected("typed text must be 1 to 240 UTF-16 units with no control characters")
    elif kind == "open":
        text = a.get("text")
        if not text or not 1 <= swift_count(text) <= 60 or control_characters(text) \
                or re.search(r"[/\\:;&~$`|<>]|\.\.|https?|www\.", text, re.I):
            raise Rejected("open needs an app name of 1 to 60 characters, not a file, link or command")
    return a


def decode_mac_command(obj):
    """JSONDecoder().decode(MacCommand.self, from:)."""
    if not isinstance(obj, dict):
        raise Rejected("not a JSON object")
    if obj.get("action") not in MAC_KINDS:
        raise Rejected("unknown action %s" % json.dumps(obj.get("action"))[:40])
    command = {"action": obj["action"]}
    for key in ("title", "text"):
        if obj.get(key) is not None:
            if not isinstance(obj[key], str):
                raise Rejected("%s is not a string" % key)
            command[key] = obj[key]
    if obj.get("labels") is not None:
        if not isinstance(obj["labels"], list) or not all(isinstance(v, str) for v in obj["labels"]):
            raise Rejected("labels is not a list of strings")
        command["labels"] = obj["labels"]
    if obj.get("values") is not None:
        if not isinstance(obj["values"], list) or not all(is_number(v) for v in obj["values"]):
            raise Rejected("values is not a list of numbers")
        command["values"] = obj["values"]
    return command


class Reading:
    """What the app knows when it reads a reply: which planner asked, the listed controls, and the flags
    Client.nextOnce passes to decode (expectsAction, rejectClaims) or the planner without sight."""

    def __init__(self, kind="action", controls=None, expects_action=False, reject_claims=False, without_sight=False):
        self.kind = kind
        self.controls = controls or {}
        self.expects_action = expects_action
        self.reject_claims = reject_claims
        self.without_sight = without_sight


def decode_value(reading, obj):
    """One decoded JSON value to the step the app would take, or Rejected."""
    if reading.kind == "tools":
        if isinstance(obj, dict) and obj.get("action") == "key":
            named = shortcut_named(obj.get("text"))
            if named is None:
                raise Rejected("key must be one of the listed shortcuts")
            return {"action": "key", "text": named}
        command = decode_mac_command(obj)
        if command["action"] == "answer":
            if reading.expects_action and declines_to_act(command.get("text", "")):
                raise Rejected("answered in words instead of acting")
            if claims_action(command.get("text", "")):
                raise Rejected("the answer says something was done that was not")
        return command
    action = validate_action(decode_action(obj))
    if action["action"] == "done" and "message" in action:
        if reading.expects_action and declines_to_act(action["message"]):
            raise Rejected("answered in words instead of acting")
        if reading.reject_claims and claims_action(action["message"]):
            raise Rejected("the answer says something was done that was not")
    if "control" in action and action["control"] not in reading.controls:
        # NativeControl.target refuses an id that is not in this step's list.
        raise Rejected("control %d is not in the recorded control list" % action["control"])
    if reading.without_sight and ("x" in action or "y" in action):
        raise Rejected("a step chosen without a picture cannot use a place on the screen")
    return action


def app_text(root):
    """Client.content(_:) for the chat and tools providers: the reply text, or Rejected."""
    if not isinstance(root, dict):
        raise Rejected("response is not a JSON object")
    choices = root.get("choices")
    choice = choices[0] if isinstance(choices, list) and choices and isinstance(choices[0], dict) else None
    if choice is None:
        raise Rejected("no choices in the response")
    reason = choice.get("finish_reason")
    if reason == "length":
        raise Rejected("cut off: finish_reason is length")
    if reason == "content_filter":
        raise Rejected("declined: finish_reason is content_filter")
    message = choice.get("message")
    if not isinstance(message, dict) or "content" not in message:
        raise Rejected("no message content in the response")
    if isinstance(message.get("refusal"), str):
        raise Rejected("declined: %s" % message["refusal"][:80])
    content = message["content"]
    if content is None:
        raise Rejected("message content is null")
    if isinstance(content, str):
        return content
    if isinstance(content, dict):
        return json.dumps(content)
    raise Rejected("message content is not text")


def without_reasoning(text):
    """ModelReply.withoutReasoning: closed reasoning blocks go; an unclosed one holds no answer."""
    for tag in ("think", "thinking", "reasoning"):
        text = re.sub(r"(?is)<%s>.*?</%s>" % (tag, tag), " ", text)
        text = re.sub(r"(?is)<%s>.*$" % tag, " ", text)
        text = re.sub(r"(?is)^.*?</%s>" % tag, " ", text)
    return text


def is_object(text):
    if not text.startswith("{"):
        return False
    try:
        return isinstance(strict_json(text), dict)
    except ValueError:
        return False


def fences(text):
    return [swift_trim(m.group(1)) for m in re.finditer(r"(?s)(?:```|~~~)[A-Za-z]*[ \t]*\n?(.*?)(?:```|~~~)", text)]


def balanced_objects(text):
    """Every balanced top-level {...} span, skipping braces inside strings."""
    spans, depth, start, in_string, escaped = [], 0, None, False, False
    for index, ch in enumerate(text):
        if in_string:
            if escaped:
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch == '"':
                in_string = False
        elif ch == '"' and depth > 0:
            in_string = True
        elif ch == "{":
            if depth == 0:
                start = index
            depth += 1
        elif ch == "}" and depth > 0:
            depth -= 1
            if depth == 0 and start is not None:
                spans.append(text[start:index + 1])
                start = None
    return spans


def object_in(reply):
    """ModelReply.object(in:): the one JSON object of a reply, recovered from a reasoning block, a code
    fence, or a sentence around exactly one action object. None for prose."""
    text = swift_trim(without_reasoning(reply))
    if not text:
        return None
    if is_object(text):
        return text
    for fenced in fences(text):
        if is_object(fenced):
            return fenced
    found = set()
    for span in balanced_objects(text):
        if is_object(span) and isinstance(strict_json(span).get("action"), str):
            found.add(span)
    return found.pop() if len(found) == 1 else None


def looks_like_object(reply):
    text = swift_trim(without_reasoning(reply))
    return text.startswith(("{", "```", "~~~")) or re.search(r'"action"\s*:', text) is not None


def read_text(reading, text):
    """Client.payload and Client.decode on the reply text: the step the app takes, or Rejected."""
    found = object_in(text)
    if found is None:
        empty = not swift_trim(without_reasoning(text))
        raise Rejected("no usable JSON action" if empty or looks_like_object(text) else "answered in words, not an action")
    return decode_value(reading, strict_json(found))


def strictly_valid(reading, text):
    """Whether the reading of commit f47f7db (exactly one JSON action after one leading fence) accepts the text."""
    try:
        decode_value(reading, strict_json(strip_one_fence(text)))
        return True
    except (Rejected, ValueError):
        return False


REFUSALS = (
    "i can't", "i cannot", "i can not", "i'm unable", "i am unable", "i'm not able", "i am not able",
    "i don't have the ability", "i do not have the ability", "i don't have access", "i do not have access",
    "as an ai", "as a text", "i'm just a", "i am just a", "i'm only able", "i am only able",
    "unable to control", "can't control", "cannot control", "can't interact", "cannot interact")
INSTRUCTIONS = (
    r"\bpress (?:the )?(?:command|cmd|\u2318|control|ctrl|option|shift)\b",
    r"\byou can (?:press|click|use|select|go to)\b",
    r"\bkeyboard shortcut\b",
    r"^to [a-z].*?, (?:press|click|go to|use|select|open)\b")
DONE_VERBS = ("opened|launched|started|closed|quit|clicked|pressed|typed|entered|scrolled|saved|copied|pasted|"
              "deleted|moved|switched|sent|submitted")
CLAIMS = (
    r"\bi(?:'ve| have| just| already)?\s+(?:just\s+|already\s+)?(?:%s)\b" % DONE_VERBS,
    r"^(?:ok(?:ay)?|done|sure|alright)?[,.! ]*(?:%s)\b" % DONE_VERBS,
    r"^[a-z0-9 .'-]{1,40}?\s(?:is now\s|has been\s|was\s|is\s)?(?:%s)(?:[.!,]|$)" % DONE_VERBS)
LEAD_INS = ("hey airglide ", "ok airglide ", "airglide ", "please ", "can you please ", "could you please ",
            "would you please ", "can you ", "could you ", "would you ", "will you ", "can u ", "i want you to ",
            "i need you to ", "go ahead and ", "now ", "just ", "ok ", "okay ")
ACT_VERBS = {"click", "double-click", "right-click", "tap", "press", "hit", "type", "enter", "scroll", "swipe", "drag",
             "close", "quit", "minimize", "maximize", "select", "uncheck", "tick", "toggle", "submit", "fill",
             "reload", "refresh", "copy", "paste", "cut", "undo", "redo", "save", "delete", "zoom", "mute", "unmute",
             "search", "move", "switch", "interact", "control", "open", "go"}


def declines_to_act(answer):
    """ModelReply.declinesToAct: a refusal, or instructions written instead of acting."""
    lower = answer.lower().replace("\u2019", "'")
    if any(phrase in lower for phrase in REFUSALS):
        return True
    return any(re.search(pattern, lower) for pattern in INSTRUCTIONS)


def claims_action(answer):
    """ModelReply.claimsAction: the answer says something was opened, clicked or typed."""
    lower = answer.lower().replace("\u2019", "'")
    return any(re.search(pattern, lower) for pattern in CLAIMS)


def asks_to_act(prompt):
    """DesktopRequest.asksToAct: the words ask Airglide to work the desktop itself."""
    text = re.sub(r"[,.!?;:]", " ", prompt.lower().replace("\u2019", "'"))
    text = " ".join(text.split())
    stripped = True
    while stripped:
        stripped = False
        for lead in LEAD_INS:
            if text.startswith(lead):
                text = text[len(lead):]
                stripped = True
    words = text.split(" ") if text else []
    if not words:
        return False
    first = words[0]
    if first in ("double", "right") and words[1:2] == ["click"]:
        return True
    if first == "move":
        return any(w in ("mouse", "cursor", "pointer", "window", "file", "it", "this", "that") for w in words)
    if first == "go":
        return words[1:2] in (["back"], ["forward"], ["to"])
    if first == "open":
        return any(w in ("tab", "window", "menu", "file", "folder", "link", "page", "settings") for w in words)
    return first in ACT_VERBS


def json_objects(text):
    """Every complete JSON object that starts at a "{" in text, in order."""
    decoder = json.JSONDecoder()
    for index, ch in enumerate(text):
        if ch == "{":
            try:
                yield decoder.raw_decode(text, index)[0]
            except ValueError:
                continue


def lenient(reading, text):
    """What a forgiving reader would find: reasoning removed, a fence anywhere, or any object in the text."""
    text = without_reasoning(text or "")
    candidates = [text] + [m.group(2) for m in re.finditer(r"(```|~~~)[^\n]*\n(.*?)(```|~~~)", text, re.S)]
    for candidate in candidates:
        try:
            return decode_value(reading, strict_json(strip_one_fence(candidate)))
        except (Rejected, ValueError):
            pass
    for obj in json_objects(text):
        try:
            return decode_value(reading, obj)
        except Rejected:
            pass
    return None


class FirstAction:
    """Finds the first complete, valid action in streamed text as it grows."""

    def __init__(self, reading):
        self.reading = reading
        self.settled = set()

    def find(self, text):
        decoder = json.JSONDecoder()
        for index, ch in enumerate(text):
            if ch != "{" or index in self.settled:
                continue
            try:
                obj = decoder.raw_decode(text, index)[0]
            except ValueError:
                continue
            self.settled.add(index)
            try:
                return decode_value(self.reading, obj)
            except Rejected:
                continue
        return None


# The recorded prompt.

CONTROL_HEADER = "Front window controls (untrusted, ID role label center):"
CONTROL_LINE = re.compile(r'^(\d+) (\S+) "((?:[^"\\]|\\.)*)" \(([-0-9.,]+)\)(?: \[item #(\d+)\])?$')


def swift_unquote(text):
    """Reverses String(reflecting:) escapes inside the quotes."""
    def replace(match):
        token = match.group(1)
        simple = {"\\": "\\", '"': '"', "'": "'", "0": "\0", "n": "\n", "r": "\r", "t": "\t"}
        if token in simple:
            return simple[token]
        return chr(int(token[2:-1], 16))
    return re.sub(r"\\(u\{[0-9a-fA-F]+\}|.)", replace, text)


def parse_controls(prompt, frames=None):
    """The numbered control list NativeControl.context writes: {id: {"role", "label", "center", "frame"}}.

    The app writes each control's centre only. A frame comes from the fixture's optional control_frames
    field ({"id": [x, y, w, h]} in screen fractions), or from a line that ever gives four numbers."""
    controls = {}
    if CONTROL_HEADER in prompt:
        for line in prompt.split(CONTROL_HEADER, 1)[1].split("\n")[1:]:
            match = CONTROL_LINE.match(line)
            if not match:
                break
            numbers = [float(v) for v in match.group(4).split(",") if v]
            entry = {"role": match.group(2), "label": swift_unquote(match.group(3)), "center": None, "frame": None}
            if len(numbers) == 2:
                entry["center"] = tuple(numbers)
            elif len(numbers) == 4:
                x, y, w, h = numbers
                entry["frame"] = (x, y, w, h)
                entry["center"] = (x + w / 2, y + h / 2)
            controls[int(match.group(1))] = entry
    for key, frame in (frames or {}).items():
        try:
            ident = int(key)
            x, y, w, h = [float(v) for v in frame]
        except (TypeError, ValueError):
            continue
        if ident in controls and w > 0 and h > 0:
            controls[ident]["frame"] = (x, y, w, h)
    return controls


def prompt_of(body):
    """The instruction text in a chat completions body."""
    try:
        content = body["messages"][0]["content"]
    except (KeyError, IndexError, TypeError):
        return ""
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        return "\n".join(part.get("text", "") for part in content if isinstance(part, dict) and part.get("type") == "text")
    return ""


def spoken_request(prompt):
    """The words after "User request: " (or "\\nUser: " for Mac tools), first line only."""
    if "User request: " in prompt:
        raw = prompt.rsplit("User request: ", 1)[1]
    elif "\nUser: " in prompt:
        raw = prompt.rsplit("\nUser: ", 1)[1]
    else:
        return ""
    if "Current request: " in raw:
        raw = raw.rsplit("Current request: ", 1)[1]
    line = raw.split("\n", 1)[0].strip()
    return line[len("Explain or point only. "):] if line.startswith("Explain or point only. ") else line


def history_empty(prompt):
    match = re.search(r"Already executed this turn: (.*)", prompt)
    return match is None or match.group(1).strip() == "[]"


def menu_shortcuts(prompt):
    """The shortcuts KeyShortcut.menu lists in the instruction, written the app's one way; empty when none."""
    found = set()
    for match in re.finditer(r"(?:from|Shortcuts): ([^\n]*cmd\+[^\n]*)", prompt):
        for item in match.group(1).split(", "):
            named = shortcut_named(item.split(" (", 1)[0].strip().rstrip("."))
            if named:
                found.add(named)
    return found


def offered(prompt, kind):
    """The action forms the fixture's own instruction offers, and the shortcuts it lists. (None, None) when
    the instruction is not one the app writes."""
    if kind == "tools":
        forms = set(re.findall(r'\{"action":"(\w+)"', prompt))
    elif "You may also propose" in prompt:
        forms = {"point", "highlight", "click", "scroll", "type", "key", "done"}
    elif BLIND in prompt:
        forms = {"click", "type", "key", "done"}
    elif "Guide only." in prompt:
        forms = {"point", "highlight", "done"}
    elif "You are a text assistant" in prompt:
        forms = {"done"}
    else:
        return None, None
    if kind != "tools" and '{"action":"open"' in prompt:
        forms.add("open")
    shortcuts = menu_shortcuts(prompt)
    if shortcuts:
        forms.add("shortcut")
    return forms, shortcuts


def jpeg_size(path):
    """(width, height) from a JPEG's frame header, or None."""
    try:
        data = Path(path).read_bytes()
    except OSError:
        return None
    if data[:2] != b"\xff\xd8":
        return None
    index = 2
    while index + 4 <= len(data):
        if data[index] != 0xFF:
            return None
        marker = data[index + 1]
        if marker == 0xFF:
            index += 1
            continue
        if marker == 0x01 or 0xD0 <= marker <= 0xD8:
            index += 2
            continue
        length = struct.unpack(">H", data[index + 2:index + 4])[0]
        if marker in (0xC0, 0xC1, 0xC2, 0xC3, 0xC5, 0xC6, 0xC7, 0xC9, 0xCA, 0xCB, 0xCD, 0xCE, 0xCF):
            if index + 9 > len(data):
                return None
            height, width = struct.unpack(">HH", data[index + 5:index + 9])
            return (width, height) if width and height else None
        index += 2 + length
    return None


# Judging a valid action against model_expect.

def same_label(label, wanted):
    label, wanted = label.strip().casefold(), str(wanted).strip().casefold()
    # NativeControl.context cuts labels at 64 characters.
    return label == wanted or (len(label) == 64 and wanted.startswith(label))


def plain_text(text):
    """Answer text as compared: case folded, curly quotes made straight, thousands separators removed
    (3,024 and 3 024 read as 3024) and spaces collapsed."""
    text = str(text).casefold()
    for curly, straight in (("\u2018", "'"), ("\u2019", "'"), ("\u201c", '"'), ("\u201d", '"')):
        text = text.replace(curly, straight)
    text = re.sub(r"(?<=\d)[,'\u00a0\u202f\u2009](?=\d{3}(?!\d))", "", text)
    return " ".join(text.split())


NUMBER = re.compile(r"(?<![\w.])-?\d+(?:\.\d+)?(?!\w)")


def says(answer, phrase):
    """True when the answer says the phrase. A number must appear as a whole number of the same value
    (3,024 or 3024. for 3024, never 30240 or 3024.5); words must appear as whole words."""
    answer, phrase = plain_text(answer), plain_text(phrase)
    if not phrase:
        return True
    if re.fullmatch(r"-?\d+(?:\.\d+)?", phrase):
        want = Decimal(phrase)
        return any(Decimal(found) == want for found in NUMBER.findall(answer))
    return re.search(r"(?<!\w)" + re.escape(phrase) + r"(?!\w)", answer) is not None


def nearest_centre(x, y, label, controls, aspect):
    """Judges a place on the screen against the listed control centres: (verdict, detail).

    Distances are in fractions of the screen width; heights are scaled by the screenshot's height/width.
    The tolerance around a control is half the distance from its centre to the nearest other listed centre,
    and never more than half the median of those nearest-neighbour distances over the whole list.
    Right: strictly within the expected control's tolerance and nearer to it than to any other listed centre.
    Wrong: strictly within another listed control's tolerance and nearer to it. Anything else is undecided."""
    scale = aspect or 1.0

    def place(point):
        return (point[0], point[1] * scale)

    def distance(a, b):
        # Centres are written to three decimals; rounding keeps a point exactly between two of them undecided.
        return round(math.hypot(a[0] - b[0], a[1] - b[1]), 6)

    here = place((x, y))
    items = [(ident, c, place(c["center"])) for ident, c in sorted(controls.items()) if c.get("center")]
    expected = [item for item in items if same_label(item[1]["label"], label)]
    if not expected:
        return "unjudged", "%s is not in the recorded control list" % json.dumps(label)

    def spacing(item):
        gaps = [distance(item[2], other[2]) for other in items if other is not item]
        gaps = [gap for gap in gaps if gap > 0]
        return min(gaps) if gaps else None

    spacings = [s for s in (spacing(item) for item in items) if s is not None]
    if not spacings:
        return "unjudged", "only one listed control, so there is no spacing to judge by"
    typical = statistics.median(spacings)

    def tolerance(item):
        s = spacing(item)
        return None if s is None else round(0.5 * min(s, typical), 6)

    best = min(expected, key=lambda item: distance(here, item[2]))
    gap, allowed = distance(here, best[2]), tolerance(best)
    others = [item for item in items if not same_label(item[1]["label"], label)]
    other_gap = min([distance(here, item[2]) for item in others] or [float("inf")])
    note = "" if aspect else " (screenshot size unknown, height taken as width)"
    if allowed is not None and gap < allowed and gap < other_gap:
        return "right", "%.3f from %s, within %.3f%s" % (gap, json.dumps(best[1]["label"]), allowed, note)
    if others:
        nearest = min(others, key=lambda item: distance(here, item[2]))
        near_gap, near_allowed = distance(here, nearest[2]), tolerance(nearest)
        if near_gap < gap and near_allowed is not None and near_gap < near_allowed:
            return "wrong", "on %s (%.3f from its centre, within %.3f), expected %s%s" % (
                json.dumps(nearest[1]["label"]), near_gap, near_allowed, json.dumps(label), note)
    return "unjudged", "between controls: %.3f from %s (tolerance %.3f), %.3f from the nearest other%s" % (
        gap, json.dumps(best[1]["label"]), allowed or 0, other_gap if others else 0, note)


def judge_one(expect, a, info):
    """(verdict, detail, rule) for one expectation."""
    want = str(expect.get("action", "")).lower()
    value = expect.get("value")
    got = a["action"]
    phrases = list(expect.get("contains") or []) + list(expect.get("reply_contains") or [])
    if info.kind == "tools":
        if want == "chart" and value is not None:
            want, value = str(value).lower(), None
        if want == "done":
            want = "answer"
        if want in ("shortcut", "key"):
            wanted = shortcut_named(str(value))
            if got == "key" and wanted is not None and a.get("text") == wanted:
                return "right", "pressed %s" % wanted, want
            return "wrong", "expected %s %s, got %s" % (want, wanted or value, got), want
        if want not in MAC_KINDS:
            return "unjudged", "model_expect %s is not a Mac tools action" % json.dumps(want), "unsupported"
        if got != want:
            return "wrong", "expected %s, got %s" % (want, got), "action kind"
        if want == "answer" and phrases:
            missing = [p for p in phrases if not says(a.get("text", ""), p)]
            if missing:
                return "wrong", "the answer does not say %s" % ", ".join(json.dumps(p) for p in missing), "answer text"
            return "right", "the answer says %s" % ", ".join(json.dumps(p) for p in phrases), "answer text"
        if value is not None:
            if str(a.get("text", "")).replace(" ", "").casefold() != str(value).replace(" ", "").casefold():
                return "wrong", "expected %s %s, got %s" % (want, json.dumps(value), json.dumps(a.get("text"))), "action kind"
        return "right", "as expected", "action kind"
    if want == "done":
        if got != "done":
            return "wrong", "expected done, got %s" % got, "action kind"
        if not phrases:
            return "right", "as expected", "action kind"
        missing = [p for p in phrases if not says(a.get("message", ""), p)]
        if missing:
            return "wrong", "the answer does not say %s" % ", ".join(json.dumps(p) for p in missing), "answer text"
        return "right", "the answer says %s" % ", ".join(json.dumps(p) for p in phrases), "answer text"
    if want in ("key", "shortcut"):
        wanted = shortcut_named(str(value))
        if wanted is None:
            return "unjudged", "%s is not a key or shortcut the app knows" % json.dumps(value), want
        if got == "key" and a.get("text") == wanted:
            return "right", "pressed %s" % wanted, want
        return "wrong", "expected %s %s, got %s" % (want, wanted, got), want
    if want == "type":
        if got == "type" and a.get("text", "").strip() == str(value).strip():
            return "right", "as expected", "typed text"
        return "wrong", "expected typing %s" % json.dumps(value), "typed text"
    if want == "scroll":
        direction = str(value).lower()
        if direction not in ("up", "down"):
            return "unjudged", "scroll direction %s is not up or down" % json.dumps(value), "scroll direction"
        if got == "key" and a.get("text") in ("pagedown", "pageup"):
            # The app itself answers "scroll down" with page down.
            verdict = "right" if (a["text"] == "pagedown") == (direction == "down") else "wrong"
            return verdict, "pressed %s" % a["text"], "scroll direction"
        if got != "scroll":
            return "wrong", "expected scroll %s, got %s" % (direction, got), "action kind"
        down = a["pixels"] < 0  # positive up, negative down
        if down == (direction == "down"):
            return "right", "as expected", "scroll direction"
        return "wrong", "scrolled the other way", "scroll direction"
    if want == "open":
        def app(name):
            return re.sub(r"\.app$", "", str(name).strip(), flags=re.I).casefold()
        if got == "open" and app(a.get("text", "")) == app(value):
            return "right", "as expected", "open app"
        return "wrong", "expected open %s, got %s" % (json.dumps(value), got), "open app"
    if want in ("chart", "move"):
        return "unjudged", "%s is not an action a screen-planning reply can take" % want, "unsupported"
    if want in ("click", "point"):
        label = expect.get("control")
        if label is None:
            return "unjudged", "model_expect names no control", "unsupported"
        if want == "click" and got != "click":
            return "wrong", "expected a click on %s, got %s" % (json.dumps(label), got), "action kind"
        if want == "point" and got not in ("point", "highlight"):
            return "wrong", "expected pointing at %s, got %s" % (json.dumps(label), got), "action kind"
        if "control" in a:
            chosen = info.controls[a["control"]]["label"]
            if same_label(chosen, label):
                return "right", "as expected", "control id"
            return "wrong", "clicked %s, expected %s" % (json.dumps(chosen), json.dumps(label)), "control id"
        x, y = a["x"], a["y"]
        if got == "highlight":
            x, y = x + a["width"] / 2, y + a["height"] / 2
        targets = [c for c in info.controls.values() if same_label(c["label"], label)]
        frames = [c["frame"] for c in targets if c["frame"]]
        if frames:
            if any(fx <= x <= fx + fw and fy <= y <= fy + fh for fx, fy, fw, fh in frames):
                return "right", "inside the expected control", "frame"
            return "wrong", "outside %s" % json.dumps(label), "frame"
        verdict, detail = nearest_centre(x, y, label, info.controls, info.aspect)
        return verdict, detail, "nearest centre"
    return "unjudged", "model_expect action %s is not understood" % json.dumps(want), "unsupported"


def expressible(expect, info):
    """Whether the fixture's own instruction offers the expected action: True, False, or None when unknown."""
    want = str(expect.get("action", "")).lower()
    value = expect.get("value")
    if want in ("shortcut", "key") and shortcut_named(str(value)) is None:
        return False  # no key action of the app can press it, whatever the instructions say
    forms, shortcuts = info.offered
    if forms is None:
        return None
    if info.kind == "tools":
        if want == "chart":
            return str(value).lower() in forms
        if want == "done":
            return "answer" in forms
        if want in ("shortcut", "key"):
            return shortcut_named(str(value)) in shortcuts
        if want in MAC_KINDS:
            return want in forms
        return False if want in ACTION_KINDS + ("move",) else None
    if want == "done":
        return "done" in forms
    if want == "point":
        return "point" in forms or "highlight" in forms
    if want in ("click", "type", "open"):
        return want in forms
    if want == "scroll":
        return "scroll" in forms or bool({"pagedown", "pageup"} & shortcuts)
    if want == "key":
        named = shortcut_named(str(value))
        return "key" in forms and named is not None and (named in KEYS or named in shortcuts)
    if want == "shortcut":
        return shortcut_named(str(value)) in shortcuts
    if want in ("chart", "move"):
        return False
    return None


def options_of(expect):
    return [o for o in (expect if isinstance(expect, list) else [expect]) if isinstance(o, dict)]


def describe(options):
    return " or ".join("%s %s" % (o.get("action"), o.get("value", o.get("control", ""))) for o in options).replace("  ", " ")


def expressibility(expect, info, call):
    """"yes" or "no" for the first call of a request with model_expect, "unknown" when the instruction
    does not settle it, and "" when there is nothing to judge."""
    if call != 1 or expect is None or not options_of(expect):
        return ""
    found = [expressible(o, info) for o in options_of(expect)]
    if any(found):
        return "yes"
    return "no" if all(f is False for f in found) else "unknown"


def judge(expect, action, info, call):
    """(verdict, detail, rule, expressible) for a valid action."""
    if call != 1:
        return "unjudged", "model_expect is for the first call only", "later call", ""
    options = options_of(expect) if expect is not None else []
    if not options:
        return "unjudged", "no model_expect", "no expectation", ""
    results = [judge_one(option, action, info) + (expressible(option, info),) for option in options]
    express = expressibility(expect, info, call)
    for verdict, detail, rule, _ in results:
        if verdict == "right":
            return verdict, detail, rule, express
    if express == "no":
        return ("not-expressible", "the fixture's instructions do not offer %s" % describe(options), "not offered", "no")
    for wanted in ("unjudged", "wrong"):
        for verdict, detail, rule, can in results:
            if verdict == wanted and can is not False:
                return verdict, detail, rule, express
    return "unjudged", "model_expect is not understood", "unsupported", express


def compact(a, reading):
    if a is None:
        return ""
    parts = [a["action"]]
    if reading.kind == "tools":
        for key in ("text", "title"):
            if key in a:
                parts.append("%s=%s" % (key, json.dumps(a[key][:60], ensure_ascii=False)))
        if "values" in a:
            parts.append("values=%s" % json.dumps(a["values"])[:60])
        return " ".join(parts)
    if "control" in a:
        parts.append("control=%d" % a["control"])
        if a["control"] in reading.controls:
            parts.append(json.dumps(reading.controls[a["control"]]["label"], ensure_ascii=False))
    for key in ("x", "y", "width", "height"):
        if key in a:
            parts.append("%s=%.3f" % (key, a[key]))
    if "pixels" in a:
        parts.append("pixels=%d" % a["pixels"])
    if "text" in a:
        parts.append(json.dumps(a["text"][:60], ensure_ascii=False))
    if "message" in a and a["action"] in ("done", "point", "highlight"):
        parts.append(json.dumps(a["message"][:60], ensure_ascii=False))
    return " ".join(parts)


COMPACT_TOKEN = re.compile(r'\s*(?:(\w+)=("(?:[^"\\]|\\.)*"|\S+)|("(?:[^"\\]|\\.)*")|(\S+))')


def parse_compact(text, kind):
    """The action a CSV's action column describes, as compact() wrote it. Texts were cut at 60 characters."""
    match = re.match(r"(\w+)", text or "")
    if not match:
        return None
    action, strings = {"action": match.group(1)}, []
    for key, value, quoted, _ in COMPACT_TOKEN.findall(text[match.end():]):
        try:
            if key in ("x", "y", "width", "height"):
                action[key] = float(value)
            elif key in ("pixels", "control"):
                action[key] = int(value)
            elif key in ("text", "title"):
                action[key] = json.loads(value)
            elif quoted:
                strings.append(json.loads(quoted))
        except ValueError:
            return None
    if kind != "tools" and strings:
        if action["action"] in ("type", "key", "open"):
            action["text"] = strings[0]
        elif "control" not in action and action["action"] in ("done", "point", "highlight"):
            action["message"] = strings[0]
    return action


# Fixtures and request lists.

def load_expectations(path):
    """{request id: model_expect} from a request list; an absent file gives {}."""
    path = Path(path)
    if not path.is_file():
        return {}
    with path.open(encoding="utf-8") as handle:
        data = json.load(handle)
    return {entry["id"]: entry.get("model_expect") for entry in data.get("requests", []) if entry.get("id")}


class Fixture:
    def __init__(self, path, data, root):
        self.path = path
        self.folder = path.parent
        self.id = data["id"]
        self.call = int(data["call"])
        self.provider = data.get("provider", "chat")
        self.body = data["body"]
        self.synthetic = bool(data.get("synthetic"))
        try:
            self.set = str(path.parent.relative_to(root)) if path.parent != root else path.parent.name
        except ValueError:
            self.set = path.parent.name
        self.prompt = prompt_of(self.body)
        self.kind = "tools" if self.provider == "tools" or self.prompt.startswith("You operate Mac apps") else "action"
        frames = data.get("control_frames") if isinstance(data.get("control_frames"), dict) else None
        self.controls = parse_controls(self.prompt, frames) if self.kind == "action" else {}
        self.offered = offered(self.prompt, self.kind)
        self.request = spoken_request(self.prompt)
        image = next((name for name in image_names(self.body)), None)
        size = jpeg_size(self.folder / image) if image else None
        self.aspect = size[1] / float(size[0]) if size else None
        # The flags Client.nextOnce gives decode, as far as the recorded instruction shows them.
        blind = BLIND in self.prompt
        allowed = "You may also propose" in self.prompt or blind
        asks = asks_to_act(self.request)
        expects = asks if self.kind == "tools" else allowed and asks
        can_act = allowed and (image is not None or blind)
        reject = not can_act or (expects and history_empty(self.prompt))
        self.reading = Reading(self.kind, self.controls, expects, reject, blind)

    @property
    def name(self):
        return "%s.%d" % (self.id, self.call)


def image_names(node):
    """The file names of the recorded images in a fixture body."""
    if isinstance(node, dict):
        if IMAGE_KEY in node and isinstance(node[IMAGE_KEY], str):
            yield node[IMAGE_KEY]
            return
        for value in node.values():
            yield from image_names(value)
    elif isinstance(node, list):
        for value in node:
            yield from image_names(value)


def discover(paths, default_root):
    """Fixtures under each path, and lines saying what was skipped and why."""
    fixtures, notes, synthetic = [], [], 0
    for root in paths:
        root = Path(root)
        files = [root] if root.is_file() else sorted(root.rglob("*.json"))
        for item in files:
            if not re.match(r"^.+\.\d+\.json$", item.name):
                continue
            try:
                data = json.loads(item.read_text(encoding="utf-8"))
            except (OSError, ValueError) as error:
                notes.append("skipped %s: %s" % (item.name, type(error).__name__))
                continue
            if not isinstance(data, dict) or not isinstance(data.get("body"), dict) or "id" not in data:
                continue
            fixture = Fixture(item, data, root if root.is_dir() else item.parent)
            if fixture.synthetic and root.resolve() == Path(default_root).resolve():
                synthetic += 1
                continue
            if fixture.provider not in ("chat", "tools"):
                notes.append("skipped %s: %s bodies are not chat completions" % (fixture.name, fixture.provider))
                continue
            fixtures.append(fixture)
    if synthetic:
        notes.append("skipped %d synthetic fixtures (name their folder with --fixtures to replay them)" % synthetic)
    fixtures.sort(key=lambda f: (f.set, f.id, f.call))
    return fixtures, notes


def insert_images(node, folder):
    """Puts each recorded image back: a data URL for chat completions, bare base64 where recorded so."""
    if isinstance(node, dict):
        if IMAGE_KEY in node and set(node) <= {IMAGE_KEY, "as", "mime"}:
            name = node[IMAGE_KEY]
            if "/" in name or "\\" in name or name.startswith("."):
                raise ValueError("image name %s is not a plain file name" % json.dumps(name))
            data = base64.b64encode((Path(folder) / name).read_bytes()).decode("ascii")
            if node.get("as", "data_url") == "base64":
                return data
            return "data:%s;base64,%s" % (node.get("mime", "image/jpeg"), data)
        return {key: insert_images(value, folder) for key, value in node.items()}
    if isinstance(node, list):
        return [insert_images(value, folder) for value in node]
    return node


def build_body(fixture, model, effort=None, stream=False):
    body = insert_images(copy.deepcopy(fixture.body), fixture.folder)
    body["model"] = model
    if effort:
        body["reasoning_effort"] = effort
    if stream:
        body["stream"] = True
        body["stream_options"] = {"include_usage": True}
    return body


def summarise_images(node):
    """The body with each image shown by its size instead of its bytes, for --dry-run."""
    if isinstance(node, dict):
        return {key: summarise_images(value) for key, value in node.items()}
    if isinstance(node, list):
        return [summarise_images(value) for value in node]
    if isinstance(node, str) and node.startswith("data:image/") and ";base64," in node:
        head, data = node.split(";base64,", 1)
        return "<%s, %d bytes, sent as a data URL>" % (head[5:], len(base64.b64decode(data)))
    return node


# The key.

class Secret:
    """Keeps the key out of everything that is printed or written."""

    def __init__(self, key):
        self.key = key or ""

    def leaks(self, text):
        key = self.key
        if not key or not text:
            return False
        if key in text:
            return True
        return len(key) >= 16 and (key[:10] in text or key[-6:] in text)

    def scrub(self, text, withhold=True):
        """Text that holds the key, or part of it, is withheld whole; with withhold=False only the key
        and its fragments are cut out (used for tracebacks)."""
        text = "" if text is None else str(text)
        if self.key and self.leaks(text):
            if withhold:
                return "(withheld because it held part of the key)"
            text = text.replace(self.key, "[key removed]")
            if len(self.key) >= 16:
                text = text.replace(self.key[:10], "[key removed]").replace(self.key[-6:], "[key removed]")
        return re.sub(r"\b(sk|pk|rk)-[A-Za-z0-9_\-*.]{6,}", r"\1-[redacted]", text)


ACTIVE = Secret(None)


def read_key(args, env, out):
    """Returns the key, or None with a message saying how to provide it."""
    if args.key_file:
        path = Path(args.key_file).expanduser()
        try:
            key = path.read_text(encoding="utf-8").strip()
            mode = path.stat().st_mode
        except (OSError, UnicodeDecodeError) as error:
            out("Could not read the key file %s: %s." % (path, getattr(error, "strerror", None) or type(error).__name__))
            return None
        if os.name == "posix" and mode & 0o077:
            out("Note: other users can read %s. Run: chmod 600 %s" % (path, path))
        source = "the key file"
    else:
        key = (env.get("OPENAI_API_KEY") or "").strip()
        source = "OPENAI_API_KEY"
    if not key:
        out("No API key. Put the key in a file that only you can read and pass --key-file FILE, or set\n"
            "OPENAI_API_KEY without typing the key on the command line, for example:\n"
            "  read -rs OPENAI_API_KEY && export OPENAI_API_KEY   (paste the key, then press Return)")
        return None
    if not re.fullmatch(r"[\x21-\x7e]+", key):
        out("The key in %s has spaces or characters that cannot be sent in a header. "
            "The file should hold only the key." % source)
        return None
    return key


# HTTP.

class Endpoint:
    """One kept-alive connection to the host of --base-url, as the app's URLSession keeps one."""

    def __init__(self, base_url, key, timeout):
        parts = urllib.parse.urlsplit(base_url.strip())
        self.scheme, self.host = parts.scheme, parts.hostname or ""
        self.port = parts.port or (443 if self.scheme == "https" else 80)
        path = parts.path.rstrip("/")
        self.path = path if path.endswith("/chat/completions") else path + "/chat/completions"
        self.key, self.timeout, self.connection = key, timeout, None
        self.problem = None
        if self.scheme not in ("http", "https") or not self.host:
            self.problem = "The base URL must start with https://."
        elif self.scheme == "http" and self.host not in LOOPBACK:
            self.problem = "Use an HTTPS base URL, or HTTP only on localhost."
        elif parts.username or parts.password or parts.query or parts.fragment:
            self.problem = "Leave user names, query strings and fragments out of the base URL."

    @property
    def label(self):
        default = 443 if self.scheme == "https" else 80
        return self.host if self.port == default else "%s:%d" % (self.host, self.port)

    def proxy(self):
        if self.host in LOOPBACK or self.scheme != "https":
            return None
        url = urllib.request.getproxies().get("https")
        if not url or urllib.request.proxy_bypass(self.host):
            return None
        return urllib.parse.urlsplit(url if "://" in url else "http://" + url)

    def open(self):
        if self.scheme == "http":
            return http.client.HTTPConnection(self.host, self.port, timeout=self.timeout)
        context = ssl.create_default_context()
        proxy = self.proxy()
        if proxy is None:
            return http.client.HTTPSConnection(self.host, self.port, timeout=self.timeout, context=context)
        connection = http.client.HTTPSConnection(proxy.hostname, proxy.port or 8080, timeout=self.timeout, context=context)
        headers = {}
        if proxy.username:
            token = "%s:%s" % (urllib.parse.unquote(proxy.username), urllib.parse.unquote(proxy.password or ""))
            headers["Proxy-Authorization"] = "Basic " + base64.b64encode(token.encode()).decode()
        connection.set_tunnel(self.host, self.port, headers)
        return connection

    def close(self):
        if self.connection is not None:
            self.connection.close()
            self.connection = None

    def post(self, data, stream, watch):
        """Sends one request. watch(text, piece, now) is told about streamed text as it grows."""
        result = {"status": None, "connect": None, "first_token": None, "root": None, "error": None,
                  "retry_after": None, "sent": None}
        try:
            if self.connection is None:
                started = clock()
                self.connection = self.open()
                self.connection.connect()
                result["connect"] = clock() - started
                try:
                    self.connection.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                except (OSError, AttributeError):
                    pass
            headers = {"Content-Type": "application/json",
                       "Accept": "text/event-stream" if stream else "application/json"}
            if self.key:
                headers["Authorization"] = "Bearer " + self.key
            started = result["sent"] = clock()
            self.connection.request("POST", self.path, body=data, headers=headers)
            response = self.connection.getresponse()
            result["status"] = response.status
            result["retry_after"] = response.getheader("retry-after-ms"), response.getheader("retry-after")
            kind = (response.getheader("Content-Type") or "").lower()
            if stream and response.status == 200 and "text/event-stream" in kind:
                result["root"], result["first_token"], result["error"] = read_events(response, started, watch)
            else:
                raw = response.read()
                result["raw"] = raw
            result["total"] = clock() - started
            if response.will_close:
                self.close()
        except socket.timeout:
            self.close()
            result["error"] = "no answer within %g s" % self.timeout
        except (OSError, http.client.HTTPException, ssl.SSLError) as error:
            self.close()
            result["error"] = "connection failed: %s: %s" % (type(error).__name__, error)
        return result


def read_events(response, started, watch):
    """Reads chat completion chunks; returns (equivalent response, seconds to first text, error)."""
    content, refusal, saw_content = [], [], False
    finish, usage, first, error = None, None, None, None
    pending = []

    def handle(payload):
        nonlocal finish, usage, first, error, saw_content
        if payload == "[DONE]":
            return
        try:
            chunk = json.loads(payload)
        except ValueError:
            error = "a streamed event is not JSON"
            return
        if not isinstance(chunk, dict):
            return
        if chunk.get("error") is not None:
            error = "the stream reported an error: %s" % api_error(chunk)
        if isinstance(chunk.get("usage"), dict):
            usage = chunk["usage"]
        for choice in chunk.get("choices") or []:
            if not isinstance(choice, dict) or choice.get("index", 0) != 0:
                continue
            delta = choice.get("delta") or {}
            if isinstance(delta.get("content"), str):
                saw_content = True
                if delta["content"]:
                    if first is None:
                        first = clock() - started
                    content.append(delta["content"])
                    watch("".join(content), delta["content"], clock())
            if isinstance(delta.get("refusal"), str):
                refusal.append(delta["refusal"])
            if choice.get("finish_reason") is not None:
                finish = choice["finish_reason"]

    while True:
        line = response.readline()
        if not line:
            break
        line = line.decode("utf-8", "replace").rstrip("\r\n")
        if not line:
            if pending:
                handle("\n".join(pending))
                pending = []
        elif line.startswith("data:"):
            pending.append(line[6:] if line.startswith("data: ") else line[5:])
    if pending:
        handle("\n".join(pending))
    message = {"role": "assistant", "content": "".join(content) if saw_content else None,
               "refusal": "".join(refusal) if refusal else None}
    root = {"choices": [{"index": 0, "message": message, "finish_reason": finish}], "usage": usage}
    return root, first, error


def api_error(root, secret=None):
    """The type and message of an API error body, nothing else, each withheld if it holds the key."""
    scrub = secret.scrub if secret else (lambda text: text)
    error = root.get("error") if isinstance(root, dict) else None
    if isinstance(error, dict):
        kind = error.get("type") or error.get("code") or "error"
        return "%s: %s" % (scrub(str(kind)[:80]), scrub(str(error.get("message") or "")[:200]))
    if isinstance(error, str):
        return scrub(error[:200])
    return "no error details"


def wait_seconds(headers):
    """Seconds to wait after HTTP 429, from retry-after-ms or Retry-After; 5 s when absent, at most 120 s."""
    millis, value = headers or (None, None)
    seconds = None
    try:
        if millis:
            seconds = float(millis) / 1000
        elif value:
            seconds = float(value)
    except ValueError:
        try:
            seconds = parsedate_to_datetime(value).timestamp() - time.time()
        except (TypeError, ValueError):
            seconds = None
    return min(120.0, max(1.0, seconds if seconds is not None else 5.0))


# One call and its row.

def number(value):
    return "" if value is None else "%.3f" % value


def tokens(usage, *path):
    node = usage
    for key in path:
        node = node.get(key) if isinstance(node, dict) else None
    return node if isinstance(node, int) and not isinstance(node, bool) else None


def run_call(endpoint, fixture, model, expect, args, secret):
    body = build_body(fixture, model, args.effort, args.stream)
    data = json.dumps(body, ensure_ascii=False).encode("utf-8")
    finder = FirstAction(fixture.reading)
    seen = {"at": None}

    def watch(text, piece, now):
        # An object can only become complete when a closing brace arrives.
        if seen["at"] is None and "}" in piece and finder.find(text) is not None:
            seen["at"] = now

    result = endpoint.post(data, args.stream, watch)
    row = dict.fromkeys(COLUMNS, "")
    row.update(id=fixture.id, call=fixture.call, model=model, effort=args.effort or "",
               stream="yes" if args.stream else "no", fixture_set=fixture.set, host=endpoint.label,
               http_status="" if result["status"] is None else result["status"],
               seconds_connect=number(result["connect"]))
    if result["status"] is None:
        row.update(verdict="error", detail=result["error"], rule="http")
        return row, result
    row["seconds_total"] = number(result["total"])
    row["seconds_to_first_token"] = number(result["first_token"])
    root = result["root"]
    if root is None:
        try:
            root = json.loads(result.get("raw") or b"")
        except ValueError:
            root = None
    if not 200 <= result["status"] <= 299:
        row.update(verdict="error", rule="http", detail="HTTP %d %s" % (
            result["status"], api_error(root, secret) if root is not None else "with a body that is not JSON"))
        return row, result
    if result["error"]:
        row.update(verdict="error", detail=result["error"], rule="http")
        return row, result
    usage = root.get("usage") if isinstance(root, dict) else None
    for column, path in (("tokens_in", ("prompt_tokens",)), ("tokens_out", ("completion_tokens",)),
                         ("tokens_reasoning", ("completion_tokens_details", "reasoning_tokens")),
                         ("tokens_cached", ("prompt_tokens_details", "cached_tokens"))):
        found = tokens(usage, *path)
        row[column] = "" if found is None else found
    try:
        row["finish_reason"] = root["choices"][0].get("finish_reason") or ""
    except (KeyError, IndexError, TypeError, AttributeError):
        pass
    row.update(judged(fixture, expect, root))
    if row["verdict"] != "invalid":
        if args.stream:
            row["seconds_to_first_action"] = number(seen["at"] - result["sent"] if seen["at"] is not None else None)
        else:
            row["seconds_to_first_action"] = row["seconds_total"]
    return row, result


def judged(fixture, expect, root=None, text=None):
    """The reading and judging columns for a reply, from the response (root) or from its text alone."""
    reading = fixture.reading
    columns = {"reply_text": "", "strict_valid": "no", "lenient_valid": "no"}
    try:
        if text is None:
            if root is None:
                raise Rejected("response is not JSON")
            text = app_text(root)
        columns["reply_text"] = text[:REPLY_LIMIT]
        action = read_text(reading, text)
    except Rejected as problem:
        found = lenient(reading, text) if text is not None else None
        detail = str(problem)
        if text is not None:
            detail += ": " + json.dumps(text[:80], ensure_ascii=False)
        if found is not None:
            detail += "; a lenient reading finds: " + compact(found, reading)
        columns.update(verdict="invalid", detail=detail, rule="reading", action="",
                       lenient_valid="yes" if found is not None else "no",
                       expressible=expressibility(expect, fixture, fixture.call))
        return columns
    verdict, detail, rule, express = judge(expect, action, fixture, fixture.call)
    columns.update(verdict=verdict, detail=detail, rule=rule, expressible=express,
                   action=compact(action, reading), lenient_valid="yes",
                   strict_valid="yes" if strictly_valid(reading, text) else "no")
    return columns


# Results.

VERDICTS = ("right", "wrong", "invalid", "unjudged", "not-expressible", "error")


def slot(row):
    return (row["id"], str(row["call"]), row["model"], row.get("effort") or "", row.get("stream") or "", str(row["repeat"]))


def read_header(path):
    with Path(path).open(newline="", encoding="utf-8") as handle:
        return next(csv.reader(handle), [])


def read_rows(path):
    with Path(path).open(newline="", encoding="utf-8") as handle:
        reader = csv.DictReader(handle)
        if reader.fieldnames is None or reader.fieldnames[:len(HEADER)] != HEADER:
            raise ValueError("%s does not have the replay header" % path)
        return [{key: value or "" for key, value in row.items() if key is not None} for row in reader]


def final_rows(rows):
    """The last attempt of each call: a 429 followed by an answer counts once, as the answer."""
    final = {}
    for row in rows:
        key = slot(row)
        if key not in final or int(row.get("attempt") or 1) >= int(final[key].get("attempt") or 1):
            final[key] = row
    return list(final.values())


def groups(rows):
    keys = []
    for row in rows:
        key = (row["model"], row.get("effort") or "", row.get("stream") or "")
        if key not in keys:
            keys.append(key)
    return keys


def share(count, total):
    return "%d (%d%%)" % (count, round(100.0 * count / total)) if total else "0"


def seconds(rows, column):
    return [float(r[column]) for r in rows if r.get(column)]


def summary(rows, keys=None):
    """Per model, effort and stream setting: outcomes at the first try, times and tokens. Lines to print."""
    lines = []
    for model, effort, stream in keys if keys is not None else groups(rows):
        own = [r for r in rows if r["model"] == model and (r.get("effort") or "") == (effort or "")
               and (r.get("stream") or "") == stream]
        finals = final_rows(own)
        lines.append("")
        lines.append("%s  (effort %s, stream %s, host %s)" % (
            model, effort or "not set", stream or "-", ", ".join(sorted({r.get("host") or "-" for r in own})) or "-"))
        if not finals:
            lines.append("  no calls")
            continue
        total = len(finals)
        requests = len({(r["id"], r["call"]) for r in finals})
        lines.append("  requests %d, calls %d (each call counted once, no retries hidden)" % (requests, total))
        counts = [(v, sum(1 for r in finals if r["verdict"] == v)) for v in VERDICTS]
        lines.append("  first try: " + ", ".join("%s %s" % (v.replace("-", " "), share(n, total)) for v, n in counts))
        judgeable = [r for r in finals if r["verdict"] in ("right", "wrong", "invalid")
                     and r.get("expressible") in ("yes", "unknown")]
        if judgeable:
            lines.append("  judgeable (an expected first action the fixture offers): %d calls: %s" % (
                len(judgeable), ", ".join("%s %s" % (v, share(sum(1 for r in judgeable if r["verdict"] == v), len(judgeable)))
                                          for v in ("right", "wrong", "invalid"))))
        unoffered = sum(1 for r in finals if r["verdict"] == "right" and r.get("expressible") == "no")
        if unoffered:
            lines.append("  right although the fixture does not offer the expected action: %d (left out of judgeable)" % unoffered)
        decided = [r for r in finals if r["verdict"] in ("right", "wrong")]
        if decided:
            rules = []
            for rule in sorted({r.get("rule") or "recorded" for r in decided}):
                mine = [r for r in decided if (r.get("rule") or "recorded") == rule]
                rules.append("%s %d/%d" % (rule, sum(1 for r in mine if r["verdict"] == "right"), len(mine)))
            lines.append("  right/judged by rule: " + ", ".join(rules)
                         + "  (nearest centre is geometric; the others compare ids, keys or text)")
        hidden = [r for r in finals if r["verdict"] == "not-expressible"]
        if hidden:
            kinds = {}
            for r in hidden:
                match = re.search(r"do not offer (\w+)", r.get("detail") or "")
                kind = match.group(1) if match else "other"
                kinds[kind] = kinds.get(kind, 0) + 1
            lines.append("  not expressible: %d calls, whose instructions do not offer the expected action (%s)" % (
                len(hidden), ", ".join("%s %d" % item for item in sorted(kinds.items()))))
        invalid = [r for r in finals if r["verdict"] == "invalid"]
        if invalid:
            lines.append("  invalid replies a lenient reader would accept: %d of %d" % (
                sum(1 for r in invalid if r.get("lenient_valid") == "yes"), len(invalid)))
        answered = [r for r in finals if r["verdict"] != "error" and r.get("seconds_total")]
        totals = seconds(answered, "seconds_total")
        for column in ("seconds_total", "seconds_to_first_action"):
            values = seconds(answered, column)
            if values:
                lines.append("  %s: median %.3f, worst %.3f (%d calls)" % (column, statistics.median(values), max(values), len(values)))
            else:
                lines.append("  %s: none" % column)
        streamed = [r for r in answered if r.get("seconds_to_first_token") and r.get("seconds_to_first_action")]
        if streamed:
            lines.append("  streamed, same %d calls: first token median %.3f, first action median %.3f, whole reply median %.3f"
                         % (len(streamed), statistics.median(seconds(streamed, "seconds_to_first_token")),
                            statistics.median(seconds(streamed, "seconds_to_first_action")),
                            statistics.median(seconds(streamed, "seconds_total"))))
        first = [float(r["seconds_total"]) for r in answered if r.get("repeat") == "1"]
        if first and len({r.get("repeat") for r in finals}) > 1:
            lines.append("  seconds_total, repeat 1 only: median %.3f (later repeats can hit the provider's prompt cache)"
                         % statistics.median(first))
        if totals:
            middle = statistics.median(totals)
            slow = sum(1 for t in totals if t > 2 * middle)
            lines.append("  slower than twice the median (%.3f s): %s" % (2 * middle, share(slow, len(totals))))
            lines.append("  slowest five:")
            for r in sorted(answered, key=lambda r: -float(r["seconds_total"]))[:5]:
                lines.append("    %s.%s r%s  %ss  tokens in %s out %s reasoning %s  %s" % (
                    r["id"], r["call"], r.get("repeat") or "?", r["seconds_total"], r.get("tokens_in") or "-",
                    r.get("tokens_out") or "-", r.get("tokens_reasoning") or "-",
                    "invalid" if r["verdict"] == "invalid" else "valid"))
        for column, label in (("tokens_in", "tokens in"), ("tokens_out", "tokens out"),
                              ("tokens_reasoning", "reasoning tokens"), ("tokens_cached", "cached prompt tokens")):
            values = [int(r[column]) for r in answered if (r.get(column) or "").isdigit()]
            if values:
                lines.append("  %s: median %g" % (label, statistics.median(values)))
        errors = {}
        for row in own:
            if row["verdict"] == "error":
                status = row.get("http_status") or "no response"
                errors[status] = errors.get(status, 0) + 1
        lines.append("  HTTP errors: " + (", ".join("%s x%d" % item for item in sorted(errors.items())) or "none")
                     + "  (429s are waited out and the call is made again, each as its own row)")
    return lines


def fixture_index(paths):
    """Every fixture under the paths, synthetic ones included, by (set, id, call) and by (id, call)."""
    by_set, by_name = {}, {}
    for root in paths:
        root = Path(root)
        if not root.exists():
            continue
        files = [root] if root.is_file() else sorted(root.rglob("*.json"))
        for item in files:
            if not re.match(r"^.+\.\d+\.json$", item.name):
                continue
            try:
                data = json.loads(item.read_text(encoding="utf-8"))
            except (OSError, ValueError):
                continue
            if not isinstance(data, dict) or not isinstance(data.get("body"), dict) or "id" not in data:
                continue
            fixture = Fixture(item, data, root if root.is_dir() else item.parent)
            by_set[(fixture.set, fixture.id, fixture.call)] = fixture
            by_name.setdefault((fixture.id, fixture.call), fixture)
    return by_set, by_name


def rejudge(row, fixture, expect):
    """The row under the current rules, from what the CSV recorded, and how it was redone:
    "reply text" (read again in full), "action" (judged again from the action column), or "kept"."""
    new = dict(row)
    call = int(row.get("call") or 0)
    if row["verdict"] == "error" or fixture is None:
        new["rule"] = row.get("rule") or ("http" if row["verdict"] == "error" else "recorded")
        if not row.get("expressible"):
            new["expressible"] = "unknown" if call == 1 and expect is not None and options_of(expect) else ""
        return new, "kept"
    if row.get("reply_text"):
        new.update(judged(fixture, expect, text=row["reply_text"]))
        if new["verdict"] == "invalid":
            new["seconds_to_first_action"] = ""
        elif row["verdict"] == "invalid":
            new["seconds_to_first_action"] = row["seconds_total"] if row.get("stream") != "yes" else ""
        return new, "reply text"
    if row["verdict"] == "invalid":
        new.update(rule="reading", expressible=expressibility(expect, fixture, call))
        return new, "kept"
    action = parse_compact(row.get("action"), fixture.kind)
    if action is None or ("control" in action and action["control"] not in fixture.controls):
        new["rule"] = row.get("rule") or "recorded"
        return new, "kept"
    verdict, detail, rule, express = judge(expect, action, fixture, call)
    new.update(verdict=verdict, detail=detail, rule=rule, expressible=express)
    return new, "action"


def summarize(args, out, err):
    """--summarize: judge recorded rows again with the current rules and print the summary. Calls nothing."""
    rows = []
    for name in args.summarize:
        try:
            found = read_rows(name)
        except (OSError, ValueError) as error:
            err("Could not read %s: %s" % (name, error))
            return 2
        rows.extend(found)
    by_set, by_name = fixture_index(args.fixtures or [DEFAULT_FIXTURES])
    main_list = load_expectations(args.requests)
    local_lists = {}
    done, how, changes = [], {}, {}
    for row in rows:
        key = (row.get("fixture_set") or "", row["id"], int(row.get("call") or 0))
        fixture = by_set.get(key) or by_name.get(key[1:])
        table = main_list
        if fixture is not None:
            if fixture.folder not in local_lists:
                local_lists[fixture.folder] = load_expectations(fixture.folder / "requests.json")
            if row["id"] in local_lists[fixture.folder]:
                table = local_lists[fixture.folder]
        expect = table.get(row["id"])
        new, way = rejudge(row, fixture, expect)
        how[way] = how.get(way, 0) + 1
        if new["verdict"] != row["verdict"]:
            change = "%s -> %s" % (row["verdict"], new["verdict"])
            changes[change] = changes.get(change, 0) + 1
        done.append(new)
    out("Judged %d rows from %d file%s again with the current rules; no endpoint was called." % (
        len(rows), len(args.summarize), "" if len(args.summarize) == 1 else "s"))
    out("  read again from the recorded reply text: %d; judged again from the action column (texts cut at 60 "
        "characters): %d; kept as recorded (errors, invalid replies without reply text, no fixture found): %d"
        % (how.get("reply text", 0), how.get("action", 0), how.get("kept", 0)))
    missing = sum(1 for r in rows if (r.get("fixture_set") or "", r["id"], int(r.get("call") or 0)) not in by_set
                  and (r["id"], int(r.get("call") or 0)) not in by_name)
    if missing:
        out("  no fixture found for %d rows; name the fixture folder with --fixtures" % missing)
    out("  changed verdicts: " + (", ".join("%s %d" % item for item in sorted(changes.items())) or "none"))
    for line in summary(done):
        out(line)
    return 0


def main(argv=None, env=None, stdout=None, stderr=None):
    env = os.environ if env is None else env
    stdout = stdout or sys.stdout
    stderr = stderr or sys.stderr
    secret = ACTIVE
    secret.key = ""

    def out(line=""):
        print(secret.scrub(line), file=stdout, flush=True)

    def err(line):
        print(secret.scrub(line), file=stderr, flush=True)

    parser = argparse.ArgumentParser(description="Replay recorded planning requests against an OpenAI-compatible endpoint.")
    parser.add_argument("--fixtures", action="append", metavar="PATH",
                        help="fixture folder or file (default: fixtures/ next to this script; repeatable)")
    parser.add_argument("--requests", default=str(DEFAULT_REQUESTS), metavar="FILE",
                        help="request list with model_expect (default: requests.json next to this script)")
    parser.add_argument("--models", help="comma-separated model ids (needed unless --summarize)")
    parser.add_argument("--base-url", default="https://api.openai.com/v1")
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--effort", help='adds "reasoning_effort": EFFORT to each body')
    parser.add_argument("--stream", action="store_true", help="stream the replies and time the first valid action")
    parser.add_argument("--only", help="comma-separated request ids or id.call names")
    parser.add_argument("--out", default="results.csv", help="CSV to write (default: results.csv)")
    parser.add_argument("--resume", action="store_true", help="continue an existing CSV, skipping calls it has")
    parser.add_argument("--timeout", type=float, default=60.0, help="seconds without data before giving up (default 60)")
    parser.add_argument("--max-requests", type=int, default=100, help="refuse to make more calls than this (default 100)")
    parser.add_argument("--key-file", help="file holding only the key (otherwise OPENAI_API_KEY is used)")
    parser.add_argument("--dry-run", action="store_true", help="print what would be sent and send nothing")
    parser.add_argument("--summarize", nargs="+", metavar="CSV",
                        help="judge the rows of existing CSVs again with the current rules and print the summary; "
                             "calls nothing (name the fixture folders with --fixtures)")
    try:
        args = parser.parse_args(argv)
    except SystemExit as exit:
        return exit.code
    if args.summarize:
        return summarize(args, out, err)
    models = [m.strip() for m in (args.models or "").split(",") if m.strip()]
    if not models or args.repeats < 1:
        err("Name at least one model with --models, and use --repeats 1 or more.")
        return 2

    endpoint = Endpoint(args.base_url, None, args.timeout)
    if endpoint.problem:
        err(endpoint.problem)
        return 2
    default_root = DEFAULT_FIXTURES
    fixtures, notes = discover(args.fixtures or [default_root], default_root)
    if args.only:
        wanted = {w.strip() for w in args.only.split(",") if w.strip()}
        fixtures = [f for f in fixtures if f.id in wanted or f.name in wanted]
    for note in notes:
        err(note)
    if not fixtures:
        err("No fixtures to replay.")
        return 2
    main_list = load_expectations(args.requests)
    local_lists = {}

    def expectation(fixture):
        if fixture.folder not in local_lists:
            local_lists[fixture.folder] = load_expectations(fixture.folder / "requests.json")
        lists = (local_lists[fixture.folder], main_list)
        for table in lists:
            if fixture.id in table:
                return table[fixture.id]
        return None

    stream = "yes" if args.stream else "no"
    slots = [(repeat, fixture, model) for repeat in range(1, args.repeats + 1) for fixture in fixtures for model in models]

    if args.dry_run:
        key_note = "<from %s, not shown>" % ("--key-file" if args.key_file else "OPENAI_API_KEY") \
            if (args.key_file or env.get("OPENAI_API_KEY")) else "<no key set>"
        out("Dry run: would make %d calls to %s (POST %s), one at a time. Nothing is sent." % (len(slots), endpoint.label, endpoint.path))
        out("Headers: Content-Type: application/json; Authorization: Bearer %s" % key_note)
        for fixture in fixtures:
            body = summarise_images(build_body(fixture, "<model>", args.effort, args.stream))
            out("")
            out("%s (%s) x models %s x %d repeats; model_expect %s" % (
                fixture.name, fixture.set, ", ".join(models), args.repeats, json.dumps(expectation(fixture))))
            out(json.dumps(body, indent=2, ensure_ascii=False))
        return 0

    key = read_key(args, env, err)
    if key is None:
        return 2
    secret.key = key
    endpoint.key = key

    path = Path(args.out)
    previous = []
    fieldnames = COLUMNS
    fresh = not path.exists() or not path.stat().st_size
    if not fresh:
        if not args.resume:
            err("%s already exists. Pass --resume to continue it, or choose another --out." % path)
            return 2
        try:
            previous = read_rows(path)
            fieldnames = read_header(path)
        except (OSError, ValueError) as error:
            err(str(error))
            return 2
    done = {slot(r) for r in previous if r["http_status"] != "429"}
    attempts = {}
    for row in previous:
        attempts[slot(row)] = max(attempts.get(slot(row), 0), int(row["attempt"] or 1))
    todo = [(r, f, m) for r, f, m in slots if (f.id, str(f.call), m, args.effort or "", stream, str(r)) not in done]
    if len(todo) > args.max_requests:
        err("That is %d calls, more than --max-requests %d. Raise the cap or narrow the run with --only." % (len(todo), args.max_requests))
        return 3
    out("Will make %d calls to %s, one at a time (%d fixtures x %d models x %d repeats%s). Safety cap: %d."
        % (len(todo), endpoint.label, len(fixtures), len(models), args.repeats,
           ", %d already in %s" % (len(slots) - len(todo), path) if len(todo) != len(slots) else "", args.max_requests))
    if endpoint.host in LOOPBACK:
        out("This is a local endpoint. If it is model_stub.py, replies are canned and times are simulated.")

    handle = path.open("a", newline="", encoding="utf-8")
    writer = csv.DictWriter(handle, fieldnames=fieldnames, lineterminator="\n", extrasaction="ignore")
    if fresh:
        writer.writeheader()
        handle.flush()
    made, code = 0, 0
    try:
        for index, (repeat, fixture, model) in enumerate(todo, 1):
            waits = 0
            while True:
                if made >= args.max_requests:
                    err("Stopped at the safety cap of %d calls." % args.max_requests)
                    code = 3
                    break
                key_slot = (fixture.id, str(fixture.call), model, args.effort or "", stream, str(repeat))
                attempt = attempts.get(key_slot, 0) + 1
                attempts[key_slot] = attempt
                try:
                    row, result = run_call(endpoint, fixture, model, expectation(fixture), args, secret)
                except (OSError, ValueError) as error:
                    row = dict.fromkeys(COLUMNS, "")
                    row.update(id=fixture.id, call=fixture.call, model=model, effort=args.effort or "", stream=stream,
                               fixture_set=fixture.set, host=endpoint.label, verdict="error",
                               detail="could not build the request: %s" % error)
                    result = {"status": None}
                made += 1
                row["repeat"] = repeat
                row["attempt"] = attempt
                row = {column: secret.scrub(value) if isinstance(value, str) else value for column, value in row.items()}
                writer.writerow(row)
                handle.flush()
                err("[%d/%d] %s %s r%d: %s %ss %s %s" % (
                    index, len(todo), model, fixture.name, repeat, row["http_status"] or "-", row["seconds_total"] or "-",
                    row["verdict"], row["action"] or row["detail"][:80]))
                if result.get("status") == 429 and waits < MAX_429_WAITS:
                    waits += 1
                    pause = wait_seconds(result.get("retry_after"))
                    err("  rate limited (HTTP 429); waiting %.1f s, then calling again (counted as a new row)" % pause)
                    sleep(pause)
                    continue
                break
            if code:
                break
    except KeyboardInterrupt:
        err("Interrupted after %d calls. The rows so far are in %s; run again with --resume to continue." % (made, path))
        code = 130
    finally:
        handle.close()
        endpoint.close()
    try:
        rows = read_rows(path)
    except (OSError, ValueError):
        rows = []
    out("")
    out("Summary from %s%s" % (path, " (local endpoint: if it is the stub, times are simulated)" if endpoint.host in LOOPBACK else ""))
    for line in summary(rows, [(model, args.effort or "", stream) for model in models]):
        out(line)
    return code


def guarded(argv=None, env=None, stdout=None, stderr=None):
    """main(), with any unexpected error printed without the key."""
    env = os.environ if env is None else env
    try:
        return main(argv, env, stdout, stderr)
    except BrokenPipeError:
        # The output went to a pager or head that stopped reading; rows already written are kept.
        try:
            sys.stdout = open(os.devnull, "w")
        except OSError:
            pass
        return 1
    except Exception:
        text = traceback.format_exc()
        for key in (ACTIVE.key, (env.get("OPENAI_API_KEY") or "").strip()):
            if key:
                text = Secret(key).scrub(text, withhold=False)
        print("Unexpected error:\n" + text, file=stderr or sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(guarded())
