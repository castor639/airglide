"""Run with the extracted package on PYTHONPATH and a private display."""
import base64
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import tempfile
import threading
import unittest
from unittest.mock import patch

import ui
from ui import Gtk, GdkPixbuf, GLib
import desktop
import engine
import portal


class LinuxTests(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        os.environ["AIRGLIDE_OUTPUT"] = self.dir.name
        self.worker = engine.Engine()
        self.addCleanup(self.worker.stop)

    def ask(self, words):
        return self.worker.call("local", words=words)

    def test_local_conversation(self):
        self.assertEqual(self.ask("calculate 9*8+1")["message"], "9*8+1 = 73")
        self.assertEqual(self.ask("make it red")["style"]["color"], "#FF334F")
        note = self.ask("write a note saying Hello Linux")
        self.assertIn("Hello Linux", Path(note["file"]).read_text())
        self.assertTrue(self.ask("explain the sky")["needsModel"])
        self.assertEqual(self.ask("close tab")["chord"], "ctrl+w")
        self.assertEqual(self.ask("press enter")["input"]["text"], "return")
        self.assertEqual(self.ask("type hello")["input"]["text"], "hello")
        with self.assertRaises(RuntimeError):
            desktop.find_app("launch-this; echo untrusted")

    def test_artifacts(self):
        chart = self.worker.call("table", words="Name\tSales\nA\t10\nB\t20")
        revised = self.ask("make it a pie chart")
        for packet in [chart, revised]:
            image = GdkPixbuf.Pixbuf.new_from_file(packet["file"])
            self.assertGreater(image.get_width(), 900)
        draft = self.ask("email the chart to me@example.org")
        self.assertIn("X-Unsent: 1", Path(draft["file"]).read_text())
        self.ask("start live diagram")
        self.ask("add to diagram research")
        self.assertTrue(Path(self.ask("export diagram as png")["file"]).exists())
        self.assertIn(b"<svg", base64.b64decode(self.ask("draw a clock")["preview"]))
        self.assertIn("second-hand", Path(self.ask("save clock as Noon")["file"]).read_text())

    def test_settings(self):
        current = engine.defaults()
        with patch.object(engine, "CONFIG", Path(self.dir.name) / "test.json"):
            engine.save(dict(current, key="never-write-me"))
            self.assertEqual(engine.load(), current)
            self.assertNotIn("never-write-me", engine.CONFIG.read_text())
        self.assertNotEqual(engine.account(current), engine.account(dict(current, endpoint="https://example.org")))
        with self.assertRaisesRegex(RuntimeError, "HTTPS"):
            self.worker.call("validate", profile=dict(current, endpoint="http://example.org", model="test"))

    def test_model(self):
        seen = []
        response = {}

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                seen.append((self.headers.get("Authorization"), request))
                content = json.dumps(response)
                self.send_response(200)
                self.end_headers()
                self.wfile.write(json.dumps({"choices": [{"message": {"content": content}}]}).encode())

            def log_message(self, *_):
                pass

        server = HTTPServer(("127.0.0.1", 0), Handler)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        profile = dict(engine.defaults(), kind="OpenAI compatible", model="test",
                       endpoint=f"http://127.0.0.1:{server.server_port}/v1/chat/completions")

        def query(action, **params):
            response.clear()
            response.update(action=action, **params)
            return self.worker.call("model", words="help", profile=profile, key="example")

        self.assertEqual(query("done", message="Hello")["message"], "Hello")
        self.assertEqual(seen[0][0], "Bearer example")
        self.assertIn("Linux", seen[0][1]["messages"][0]["content"][0]["text"])
        with self.assertRaisesRegex(RuntimeError, "control is off"):
            query("type", text="hello")
        profile.update(control=True)
        self.assertEqual(query("shortcut", text="new tab")["chord"], "ctrl+t")
        with self.assertRaises(RuntimeError):
            query("shortcut", text="Super+R")
        with self.assertRaises(RuntimeError):
            query("type", text="hello\n")
        with self.assertRaises(RuntimeError):
            query("click", x=0.5, y=0.5)
        self.assertIn("review", query("document", text="review this"))
        self.assertEqual(list(Path(self.dir.name).iterdir()), [])
        self.assertTrue(Path(self.worker.call("approve")["file"]).exists())
        with self.assertRaises(RuntimeError):
            self.worker.call("approve")
        response.update(action="highlight", x=0.5, y=0.3, width=0.2, height=0.1)
        result = self.worker.call("model", words="here", profile=dict(profile, screenContext=True),
                                  image=ui.encode(b"image"))
        self.assertEqual(result["mark"]["action"], "highlight")
        self.assertEqual(seen[-1][1]["messages"][0]["content"][1]["image_url"]["url"],
                         "data:image/jpeg;base64,aW1hZ2U=")

    def test_screen(self):
        if desktop.Desktop().wayland:
            self.skipTest("Real Wayland sharing requires interactive permission")
        image = desktop.Desktop().capture(False)
        step = {"action": "click", "x": 0.5, "y": 0.5}
        self.assertTrue(desktop.unchanged(image, image.copy(), step))
        self.assertFalse(desktop.unchanged(image, desktop.marked(image, step), step))
        self.assertEqual(desktop.target_point({"x": 1, "y": 0}, (120, 60)), (119, 0))
        with self.assertRaises(RuntimeError):
            desktop.target_point({"x": -1, "y": 1}, (120, 80))
        with patch.object(desktop, "xdo") as xdo:
            xdo.side_effect = ["425", "Different title"]
            with self.assertRaisesRegex(RuntimeError, "changed"):
                desktop.Desktop().perform(self.ask("press enter"), desktop.Target("App", ("12", "App")))
            self.assertEqual(xdo.call_count, 2)

    def test_wayland_events(self):
        remote = portal.Remote.__new__(portal.Remote)
        remote.bus, remote.path = None, "/test"
        remote.node, remote.size, remote.devices = 42, (800, 600), 3
        with patch.object(portal, "bus_call") as send:
            remote.pointer((400, 300), 0)
            self.assertEqual(send.call_args_list[0].args[3].unpack(), ("/test", {}, 42, 400, 300))
            self.assertEqual([c.args[3].unpack()[-1] for c in send.call_args_list[1:]], [1, 0])
            remote.chord([65507, 116])
            self.assertEqual([c.args[3].unpack()[-2:] for c in send.call_args_list[3:]],
                             [(65507, 1), (116, 1), (116, 0), (65507, 0)])
            remote.devices = 0
            with self.assertRaises(RuntimeError):
                remote.pointer((0, 0), 0)

    def test_window(self):
        app = Gtk.Application()
        app.register(None)
        window = ui.Assistant(app)
        self.addCleanup(window.close)
        window.entry.set_text("calculate 6*7")
        window.submit()
        self.assertIn("6*7 = 42", [s.get_text() for s in window.last.get_children() if isinstance(s, Gtk.Label)])
        self.assertFalse(window.busy)
        window.entry.set_text("open Firefox")
        window.submit()
        self.assertIn("Enable reviewed desktop actions in Settings first.",
                      [s.get_text() for s in window.feed.get_children()[-1].get_children() if isinstance(s, Gtk.Label)])


if __name__ == "__main__":
    unittest.main()
