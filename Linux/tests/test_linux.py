"""Run with the extracted package on PYTHONPATH and a private display."""
import base64
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import types
import unittest
from unittest.mock import patch

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("GdkPixbuf", "2.0")
from gi.repository import GdkPixbuf, GLib, Gtk

import overlays
import portal
import shell
import ui


GTK_APP = []


def gtk_app():
    """The one Gtk.Application a process can register without an ID, shared by every bar test."""
    if not GTK_APP:
        app = Gtk.Application()
        app.register(None)
        GTK_APP.append(app)
    return GTK_APP[0]


def pump_until(predicate, timeout=10.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        while Gtk.events_pending():
            Gtk.main_iteration_do(False)
        if predicate():
            return True
        time.sleep(0.02)
    return predicate()


class SessionHarness:
    """Drives airglide-core directly through shell.CoreBridge inside a GLib/GTK pump."""

    def __init__(self):
        self.events = []
        self.state = None
        self.rules = None
        self.settings = None
        self.permissions = None
        self.views = []
        self.ready = False
        self.bridge = shell.CoreBridge(on_event=self._on_event, on_ask=self._on_ask)
        self.bridge.start()
        assert pump_until(lambda: self.ready, 10.0), "airglide-core did not emit ready"
        self.bridge.send("start", {"skipWelcome": True, "displays": shell.read_displays()})
        assert pump_until(lambda: self.state is not None and self.state.get("visible"), 8.0), "initial state missing"

    def _on_event(self, name, data):
        self.events.append((name, data))
        if name == "ready":
            self.ready = True
        elif name == "state":
            self.state = data
        elif name == "rules":
            self.rules = data
        elif name == "settings":
            self.settings = data
        elif name == "permissions":
            self.permissions = data
        elif name == "view":
            self.views.append(data)

    def _on_ask(self, name, data):
        if name == "open":
            return "Text Editor"
        if name in ("conceal", "yield", "reveal", "settings"):
            return True
        return None

    def primary(self):
        return (self.state or {}).get("assistants", [{}])[0]

    def submit_and_wait(self, text, predicate=None, timeout=10.0):
        prev_reply = self.primary().get("reply")
        self.bridge.send("submit", {"text": text, "spoken": False})

        def done():
            p = self.primary()
            if predicate:
                return predicate(self.state, p)
            if p.get("busy"):
                return False
            if p.get("review"):
                return True
            if p.get("hasError"):
                return True
            return p.get("reply") != prev_reply and p.get("reply") is not None

        assert pump_until(done, timeout), f"Timed out waiting for '{text}'; state={self.primary()}"
        return self.primary()

    def stop(self):
        self.bridge.stop()


class LinuxTests(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.old_output = os.environ.get("AIRGLIDE_OUTPUT")
        os.environ["AIRGLIDE_OUTPUT"] = self.dir.name
        self.addCleanup(self._restore_env)

    def _restore_env(self):
        if self.old_output is None:
            os.environ.pop("AIRGLIDE_OUTPUT", None)
        else:
            os.environ["AIRGLIDE_OUTPUT"] = self.old_output

    def test_offline_session_and_artifacts(self):
        harness = SessionHarness()
        self.addCleanup(harness.stop)

        p = harness.submit_and_wait("Can you hear me?")
        self.assertEqual(p["reply"]["text"], "I can read your message")

        p = harness.submit_and_wait("calculate 9*8+1")
        self.assertIn("9*8+1 = 73", p["reply"]["text"])

        p = harness.submit_and_wait("make it red")
        self.assertEqual(p["reply"]["color"], "#FF334F")

        p = harness.submit_and_wait("write a note saying Hello Linux")
        notes = list(Path(self.dir.name).rglob("*.txt"))
        self.assertTrue(any("Hello Linux" in f.read_text(encoding="utf-8") for f in notes))

        harness.submit_and_wait("bar chart titled Visits with May 10, June 14")
        harness.submit_and_wait("make it a pie chart")
        pngs = list(Path(self.dir.name).rglob("*.png"))
        self.assertGreaterEqual(len(pngs), 2)
        for png in pngs:
            img = GdkPixbuf.Pixbuf.new_from_file(str(png))
            self.assertGreater(img.get_width(), 900)

        harness.submit_and_wait("start live diagram")
        harness.submit_and_wait("add to diagram research")
        harness.submit_and_wait("export diagram as png")

        harness.submit_and_wait("draw a clock")
        saved = harness.submit_and_wait("save clock as Noon")
        self.assertIn("Noon.svg", saved["reply"]["text"])
        svgs = list(Path(self.dir.name).rglob("*.svg")) + list((Path.home() / "Airglide").rglob("*.svg"))
        self.assertTrue(any("second-hand" in f.read_text(encoding="utf-8") for f in svgs))

    def test_parallel_workers_rules_and_review(self):
        harness = SessionHarness()
        self.addCleanup(harness.stop)

        harness.bridge.send("submit", {"text": "/demo", "spoken": False})
        harness.bridge.send("submit", {"text": "Meanwhile, can you hear me?", "spoken": False})
        self.assertTrue(
            pump_until(lambda: len((harness.state or {}).get("assistants") or []) >= 2, 8.0),
            "Expected a second parallel assistant",
        )
        harness.bridge.send("stop-all")
        self.assertTrue(
            pump_until(lambda: len((harness.state or {}).get("assistants") or []) == 1, 6.0),
            "Expected stop-all to collapse back to one assistant",
        )

        # Rules window round-trip
        harness.bridge.send("open-rules")
        self.assertTrue(pump_until(lambda: harness.rules is not None, 5.0))
        harness.bridge.send("rule-save", {
            "triggerKind": "instruction",
            "scope": "session",
            "task": "Keep replies concise",
        })
        self.assertTrue(
            pump_until(lambda: any("Keep replies concise" in r["task"] for r in (harness.rules or {}).get("rules", [])), 5.0)
        )
        rid = next(r["id"] for r in harness.rules["rules"] if "Keep replies concise" in r["task"])
        harness.bridge.send("rule-delete", {"id": rid})
        self.assertTrue(
            pump_until(lambda: not any(r["id"] == rid for r in (harness.rules or {}).get("rules", [])), 5.0)
        )
        harness.bridge.send("rules-close")

        # Review gate (task history always asks first)
        harness.submit_and_wait("Can you hear me?")
        harness.bridge.send("submit", {"text": "Show my task history", "spoken": False})
        self.assertTrue(
            pump_until(lambda: any(a.get("review") for a in (harness.state or {}).get("assistants", [])), 6.0)
        )
        harness.bridge.send("review-approve")
        self.assertTrue(
            pump_until(lambda: not any(a.get("review") for a in (harness.state or {}).get("assistants", [])), 6.0)
        )

        # Permissions window
        harness.bridge.send("open-permissions")
        self.assertTrue(pump_until(lambda: harness.permissions is not None and len(harness.permissions.get("rows", [])) == 5, 5.0))
        harness.bridge.send("permissions-finish", {"started": True})

    def test_settings_discovery_and_model_call(self):
        seen = []

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                seen.append(("GET", self.path, self.headers.get("Authorization")))
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(json.dumps({"data": [{"id": "gpt-4.1", "capabilities": {"vision": True}}]}).encode())

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                seen.append(("POST", self.path, self.headers.get("Authorization"), body))
                reply = json.dumps({"action": "done", "message": "Sky is blue."})
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(json.dumps({"choices": [{"finish_reason": "stop", "message": {"content": reply}}]}).encode())

            def log_message(self, *_):
                pass

        server = HTTPServer(("127.0.0.1", 0), Handler)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        threading.Thread(target=server.serve_forever, daemon=True).start()

        harness = SessionHarness()
        self.addCleanup(harness.stop)

        harness.bridge.send("open-settings")
        self.assertTrue(pump_until(lambda: harness.settings is not None, 5.0))
        harness.bridge.send("settings-new")
        harness.bridge.send("settings-provider", {"kind": "OpenAI compatible"})
        harness.bridge.send("settings-edit", {
            "endpoint": f"http://127.0.0.1:{server.server_port}/v1/chat/completions",
            "key": "test-loopback-key",
            "model": "gpt-4.1",
        })
        harness.bridge.send("settings-discover")
        self.assertTrue(
            pump_until(lambda: (harness.settings or {}).get("discovery", {}).get("kind") == "loaded", 8.0),
            f"Discovery did not load: {harness.settings}",
        )
        harness.bridge.send("settings-save")
        self.assertTrue(pump_until(lambda: harness.settings is None, 5.0))

        p = harness.submit_and_wait("Why is the sky blue?")
        self.assertEqual(p["reply"]["text"], "Sky is blue.")
        self.assertTrue(any(item[2] == "Bearer test-loopback-key" for item in seen))

    def test_finds_voice_files_where_setup_puts_them(self):
        script = (shell.BASE / "setup-voice.sh").read_text(encoding="utf-8")
        line = next(line for line in script.splitlines() if line.startswith("dest="))
        folder = Path(subprocess.check_output(["sh", "-c", line + '; printf %s "$dest"'], text=True))
        folder.mkdir(parents=True)
        self.addCleanup(shutil.rmtree, folder)
        (folder / "ggml-tiny-q5_1.bin").write_bytes(b"model")
        (folder / "whisper-cli").write_text("#!/bin/sh\n", encoding="utf-8")
        (folder / "whisper-cli").chmod(0o700)

        harness = SessionHarness()
        self.addCleanup(harness.stop)
        harness.bridge.send("open-permissions")
        self.assertTrue(pump_until(lambda: harness.permissions is not None, 10.0))
        row = next(r for r in harness.permissions["rows"] if r["label"] == "Speech files")
        self.assertTrue(row["granted"], row)

    def test_agent_helper_capture_and_reach(self):
        if os.environ.get("XDG_SESSION_TYPE") == "wayland":
            self.skipTest("Wayland capture requires interactive portal")
        proc = subprocess.Popen(
            [sys.executable, "-I", str(shell.BASE / "agent.py")],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            encoding="utf-8",
        )
        def cleanup_agent():
            proc.terminate()
            proc.wait(timeout=3)
            proc.stdin.close()
            proc.stdout.close()

        self.addCleanup(cleanup_agent)

        def call(op, args=None):
            proc.stdin.write(json.dumps({"op": op, "args": args or {}}) + "\n")
            proc.stdin.flush()
            packet = json.loads(proc.stdout.readline())
            self.assertNotIn("error", packet)
            return packet["result"]

        reach = call("reach")
        self.assertTrue(reach["screen"])
        shot = call("capture", {"x": 0, "y": 0, "width": 320, "height": 200, "png": False})
        jpeg = base64.b64decode(shot["jpeg"])
        sample = base64.b64decode(shot["sample"])
        self.assertTrue(jpeg.startswith(b"\xff\xd8"))
        self.assertEqual(len(sample), 128 * 80)

        png_shot = call("capture", {"x": 10, "y": 10, "width": 120, "height": 80, "png": True})
        self.assertEqual(png_shot["width"], 120)
        self.assertEqual(png_shot["height"], 80)
        self.assertTrue(base64.b64decode(png_shot["png"]).startswith(b"\x89PNG"))

    def test_wayland_portal_events(self):
        remote = portal.Remote.__new__(portal.Remote)
        remote.bus, remote.path = None, "/test"
        remote.node, remote.size, remote.devices = 42, (800, 600), 3
        with patch.object(portal, "bus_call") as send:
            remote.pointer_event("down", 400, 300, 800, 600, button=1)
            remote.pointer_event("up", 400, 300, 800, 600, button=1)
            self.assertEqual(send.call_args_list[0].args[3].unpack(), ("/test", {}, 42, 400.0, 300.0))
            self.assertEqual(send.call_args_list[1].args[3].unpack()[-2:], (0x110, 1))
            self.assertEqual(send.call_args_list[3].args[3].unpack()[-2:], (0x110, 0))
            remote.key_event(116, 1, True)
            remote.key_event(116, 1, False)
            self.assertEqual(send.call_args_list[4].args[3].unpack()[-2:], (0xFFE3, 1))
            self.assertEqual(send.call_args_list[5].args[3].unpack()[-2:], (116, 1))
            remote.devices = 0
            with self.assertRaises(RuntimeError):
                remote.pointer_event("down", 0, 0, 800, 600)

    def test_pointer_never_covers_a_desktop_without_a_compositor(self):
        overlay = overlays.GuidanceOverlay()
        self.addCleanup(overlay.destroy)
        if overlay.get_screen().is_composited():
            self.skipTest("This display has a compositor")
        overlay.set_flights([{"x": 0.5, "y": 0.5, "callout": "Save"}])
        self.assertFalse(overlay.get_visible())

    def test_start_in_the_welcome_window_opens_the_bar(self):
        home = tempfile.TemporaryDirectory()
        self.addCleanup(home.cleanup)
        with patch.dict(os.environ, {"AIRGLIDE_HOME": home.name}):
            desktop_app = ui.DesktopApp(gtk_app())
        self.addCleanup(desktop_app.quit)
        self.assertTrue(pump_until(lambda: desktop_app.permissions_win is not None, 8.0))
        start = next(b for b in desktop_app.permissions_win.footer.get_children()
                     if isinstance(b, Gtk.Button) and b.get_label() == "Start")
        start.clicked()
        # The bar comes up ready to type in, not as an empty window.
        self.assertTrue(pump_until(
            lambda: any(b.get_mapped() and b.mark.get_mapped() and b.entry.get_mapped() for b in desktop_app.bars.values()),
            8.0))

    def _primary_bar(self, wayland=False):
        desktop_app = ui.DesktopApp(gtk_app(), skip_welcome=True)
        # The bars come with the first state, so they are made the way a Wayland session makes them.
        desktop_app.wayland = desktop_app.wayland or wayland
        self.addCleanup(desktop_app.quit)
        self.assertTrue(pump_until(lambda: any(b.mark.get_mapped() for b in desktop_app.bars.values()), 8.0))
        pump_until(lambda: False, 0.5)
        return next(iter(desktop_app.bars.values()))

    def test_clicking_the_mark_opens_the_composer(self):
        if not shutil.which("xdotool"):
            self.skipTest("xdotool is not installed")
        bar = self._primary_bar()
        self.assertFalse(bar.expanded)
        mark = bar.mark.get_allocation()
        x, y = bar.mark.translate_coordinates(bar, mark.width // 2, mark.height // 2)
        ox, oy = bar.get_window().get_origin()[-2:]
        # A real pointer, as a person would use it: it rests on the mark, which shows its close button, then clicks.
        subprocess.run(["xdotool", "mousemove", str(ox + x), str(oy + y)], check=True)
        self.assertTrue(pump_until(lambda: bar.close_btn.get_visible(), 3.0))
        # The close button must not push the mark out from under the pointer, or the two take turns forever.
        width, flips = bar.get_allocated_width(), []
        bar.close_btn.connect("notify::visible", lambda *_: flips.append(bar.close_btn.get_visible()))
        pump_until(lambda: False, 1.0)
        self.assertEqual((flips, bar.get_allocated_width()), ([], width))
        subprocess.run(["xdotool", "click", "1"], check=True)
        self.assertTrue(pump_until(lambda: bar.expanded and bar.entry.get_mapped(), 8.0))

    def test_only_what_the_bar_draws_takes_clicks(self):
        if not ui.HAS_CAIRO:
            self.skipTest("pycairo is not installed")
        bar = self._primary_bar()
        shapes = []
        bar.input_shape_combine_region = shapes.append
        bar._shape_input()
        mark = bar.mark.get_allocation()
        self.assertTrue(shapes[-1].contains_point(mark.x + mark.width // 2, mark.y + mark.height // 2))
        self.assertFalse(shapes[-1].contains_point(1, 1))
        bar.set_passthrough(True)
        self.assertFalse(shapes[-1].contains_point(mark.x + mark.width // 2, mark.y + mark.height // 2))

    def test_wayland_bar_steps_aside_for_the_app_a_request_works_in(self):
        bar = self._primary_bar(wayland=True)
        desktop_app = bar.ctrl
        flights = []
        desktop_app.guidance.set_flights = flights.append

        def state(**changes):
            copy = json.loads(json.dumps(desktop_app.state))
            copy["assistants"][0].update(changes)
            return copy

        working = state(busy=True, flight={"x": 0.0, "y": 0.0, "callout": "7"})
        desktop_app._apply_state(working)
        # No window can cover a Wayland screen, so the pointer is not drawn in a corner of one.
        self.assertEqual(flights[-1], [])
        # Input goes through a bar that stays put, as the desktop would place it anew once hidden.
        desktop_app.on_event("bars", False)
        self.assertEqual((bar.get_visible(), bar.passthrough), (True, True) if ui.HAS_CAIRO else (False, False))
        desktop_app.on_event("bars", True)
        self.assertEqual((bar.get_visible(), bar.passthrough), (True, False))
        # A bar without the keyboard stays.
        bar.is_active = lambda: False
        desktop_app.on_ask("yield", None)
        self.assertTrue(bar.get_visible())
        # The one with it steps aside, so the desktop gives the keyboard back to the app the person was using.
        bar.is_active = lambda: True
        desktop_app.on_ask("yield", None)
        self.assertFalse(bar.get_visible())
        desktop_app.on_event("bars", False)
        desktop_app.on_event("bars", True)
        desktop_app._apply_state(working)
        self.assertFalse(bar.get_visible())
        # It comes back to ask, and once the work is done.
        desktop_app._apply_state(state(busy=True, review={"id": 7, "title": "Approve action once"}))
        self.assertTrue(bar.get_visible())
        desktop_app.on_ask("yield", None)
        self.assertFalse(bar.get_visible())
        desktop_app._apply_state(state(busy=False))
        self.assertTrue(bar.get_visible())

    def test_wayland_shortcut_brings_a_covered_bar_forward(self):
        bar = self._primary_bar(wayland=True)
        desktop_app = bar.ctrl
        maps = []
        bar.connect("map", lambda *_: maps.append(True))
        # Other windows cover a Wayland bar that doesn't have the keyboard. Mapping it again brings it up, still open.
        bar.is_active = lambda: False
        desktop_app.toggle()
        self.assertTrue(pump_until(lambda: maps and desktop_app.state.get("visible") and bar.expanded, 5.0))
        # From the bar itself the shortcut hides it.
        bar.is_active = lambda: True
        desktop_app.toggle()
        self.assertTrue(pump_until(lambda: not desktop_app.state.get("visible"), 5.0))

    def test_wayland_bar_keeps_its_width_and_the_desktop_moves_it(self):
        bar = self._primary_bar(wayland=True)
        desktop_app = bar.ctrl
        snapshot = json.loads(json.dumps(desktop_app.state))
        widths = []
        for compact, reply in ((True, None), (False, None), (True, {"text": "A reply that runs on for a while. " * 6})):
            snapshot["compact"] = compact
            snapshot["assistants"][0].update(selected=True, reply=reply)
            desktop_app._apply_state(json.loads(json.dumps(snapshot)))
            widths.append(bar.get_preferred_width()[1])
        # The desktop keeps the bar's left edge, so any other width would move the mark.
        self.assertEqual(len(set(widths)), 1, widths)

        sent, moves = [], []
        desktop_app.send = lambda cmd, data=None: sent.append(cmd)
        bar.begin_move_drag = lambda *args: moves.append(args)
        bar._on_mark_press(None, types.SimpleNamespace(button=1, x_root=100.0, y_root=100.0, time=5))
        bar._on_mark_motion(None, types.SimpleNamespace(x_root=103.0, y_root=100.0, time=6))
        self.assertEqual(moves, [])
        bar._on_mark_motion(None, types.SimpleNamespace(x_root=120.0, y_root=100.0, time=7))
        self.assertEqual(moves, [(1, 120, 100, 7)])
        bar._on_mark_release(None, types.SimpleNamespace(button=1))
        self.assertNotIn("click-mark", sent)

    def test_wayland_window_keeps_its_id_when_its_title_changes(self):
        import agent
        win = types.SimpleNamespace(path="/org/gnome/TextEditor/a11y/1", get_name=lambda: "hello (Draft) - Text Editor")
        first = agent.window_id(42, win)
        # Typing renames the document, and with it the window the request was read for.
        win.get_name = lambda: "helloworld (Draft) - Text Editor"
        self.assertEqual(agent.window_id(42, win), first)
        helper = agent.Helper.__new__(agent.Helper)
        helper.atspi = types.SimpleNamespace()
        helper.find_app_windows = lambda pid=None: [(42, "Text Editor", win)]
        self.assertEqual(helper.op_window({"pid": 42, "id": first})["title"], "helloworld (Draft) - Text Editor")
        self.assertIsNone(helper.op_window({"pid": 42, "id": first + 1}))

    def test_input_waits_for_the_window_a_portal_prompt_covered(self):
        import agent
        helper = agent.Helper.__new__(agent.Helper)
        helper.remote = None
        # In front before the prompt, then the prompt itself, another window, and the first one again.
        fronts = [{"id": 1}, None, {"id": 7}, {"id": 1}]
        helper.op_front = lambda _args: fronts.pop(0) if fronts else {"id": 1}
        with patch.object(agent.portal, "Remote", lambda **_kw: "granted"):
            self.assertEqual(helper.ensure_remote(), "granted")
        self.assertEqual(fronts, [])

    def test_gtk4_controls_are_placed_inside_their_window(self):
        import agent
        ns = types.SimpleNamespace
        atspi = ns(CoordType=ns(SCREEN="screen", WINDOW="window"),
                   StateType=ns(ENABLED="enabled", SENSITIVE="sensitive", SHOWING="showing"),
                   Action=ns(get_n_actions=lambda node: 1, get_action_name=lambda node, i: "click"))
        app = ns(get_toolkit_name=lambda: "GTK", get_toolkit_version=lambda: "4.14.5")

        class Node:
            # GTK 4 reports places inside the window only, says controls are sensitive but never enabled,
            # and lists a button's label as a second control with the same name.
            def __init__(self, role, name="", at=(0, 0, 0, 0), children=(), action=False):
                self.role, self.name, self.at, self.children, self.action = role, name, at, list(children), action

            def get_state_set(self): return ns(contains=lambda state: state in ("showing", "sensitive"))
            def get_role_name(self): return self.role
            def get_name(self): return self.name
            def get_action_iface(self): return self if self.action else None
            def get_component_iface(self): return self
            def get_child_count(self): return len(self.children)
            def get_child_at_index(self, i): return self.children[i]
            def get_application(self): return app

            def get_extents(self, kind):
                x, y, w, h = self.at
                return ns(x=0, y=0, width=w, height=h) if kind == "screen" else ns(x=x, y=y, width=w, height=h)

        def key(name, x, y):
            return Node("push button", name, (x, y, 64, 44), [Node("label", name, (x + 4, y + 2, 56, 40), action=True)], action=True)

        window = Node("frame", "Calculator", (0, 0, 360, 499), [Node("panel", children=[key("7", 16, 301), key("8", 84, 301)])])
        helper = agent.Helper()
        helper.atspi = atspi
        helper.pick_window = lambda pid, title: window
        found = helper.op_controls({"pid": 1, "title": "Calculator", "x": 460, "y": 182, "placed": True})["controls"]
        self.assertEqual([(c["role"], c["name"], c["frame"]) for c in found],
                         [("Button", "7", [476, 483, 64.0, 44.0]), ("Button", "8", [544, 483, 64.0, 44.0])])
        app.get_toolkit_version = lambda: "3.24.41"
        self.assertIsNone(agent.window_origin(window, {"x": 460, "y": 182}))

    def test_gtk_floating_bar(self):
        desktop_app = ui.DesktopApp(gtk_app(), skip_welcome=True)
        self.addCleanup(desktop_app.quit)
        self.assertTrue(pump_until(lambda: bool(desktop_app.bars), 8.0))
        desktop_app.send("submit", {"text": "calculate 6*7", "spoken": False})
        self.assertTrue(
            pump_until(
                lambda: any(
                    b.last_state and b.last_state.get("reply") and "6*7 = 42" in b.last_state["reply"]["text"]
                    for b in desktop_app.bars.values()
                ),
                8.0,
            )
        )


if __name__ == "__main__":
    unittest.main()
