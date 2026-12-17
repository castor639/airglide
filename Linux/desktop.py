"""Native desktop integration. Use only validated Core actions, never shell text."""
import os
import shutil
import subprocess
from collections import deque
from dataclasses import dataclass

import gi
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, GdkPixbuf, Gio, GLib

import portal


def target_point(step, size):
    def pixel(fraction, length):
        if not 0 <= fraction <= 1 or length <= 0:
            raise RuntimeError("The position is outside the shared screen.")
        return min(length - 1, int(fraction * length))
    return pixel(step["x"], size[0]), pixel(step["y"], size[1])


def dimensions(image):
    return image.get_width(), image.get_height()


def scaled(image, limit):
    w, h = dimensions(image)
    factor = min(limit[0] / w, limit[1] / h, 1)
    return image.scale_simple(max(1, round(w * factor)), max(1, round(h * factor)),
                              GdkPixbuf.InterpType.BILINEAR)


def marked(image, step):
    copy = image.copy()
    w, h = dimensions(copy)
    x, y = target_point(step, (w, h))
    if step.get("action") == "highlight":
        right, bottom = x + int(step["width"] * w), y + int(step["height"] * h)
    else:
        right, bottom = x + 18, y + 18
        x, y = x - 18, y - 18
    x, y = max(x, 0), max(y, 0)
    right, bottom = min(w, max(right, x + 6)), min(h, max(bottom, y + 6))
    for i, color in enumerate((0x102A3CFF, 0x42FFD2FF, 0x42FFD2FF, 0x102A3CFF)):
        for a in (x + i, right - i - 1):
            if 0 <= a < w:
                copy.new_subpixbuf(a, y, 1, bottom - y).fill(color)
        for b in (y + i, bottom - i - 1):
            if 0 <= b < h:
                copy.new_subpixbuf(x, b, right - x, 1).fill(color)
    return copy


def unchanged(before, after, step):
    if dimensions(before) != dimensions(after):
        return False
    w, h = dimensions(after)
    x, y = target_point(step, (w, h))
    left, top = max(x - 32, 0), max(y - 32, 0)

    def patch(image):
        region = image.new_subpixbuf(left, top, min(w, x + 32) - left, min(h, y + 32) - top)
        return region.scale_simple(32, 32, GdkPixbuf.InterpType.BILINEAR).get_pixels()

    return patch(before) == patch(after)


def find_app(name):
    matches = [app for app in Gio.AppInfo.get_all() if app.should_show() and name.casefold() in
               {app.get_name().casefold(), app.get_display_name().casefold(),
                (app.get_id() or "").removesuffix(".desktop").casefold()}]
    if len(matches) != 1:
        raise RuntimeError("Use the exact, unique app name shown in your application menu.")
    return matches[0]


def xdo(*args, text=None):
    if not shutil.which("xdotool"):
        raise RuntimeError("Install xdotool for X11 desktop control.")
    try:
        return subprocess.run(["xdotool", *args], input=text, capture_output=True, text=True,
                              check=True, timeout=4).stdout.strip()
    except (subprocess.SubprocessError, UnicodeError):
        raise RuntimeError("X11 could not verify the active window or perform that action.") from None


def accessible_window():
    try:
        gi.require_version("Atspi", "2.0")
        from gi.repository import Atspi
    except (ValueError, ImportError):
        raise RuntimeError("Install the AT-SPI bindings and enable desktop accessibility.") from None
    Atspi.set_timeout(350, 1000)
    root = Atspi.get_desktop(0)
    matches = []
    for i in range(root.get_child_count()):
        try:
            app = root.get_child_at_index(i)
            if not app or app.get_process_id() == os.getpid():
                continue
            for j in range(app.get_child_count()):
                win = app.get_child_at_index(j)
                # GNOME's always-active shell surface is not the foreground app.
                if not win or win.get_role() not in (Atspi.Role.FRAME, Atspi.Role.DIALOG, Atspi.Role.WINDOW):
                    continue
                state = win.get_state_set()
                if (state.contains(Atspi.StateType.ACTIVE) and state.contains(Atspi.StateType.SHOWING)
                        and win.get_name() and app.get_name() not in ("gnome-shell", "plasmashell")):
                    matches.append(win)
        except GLib.Error:
            continue
    if len(matches) != 1:
        raise RuntimeError("Cannot verify one active window. Focus the target app and enable desktop accessibility.")
    return matches[0]


def find_control(win, name=None):
    from gi.repository import Atspi
    queue, matches = deque([win]), []
    for _ in range(1000):
        if not queue:
            break
        node = queue.popleft()
        if not node:
            continue
        state = node.get_state_set()
        if name is None and state.contains(Atspi.StateType.FOCUSED):
            if (state.contains(Atspi.StateType.EDITABLE) and state.contains(Atspi.StateType.SHOWING)
                    and node.get_role() != Atspi.Role.PASSWORD_TEXT):
                return node
            raise RuntimeError("Focus an editable, non-password field before typing.")
        if (name and state.contains(Atspi.StateType.SHOWING) and state.contains(Atspi.StateType.ENABLED)
                and (node.get_name() or "").casefold() == name.casefold() and node.get_action_iface()):
            for i in range(node.get_n_actions()):
                if node.get_action_name(i).lower() in ("click", "press", "activate", "toggle"):
                    matches.append((node, i))
                    break
        count = node.get_child_count()
        if count + len(queue) > 1000:
            raise RuntimeError("Too many controls to verify. Try pointing at the target instead.")
        queue.extend(node.get_child_at_index(i) for i in range(count))
    if name is None:
        raise RuntimeError("Could not verify a focused text field. No text was sent.")
    if len(matches) != 1 or queue:
        raise RuntimeError("Could not find one unique, visible control with that name.")
    return matches[0]


KEYS = {"ctrl": "Control_L", "shift": "Shift_L", "alt": "Alt_L", "return": "Return",
        "escape": "Escape", "delete": "BackSpace", "backspace": "BackSpace",
        "pageup": "Page_Up", "pagedown": "Page_Down", "tab": "Tab", "left": "Left",
        "right": "Right", "up": "Up", "down": "Down", "home": "Home", "end": "End",
        "f4": "F4", "f5": "F5", "equal": "equal", "minus": "minus"}


@dataclass
class Target:
    name: str
    identity: object
    control: object = None


class Desktop:
    def __init__(self):
        self.wayland = (os.getenv("XDG_SESSION_TYPE") == "wayland"
                        or "Wayland" in type(Gdk.Display.get_default()).__name__)
        self.remote = None

    def close(self):
        if self.remote:
            self.remote.close()
            self.remote = None

    def capture(self, control):
        if self.wayland:
            if not control and not portal.can_stream():
                return portal.screenshot()
            if not self.remote:
                self.remote = portal.Remote(True, control=control)
            return self.remote.capture()
        root = Gdk.get_default_root_window()
        image = Gdk.pixbuf_get_from_window(root, 0, 0, root.get_width(), root.get_height())
        if not image:
            raise RuntimeError("The X11 desktop could not be captured.")
        return image

    def target(self, step):
        if step["action"] == "open":
            app = find_app(step["text"])
            return Target(f"{app.get_display_name()} ({app.get_id()})", app.get_id(), app)
        named = step["action"] == "click" and step["x"] is None
        if named or self.wayland or step["action"] == "type":
            win = accessible_window()
            control = find_control(win, step["text"]) if named else None
            field = find_control(win) if step["action"] == "type" else None
            if not self.wayland and field and xdo("getactivewindow", "getwindowpid") != str(win.get_process_id()):
                raise RuntimeError("The focused field does not belong to the active app.")
            return Target(win.get_name(), (win.get_process_id(), win, win.get_name(), field, control), control)
        wid = xdo("getactivewindow")
        title = xdo("getwindowname", wid)
        if not wid.isdigit() or not title:
            raise RuntimeError("Focus a target window before using desktop control.")
        return Target(title, (wid, title))

    def perform(self, packet, target, screenshot=None):
        step = packet["input"]
        action, text = step["action"], step["text"]
        located = step.get("x") is not None
        delta = step.get("pixels") if action == "scroll" else packet.get("wheel")
        wheel = (1 if delta > 0 else -1) * max(1, round(abs(delta) / 120)) if delta else 0
        if self.wayland and not target.control and not self.remote:
            self.remote = portal.Remote(located, pointer=bool(wheel))
        if located:
            if screenshot is None or not unchanged(screenshot, self.capture(True), step):
                raise RuntimeError("The screen changed at the target. No input was sent.")
        if self.target(step).identity != target.identity:
            raise RuntimeError("The target window or control changed. No input was sent.")
        if action == "open":
            if not target.control.launch([], None):
                raise RuntimeError("Could not launch the app.")
        elif target.control:
            node, index = target.control
            if not node.do_action(index):
                raise RuntimeError("The app declined that action.")
        elif located or wheel:
            if self.wayland:
                if located and not self.remote.size:
                    raise RuntimeError("This portal does not provide monitor coordinates.")
                point = target_point(step, self.remote.size) if located else None
                self.remote.pointer(point, wheel)
            else:
                args = []
                if located:
                    x, y = target_point(step, dimensions(screenshot))
                    args = ["mousemove", str(x), str(y)]
                button = "4" if wheel > 0 else "5" if wheel else "1"
                xdo(*args, "click", "--repeat", str(abs(wheel) or 1), button)
        elif action == "type":
            if self.wayland:
                for char in text:
                    self.remote.chord([Gdk.unicode_to_keyval(ord(char))])
            else:
                xdo("type", "--delay", "4", "--file", "-", text=text)
        elif packet.get("window"):
            if self.wayland:
                raise RuntimeError("Use the window menu for this action on Wayland.")
            if packet["window"] == "minimize":
                xdo("windowminimize", target.identity[0])
            else:
                xdo("windowsize", target.identity[0], "100%", "100%")
        else:
            chord = packet.get("chord") or text
            keys = [KEYS.get(part, part) for part in chord.split("+")]
            if self.wayland:
                self.remote.chord([Gdk.keyval_from_name(key) for key in keys])
            else:
                xdo("key", "+".join(keys))
