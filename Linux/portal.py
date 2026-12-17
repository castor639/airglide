"""Short-lived xdg-desktop-portal requests. Never persist a control grant."""
import os
import uuid

import gi
from gi.repository import Gio, GLib, GdkPixbuf

BUS = "org.freedesktop.portal.Desktop"
ROOT = "/org/freedesktop/portal/desktop"
PORTAL = "org.freedesktop.portal."
FLAGS = Gio.DBusCallFlags.NONE
V = GLib.Variant


def token():
    return "airglide_" + uuid.uuid4().hex


def bus_call(bus, interface, method, args, path=ROOT):
    return bus.call_sync(BUS, path, PORTAL + interface, method, args, None, FLAGS, 5000, None)


def request(bus, interface, method, signature, *args, **options):
    """Subscribe before calling. A fast portal can respond before the method returns."""
    handle = token()
    options["handle_token"] = V("s", handle)
    sender = bus.get_unique_name()[1:].replace(".", "_")
    path = f"{ROOT}/request/{sender}/{handle}"
    loop = GLib.MainLoop()
    replies = []

    def received(_bus, _sender, _path, _iface, _signal, params):
        replies.append(params.unpack())
        loop.quit()

    subscription = bus.signal_subscribe(BUS, PORTAL + "Request", "Response", path,
                                        None, Gio.DBusSignalFlags.NONE, received)
    try:
        result = bus_call(bus, interface, method, V(f"({signature}a{{sv}})", (*args, options)))
        if result.unpack()[0] != path:
            raise RuntimeError("This desktop portal does not support request handles.")
        timer = GLib.timeout_add_seconds(120, loop.quit)
        loop.run()
        if not replies:
            bus_call(bus, "Request", "Close", None, path)
            raise RuntimeError("The desktop permission request timed out.")
        GLib.source_remove(timer)
        code, data = replies[0]
        if code:
            raise RuntimeError("Desktop permission was declined or unavailable.")
        return data
    finally:
        bus.signal_unsubscribe(subscription)


def screenshot():
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    data = request(bus, "Screenshot", "Screenshot", "s", "", interactive=V("b", True))
    location = Gio.File.new_for_uri(data["uri"])
    if not location.is_native():
        raise RuntimeError("The screenshot portal did not return a local image.")
    return GdkPixbuf.Pixbuf.new_from_file(location.get_path())


def can_stream():
    try:
        gi.require_version("Gst", "1.0")
        from gi.repository import Gst
        Gst.init(None)
        return all(Gst.ElementFactory.find(name) for name in ("pipewiresrc", "videoconvert", "appsink"))
    except (ImportError, ValueError, GLib.Error):
        return False


class Remote:
    """One portal grant. A read-only ScreenCast never requests input devices."""

    def __init__(self, screen, pointer=False, control=True):
        if screen and not can_stream():
            raise RuntimeError("Install the GStreamer PipeWire and base plugins, or turn off desktop control.")
        interface = "RemoteDesktop" if control else "ScreenCast"
        self.bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        self.path = request(self.bus, interface, "CreateSession", "",
                            session_handle_token=V("s", token()))["session_handle"]
        self.pipeline = self.fd = self.size = None
        try:
            if control:
                request(self.bus, interface, "SelectDevices", "o", self.path,
                        types=V("u", 3 if screen else 2 if pointer else 1))
            if screen:
                request(self.bus, "ScreenCast", "SelectSources", "o", self.path,
                        types=V("u", 1), multiple=V("b", False))
            data = request(self.bus, interface, "Start", "os", self.path, "")
            self.devices = data.get("devices", 0)
            if screen:
                if len(data.get("streams", [])) != 1:
                    raise RuntimeError("Select exactly one monitor for desktop control.")
                self.node, meta = data["streams"][0]
                self.size = meta.get("logical_size") or meta.get("size")
                self.start_video(meta.get("pipewire-serial"))
        except Exception:
            self.close()
            raise

    def start_video(self, serial):
        gi.require_version("Gst", "1.0")
        from gi.repository import Gst
        Gst.init(None)
        self.gst = Gst
        result, fds = self.bus.call_with_unix_fd_list_sync(
            BUS, ROOT, PORTAL + "ScreenCast", "OpenPipeWireRemote", V("(oa{sv})", (self.path, {})),
            None, FLAGS, 5000, None, None)
        self.fd = fds.get(result.unpack()[0])
        self.pipeline = Gst.parse_launch(
            "pipewiresrc name=source ! videoconvert ! video/x-raw,format=RGB ! "
            "appsink name=frame max-buffers=1 drop=true sync=false")
        source = self.pipeline.get_by_name("source")
        source.set_property("fd", self.fd)
        if serial and source.find_property("target-object"):
            source.set_property("target-object", str(serial))
        else:
            source.set_property("path", str(self.node))
        self.pipeline.set_state(Gst.State.PLAYING)

    def capture(self):
        sink = self.pipeline.get_by_name("frame")
        sample = sink.emit("try-pull-sample", 4 * self.gst.SECOND)
        if not sample:
            raise RuntimeError("No PipeWire frame arrived. Check screen sharing and GStreamer.")
        caps = sample.get_caps().get_structure(0)
        w, h = caps.get_value("width"), caps.get_value("height")
        buf = sample.get_buffer()
        stride = buf.get_size() // h
        if stride < 3 * w:
            raise RuntimeError("Unsupported screen format.")
        return GdkPixbuf.Pixbuf.new_from_bytes(
            GLib.Bytes.new(buf.extract_dup(0, buf.get_size())), GdkPixbuf.Colorspace.RGB, False, 8, w, h, stride)

    def send(self, name, signature, *args):
        bus_call(self.bus, "RemoteDesktop", "Notify" + name,
                 V(f"(oa{{sv}}{signature})", (self.path, {}, *args)))

    def chord(self, symbols):
        if not (self.devices & 1):
            raise RuntimeError("The portal did not grant keyboard control.")
        pressed = []
        try:
            for symbol in symbols:
                self.send("KeyboardKeysym", "iu", symbol, 1)
                pressed.append(symbol)
        finally:
            for symbol in reversed(pressed):
                self.send("KeyboardKeysym", "iu", symbol, 0)

    def pointer(self, point, wheel):
        if not (self.devices & 2):
            raise RuntimeError("The portal did not grant pointer control.")
        if point is not None:
            if not self.size:
                raise RuntimeError("The desktop did not report monitor coordinates. Use a named button.")
            self.send("PointerMotionAbsolute", "udd", self.node, *point)
        if wheel:
            self.send("PointerAxisDiscrete", "ui", 0, -wheel)
        else:
            self.send("PointerButton", "iu", 0x110, 1)
            self.send("PointerButton", "iu", 0x110, 0)

    def close(self):
        if self.pipeline:
            self.pipeline.set_state(self.gst.State.NULL)
            self.pipeline = None
        if self.fd is not None:
            os.close(self.fd)
            self.fd = None
        if self.path:
            try:
                bus_call(self.bus, "Session", "Close", None, self.path)
            except GLib.Error:
                pass  # The user can revoke a session in the shell.
            self.path = None
