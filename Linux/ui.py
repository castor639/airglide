"""GTK stays on the main thread. Only the private worker and keyring run off it."""
import base64
import os
from pathlib import Path
import subprocess
import threading
from urllib.parse import urlsplit

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, GdkPixbuf, Gio, GLib, Gtk

import audio
import dialogs
import engine
from desktop import Desktop, marked, scaled


def delay(ms):
    loop = GLib.MainLoop()
    GLib.timeout_add(ms, loop.quit)
    loop.run()


def off_thread(fn):
    loop = GLib.MainLoop()
    results = []

    def run():
        try:
            results.append(fn())
        except Exception as exc:
            results.append(exc)
        finally:
            GLib.idle_add(loop.quit)

    threading.Thread(target=run, daemon=True).start()
    loop.run()
    if isinstance(results[0], Exception):
        raise results[0]
    return results[0]


def encode(data):
    return base64.b64encode(data).decode("ascii")


def button(title, fn, tip=None):
    widget = Gtk.Button(label=title)
    widget.connect("clicked", lambda _: fn())
    if tip:
        widget.set_tooltip_text(tip)
    return widget


def open_file(path):
    Gio.AppInfo.launch_default_for_uri(Path(path).as_uri(), None)


class Assistant(Gtk.ApplicationWindow):
    def __init__(self, app):
        super().__init__(application=app, title="Airglide", default_width=560, default_height=440)
        self.desktop = Desktop()
        self.worker = engine.Engine()
        self.settings = engine.load()
        self.key = ""
        self.history = []
        self.busy = self.cancelled = self.closing = False
        self.recording = self.speaker = self.last = None
        self.connect("delete-event", self.on_close)
        self.connect("key-press-event", self.on_key)
        self.set_icon_from_file(str(engine.BASE / "airglide.svg"))
        self.header = Gtk.HeaderBar(title="Airglide", show_close_button=True)
        self.set_titlebar(self.header)
        self.options = button("Settings", self.configure)
        self.header.pack_end(self.options)
        self.clear = button("New", self.reset, "Clear this conversation and its working state")
        self.header.pack_start(self.clear)
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10, margin=14)
        self.add(box)
        self.scroll = Gtk.ScrolledWindow()
        self.scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        self.feed = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12, margin=4)
        self.scroll.add(self.feed)
        self.feed.connect("size-allocate", self.scroll_end)
        box.pack_start(self.scroll, True, True, 0)
        row = Gtk.Box(spacing=6)
        self.entry = Gtk.Entry(placeholder_text="Ask Airglide or type help", max_length=16000)
        self.entry.connect("activate", lambda _: self.submit())
        row.pack_start(self.entry, True, True, 0)
        self.send = button("Ask", self.submit)
        self.send.get_style_context().add_class("suggested-action")
        row.pack_end(self.send, False, False, 0)
        self.mic = button("Talk", self.record, "Start or finish a local voice request")
        row.pack_end(self.mic, False, False, 0)
        box.pack_start(row, False, False, 0)
        foot = Gtk.Box(spacing=10)
        self.share = Gtk.CheckButton(label="Share screen")
        self.share.set_tooltip_text("Preview each screenshot before sending it for this request")
        foot.pack_start(self.share, False, False, 0)
        self.table = button("Chart clipboard", lambda: self.submit(table=True), "Read a copied table locally")
        foot.pack_start(self.table, False, False, 0)
        self.status = dialogs.label("")
        foot.pack_start(self.status, True, True, 0)
        self.stop = button("Stop", self.cancel)
        foot.pack_end(self.stop, False, False, 0)
        box.pack_start(foot, False, False, 0)
        self.welcome()
        self.entry.grab_focus()
        self.show_all()
        self.idle()

    def scroll_end(self, *_):
        adj = self.scroll.get_vadjustment()
        adj.set_value(max(0, adj.get_upper() - adj.get_page_size()))

    def welcome(self):
        self.line("Ready on Linux", "Try “calculate 24*7” or “draw a clock”. Use Settings for a local or cloud model.")

    def line(self, who, text, style=None, image=None, file=None):
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5)
        caption = dialogs.label(who)
        caption.get_style_context().add_class("dim-label")
        box.add(caption)
        body = dialogs.label(text, 64)
        body.set_selectable(True)
        if style:
            rules = ["padding: 12px", "border-radius: 12px",
                     f"color: {style['color']}", f"background-color: {style['background']}",
                     f"font-size: {style['size'] * 100:.0f}%"]
            if style.get("bold"):
                rules.append("font-weight: bold")
            if style.get("italic"):
                rules.append("font-style: italic")
            if style.get("underline"):
                rules.append("text-decoration: underline")
            css = Gtk.CssProvider()
            css.load_from_data(("label {" + ";".join(rules) + ";}").encode())
            body.get_style_context().add_provider(css, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
        box.add(body)
        if image:
            box.add(Gtk.Image.new_from_pixbuf(scaled(image, (470, 300))))
        if file:
            link = button("Open " + Path(file).name, lambda: self.reveal(file))
            link.set_halign(Gtk.Align.START)
            box.add(link)
        self.feed.pack_start(box, False, False, 0)
        box.show_all()
        return box

    def reveal(self, path):
        try:
            open_file(path)
        except GLib.Error as exc:
            dialogs.error(self, exc)

    def reset(self):
        self.silence()
        self.worker.stop()
        self.history.clear()
        self.last = None
        for child in self.feed.get_children():
            child.destroy()
        self.welcome()
        self.idle()

    def configure(self):
        result = dialogs.settings(self, self.settings, self.worker)
        if result:
            self.settings, new_key, keep = result
            self.key = new_key or (self.key if keep else "")
            self.history.clear()
            self.idle()

    def active(self, status):
        self.busy = True
        self.cancelled = False
        for widget in (self.entry, self.options, self.clear, self.share, self.table, self.send, self.mic):
            widget.set_sensitive(False)
        self.status.set_text(status)
        self.stop.set_sensitive(True)

    def idle(self):
        self.busy = False
        self.header.set_subtitle(self.settings["model"] or self.settings["kind"])
        for widget in (self.entry, self.options, self.clear, self.share, self.table, self.send, self.mic):
            widget.set_sensitive(True)
        self.status.set_text("Wayland" if self.desktop.wayland else "X11")
        self.stop.set_sensitive(self.speaker is not None)
        self.entry.grab_focus()

    def silence(self):
        if self.speaker:
            if self.speaker.poll() is None:
                self.speaker.terminate()
            self.speaker.wait()
            self.speaker = None

    def cancel(self):
        self.cancelled = True
        self.silence()
        if self.recording:
            try:
                self.recording.finish()
            except RuntimeError:
                pass
            self.recording = None
            self.mic.set_label("Talk")
            self.idle()
        elif self.busy:
            self.worker.stop()
            self.worker = engine.Engine()
            self.history.clear()
        self.stop.set_sensitive(False)

    def on_close(self, *_):
        self.closing = True
        self.cancel()
        self.desktop.close()
        self.worker.stop()
        if self.busy:
            self.hide()
            return True
        return False

    def on_key(self, _window, key):
        if key.keyval == Gdk.KEY_Escape:
            self.cancel()
            return True
        return False

    def record(self):
        try:
            if not self.recording:
                if not Path(self.settings["whisper"]).is_file():
                    raise RuntimeError("Choose a whisper.cpp model in Settings before recording.")
                self.silence()
                recording = self.recording = audio.Recorder()
                self.active("Listening…")
                self.mic.set_label("Finish")
                self.mic.set_sensitive(True)

                def check():
                    if self.recording is not recording:
                        return False
                    if not recording.reader.is_alive():
                        self.record()
                        return False
                    return True

                GLib.timeout_add(200, check)
                return
            recording, self.recording = self.recording, None
            self.mic.set_label("Talk")
            self.mic.set_sensitive(False)
            data = recording.finish()
            self.status.set_text("Transcribing…")
            text = self.call("transcribe", model=self.settings["whisper"], language=self.settings["language"],
                             audio=encode(data))["transcript"]
            if not text:
                raise RuntimeError("No speech detected.")
            self.idle()
            self.entry.set_text(text)
            self.submit()
        except Exception as exc:
            self.failed(exc)

    def call(self, op, **data):
        worker = self.worker
        result = off_thread(lambda: worker.call(op, **data))
        if self.cancelled:
            raise RuntimeError("Stopped.")
        return result

    def failed(self, exc):
        self.desktop.close()
        if self.closing:
            self.destroy()
            return
        self.present()
        self.line("Airglide", "Stopped." if self.cancelled else str(exc))
        self.idle()

    def submit(self, table=False):
        if self.busy:
            return
        self.silence()
        words = self.entry.get_text().strip()
        if table:
            words = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).wait_for_text() or ""
            if not words or len(words) > 16000:
                self.line("Airglide", "Copy a short table with a label and number in each row first.")
                return
        elif not words:
            return
        else:
            self.entry.set_text("")
        self.active("Working…")
        self.line("You", "Chart clipboard" if table else words)
        share = self.share.get_active()
        self.share.set_active(False)
        try:
            packet = self.call("table" if table else "local", words=words)
            if packet.get("needsModel"):
                packet = self.ask(words, share)
                if packet.get("message"):
                    self.history.extend([words, packet["message"]])
                    self.history = self.history[-12:]
            elif "input" in packet:
                self.act(packet, None)
                packet = {"message": "Action performed."}
            self.present()
            self.show_answer(packet)
            self.idle()
        except Exception as exc:
            self.failed(exc)
        finally:
            self.desktop.close()

    def show_answer(self, packet):
        if packet.get("dismiss"):
            if self.last:
                self.last.destroy()
                self.last = None
            return
        if "reveal" in packet:
            self.reveal(packet["reveal"])
            return
        image, file = packet.get("image"), packet.get("file")
        if packet.get("preview"):
            loader = GdkPixbuf.PixbufLoader.new()
            loader.write(base64.b64decode(packet["preview"]))
            loader.close()
            image = loader.get_pixbuf()
        elif file and file.endswith((".png", ".svg")):
            image = GdkPixbuf.Pixbuf.new_from_file_at_scale(file, 470, 300, True)
        if packet.get("replace") and self.last:
            self.last.destroy()
        message = packet["message"]
        self.last = self.line("Airglide", message, packet.get("style"), image, file)
        if self.settings["speak"] and message:
            self.speaker = audio.speak(message)

    def ask(self, words, share):
        profile = dict(self.settings, screenContext=share)
        if profile["kind"] == "Offline preview":
            raise RuntimeError("Choose a model in Settings, or type help for offline tools.")
        if profile["remember"] and not self.key:
            self.key = off_thread(lambda: engine.secret(profile, "lookup"))
        done = []
        for _ in range(6):
            image = None
            if share:
                self.hide()
                delay(350)
                image = self.desktop.capture(profile["control"])
                host = urlsplit(profile["endpoint"]).netloc
                if not dialogs.confirm(self, "Share this screenshot?", f"Send this image to {host} for the current request?",
                                       "Send image", image):
                    raise RuntimeError("Screenshot withheld.")
                self.present()
            if self.cancelled:
                raise RuntimeError("Stopped.")
            self.status.set_text("Asking model…")
            jpeg = scaled(image, (1600, 1200)).save_to_bufferv("jpeg", ["quality"], ["85"])[1] if image else b""
            packet = self.call("model", words=words, profile=profile, key=self.key, image=encode(jpeg),
                               previous=self.history, performed=done)
            if "mark" in packet:
                step = packet["mark"]
                return {"message": step["message"] or "Here", "image": marked(image, step)}
            if "review" in packet:
                step = packet["review"]
                summary = (step["title"] or step["action"])[:120] + "\n\n" + packet["summary"]
                if not dialogs.confirm(self, "Save a local file?", summary, "Save"):
                    raise RuntimeError("File creation declined.")
                return self.call("approve")
            if "input" not in packet:
                return packet
            self.act(packet, image)
            done.append(packet["input"])
            if not share:
                return {"message": "Action performed."}
            delay(400)
        return {"message": "Stopped after six approved actions. Check the result before continuing."}

    def act(self, packet, image):
        if not self.settings["control"]:
            raise RuntimeError("Enable reviewed desktop actions in Settings first.")
        step = packet["input"]
        self.hide()
        delay(320)
        target = self.desktop.target(step)
        detail = step["label"]
        if step["action"] == "click" and step.get("text"):
            detail = "Click “" + step["text"] + "”"
        preview = marked(image, step) if step.get("x") is not None else None
        if not dialogs.confirm(self, "Review desktop action", f"{detail}\n\nTarget window or app\n{target.name}", image=preview):
            raise RuntimeError("Action declined.")
        delay(320)
        if self.cancelled:
            raise RuntimeError("Stopped.")
        self.desktop.perform(packet, target, image)
