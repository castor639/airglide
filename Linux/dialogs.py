"""GTK prompts use literal text for all model, window and file names."""
import subprocess

from gi.repository import Gtk, GLib, Pango

import engine
from desktop import scaled


def label(text, width=50):
    widget = Gtk.Label(label=text, xalign=0, wrap=True, max_width_chars=width)
    widget.set_line_wrap_mode(Pango.WrapMode.WORD_CHAR)
    return widget


def error(parent, message):
    dialog = Gtk.MessageDialog(transient_for=parent, modal=True, message_type=Gtk.MessageType.WARNING,
                               buttons=Gtk.ButtonsType.CLOSE, text="Airglide")
    dialog.format_secondary_text(str(message))
    dialog.run()
    dialog.destroy()


def confirm(parent, title, detail, button="Allow once", image=None):
    dialog = Gtk.Dialog(title=title, transient_for=parent, modal=True)
    dialog.set_keep_above(True)
    dialog.add_button("Cancel", Gtk.ResponseType.CANCEL)
    allow = dialog.add_button(button, Gtk.ResponseType.OK)
    dialog.set_default_response(Gtk.ResponseType.CANCEL)
    area = dialog.get_content_area()
    area.set_border_width(16)
    area.set_spacing(14)
    area.add(label(title))
    if image:
        area.add(Gtk.Image.new_from_pixbuf(scaled(image, (640, 350))))
    message = label(detail, 62)
    message.set_selectable(True)
    # Never hide a long review or its buttons below the desktop.
    view = Gtk.ScrolledWindow(min_content_width=420, max_content_height=105 if image else 240,
                              propagate_natural_height=True)
    view.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
    view.add(message)
    area.add(view)
    # Keep keystrokes intended for the preceding window from approving a new action.
    allow.set_sensitive(False)
    timer = GLib.timeout_add(700, lambda: allow.set_sensitive(True))
    dialog.show_all()
    try:
        return dialog.run() == Gtk.ResponseType.OK
    finally:
        if not allow.get_sensitive():
            GLib.source_remove(timer)
        dialog.destroy()


def settings(parent, current, worker):
    dialog = Gtk.Dialog(title="Airglide settings", transient_for=parent, modal=True)
    dialog.add_button("Cancel", Gtk.ResponseType.CANCEL)
    dialog.add_button("Save", Gtk.ResponseType.OK).get_style_context().add_class("suggested-action")
    notebook = Gtk.Notebook(margin=12)
    dialog.get_content_area().add(notebook)

    def page(name):
        grid = Gtk.Grid(row_spacing=10, column_spacing=14, margin=16)
        notebook.append_page(grid, Gtk.Label(label=name))
        return grid

    grid, row = page("Model"), 0

    def field(title, widget):
        nonlocal row
        grid.attach(Gtk.Label(label=title, xalign=0), 0, row, 1, 1)
        grid.attach(widget, 1, row, 1, 1)
        row += 1
        return widget

    def entry(title, name):
        return field(title, Gtk.Entry(text=current.get(name, ""), width_chars=42, hexpand=True))

    def check(title, name):
        return field("", Gtk.CheckButton(label=title, active=current.get(name, False)))

    kind = field("Provider", Gtk.ComboBoxText())
    for provider in engine.ENDPOINTS:
        kind.append(provider, provider)
    kind.set_active_id(current["kind"])
    endpoint = entry("Endpoint", "endpoint")
    model = entry("Model ID", "model")
    path = entry("JSON response path", "path")
    key = entry("API key", "key")
    key.set_visibility(False)
    key.set_placeholder_text("Blank keeps the key for this endpoint")
    remember = check("Save key in the system keyring", "remember")
    forget = check("Forget this endpoint’s key", "forget")
    tip = label("For a local server choose OpenAI compatible, then enter its chat completions URL and model ID.", 54)
    tip.set_width_chars(48)
    grid.attach(tip, 0, row, 2, 1)
    grid, row = page("Desktop & voice"), 0
    control = check("Allow desktop actions after review", "control")
    speak = check("Speak answers aloud", "speak")
    whisper = field("Whisper model", Gtk.FileChooserButton(title="Choose a whisper.cpp model"))
    if current["whisper"]:
        whisper.set_filename(current["whisper"])
    language = entry("Voice language", "language")
    language.set_placeholder_text("Optional language code such as en or ko")
    note = label("Talk uses a local whisper-cli installation. Each screenshot and desktop action needs your approval.", 52)
    note.set_width_chars(44)
    grid.attach(note, 0, row, 2, 1)

    def update(combo, reset=True):
        name = combo.get_active_id()
        for widget in (endpoint, model, key, remember, forget):
            widget.set_sensitive(bool(engine.ENDPOINTS[name]))
        path.set_sensitive(name == "Custom JSON")
        if reset:
            endpoint.set_text(engine.ENDPOINTS[name])
            key.set_text("")
            model.set_text("")
            remember.set_active(False)
            forget.set_active(False)

    def endpoint_changed(_entry):
        key.set_text("")
        remember.set_active(False)
        forget.set_active(False)

    endpoint.connect("changed", endpoint_changed)
    kind.connect("changed", update)
    update(kind, False)
    dialog.show_all()
    try:
        while dialog.run() == Gtk.ResponseType.OK:
            data = dict(kind=kind.get_active_id(), endpoint=endpoint.get_text().strip(),
                        model=model.get_text().strip(), path=path.get_text().strip(),
                        control=control.get_active(), speak=speak.get_active(),
                        whisper=whisper.get_filename() or "", language=language.get_text().strip(),
                        remember=remember.get_active())
            same = engine.account(data) == engine.account(current)
            value = key.get_text().strip()
            try:
                if data["kind"] != "Offline preview":
                    worker.call("validate", profile=data)
                if forget.get_active():
                    if data["remember"] or (same and current["remember"]):
                        engine.secret(data, "clear")
                    data["remember"] = False
                    value = ""
                elif data["remember"] and value:
                    engine.secret(data, "store", value)
                elif same and current["remember"] and not data["remember"]:
                    engine.secret(current, "clear")
                engine.save(data)
                return data, value, same and not forget.get_active()
            except (RuntimeError, OSError, ValueError, subprocess.SubprocessError) as exc:
                error(dialog, exc)
    finally:
        dialog.destroy()
    return None
