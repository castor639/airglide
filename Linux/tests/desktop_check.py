"""Exercise real, isolated X11 + AT-SPI actions through airglide-core and agent.py."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk

import shell


def pump_until(predicate, timeout=10.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        while Gtk.events_pending():
            Gtk.main_iteration_do(False)
        if predicate():
            return True
        time.sleep(0.02)
    return predicate()


def target(folder):
    window = Gtk.Window(title="Airglide test receiver")
    window.set_default_size(360, 200)
    window.move(100, 320)
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8, margin=12)
    window.add(box)
    entry = Gtk.Entry()
    entry.connect("changed", lambda field: (folder / "text").write_text(field.get_text(), encoding="utf-8"))
    box.pack_start(entry, False, False, 0)
    button = Gtk.Button(label="Test action")
    button.set_size_request(240, 80)
    button.connect("clicked", lambda _: (folder / "clicked").touch())
    box.pack_start(button, False, False, 0)
    entry.grab_focus()
    window.show_all()
    Gtk.main()


# GTK 4 can't share a process with GTK 3, so its receiver runs on its own.
GTK4_RECEIVER = """
import sys
import gi
gi.require_version("Gtk", "4.0")
from gi.repository import GLib, Gtk
window = Gtk.Window(title=sys.argv[1])
window.set_default_size(320, 200)
box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, margin_top=40, margin_start=30)
box.append(Gtk.Button(label="Seven"))
window.set_child(box)
window.present()
loop = GLib.MainLoop()
window.connect("close-request", lambda *_: loop.quit())
loop.run()
"""


def start_agent():
    agent = subprocess.Popen(
        [sys.executable, "-I", str(shell.BASE / "agent.py")],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        encoding="utf-8",
    )

    def agent_call(op, args=None):
        agent.stdin.write(json.dumps({"op": op, "args": args or {}}) + "\n")
        agent.stdin.flush()
        packet = json.loads(agent.stdout.readline())
        assert "error" not in packet, packet
        return packet["result"]

    return agent, agent_call


def wait_front(agent_call, title):
    front = None
    for _ in range(40):
        front = agent_call("front")
        if front and front.get("title") == title:
            break
        time.sleep(0.1)
    assert front and front.get("title") == title, f"{title} not front: {front}"
    return front


def check_gtk4():
    """A GTK 4 button is found once, placed from where the core says its window is."""
    if subprocess.run([sys.executable, "-c", "import gi; gi.require_version('Gtk', '4.0')"]).returncode != 0:
        print("Skipped the GTK 4 receiver: GTK 4 is not installed")
        return
    title = "Airglide GTK 4 receiver"
    child = subprocess.Popen([sys.executable, "-c", GTK4_RECEIVER, title])
    agent, agent_call = start_agent()
    try:
        controls = {"controls": []}
        for _ in range(50):
            controls = agent_call("controls", {"pid": child.pid, "title": title, "x": 1000, "y": 2000, "placed": True})
            if controls["controls"]:
                break
            time.sleep(0.1)
        sevens = [c for c in controls["controls"] if c["name"] == "Seven"]
        assert len(sevens) == 1 and sevens[0]["role"] == "Button" and sevens[0]["action"], controls
        x, y, width, height = sevens[0]["frame"]
        assert x >= 1030 and y >= 2040 and width > 0 and height > 0, sevens
        print("Verified a GTK 4 button through AT-SPI")
    finally:
        agent.terminate()
        agent.wait(timeout=3)
        child.terminate()
        child.wait()


def check(folder):
    # 1. Verify agent.py AT-SPI discovery directly against the live GTK receiver
    agent, agent_call = start_agent()
    try:
        front = wait_front(agent_call, "Airglide test receiver")
        pid = front["pid"]

        controls = agent_call("controls", {"pid": pid, "title": front["title"], "x": 0, "y": 0, "placed": True})
        assert any(c["name"] == "Test action" and c["action"] for c in controls["controls"]), controls

        field = agent_call("field", {"pid": pid})
        assert field is not None, "Focused editable field not detected via AT-SPI"
    finally:
        agent.terminate()
        agent.wait(timeout=3)

    # 2. Exercise full airglide-core Session desktop actions against the live receiver
    state = {"current": None, "ready": False}

    def on_event(name, data):
        if name == "ready":
            state["ready"] = True
        elif name == "state":
            state["current"] = data

    def on_ask(name, _data):
        return True

    bridge = shell.CoreBridge(on_event=on_event, on_ask=on_ask)
    bridge.start()
    try:
        assert pump_until(lambda: state["ready"], 8.0)
        bridge.send("start", {"skipWelcome": True, "displays": shell.read_displays()})
        assert pump_until(lambda: state["current"] is not None, 8.0)

        def run_reviewed(cmd_text):
            prev = [(a.get("reply"), a.get("status"), a.get("hasError")) for a in (state["current"] or {}).get("assistants", [])]
            bridge.send("submit", {"text": cmd_text, "spoken": False})

            def ready():
                assistants = (state["current"] or {}).get("assistants", [])
                if any(a.get("review") for a in assistants):
                    return True
                cur = [(a.get("reply"), a.get("status"), a.get("hasError")) for a in assistants]
                return cur != prev and not any(a.get("busy") for a in assistants)

            assert pump_until(ready, 10.0), f"No review or completion for {cmd_text}: {state['current']}"
            if any(a.get("review") for a in (state["current"] or {}).get("assistants", [])):
                bridge.send("review-approve")
                assert pump_until(
                    lambda: not any(a.get("busy") or a.get("review") for a in (state["current"] or {}).get("assistants", [])),
                    10.0,
                ), f"Approved action did not finish for {cmd_text}: {state['current']}"

        run_reviewed("type Airglide")
        assert pump_until(lambda: (folder / "text").exists() and (folder / "text").read_text(encoding="utf-8") == "Airglide", 5.0), (
            f"Typed text mismatch: {(folder / 'text').read_text() if (folder / 'text').exists() else '<missing>'}"
        )

        run_reviewed("click Test action")
        assert pump_until(lambda: (folder / "clicked").exists(), 5.0), "Named AT-SPI button was not pressed"
        print("Verified X11 + AT-SPI + airglide-core typing, review gate, and named button press")
    finally:
        bridge.stop()


if __name__ == "__main__":
    if len(sys.argv) == 2:
        target(Path(sys.argv[1]))
    else:
        assert os.environ.get("AIRGLIDE_ISOLATED_DISPLAY") == "1", "Use an isolated Xvfb display."
        with tempfile.TemporaryDirectory() as folder:
            child = subprocess.Popen([sys.executable, __file__, folder])
            try:
                check(Path(folder))
            finally:
                child.terminate()
                child.wait()
        check_gtk4()
