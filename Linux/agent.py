#!/usr/bin/python3 -I
"""Desktop helper for airglide-core: AT-SPI trees, desktop entries, portals, capture and MPRIS."""
import base64
from collections import deque
import json
import os
from pathlib import Path
import sys
import time
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parent))

import gi
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, GdkPixbuf, Gio, GLib

import portal

OWN_PIDS = {os.getpid()}
for raw in os.environ.get("AIRGLIDE_OWN_PIDS", "").split(","):
    if raw.strip().isdigit():
        OWN_PIDS.add(int(raw.strip()))

WAYLAND = (
    os.environ.get("XDG_SESSION_TYPE") == "wayland"
    or bool(os.environ.get("WAYLAND_DISPLAY"))
)

SHELL_APPS = {
    "gnome-shell", "plasmashell", "xfdesktop", "xfce4-panel",
    "mate-panel", "lxpanel", "waybar", "swaybar", "polybar",
}

ROLE_NAMES = {
    "push button": "Button",
    "toggle button": "Button",
    "check box": "CheckBox",
    "radio button": "RadioButton",
    "menu item": "MenuItem",
    "check menu item": "MenuItem",
    "radio menu item": "MenuItem",
    "menu": "Menu",
    "menu bar": "MenuBar",
    "popup menu": "Popup",
    "page tab": "TabItem",
    "page tab list": "Tab",
    "text": "Edit",
    "entry": "Edit",
    "password text": "Edit",
    "spin button": "Edit",
    "combo box": "ComboBox",
    "list": "List",
    "list box": "List",
    "list item": "ListItem",
    "tree": "Tree",
    "tree item": "TreeItem",
    "table": "Table",
    "table cell": "DataItem",
    "link": "Link",
    "slider": "Slider",
    "tool bar": "ToolBar",
    "label": "Text",
    "heading": "Text",
    "panel": "Group",
    "grouping": "Group",
    "frame": "Window",
    "dialog": "Window",
    "window": "Window",
}

ORDERED_CONTAINERS = {"List", "Menu", "Tab", "Table", "Tree", "ToolBar"}
INTERACTIVE_ROLES = {
    "Button", "CheckBox", "RadioButton", "MenuItem", "TabItem",
    "Edit", "ComboBox", "ListItem", "TreeItem", "Link", "Slider", "DataItem",
}
ACTION_NAMES = ("click", "press", "activate", "toggle", "open", "jump")


def a11y_bus_available():
    """Verify the AT-SPI bus is reachable before calling libatspi, which aborts on missing bus in newer versions."""
    if os.environ.get("NO_AT_BRIDGE") == "1":
        return False
    if os.environ.get("AT_SPI_BUS_ADDRESS"):
        return True
    try:
        bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        res = bus.call_sync(
            "org.a11y.Bus",
            "/org/a11y/bus",
            "org.a11y.Bus",
            "GetAddress",
            None,
            None,
            Gio.DBusCallFlags.NONE,
            1000,
            None,
        )
        addr = res.unpack()[0] if res else ""
        return bool(addr)
    except GLib.Error:
        return False


def load_atspi():
    if not a11y_bus_available():
        return None
    try:
        gi.require_version("Atspi", "2.0")
        from gi.repository import Atspi
        Atspi.set_timeout(350, 1000)
        return Atspi
    except (ValueError, ImportError, GLib.Error):
        return None


def map_role(node):
    try:
        raw = (node.get_role_name() or "").strip().lower()
    except GLib.Error:
        return "Custom"
    return ROLE_NAMES.get(raw, raw.title().replace(" ", "") or "Custom")


def node_frame(Atspi, node, origin=None):
    """Where a node is on screen. With an origin, its place inside the window is added to where the window is."""
    try:
        comp = node.get_component_iface()
        if not comp:
            return [0.0, 0.0, 0.0, 0.0]
        if origin is None:
            ext = comp.get_extents(Atspi.CoordType.SCREEN)
            return [float(ext.x), float(ext.y), float(max(0, ext.width)), float(max(0, ext.height))]
        ext = comp.get_extents(Atspi.CoordType.WINDOW)
        return [origin[0] + ext.x, origin[1] + ext.y, float(max(0, ext.width)), float(max(0, ext.height))]
    except GLib.Error:
        return [0.0, 0.0, 0.0, 0.0]


def window_id(pid, win):
    """A number for a window while it is open. Its accessible keeps its object path when its title changes."""
    return zlib.crc32(f"{pid} {getattr(win, 'path', None) or win.get_name() or ''}".encode()) & 0x7FFFFFFF


def described(pid, app_name, win):
    return {"id": window_id(pid, win), "pid": pid, "title": win.get_name() or "", "name": app_name}


def window_origin(win, args):
    """GTK 4 knows where its controls are only within their window, so it needs to be told where the window is.

    The core passes the top left of the window's content, inside any shadow it draws.
    """
    if "x" not in args or "y" not in args:
        return None
    try:
        app = win.get_application()
        toolkit = (app.get_toolkit_name() or "") if app else ""
        major = ((app.get_toolkit_version() or "") if app else "").split(".")[0]
    except GLib.Error:
        return None
    if toolkit.upper() != "GTK" or not major.isdigit() or int(major) < 4:
        return None
    return (float(args["x"]), float(args["y"]))


def usable(Atspi, state):
    # GTK 4 reports only that a control is sensitive, never that it is enabled.
    return state.contains(Atspi.StateType.ENABLED) or state.contains(Atspi.StateType.SENSITIVE)


def find_action_index(Atspi, node):
    try:
        action = node.get_action_iface()
        if not action:
            return -1
        count = Atspi.Action.get_n_actions(action)
        if count <= 0:
            return -1
        for i in range(count):
            name = (Atspi.Action.get_action_name(action, i) or "").strip().lower()
            if name in ACTION_NAMES:
                return i
        return 0
    except GLib.Error:
        return -1


def pixbuf_to_sample(image):
    small = image.scale_simple(128, 80, GdkPixbuf.InterpType.BILINEAR)
    raw = small.get_pixels()
    channels = small.get_n_channels()
    stride = small.get_rowstride()
    out = bytearray(128 * 80)
    idx = 0
    for y in range(80):
        row = y * stride
        for x in range(128):
            off = row + x * channels
            r = raw[off]
            g = raw[off + 1]
            b = raw[off + 2]
            out[idx] = (77 * r + 150 * g + 29 * b) >> 8
            idx += 1
    return bytes(out)


class Helper:
    def __init__(self):
        self.atspi = load_atspi()
        self.remote = None
        self.next_id = 1
        self.nodes = {}
        self.field_nodes = {}
        self.origins = {}

    def remember(self, node, name="", role="", keep_field=False):
        handle = self.next_id
        self.next_id += 1
        entry = (node, name, role)
        if keep_field:
            if len(self.field_nodes) > 32:
                oldest = next(iter(self.field_nodes))
                self.field_nodes.pop(oldest, None)
            self.field_nodes[handle] = entry
        else:
            self.nodes[handle] = entry
        return handle

    def lookup(self, handle):
        return self.nodes.get(handle) or self.field_nodes.get(handle)

    def ensure_remote(self, screen=False, pointer=False):
        if self.remote is None:
            before = self.op_front(None)
            self.remote = portal.Remote(screen=screen, pointer=pointer, control=True)
            self.settle(before)
        return self.remote

    def settle(self, before, limit=2.0):
        """The desktop's prompt for a grant takes the keyboard. Input sent as it closes would go nowhere, so this
        waits until the window that had the keyboard before has it again."""
        if before is None:
            time.sleep(0.3)
            return
        deadline = time.monotonic() + limit
        while time.monotonic() < deadline:
            front = self.op_front(None)
            if front and front["id"] == before["id"]:
                return
            time.sleep(0.05)

    def op_reach(self, _args):
        if WAYLAND:
            has_screen = (
                (portal.has_portal("ScreenCast") and portal.can_stream())
                or portal.has_portal("Screenshot")
            )
            has_atspi = self.atspi_ready()
            has_remote = portal.has_portal("RemoteDesktop")
            return {"screen": bool(has_screen), "control": bool(has_atspi or has_remote)}
        root = Gdk.get_default_root_window()
        has_screen = root is not None
        has_atspi = self.atspi_ready()
        return {"screen": bool(has_screen), "control": bool(has_atspi or has_screen)}

    def atspi_ready(self):
        if not self.atspi:
            return False
        try:
            desktop = self.atspi.get_desktop(0)
            return desktop is not None
        except GLib.Error:
            return False

    def op_apps(self, _args):
        entries = []
        for app in Gio.AppInfo.get_all():
            try:
                if not app.should_show():
                    continue
                app_id = app.get_id() or ""
                if not app_id:
                    continue
                name = app.get_display_name() or app.get_name() or app_id
                aliases = []
                for candidate in (app.get_name(), app.get_display_name(), app_id.removesuffix(".desktop")):
                    if candidate and candidate != name and candidate not in aliases:
                        aliases.append(candidate)
                exe = Path(app.get_executable() or "").name
                wmclass = ""
                if isinstance(app, Gio.DesktopAppInfo):
                    wmclass = app.get_string("StartupWMClass") or ""
                entries.append({
                    "id": app_id,
                    "name": name,
                    "aliases": aliases,
                    "command": exe,
                    "wmclass": wmclass,
                })
            except GLib.Error:
                continue
        return entries

    def find_app_windows(self, pid=None):
        if not self.atspi:
            return []
        Atspi = self.atspi
        windows = []
        try:
            root = Atspi.get_desktop(0)
            count = root.get_child_count()
        except GLib.Error:
            return []
        for i in range(count):
            try:
                app = root.get_child_at_index(i)
                if not app:
                    continue
                app_pid = app.get_process_id()
                if app_pid in OWN_PIDS:
                    continue
                if pid is not None and app_pid != pid:
                    continue
                app_name = app.get_name() or ""
                if app_name.lower() in SHELL_APPS:
                    continue
                for j in range(app.get_child_count()):
                    win = app.get_child_at_index(j)
                    if not win:
                        continue
                    role = win.get_role()
                    if role not in (Atspi.Role.FRAME, Atspi.Role.DIALOG, Atspi.Role.WINDOW):
                        continue
                    windows.append((app_pid, app_name, win))
            except GLib.Error:
                continue
        return windows

    def pick_window(self, pid, title=""):
        Atspi = self.atspi
        candidates = self.find_app_windows(pid)
        if not candidates:
            return None
        for _p, _name, win in candidates:
            try:
                state = win.get_state_set()
                wtitle = win.get_name() or ""
                if state.contains(Atspi.StateType.ACTIVE) and (not title or wtitle == title):
                    return win
            except GLib.Error:
                continue
        if title:
            for _p, _name, win in candidates:
                try:
                    if (win.get_name() or "") == title:
                        return win
                except GLib.Error:
                    continue
        for _p, _name, win in candidates:
            try:
                if win.get_state_set().contains(Atspi.StateType.SHOWING):
                    return win
            except GLib.Error:
                continue
        return candidates[0][2]

    def op_front(self, _args):
        if not self.atspi:
            return None
        Atspi = self.atspi
        for app_pid, app_name, win in self.find_app_windows():
            try:
                state = win.get_state_set()
                if state.contains(Atspi.StateType.ACTIVE) and state.contains(Atspi.StateType.SHOWING):
                    return described(app_pid, app_name, win)
            except GLib.Error:
                continue
        return None

    def op_window(self, args):
        """A window that was in front, as it is now. Its title can change while Airglide has the keyboard."""
        if not self.atspi:
            return None
        wid = int(args.get("id", 0))
        for app_pid, app_name, win in self.find_app_windows(int(args.get("pid", 0))):
            try:
                if window_id(app_pid, win) == wid:
                    return described(app_pid, app_name, win)
            except GLib.Error:
                continue
        return None

    def op_controls(self, args):
        if not self.atspi:
            return {"controls": [], "complete": True}
        Atspi = self.atspi
        pid = int(args.get("pid", 0))
        title = args.get("title") or ""
        placed = bool(args.get("placed", True))
        win = self.pick_window(pid, title)
        if not win:
            return {"controls": [], "complete": True}
        origin = window_origin(win, args) if placed else None

        self.nodes.clear()
        self.origins.clear()
        controls = []
        # The last item is the name of the control a node is inside of.
        queue = deque([(win, [], None, None, None, None)])
        visited = 0
        limit = 900
        complete = True

        while queue:
            if visited >= limit:
                complete = False
                break
            node, ancestors, container_id, container_role, order, owner = queue.popleft()
            visited += 1
            if not node:
                continue
            try:
                state = node.get_state_set()
                if not state.contains(Atspi.StateType.SHOWING) and node is not win:
                    continue
                role = map_role(node)
                name = (node.get_name() or "").strip()
                action_idx = find_action_index(Atspi, node)
                enabled = usable(Atspi, state)
                # GTK 4 also lists a button's own label, which is the same control to a person.
                if node is not win and name and name != owner and enabled and (role in INTERACTIVE_ROLES or action_idx >= 0):
                    frame = node_frame(Atspi, node, origin) if placed else [0.0, 0.0, 0.0, 0.0]
                    if not placed or (frame[2] > 0 and frame[3] > 0):
                        handle = self.remember(node, name=name, role=role)
                        if origin is not None:
                            self.origins[handle] = origin
                        controls.append({
                            "id": handle,
                            "name": name,
                            "role": role,
                            "frame": frame,
                            "ancestors": ancestors[-4:],
                            "container": container_id,
                            "containerRole": container_role,
                            "order": order,
                            "action": action_idx >= 0,
                        })
                        owner = name
                next_ancestors = ancestors + ([role] if node is not win else [])
                next_container_id = container_id
                next_container_role = container_role
                ordered = role in ORDERED_CONTAINERS
                if ordered:
                    next_container_id = f"{role}:{visited}"
                    next_container_role = role
                child_count = node.get_child_count()
                for idx in range(child_count):
                    if len(queue) + visited >= limit:
                        complete = False
                        break
                    child = node.get_child_at_index(idx)
                    if child:
                        queue.append((
                            child,
                            next_ancestors,
                            next_container_id,
                            next_container_role,
                            idx if ordered else None,
                            owner,
                        ))
            except GLib.Error:
                continue

        return {"controls": controls, "complete": complete}

    def op_press(self, args):
        handle = int(args.get("id", 0))
        entry = self.lookup(handle)
        if not entry:
            return False
        node, saved_name, saved_role = entry
        Atspi = self.atspi
        try:
            state = node.get_state_set()
            if not state.contains(Atspi.StateType.SHOWING) or not usable(Atspi, state):
                return False
            if saved_name and (node.get_name() or "").strip() != saved_name:
                return False
            if saved_role and map_role(node) != saved_role:
                return False
            idx = find_action_index(Atspi, node)
            if idx < 0:
                return False
            return bool(Atspi.Action.do_action(node.get_action_iface(), idx))
        except GLib.Error:
            return False

    def op_state(self, args):
        handle = int(args.get("id", 0))
        entry = self.lookup(handle)
        if not entry or not self.atspi:
            return {}
        node = entry[0]
        Atspi = self.atspi
        try:
            state = node.get_state_set()
            return {
                "name": (node.get_name() or "").strip(),
                "role": map_role(node),
                "checked": state.contains(Atspi.StateType.CHECKED),
                "pressed": state.contains(Atspi.StateType.PRESSED),
                "selected": state.contains(Atspi.StateType.SELECTED),
                "expanded": state.contains(Atspi.StateType.EXPANDED),
                "frame": node_frame(Atspi, node, self.origins.get(handle)),
            }
        except GLib.Error:
            return {}

    def find_focused(self, pid):
        if not self.atspi:
            return None
        Atspi = self.atspi
        for _p, _name, win in self.find_app_windows(pid):
            queue = deque([win])
            seen = 0
            while queue and seen < 900:
                node = queue.popleft()
                seen += 1
                if not node:
                    continue
                try:
                    state = node.get_state_set()
                    if state.contains(Atspi.StateType.FOCUSED):
                        return node
                    for i in range(node.get_child_count()):
                        child = node.get_child_at_index(i)
                        if child:
                            queue.append(child)
                except GLib.Error:
                    continue
        return None

    def op_field(self, args):
        if not self.atspi:
            return None
        Atspi = self.atspi
        pid = int(args.get("pid", 0))
        same = args.get("same")
        node = self.find_focused(pid)
        if not node:
            return None
        try:
            state = node.get_state_set()
            if node.get_role() == Atspi.Role.PASSWORD_TEXT:
                return None
            if not state.contains(Atspi.StateType.EDITABLE) or not state.contains(Atspi.StateType.SHOWING):
                return None
            if same is not None:
                prior = self.lookup(int(same))
                if not prior or prior[0] != node:
                    return None
            text_iface = node.get_text_iface()
            if not text_iface:
                return None
            count = Atspi.Text.get_character_count(text_iface)
            value = Atspi.Text.get_text(text_iface, 0, count) if count > 0 else ""
            start = Atspi.Text.get_caret_offset(text_iface)
            length = 0
            if Atspi.Text.get_n_selections(text_iface) > 0:
                sel = Atspi.Text.get_selection(text_iface, 0)
                start = min(sel.start_offset, sel.end_offset)
                length = abs(sel.end_offset - sel.start_offset)
            handle = int(same) if same is not None else self.remember(node, keep_field=True)
            return {"id": handle, "start": int(start), "length": int(length), "value": value or ""}
        except GLib.Error:
            return None

    def op_replace(self, args):
        handle = int(args.get("id", 0))
        start = int(args.get("start", 0))
        length = int(args.get("length", 0))
        text = args.get("text") or ""
        entry = self.lookup(handle)
        if not entry or not self.atspi:
            return False
        Atspi = self.atspi
        node = entry[0]
        try:
            editable = node.get_editable_text_iface()
            if not editable:
                return False
            if length > 0:
                if not Atspi.EditableText.delete_text(editable, start, start + length):
                    return False
            if text:
                raw = text.encode("utf-8")
                if not Atspi.EditableText.insert_text(editable, start, text, len(raw)):
                    return False
            try:
                text_iface = node.get_text_iface()
                if text_iface:
                    Atspi.Text.set_caret_offset(text_iface, start + len(text))
            except GLib.Error:
                pass
            return True
        except GLib.Error:
            return False

    def op_insert(self, args):
        pid = int(args.get("pid", 0))
        text = args.get("text") or ""
        field = self.op_field({"pid": pid})
        if not field:
            return False
        return self.op_replace({"id": field["id"], "start": field["start"], "length": field["length"], "text": text})

    def op_selection(self, args):
        pid = int(args.get("pid", 0))
        node = self.find_focused(pid)
        if not node or not self.atspi:
            return ""
        Atspi = self.atspi
        try:
            text_iface = node.get_text_iface()
            if not text_iface or Atspi.Text.get_n_selections(text_iface) <= 0:
                return ""
            sel = Atspi.Text.get_selection(text_iface, 0)
            start = min(sel.start_offset, sel.end_offset)
            end = max(sel.start_offset, sel.end_offset)
            if end <= start:
                return ""
            return Atspi.Text.get_text(text_iface, start, end) or ""
        except GLib.Error:
            return ""

    def op_password(self, args):
        pid = int(args.get("pid", 0))
        node = self.find_focused(pid)
        if not node or not self.atspi:
            return False
        try:
            return node.get_role() == self.atspi.Role.PASSWORD_TEXT
        except GLib.Error:
            return False

    def op_tabs(self, args):
        if not self.atspi:
            return False
        Atspi = self.atspi
        pid = int(args.get("pid", 0))
        title = args.get("title") or ""
        win = self.pick_window(pid, title)
        if not win:
            return False
        queue = deque([win])
        seen = 0
        while queue and seen < 600:
            node = queue.popleft()
            seen += 1
            if not node:
                continue
            try:
                if node.get_role() == Atspi.Role.PAGE_TAB_LIST:
                    for i in range(node.get_child_count()):
                        child = node.get_child_at_index(i)
                        if child and child.get_role() == Atspi.Role.PAGE_TAB:
                            return True
                for i in range(node.get_child_count()):
                    child = node.get_child_at_index(i)
                    if child:
                        queue.append(child)
            except GLib.Error:
                continue
        return False

    def capture_image(self, x, y, width, height):
        if WAYLAND:
            if portal.can_stream():
                remote = self.ensure_remote(screen=True, pointer=True)
                image = remote.capture()
            else:
                image = portal.screenshot()
            iw, ih = image.get_width(), image.get_height()
            cx = max(0, min(iw - 1, int(round(x))))
            cy = max(0, min(ih - 1, int(round(y))))
            cw = max(1, min(iw - cx, int(round(width)))) if width > 0 else iw
            ch = max(1, min(ih - cy, int(round(height)))) if height > 0 else ih
            if cx != 0 or cy != 0 or cw != iw or ch != ih:
                image = image.new_subpixbuf(cx, cy, cw, ch).copy()
            return image
        root = Gdk.get_default_root_window()
        if not root:
            raise RuntimeError("The X11 desktop could not be captured.")
        rw, rh = root.get_width(), root.get_height()
        cx = max(0, min(rw - 1, int(round(x))))
        cy = max(0, min(rh - 1, int(round(y))))
        cw = max(1, min(rw - cx, int(round(width)))) if width > 0 else rw
        ch = max(1, min(rh - cy, int(round(height)))) if height > 0 else rh
        image = Gdk.pixbuf_get_from_window(root, cx, cy, cw, ch)
        if not image:
            raise RuntimeError("The X11 desktop could not be captured.")
        return image

    def op_capture(self, args):
        x = float(args.get("x", 0))
        y = float(args.get("y", 0))
        width = float(args.get("width", 0))
        height = float(args.get("height", 0))
        want_png = bool(args.get("png", False))
        image = self.capture_image(x, y, width, height)
        if want_png:
            ok, data = image.save_to_bufferv("png", [], [])
            if not ok:
                raise RuntimeError("Could not encode PNG screenshot.")
            return {
                "png": base64.b64encode(data).decode("ascii"),
                "width": image.get_width(),
                "height": image.get_height(),
            }
        sample = pixbuf_to_sample(image)
        iw, ih = image.get_width(), image.get_height()
        scale = min(1.0, 1600.0 / max(1, iw, ih))
        if scale < 1.0:
            jpeg_img = image.scale_simple(max(1, round(iw * scale)), max(1, round(ih * scale)), GdkPixbuf.InterpType.BILINEAR)
        else:
            jpeg_img = image
        ok, jpeg = jpeg_img.save_to_bufferv("jpeg", ["quality"], ["85"])
        if not ok:
            raise RuntimeError("Could not encode JPEG screenshot.")
        return {
            "jpeg": base64.b64encode(jpeg).decode("ascii"),
            "sample": base64.b64encode(sample).decode("ascii"),
        }

    def op_pointer(self, args):
        remote = self.ensure_remote(screen=True, pointer=True)
        remote.pointer_event(
            args.get("kind", "move"),
            float(args.get("x", 0)),
            float(args.get("y", 0)),
            float(args.get("width", 1)),
            float(args.get("height", 1)),
            int(args.get("button", 1)),
            int(args.get("up", 0)),
            int(args.get("right", 0)),
        )
        return True

    def op_key(self, args):
        remote = self.ensure_remote(screen=False, pointer=False)
        remote.key_event(int(args.get("symbol", 0)), int(args.get("modifiers", 0)), bool(args.get("down", True)))
        return True

    def op_rune(self, args):
        remote = self.ensure_remote(screen=False, pointer=False)
        remote.rune_event(int(args.get("rune", 0)))
        return True

    def op_media(self, args):
        method = {
            "PlayPause": "PlayPause",
            "Stop": "Stop",
            "NextTrack": "Next",
            "PreviousTrack": "Previous",
        }.get(args.get("key", "PlayPause"), "PlayPause")
        try:
            bus = Gio.bus_get_sync(Gio.BusType.SESSION)
            names = bus.call_sync(
                "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                "ListNames", None, None, Gio.DBusCallFlags.NONE, 1500, None
            ).unpack()[0]
        except GLib.Error:
            return False
        players = [name for name in names if name.startswith("org.mpris.MediaPlayer2.")]
        if not players:
            return False
        chosen = players[0]
        for name in players:
            try:
                status = bus.call_sync(
                    name, "/org/mpris/MediaPlayer2", "org.freedesktop.DBus.Properties",
                    "Get", GLib.Variant("(ss)", ("org.mpris.MediaPlayer2.Player", "PlaybackStatus")),
                    None, Gio.DBusCallFlags.NONE, 1000, None
                ).unpack()[0]
                if status == "Playing":
                    chosen = name
                    break
            except GLib.Error:
                continue
        try:
            bus.call_sync(
                chosen, "/org/mpris/MediaPlayer2", "org.mpris.MediaPlayer2.Player",
                method, None, None, Gio.DBusCallFlags.NONE, 1500, None
            )
            return True
        except GLib.Error:
            return False

    def close(self):
        if self.remote:
            self.remote.close()
            self.remote = None


def main():
    Gdk.init([])
    helper = Helper()
    try:
        for line in sys.stdin:
            line = line.strip()
            if not line:
                continue
            try:
                packet = json.loads(line)
                op = packet.get("op", "")
                args = packet.get("args") or {}
                fn = getattr(helper, f"op_{op}", None)
                if fn is None:
                    out = {"error": f"Unknown helper operation: {op}"}
                else:
                    out = {"result": fn(args)}
            except Exception as exc:
                out = {"error": str(exc)}
            sys.stdout.write(json.dumps(out) + "\n")
            sys.stdout.flush()
    finally:
        helper.close()


if __name__ == "__main__":
    main()
