"""Exercise real, isolated X11 and AT-SPI actions against a disposable GTK app."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

import ui
from ui import Gtk, GLib, delay
import desktop
import engine


def target(folder):
    window = Gtk.Window(title="Airglide test receiver")
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
    window.add(box)
    entry = Gtk.Entry()
    entry.connect("changed", lambda field: (folder / "text").write_text(field.get_text()))
    box.add(entry)
    button = Gtk.Button(label="Test action", height_request=80)
    button.connect("clicked", lambda _: (folder / "clicked").touch())
    box.add(button)
    entry.grab_focus()
    window.show_all()
    Gtk.main()


def check(folder):
    session = desktop.Desktop()
    assert not session.wayland
    client = engine.Engine()
    try:
        delay(700)
        packet = client.call("local", words="type Airglide")
        receiver = session.target(packet["input"])
        assert receiver.name == "Airglide test receiver"
        session.perform(packet, receiver)
        delay(250)
        assert (folder / "text").read_text() == "Airglide"
        back = client.call("local", words="press backspace")
        receiver = session.target(back["input"])
        session.perform(back, receiver)
        delay(150)
        assert (folder / "text").read_text() == "Airglid"
        packet = client.call("local", words="click Test action")
        session.perform(packet, session.target(packet["input"]))
        delay(200)
        assert (folder / "clicked").exists()
        (folder / "clicked").unlink()
        image = session.capture(False)
        geometry = desktop.xdo("getwindowgeometry", "--shell", receiver.identity[0])
        bounds = dict(pair.split("=") for pair in geometry.splitlines())
        x = int(bounds["X"]) + int(bounds["WIDTH"]) // 2
        y = int(bounds["Y"]) + int(bounds["HEIGHT"]) - 25
        click = {"action": "click", "text": "", "x": x / image.get_width(), "y": y / image.get_height()}
        session.perform({"input": click}, receiver, image)
        delay(200)
        assert (folder / "clicked").exists()
        try:
            session.target(client.call("local", words="type hello")["input"])
            raise AssertionError("Typing should require an editable field")
        except RuntimeError as exc:
            assert "field" in str(exc)
        print("Verified X11 capture, typing, keys, pointer and AT-SPI actions")
    finally:
        client.stop()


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
