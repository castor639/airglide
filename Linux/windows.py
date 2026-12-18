"""Permissions/First-Run, Settings (Models), Voice Preferences, and Rules & Memory windows."""
import gi
gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk, Pango


def wrap_label(text, width=56, bold=False, dim=False, size_pt=None):
    lbl = Gtk.Label(xalign=0, wrap=True, max_width_chars=width)
    lbl.set_line_wrap_mode(Pango.WrapMode.WORD_CHAR)
    escaped = GLib.markup_escape_text(text or "")
    if size_pt and bold:
        lbl.set_markup(f'<span size="{int(size_pt * 1024)}" weight="bold">{escaped}</span>')
    elif bold:
        lbl.set_markup(f"<b>{escaped}</b>")
    elif size_pt:
        lbl.set_markup(f'<span size="{int(size_pt * 1024)}">{escaped}</span>')
    else:
        lbl.set_text(text or "")
    if dim:
        lbl.get_style_context().add_class("dim-label")
    return lbl


class PermissionsWindow(Gtk.Window):
    """First-run welcome and Linux desktop permissions status window."""

    def __init__(self, send_cmd):
        super().__init__(title="Welcome to Airglide")
        self.send_cmd = send_cmd
        self.started = False
        self.set_default_size(640, 560)
        self.set_position(Gtk.WindowPosition.CENTER)
        self.connect("delete-event", self._on_delete)
        self.connect("focus-in-event", lambda _w, _e: self.send_cmd("permissions-refresh") or False)

        outer = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=0)
        self.add(outer)
        scroll = Gtk.ScrolledWindow()
        scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        self.body = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10, margin=20)
        scroll.add(self.body)
        outer.pack_start(scroll, True, True, 0)

        outer.pack_start(Gtk.Separator(), False, False, 0)
        self.footer = Gtk.Box(spacing=10, margin=14)
        outer.pack_end(self.footer, False, False, 0)

    def _on_delete(self, *_):
        self.send_cmd("permissions-finish", {"started": self.started})
        return True

    def update(self, data):
        self.set_title(data.get("title") or "Welcome to Airglide")
        for box in (self.body, self.footer):
            for child in box.get_children():
                child.destroy()

        self.body.pack_start(wrap_label(data.get("heading", ""), bold=True, size_pt=18), False, False, 0)
        self.body.pack_start(wrap_label(data.get("subheading", ""), dim=True), False, False, 0)
        self.body.pack_start(wrap_label(data.get("howTo", ""), dim=True), False, False, 0)

        for ex in data.get("examples") or []:
            self.body.pack_start(wrap_label(f"•  {ex}", width=60), False, False, 0)

        self.body.pack_start(Gtk.Separator(), False, False, 6)
        self.body.pack_start(wrap_label(data.get("sectionHeading", "Permissions"), bold=True, size_pt=12), False, False, 0)

        for row in data.get("rows") or []:
            card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=3)
            top = Gtk.Box(spacing=8)
            caption = wrap_label(f"{row['label']}  ·  {row['purpose']}", width=44)
            top.pack_start(caption, True, True, 0)
            state_lbl = Gtk.Label(label=row["state"])
            top.pack_start(state_lbl, False, False, 0)
            if row.get("actionLabel"):
                btn = Gtk.Button(label=row["actionLabel"])
                btn.set_sensitive(not row.get("busy"))
                kind = row["kind"]
                if row.get("opensSettings"):
                    btn.connect("clicked", lambda _b, k=kind: self.send_cmd("permissions-settings", {"kind": k}))
                elif row["actionLabel"] == "Relaunch":
                    btn.connect("clicked", lambda _b: self.send_cmd("permissions-relaunch"))
                else:
                    btn.connect("clicked", lambda _b, k=kind: self.send_cmd("permissions-request", {"kind": k}))
                top.pack_end(btn, False, False, 0)
            card.pack_start(top, False, False, 0)
            if row.get("hint"):
                card.pack_start(wrap_label(row["hint"], width=62, dim=True), False, False, 0)
            self.body.pack_start(card, False, False, 2)

        self.body.pack_start(Gtk.Separator(), False, False, 6)
        model_row = Gtk.Box(spacing=10)
        model_text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
        model_text.pack_start(wrap_label(data.get("modelHeading", "Model"), bold=True), False, False, 0)
        model_text.pack_start(wrap_label(data.get("modelNote", ""), width=48, dim=True), False, False, 0)
        model_row.pack_start(model_text, True, True, 0)
        model_btn = Gtk.Button(label="Models…" if data.get("hasModel") else "Add a model…")
        model_btn.connect("clicked", lambda _b: self.send_cmd("open-settings"))
        model_row.pack_end(model_btn, False, False, 0)
        self.body.pack_start(model_row, False, False, 0)

        if data.get("status"):
            self.body.pack_start(wrap_label(data["status"], dim=True), False, False, 0)

        expander = Gtk.Expander(label="More options")
        exp_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6, margin=6)
        auto = Gtk.CheckButton(label="Run desktop actions without asking each time")
        auto.set_active(bool(data.get("automatic")))
        auto.connect("toggled", lambda cb: self.send_cmd("permissions-automatic", {"value": cb.get_active()}))
        exp_box.pack_start(auto, False, False, 0)
        exp_box.pack_start(
            wrap_label(
                "Applies to every model with desktop actions enabled. It can open apps, click, scroll and type in your active window. Use Stop to cancel.",
                width=58,
                dim=True,
            ),
            False,
            False,
            0,
        )
        expander.add(exp_box)
        expander.set_expanded(bool(data.get("automatic")))
        self.body.pack_start(expander, False, False, 0)

        self.footer.pack_start(wrap_label(data.get("again", ""), width=44, dim=True), True, True, 0)
        refresh_btn = Gtk.Button(label="Refresh")
        refresh_btn.connect("clicked", lambda _b: self.send_cmd("permissions-refresh"))
        self.footer.pack_end(refresh_btn, False, False, 0)
        proceed = Gtk.Button(label="Start" if data.get("firstRun") else "Close")
        proceed.get_style_context().add_class("suggested-action")
        proceed.connect("clicked", self._finish)
        self.footer.pack_end(proceed, False, False, 0)

        self.show_all()
        self.present()

    def _finish(self, *_):
        self.started = True
        self.send_cmd("permissions-finish", {"started": True})


class SettingsWindow(Gtk.Window):
    """Models and provider discovery settings window."""

    def __init__(self, send_cmd):
        super().__init__(title="Airglide Settings")
        self.send_cmd = send_cmd
        self.syncing = False
        self.discover_timer = None
        self.set_default_size(820, 640)
        self.set_position(Gtk.WindowPosition.CENTER)
        self.connect("delete-event", self._on_delete)

        root = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        self.add(root)
        main = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL)
        root.pack_start(main, True, True, 0)

        # Left sidebar
        side_scroll = Gtk.ScrolledWindow()
        side_scroll.set_size_request(210, -1)
        side_scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        self.sidebar = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6, margin=12)
        side_scroll.add(self.sidebar)
        main.pack_start(side_scroll, False, False, 0)
        main.pack_start(Gtk.Separator(orientation=Gtk.Orientation.VERTICAL), False, False, 0)

        # Right form
        form_scroll = Gtk.ScrolledWindow()
        form_scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        self.form = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10, margin=18)
        form_scroll.add(self.form)
        main.pack_start(form_scroll, True, True, 0)

        # Persistent inputs so typing never loses focus across state updates
        self.heading_lbl = wrap_label("Model", bold=True, size_pt=16)
        self.delete_btn = Gtk.Button(label="Delete model")
        self.delete_btn.connect("clicked", lambda _b: self.send_cmd("settings-delete"))
        top = Gtk.Box(spacing=8)
        top.pack_start(self.heading_lbl, True, True, 0)
        top.pack_end(self.delete_btn, False, False, 0)
        self.form.pack_start(top, False, False, 0)

        self.name_entry = self._entry("Name (optional)", "name")
        self.kind_combo = Gtk.ComboBoxText()
        self.kind_combo.connect("changed", self._on_kind)
        self._field("Provider", self.kind_combo)
        self.endpoint_entry = self._entry("Endpoint", "endpoint")

        self.key_entry = Gtk.Entry()
        self.key_entry.set_visibility(False)
        self.key_entry.set_placeholder_text("Blank keeps saved key")
        self.key_entry.connect("changed", self._on_key)
        self._field("API key", self.key_entry)
        self.key_status_lbl = wrap_label("", width=56, dim=True)
        self.form.pack_start(self.key_status_lbl, False, False, 0)
        self.remove_key_cb = Gtk.CheckButton(label="Remove saved key")
        self.remove_key_cb.connect("toggled", lambda cb: self._emit_edit(remove=cb.get_active()))
        self.form.pack_start(self.remove_key_cb, False, False, 0)

        # Discovery & candidates box
        self.discovery_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        self.form.pack_start(self.discovery_box, False, False, 4)

        self.model_entry = self._entry("Model ID", "model")

        # Capabilities
        self.screen_cb = Gtk.CheckButton(label="Share screen context with this model")
        self.screen_cb.connect("toggled", lambda cb: self._emit_edit(usesScreen=cb.get_active()))
        self.actions_cb = Gtk.CheckButton(label="Allow desktop actions (clicks, scrolling, typing)")
        self.actions_cb.connect("toggled", lambda cb: self._emit_edit(allowActions=cb.get_active()))
        self.form.pack_start(self.screen_cb, False, False, 0)
        self.form.pack_start(self.actions_cb, False, False, 0)

        self.warnings_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
        self.form.pack_start(self.warnings_box, False, False, 0)

        # Custom JSON adapter fields
        self.custom_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        self.auth_header_entry = self._entry("Auth header", "authHeader", parent=self.custom_box)
        self.bearer_cb = Gtk.CheckButton(label="Prefix key with Bearer")
        self.bearer_cb.connect("toggled", lambda cb: self._emit_edit(bearer=cb.get_active()))
        self.custom_box.pack_start(self.bearer_cb, False, False, 0)
        self.response_path_entry = self._entry("JSON response path", "responsePath", parent=self.custom_box)
        self.form.pack_start(self.custom_box, False, False, 0)

        # Test / probe row
        probe_row = Gtk.Box(spacing=8)
        self.probe_btn = Gtk.Button(label="Test model")
        self.probe_btn.connect("clicked", lambda _b: self.send_cmd("settings-probe"))
        probe_row.pack_start(self.probe_btn, False, False, 0)
        self.probe_lbl = wrap_label("", width=44, dim=True)
        probe_row.pack_start(self.probe_lbl, True, True, 0)
        self.form.pack_start(probe_row, False, False, 6)

        # Footer
        root.pack_start(Gtk.Separator(), False, False, 0)
        footer = Gtk.Box(spacing=8, margin=12)
        self.error_lbl = wrap_label("", width=44)
        footer.pack_start(self.error_lbl, True, True, 0)
        cancel_btn = Gtk.Button(label="Cancel")
        cancel_btn.connect("clicked", lambda _b: self.send_cmd("settings-close"))
        footer.pack_end(cancel_btn, False, False, 0)
        save_btn = Gtk.Button(label="Save and Use")
        save_btn.get_style_context().add_class("suggested-action")
        save_btn.connect("clicked", lambda _b: self.send_cmd("settings-save"))
        footer.pack_end(save_btn, False, False, 0)
        root.pack_end(footer, False, False, 0)

    def _field(self, title, widget, parent=None):
        target = parent if parent is not None else self.form
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
        box.pack_start(wrap_label(title, bold=True), False, False, 0)
        box.pack_start(widget, False, False, 0)
        target.pack_start(box, False, False, 0)
        return widget

    def _entry(self, title, key, parent=None):
        entry = Gtk.Entry()
        entry.connect("changed", lambda e: self._emit_edit(**{key: e.get_text()}))
        return self._field(title, entry, parent=parent)

    def _emit_edit(self, **kwargs):
        if self.syncing:
            return
        self.send_cmd("settings-edit", kwargs)

    def _on_kind(self, combo):
        if self.syncing:
            return
        kind = combo.get_active_id()
        if kind:
            self.send_cmd("settings-provider", {"kind": kind})

    def _on_key(self, entry):
        if self.syncing:
            return
        text = entry.get_text()
        self.send_cmd("settings-edit", {"key": text})
        if self.discover_timer:
            GLib.source_remove(self.discover_timer)
            self.discover_timer = None
        if text.strip():
            self.discover_timer = GLib.timeout_add(750, self._trigger_discover)

    def _trigger_discover(self):
        self.discover_timer = None
        self.send_cmd("settings-discover")
        return False

    def _on_delete(self, *_):
        if self.discover_timer:
            GLib.source_remove(self.discover_timer)
            self.discover_timer = None
        self.send_cmd("settings-close")
        return True

    def _set_text(self, entry, text):
        if entry.get_text() != text:
            entry.set_text(text)

    def update(self, data):
        self.syncing = True
        try:
            # Sidebar
            for child in self.sidebar.get_children():
                child.destroy()
            self.sidebar.pack_start(wrap_label("Models", bold=True, size_pt=14), False, False, 4)
            for p in data.get("profiles") or []:
                prefix = "✓ " if p.get("active") else ""
                btn = Gtk.Button(label=f"{prefix}{p['title']}\n{p['kind']}")
                btn.set_relief(Gtk.ReliefStyle.NORMAL if p.get("editing") else Gtk.ReliefStyle.NONE)
                pid = p["id"]
                btn.connect("clicked", lambda _b, i=pid: self.send_cmd("settings-select", {"id": i}))
                self.sidebar.pack_start(btn, False, False, 0)
            add_btn = Gtk.Button(label="+ Add Model")
            add_btn.connect("clicked", lambda _b: self.send_cmd("settings-new"))
            self.sidebar.pack_start(add_btn, False, False, 4)
            self.sidebar.pack_start(Gtk.Separator(), False, False, 6)
            voice_btn = Gtk.Button(label="Voice…")
            voice_btn.connect("clicked", lambda _b: self.send_cmd("open-voice"))
            self.sidebar.pack_start(voice_btn, False, False, 0)

            draft = data["draft"]
            self.heading_lbl.set_markup(
                f'<span size="{16 * 1024}" weight="bold">{GLib.markup_escape_text(draft["name"] or draft["model"] or "Add Model")}</span>'
            )
            self.delete_btn.set_visible(not data.get("isNew"))

            self.kind_combo.remove_all()
            for kind in data.get("kinds") or []:
                self.kind_combo.append(kind, kind)
            self.kind_combo.set_active_id(draft["kind"])

            self._set_text(self.name_entry, draft.get("name") or "")
            self._set_text(self.endpoint_entry, draft.get("endpoint") or "")
            self._set_text(self.model_entry, draft.get("model") or "")
            if not data.get("hasKey") and self.key_entry.get_text():
                self.key_entry.set_text("")
            self.remove_key_cb.set_active(bool(data.get("removeKey")))
            self.remove_key_cb.set_visible(bool(data.get("canRemoveKey")))
            status = data.get("keyStatus") or ""
            if data.get("keyringMissing"):
                status = (status + "\n" + data["keyringMissing"]).strip()
            self.key_status_lbl.set_text(status)

            self.screen_cb.set_active(bool(draft.get("usesScreen")))
            self.actions_cb.set_active(bool(draft.get("allowActions")))
            self.actions_cb.set_sensitive(bool(draft.get("usesScreen")))

            is_custom = draft["kind"] == "Custom JSON"
            self.custom_box.set_visible(is_custom)
            if is_custom:
                self._set_text(self.auth_header_entry, draft.get("authHeader") or "")
                self.bearer_cb.set_active(bool(draft.get("bearer")))
                self._set_text(self.response_path_entry, draft.get("responsePath") or "")

            # Discovery section
            for child in self.discovery_box.get_children():
                child.destroy()
            disc = data.get("discovery") or {}
            disc_row = Gtk.Box(spacing=8)
            disc_btn = Gtk.Button(label="List models")
            disc_btn.set_sensitive(disc.get("kind") != "discovering")
            disc_btn.connect("clicked", lambda _b: self.send_cmd("settings-discover"))
            disc_row.pack_start(disc_btn, False, False, 0)
            if disc.get("kind") == "discovering":
                stop_btn = Gtk.Button(label="Stop")
                stop_btn.connect("clicked", lambda _b: self.send_cmd("settings-cancel-async"))
                disc_row.pack_start(stop_btn, False, False, 0)
            if disc.get("message"):
                disc_row.pack_start(wrap_label(disc["message"], width=42, dim=True), True, True, 0)
            self.discovery_box.pack_start(disc_row, False, False, 0)
            rec = disc.get("recommendation")
            if rec:
                rec_btn = Gtk.Button(label=f"Use recommended: {rec['modelId']}")
                rec_btn.connect("clicked", lambda _b: self.send_cmd("settings-recommend"))
                self.discovery_box.pack_start(rec_btn, False, False, 0)
            cands = disc.get("candidates") or []
            if cands:
                combo = Gtk.ComboBoxText()
                for c in cands[:60]:
                    suffix = " (vision)" if c.get("vision") else ""
                    combo.append(c["id"], f"{c['name']}{suffix}")
                if draft.get("model"):
                    combo.set_active_id(draft["model"])
                combo.connect("changed", lambda cb: self._select_candidate(cb))
                self.discovery_box.pack_start(combo, False, False, 0)

            for child in self.warnings_box.get_children():
                child.destroy()
            for w in data.get("warnings") or []:
                self.warnings_box.pack_start(wrap_label("⚠  " + w, width=54, dim=True), False, False, 0)

            probe = data.get("probe") or {}
            self.probe_btn.set_sensitive(probe.get("kind") != "probing")
            self.probe_lbl.set_text(probe.get("message") or "")
            self.error_lbl.set_markup(
                f'<span foreground="#C62828">{GLib.markup_escape_text(data.get("error") or "")}</span>'
            )
        finally:
            self.syncing = False
        self.show_all()
        if not data.get("canRemoveKey"):
            self.remove_key_cb.hide()
        if data.get("isNew"):
            self.delete_btn.hide()
        if data["draft"]["kind"] != "Custom JSON":
            self.custom_box.hide()
        self.present()

    def _select_candidate(self, combo):
        if self.syncing:
            return
        cid = combo.get_active_id()
        if cid:
            self.send_cmd("settings-candidate", {"id": cid})


class VoiceWindow(Gtk.Window):
    """Spoken replies and ElevenLabs / local speech preferences."""

    def __init__(self, send_cmd):
        super().__init__(title="Airglide Voice")
        self.send_cmd = send_cmd
        self.syncing = False
        self.set_default_size(580, 560)
        self.set_position(Gtk.WindowPosition.CENTER)
        self.connect("delete-event", self._on_delete)

        root = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        self.add(root)
        scroll = Gtk.ScrolledWindow()
        scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        form = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10, margin=18)
        scroll.add(form)
        root.pack_start(scroll, True, True, 0)

        form.pack_start(wrap_label("Voice", bold=True, size_pt=16), False, False, 0)
        self.enabled_cb = Gtk.CheckButton(label="Speak replies")
        self.enabled_cb.connect("toggled", lambda cb: self._edit(enabled=cb.get_active()))
        form.pack_start(self.enabled_cb, False, False, 0)

        form.pack_start(wrap_label("Read aloud", bold=True), False, False, 0)
        self.mode_combo = Gtk.ComboBoxText()
        self.mode_combo.connect("changed", lambda cb: self._edit(mode=cb.get_active_id()))
        form.pack_start(self.mode_combo, False, False, 0)

        self.fallback_cb = Gtk.CheckButton(label="Use local speech (espeak-ng) when ElevenLabs key is missing")
        self.fallback_cb.connect("toggled", lambda cb: self._edit(fallback=cb.get_active()))
        form.pack_start(self.fallback_cb, False, False, 0)

        form.pack_start(wrap_label("ElevenLabs API key · Blank keeps saved key", bold=True), False, False, 4)
        self.key_entry = Gtk.Entry()
        self.key_entry.set_visibility(False)
        self.key_entry.connect("changed", lambda e: self._edit(key=e.get_text()))
        form.pack_start(self.key_entry, False, False, 0)

        self.remove_cb = Gtk.CheckButton(label="Remove saved key")
        self.remove_cb.connect("toggled", lambda cb: self._edit(remove=cb.get_active()))
        form.pack_start(self.remove_cb, False, False, 0)

        form.pack_start(wrap_label("Voice ID", bold=True), False, False, 0)
        id_row = Gtk.Box(spacing=8)
        self.voice_id_entry = Gtk.Entry()
        self.voice_id_entry.connect("changed", lambda e: self._edit(voiceId=e.get_text()))
        id_row.pack_start(self.voice_id_entry, True, True, 0)
        self.load_btn = Gtk.Button(label="Load voices")
        self.load_btn.connect("clicked", lambda _b: self.send_cmd("voice-load"))
        id_row.pack_end(self.load_btn, False, False, 0)
        form.pack_start(id_row, False, False, 0)

        self.voices_combo = Gtk.ComboBoxText()
        self.voices_combo.connect("changed", lambda cb: self._edit(voiceId=cb.get_active_id()))
        form.pack_start(self.voices_combo, False, False, 0)

        form.pack_start(wrap_label("Speech model", bold=True), False, False, 0)
        self.model_combo = Gtk.ComboBoxText()
        self.model_combo.connect("changed", lambda cb: self._edit(model=cb.get_active_id()))
        form.pack_start(self.model_combo, False, False, 0)

        self.preview_btn = Gtk.Button(label="▶  Preview voice")
        self.preview_btn.set_halign(Gtk.Align.START)
        self.preview_btn.connect("clicked", lambda _b: self.send_cmd("voice-preview"))
        form.pack_start(self.preview_btn, False, False, 6)

        root.pack_start(Gtk.Separator(), False, False, 0)
        footer = Gtk.Box(spacing=8, margin=12)
        self.stop_btn = Gtk.Button(label="Stop")
        self.stop_btn.connect("clicked", lambda _b: self.send_cmd("voice-cancel-op"))
        footer.pack_start(self.stop_btn, False, False, 0)
        self.error_lbl = wrap_label("", width=36)
        footer.pack_start(self.error_lbl, True, True, 0)
        cancel_btn = Gtk.Button(label="Cancel")
        cancel_btn.connect("clicked", lambda _b: self.send_cmd("voice-close"))
        footer.pack_end(cancel_btn, False, False, 0)
        self.save_btn = Gtk.Button(label="Save Voice")
        self.save_btn.get_style_context().add_class("suggested-action")
        self.save_btn.connect("clicked", lambda _b: self.send_cmd("voice-save"))
        footer.pack_end(self.save_btn, False, False, 0)
        root.pack_end(footer, False, False, 0)

    def _on_delete(self, *_):
        self.send_cmd("voice-close")
        return True

    def _edit(self, **kwargs):
        if self.syncing:
            return
        self.send_cmd("voice-edit", kwargs)

    def update(self, data):
        self.syncing = True
        try:
            self.enabled_cb.set_active(bool(data.get("enabled")))
            self.fallback_cb.set_active(bool(data.get("fallback")))
            self.remove_cb.set_active(bool(data.get("removeKey")))
            self.mode_combo.remove_all()
            for m in data.get("modes") or []:
                self.mode_combo.append(m["id"], m["title"])
            self.mode_combo.set_active_id(data.get("mode"))

            vid = data.get("voiceId") or ""
            if self.voice_id_entry.get_text() != vid:
                self.voice_id_entry.set_text(vid)

            voices = data.get("voices") or []
            self.voices_combo.remove_all()
            for v in voices:
                self.voices_combo.append(v["id"], v["name"])
            if voices:
                self.voices_combo.set_active_id(vid)

            self.model_combo.remove_all()
            for m in data.get("models") or []:
                self.model_combo.append(m["id"], m["title"])
            self.model_combo.set_active_id(data.get("model"))

            busy = bool(data.get("busy"))
            self.stop_btn.set_visible(busy)
            self.save_btn.set_sensitive(not busy)
            self.load_btn.set_sensitive(not busy)
            self.preview_btn.set_sensitive(not busy)
            self.error_lbl.set_markup(
                f'<span foreground="#C62828">{GLib.markup_escape_text(data.get("error") or "")}</span>'
            )
        finally:
            self.syncing = False
        self.show_all()
        if not data.get("busy"):
            self.stop_btn.hide()
        if not (data.get("voices") or []):
            self.voices_combo.hide()
        self.present()


class RulesWindow(Gtk.Window):
    """Rules & Preferences editor and session Memory viewer."""

    def __init__(self, send_cmd):
        super().__init__(title="Airglide Rules")
        self.send_cmd = send_cmd
        self.editing_id = None
        self.sound_cues = []
        self.set_default_size(680, 620)
        self.set_position(Gtk.WindowPosition.CENTER)
        self.connect("delete-event", self._on_delete)

        notebook = Gtk.Notebook(margin=12)
        self.add(notebook)

        # Tab 1: Rules
        rules_tab = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10, margin=12)
        notebook.append_page(rules_tab, Gtk.Label(label="Rules & Preferences"))

        self.conflict_lbl = wrap_label("", width=60)
        rules_tab.pack_start(self.conflict_lbl, False, False, 0)

        scroll = Gtk.ScrolledWindow()
        scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        self.rules_list = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6, margin=6)
        scroll.add(self.rules_list)
        rules_tab.pack_start(scroll, True, True, 0)

        rules_tab.pack_start(Gtk.Separator(), False, False, 4)

        pickers = Gtk.Box(spacing=8)
        self.when_combo = Gtk.ComboBoxText()
        self.when_combo.connect("changed", lambda _c: self._sync_editor())
        pickers.pack_start(self.when_combo, True, True, 0)
        self.scope_combo = Gtk.ComboBoxText()
        self.scope_combo.append("durable", "Durable")
        self.scope_combo.append("session", "This session")
        self.scope_combo.set_active_id("durable")
        pickers.pack_end(self.scope_combo, False, False, 0)
        rules_tab.pack_start(pickers, False, False, 0)

        self.detail_entry = Gtk.Entry(placeholder_text="Phrase or app name")
        rules_tab.pack_start(self.detail_entry, False, False, 0)

        self.task_entry = Gtk.Entry(placeholder_text="Instruction or action to run")
        self.task_entry.connect("activate", lambda _e: self._save_rule())
        rules_tab.pack_start(self.task_entry, False, False, 0)

        btn_row = Gtk.Box(spacing=8)
        new_btn = Gtk.Button(label="New Rule")
        new_btn.connect("clicked", lambda _b: self._reset_editor())
        btn_row.pack_start(new_btn, False, False, 0)
        self.save_btn = Gtk.Button(label="Add Rule")
        self.save_btn.get_style_context().add_class("suggested-action")
        self.save_btn.connect("clicked", lambda _b: self._save_rule())
        btn_row.pack_end(self.save_btn, False, False, 0)
        rules_tab.pack_start(btn_row, False, False, 0)

        # Tab 2: Memory
        mem_tab = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10, margin=12)
        notebook.append_page(mem_tab, Gtk.Label(label="Memory"))
        mem_scroll = Gtk.ScrolledWindow()
        mem_scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        self.memory_list = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6, margin=6)
        mem_scroll.add(self.memory_list)
        mem_tab.pack_start(mem_scroll, True, True, 0)
        reset_btn = Gtk.Button(label="Reset Airglide’s memory")
        reset_btn.set_halign(Gtk.Align.START)
        reset_btn.connect("clicked", lambda _b: self.send_cmd("memory-reset"))
        mem_tab.pack_end(reset_btn, False, False, 0)

    def _on_delete(self, *_):
        self.send_cmd("rules-close")
        return True

    def _reset_editor(self):
        self.editing_id = None
        self.when_combo.set_active_id("instruction")
        self.scope_combo.set_active_id("durable")
        self.detail_entry.set_text("")
        self.task_entry.set_text("")
        self.save_btn.set_label("Add Rule")
        self._sync_editor()

    def _sync_editor(self):
        when = self.when_combo.get_active_id() or "instruction"
        self.detail_entry.set_visible(when in ("phrase", "app"))

    def _load_rule(self, rule):
        self.editing_id = rule["id"]
        if rule["triggerKind"] == "sound" and rule.get("soundCue"):
            self.when_combo.set_active_id("sound:" + rule["soundCue"])
        else:
            self.when_combo.set_active_id(rule["triggerKind"])
        self.scope_combo.set_active_id(rule.get("scope", "durable"))
        self.detail_entry.set_text(rule.get("triggerDetail") or "")
        self.task_entry.set_text(rule.get("task") or "")
        self.save_btn.set_label("Save Changes")
        self._sync_editor()
        self.task_entry.grab_focus()

    def _save_rule(self):
        when = self.when_combo.get_active_id() or "instruction"
        payload = {
            "id": self.editing_id,
            "scope": self.scope_combo.get_active_id() or "durable",
            "triggerDetail": self.detail_entry.get_text().strip(),
            "task": self.task_entry.get_text().strip(),
        }
        if when.startswith("sound:"):
            payload["triggerKind"] = "sound"
            payload["soundCue"] = when.split(":", 1)[1]
        else:
            payload["triggerKind"] = when
        if not payload["task"]:
            return
        self.send_cmd("rule-save", payload)
        self._reset_editor()

    def update(self, data):
        cues = data.get("soundCues") or []
        if cues != self.sound_cues:
            self.sound_cues = cues
            current = self.when_combo.get_active_id() or "instruction"
            self.when_combo.remove_all()
            self.when_combo.append("instruction", "Custom instruction (each request)")
            self.when_combo.append("phrase", "I say or type")
            self.when_combo.append("app", "I switch to an app")
            for cue in cues:
                self.when_combo.append("sound:" + cue["id"], cue["label"])
            self.when_combo.set_active_id(current)

        conflicts = data.get("conflicts") or []
        self.conflict_lbl.set_text("\n".join("⚠  " + c for c in conflicts))
        self.conflict_lbl.set_visible(bool(conflicts))

        for child in self.rules_list.get_children():
            child.destroy()
        rules = data.get("rules") or []
        if not rules:
            self.rules_list.pack_start(wrap_label("No rules yet. Add one below.", dim=True), False, False, 4)
        for rule in rules:
            row = Gtk.Box(spacing=8)
            cb = Gtk.CheckButton()
            cb.set_active(bool(rule.get("enabled")))
            rid = rule["id"]
            cb.connect("toggled", lambda w, i=rid: self.send_cmd("rule-toggle", {"id": i, "enabled": w.get_active()}))
            row.pack_start(cb, False, False, 0)
            row.pack_start(wrap_label(rule["summary"], width=44), True, True, 0)
            edit_btn = Gtk.Button(label="Edit")
            edit_btn.connect("clicked", lambda _b, r=rule: self._load_rule(r))
            row.pack_end(edit_btn, False, False, 0)
            del_btn = Gtk.Button(label="Delete")
            del_btn.connect("clicked", lambda _b, i=rid: self.send_cmd("rule-delete", {"id": i}))
            row.pack_end(del_btn, False, False, 0)
            self.rules_list.pack_start(row, False, False, 2)

        for child in self.memory_list.get_children():
            child.destroy()
        memories = data.get("memories") or []
        counts = data.get("markerCounts") or []
        if not memories and not counts:
            self.memory_list.pack_start(wrap_label("Nothing stored in memory for this session.", dim=True), False, False, 4)
        for m in memories:
            self.memory_list.pack_start(wrap_label(f"{m['kind']} · {m['key']}: {m['value']}", width=56), False, False, 2)
        for c in counts:
            self.memory_list.pack_start(wrap_label(f"Speech marker · {c['label']}: {c['count']}", width=56), False, False, 2)

        self.show_all()
        self._sync_editor()
        if not conflicts:
            self.conflict_lbl.hide()
        self.present()
