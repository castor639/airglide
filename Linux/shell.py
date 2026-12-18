"""Private pipe to airglide-core, display topology reading, and desktop RPC handlers."""
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import threading

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, Gio, GLib, Gtk

BASE = Path(__file__).resolve().parent
CORE = BASE / "lib/airglide-core"
VOICE = Path(os.getenv("XDG_DATA_HOME") or Path.home() / ".local/share") / "airglide/voice"


def read_displays():
    """Read connected monitors from GDK as Airglide DisplayDescriptor payloads."""
    display = Gdk.Display.get_default()
    if display is None:
        return [{
            "id": 1,
            "bounds": {"x": 0, "y": 0, "width": 1280, "height": 800},
            "frame": {"x": 0, "y": 0, "width": 1280, "height": 800},
            "primary": True,
            "scale": 1.0,
            "name": "Display 1",
        }]
    count = display.get_n_monitors()
    results = []
    for index in range(count):
        monitor = display.get_monitor(index)
        if monitor is None:
            continue
        geo = monitor.get_geometry()
        work = monitor.get_workarea()
        scale = float(monitor.get_scale_factor() or 1)
        model = monitor.get_model() or f"Display {index + 1}"
        results.append({
            "id": index + 1,
            "bounds": {"x": geo.x, "y": geo.y, "width": max(1, geo.width), "height": max(1, geo.height)},
            "frame": {"x": work.x, "y": work.y, "width": max(1, work.width), "height": max(1, work.height)},
            "primary": bool(monitor.is_primary()),
            "scale": scale,
            "name": model,
        })
    if results and not any(item["primary"] for item in results):
        results[0]["primary"] = True
    return results


def launch_desktop_app(app_id):
    """Launch an installed .desktop entry with a startup notification context."""
    info = Gio.DesktopAppInfo.new(app_id)
    if info is None:
        for candidate in Gio.AppInfo.get_all():
            if candidate.get_id() == app_id:
                info = candidate
                break
    if info is None:
        return False
    display = Gdk.Display.get_default()
    context = display.get_app_launch_context() if display else None
    try:
        return bool(info.launch([], context))
    except GLib.Error:
        return False


def open_path_or_uri(target):
    """Open a local file or URL with the desktop's default app and return that app's name."""
    if not target:
        return None
    is_uri = "://" in target
    uri = target if is_uri else Path(target).resolve().as_uri()
    app_name = None
    try:
        if not is_uri:
            content_type, _uncertain = Gio.content_type_guess(target, None)
            info = Gio.AppInfo.get_default_for_type(content_type, False)
            if info:
                app_name = info.get_display_name() or info.get_name()
        else:
            scheme = target.split("://", 1)[0]
            info = Gio.AppInfo.get_default_for_uri_scheme(scheme)
            if info:
                app_name = info.get_display_name() or info.get_name()
    except GLib.Error:
        app_name = None
    try:
        Gio.AppInfo.launch_default_for_uri(uri, None)
        return app_name or "default app"
    except GLib.Error:
        return None


def play_outside(uri):
    """Plays a clip in ffplay, which comes with ffmpeg, or else in the desktop's video player."""
    path = Gio.File.new_for_uri(uri).get_path()
    player = shutil.which("ffplay")
    if player and path:
        try:
            subprocess.Popen([player, "-autoexit", "-loglevel", "error", path], start_new_session=True,
                             stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            return True
        except OSError:
            pass
    try:
        return bool(Gio.AppInfo.launch_default_for_uri(uri, None))
    except GLib.Error:
        return False


def reveal_file(path):
    """Show a file selected in the desktop file manager via FileManager1, or open its folder."""
    if not path:
        return False
    full = Path(path).resolve()
    uri = full.as_uri()
    try:
        bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        bus.call_sync(
            "org.freedesktop.FileManager1",
            "/org/freedesktop/FileManager1",
            "org.freedesktop.FileManager1",
            "ShowItems",
            GLib.Variant("(ass)", ([uri], "")),
            None,
            Gio.DBusCallFlags.NONE,
            2500,
            None,
        )
        return True
    except GLib.Error:
        folder = full.parent if full.is_file() else full
        try:
            Gio.AppInfo.launch_default_for_uri(folder.as_uri(), None)
            return True
        except GLib.Error:
            return False


def open_desktop_settings(pane):
    """Best-effort launch of the desktop's sound, keyboard or privacy settings."""
    pane = (pane or "").lower()
    panel = "sound" if "mic" in pane else "keyboard" if pane == "keyboard" else "privacy"
    kde = {"sound": "kcm_pulseaudio", "keyboard": "kcm_keys"}.get(panel, "")
    candidates = [
        ["gnome-control-center", panel],
        ["systemsettings5", kde],
        ["systemsettings", kde],
        ["pavucontrol"] if panel == "sound" else ["xfce4-keyboard-settings"] if panel == "keyboard" else [],
        ["xfce4-settings-manager"],
    ]
    for command in filter(None, candidates):
        exe = shutil.which(command[0])
        if exe:
            args = [part for part in command[1:] if part]
            try:
                subprocess.Popen([exe, *args], start_new_session=True)
                return True
            except OSError:
                continue
    return False


def pick_movie_dialog(parent):
    """Ask the person to choose a local video file."""
    dialog = Gtk.FileChooserDialog(
        title="Choose a video",
        transient_for=parent,
        action=Gtk.FileChooserAction.OPEN,
    )
    dialog.add_buttons(
        Gtk.STOCK_CANCEL, Gtk.ResponseType.CANCEL,
        Gtk.STOCK_OPEN, Gtk.ResponseType.OK,
    )
    video_filter = Gtk.FileFilter()
    video_filter.set_name("Video files")
    video_filter.add_mime_type("video/*")
    dialog.add_filter(video_filter)
    any_filter = Gtk.FileFilter()
    any_filter.set_name("All files")
    any_filter.add_pattern("*")
    dialog.add_filter(any_filter)
    chosen = None
    try:
        if dialog.run() == Gtk.ResponseType.OK:
            chosen = dialog.get_filename()
    finally:
        dialog.destroy()
    return chosen


class CoreBridge:
    """Owns the private airglide-core child process and delivers events on the GTK main loop."""

    def __init__(self, extra_args=None, on_event=None, on_ask=None, on_exit=None):
        self.extra_args = list(extra_args or [])
        self.on_event = on_event
        self.on_ask = on_ask
        self.on_exit = on_exit
        self.proc = None
        self.temp = None
        self._write_lock = threading.Lock()
        self._stopped = False

    def start(self):
        if self.proc is not None:
            return
        if not CORE.is_file():
            raise RuntimeError("Build the Linux package first, then start its airglide launcher.")
        self.temp = tempfile.TemporaryDirectory(prefix="airglide-")
        env = dict(
            os.environ,
            TMPDIR=self.temp.name,
            AIRGLIDE_SHELL_PID=str(os.getpid()),
            AIRGLIDE_PYTHON=sys.executable,
            PATH=str(VOICE) + os.pathsep + os.environ.get("PATH", ""),
        )
        self.proc = subprocess.Popen(
            [str(CORE), *self.extra_args],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            encoding="utf-8",
            start_new_session=True,
            env=env,
        )
        threading.Thread(target=self._read_loop, daemon=True, name="core-stdout").start()

    def _read_loop(self):
        proc = self.proc
        try:
            for line in proc.stdout:
                line = line.strip()
                if not line:
                    continue
                try:
                    packet = json.loads(line)
                except json.JSONDecodeError:
                    continue
                GLib.idle_add(self._deliver, packet)
        except (OSError, ValueError):
            pass
        if not self._stopped and self.on_exit:
            GLib.idle_add(self.on_exit)

    def _deliver(self, packet):
        if self._stopped:
            return False
        if "ask" in packet:
            req_id = packet["ask"]
            name = packet.get("name", "")
            data = packet.get("data")
            try:
                value = self.on_ask(name, data) if self.on_ask else None
            except Exception:
                value = None
            self.reply(req_id, value)
        elif "event" in packet and self.on_event:
            self.on_event(packet["event"], packet.get("data"))
        return False

    def send(self, cmd, data=None):
        payload = {"cmd": cmd}
        if data is not None:
            payload["data"] = data
        self._write(payload)

    def reply(self, req_id, value):
        self._write({"reply": req_id, "value": value})

    def _write(self, payload):
        proc = self.proc
        if proc is None or proc.poll() is not None:
            return
        line = json.dumps(payload) + "\n"
        with self._write_lock:
            try:
                proc.stdin.write(line)
                proc.stdin.flush()
            except (OSError, ValueError):
                pass

    def stop(self):
        self._stopped = True
        proc, self.proc = self.proc, None
        if proc is not None:
            try:
                if proc.poll() is None:
                    self._write_quit(proc)
                    try:
                        proc.wait(timeout=1.5)
                    except subprocess.TimeoutExpired:
                        try:
                            os.killpg(proc.pid, signal.SIGTERM)
                        except ProcessLookupError:
                            pass
                        try:
                            proc.wait(timeout=2)
                        except subprocess.TimeoutExpired:
                            try:
                                os.killpg(proc.pid, signal.SIGKILL)
                            except ProcessLookupError:
                                pass
            finally:
                for stream in (proc.stdin, proc.stdout):
                    try:
                        if stream:
                            stream.close()
                    except OSError:
                        pass
        if self.temp is not None:
            self.temp.cleanup()
            self.temp = None

    @staticmethod
    def _write_quit(proc):
        try:
            proc.stdin.write('{"cmd":"quit"}\n')
            proc.stdin.flush()
        except (OSError, ValueError):
            pass
