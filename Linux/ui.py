"""GTK 3 desktop shell for Airglide: floating assistant bars, review panels, tray menu and window orchestration."""
import math
import os
from pathlib import Path
import sys
import time

try:
    import cairo
    HAS_CAIRO = True
except ImportError:
    cairo = None
    HAS_CAIRO = False

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, GdkPixbuf, Gio, GLib, Gtk, Pango

import overlays
import shell
import windows

BAR_CSS = b"""
.airglide-pill {
    background-color: rgba(250, 252, 255, 0.95);
    border: 1px solid rgba(20, 34, 54, 0.16);
    border-radius: 16px;
    padding: 4px 8px;
    color: #171A20;
}
.airglide-status {
    background-color: rgba(246, 248, 252, 0.94);
    border: 1px solid rgba(20, 34, 54, 0.12);
    border-radius: 14px;
    padding: 4px 10px;
    color: #28303C;
}
.airglide-review {
    background-color: #FFFFFF;
    border: 1px solid rgba(20, 34, 54, 0.18);
    border-radius: 16px;
    padding: 14px;
    color: #171A20;
}
.airglide-reply {
    border: 1px solid rgba(20, 34, 54, 0.12);
    border-radius: 14px;
    padding: 10px 14px;
}
.airglide-entry {
    background: transparent;
    border: none;
    box-shadow: none;
    font-size: 15px;
    color: #171A20;
}
.airglide-icon-btn {
    border-radius: 10px;
    padding: 4px 8px;
}
.airglide-allow-btn {
    background-color: #15171C;
    color: #FFFFFF;
    border-radius: 10px;
    padding: 6px 12px;
}
.airglide-close {
    background-image: none;
    background-color: #000000;
    color: #FFFFFF;
    border: 1px solid #FFFFFF;
    border-radius: 9px;
    box-shadow: none;
    text-shadow: none;
    min-width: 17px;
    min-height: 17px;
    padding: 0;
    font-size: 11px;
}
"""


def install_css():
    provider = Gtk.CssProvider()
    provider.load_from_data(BAR_CSS)
    screen = Gdk.Screen.get_default()
    if screen:
        Gtk.StyleContext.add_provider_for_screen(screen, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)


class MarkWidget(Gtk.Box):
    """The Airglide two-stroke mark, using Cairo when available or the packaged SVG otherwise."""

    def __init__(self, size=62):
        super().__init__()
        self.side = size
        self.level = 0.0
        self.busy = False
        self.listening = False
        self.hovered = False
        self.phase = 0.0
        self.set_size_request(size, size)
        if HAS_CAIRO:
            self.canvas = Gtk.DrawingArea()
            self.canvas.set_size_request(size, size)
            self.canvas.connect("draw", self.on_draw)
            self.pack_start(self.canvas, True, True, 0)
        else:
            self.canvas = None
            icon = shell.BASE / "airglide.svg"
            if icon.is_file():
                pixbuf = GdkPixbuf.Pixbuf.new_from_file_at_scale(str(icon), size - 8, size - 8, True)
                self.pack_start(Gtk.Image.new_from_pixbuf(pixbuf), True, True, 0)
            else:
                self.pack_start(Gtk.Label(label="Airglide"), True, True, 0)

    def set_visual_state(self, busy, listening, level=None):
        self.busy = busy
        self.listening = listening
        if level is not None:
            self.level = max(0.0, min(1.0, float(level)))
        if self.canvas:
            self.canvas.queue_draw()

    def queue_draw(self):
        if self.canvas:
            self.canvas.queue_draw()
        else:
            super().queue_draw()

    def on_draw(self, widget, cr):
        if not HAS_CAIRO:
            return False
        alloc = widget.get_allocation()
        w, h = alloc.width, alloc.height
        cx, cy = w / 2.0, h / 2.0
        scale = (min(w, h) / 62.0) * (1.06 if self.hovered else 1.0)
        cr.save()
        cr.translate(cx, cy)
        cr.scale(scale, scale)

        # Soft halo when listening or busy
        if self.listening or self.busy:
            radius = 25.0 + 5.0 * self.level
            if self.listening:
                cr.set_source_rgba(0.22, 0.85, 0.72, 0.22 + 0.25 * self.level)
            else:
                cr.set_source_rgba(0.22, 0.75, 0.90, 0.22)
            cr.arc(0, 0, radius, 0, 2 * math.pi)
            cr.fill()

        # Two crisp curved Airglide strokes with light contrast outline
        bend = 4.0 * self.level if self.listening else (2.0 * math.sin(self.phase) if self.busy else 0.0)
        for stroke_w, rgba in ((10.5, (1.0, 1.0, 1.0, 0.92)), (6.5, (0.08, 0.13, 0.21, 0.96))):
            cr.set_line_width(stroke_w)
            cr.set_line_cap(cairo.LINE_CAP_ROUND)
            cr.set_source_rgba(*rgba)
            # Left stroke
            cr.move_to(-12.0, -17.0)
            cr.curve_to(-16.0 - bend, -4.0, -14.0 - bend, 6.0, -8.0, 17.0)
            cr.stroke()
            # Right stroke
            cr.move_to(11.0, -17.0)
            cr.curve_to(15.0 + bend, -4.0, 13.0 + bend, 6.0, 7.0, 17.0)
            cr.stroke()
        cr.restore()
        return False


class SteadyBox(Gtk.Box):
    """A column that keeps the widest width its parts have had, so its window keeps one width."""

    def __init__(self, **kwargs):
        super().__init__(**kwargs)
        self.parts = ()
        self.width = 0

    def do_get_preferred_width(self):
        minimum, natural = Gtk.Box.do_get_preferred_width(self)
        # GTK measures only what is showing, so each part is measured while it is and the widest width stays.
        for part in self.parts:
            if part.get_visible():
                self.width = max(self.width, part.get_preferred_width()[1])
        if not self.width:
            return minimum, natural
        width = max(self.width, minimum)
        return width, width


class AssistantBar(Gtk.Window):
    """One floating assistant bar: mark, expandable composer, status, reply bubble, and review card."""

    def __init__(self, app_ctrl, worker_id, is_primary):
        super().__init__(type=Gtk.WindowType.TOPLEVEL)
        self.ctrl = app_ctrl
        self.worker_id = worker_id
        self.is_primary = is_primary
        # A Wayland desktop places the bar itself and keeps its left edge when it changes size.
        self.wayland = bool(getattr(app_ctrl, "wayland", False))
        self.syncing = False
        self.expanded = False
        self.busy = False
        self.review_id = None
        self.review_ready_at = 0.0
        self.review_timer = None
        self.drag_start = None
        self.docked_pos = None
        self.last_state = None

        self.set_title("Airglide")
        self.set_decorated(False)
        self.set_keep_above(True)
        self.set_skip_taskbar_hint(True)
        self.set_skip_pager_hint(True)
        self.set_resizable(False)
        self.see_through = False
        self.shape_pending = False
        self.passthrough = False
        if HAS_CAIRO:
            self.see_through = overlays.setup_rgba(self)
            self.connect("draw", self._draw_transparent)
        self.connect("key-press-event", self._on_key)
        self.connect("enter-notify-event", self._on_enter)
        self.connect("leave-notify-event", self._on_leave)
        self.connect("delete-event", self._on_delete)

        root = (SteadyBox if self.wayland else Gtk.Box)(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        root.set_margin_top(4)
        root.set_margin_bottom(6)
        root.set_margin_start(8)
        root.set_margin_end(8)
        self.add(root)

        # Header: the mark, with its close button over the lower left as on Windows, so showing it moves nothing.
        mark_layer = Gtk.Overlay()
        mark_layer.set_halign(Gtk.Align.CENTER)
        self.close_btn = Gtk.Button(label="×")
        self.close_btn.set_relief(Gtk.ReliefStyle.NONE)
        self.close_btn.get_style_context().add_class("airglide-close")
        self.close_btn.set_halign(Gtk.Align.START)
        self.close_btn.set_valign(Gtk.Align.END)
        self.close_btn.set_margin_bottom(8)
        self.close_btn.set_tooltip_text("Minimize Airglide" if is_primary else "Close this Airglide")
        self.close_btn.connect("clicked", self._on_close_btn)
        self.close_btn.connect("enter-notify-event", self._on_close_hover, True)
        self.close_btn.connect("leave-notify-event", self._on_close_hover, False)
        self.close_hovered = False
        self.hover_pending = False

        self.mark = MarkWidget(62)
        self.mark_box = Gtk.EventBox()
        self.mark_box.set_visible_window(False)
        # The mark draws in a window of its own, which would otherwise take its clicks.
        self.mark_box.set_above_child(True)
        self.mark_box.set_margin_start(12)
        self.mark_box.set_margin_end(12)
        self.mark_box.add(self.mark)
        self.mark_box.add_events(
            Gdk.EventMask.BUTTON_PRESS_MASK
            | Gdk.EventMask.BUTTON_RELEASE_MASK
            | Gdk.EventMask.POINTER_MOTION_MASK
            | Gdk.EventMask.ENTER_NOTIFY_MASK
            | Gdk.EventMask.LEAVE_NOTIFY_MASK
        )
        self.mark_box.connect("button-press-event", self._on_mark_press)
        self.mark_box.connect("motion-notify-event", self._on_mark_motion)
        self.mark_box.connect("button-release-event", self._on_mark_release)
        self.mark_box.connect("enter-notify-event", self._on_mark_hover, True)
        self.mark_box.connect("leave-notify-event", self._on_mark_hover, False)
        mark_layer.add(self.mark_box)
        mark_layer.add_overlay(self.close_btn)
        root.pack_start(mark_layer, False, False, 0)

        # Expandable composer pill
        self.composer = Gtk.Box(spacing=6)
        self.composer.get_style_context().add_class("airglide-pill")
        self.composer.set_halign(Gtk.Align.CENTER)
        self.entry = Gtk.Entry(placeholder_text="Ask Airglide", max_length=3000)
        self.entry.set_width_chars(32)
        self.entry.get_style_context().add_class("airglide-entry")
        self.entry.connect("changed", self._on_draft_changed)
        self.entry.connect("activate", lambda _e: self._submit())
        self.composer.pack_start(self.entry, True, True, 0)

        self.mic_btn = self._icon_btn("🎙", "Listen · Ctrl+D", lambda: self.ctrl.send("mic"))
        self.speak_btn = self._icon_btn("🔊", "Toggle spoken replies", lambda: self.ctrl.send("toggle-voice"))
        self.menu_btn = self._icon_btn("⋯", "Models and settings", self._open_model_menu)
        self.send_btn = self._icon_btn("↑", "Send", self._submit)
        for btn in (self.mic_btn, self.speak_btn, self.menu_btn, self.send_btn):
            self.composer.pack_start(btn, False, False, 0)
        root.pack_start(self.composer, False, False, 0)

        # Status pill + Stop button
        self.status_box = Gtk.Box(spacing=6)
        self.status_box.get_style_context().add_class("airglide-status")
        self.status_box.set_halign(Gtk.Align.CENTER)
        self.status_lbl = Gtk.Label(label="", xalign=0, wrap=True, max_width_chars=44)
        self.status_box.pack_start(self.status_lbl, True, True, 0)
        self.stop_btn = self._icon_btn("■", "Stop", lambda: self.ctrl.send("stop", {"id": self.worker_id}))
        self.status_box.pack_end(self.stop_btn, False, False, 0)
        root.pack_start(self.status_box, False, False, 0)

        # Heard-words line
        self.heard_lbl = Gtk.Label(label="", xalign=0.5, wrap=True, max_width_chars=48)
        self.heard_lbl.get_style_context().add_class("airglide-status")
        self.heard_lbl.set_halign(Gtk.Align.CENTER)
        root.pack_start(self.heard_lbl, False, False, 0)

        # Reply bubble
        self.reply_box = Gtk.Box(spacing=8)
        self.reply_box.get_style_context().add_class("airglide-reply")
        self.reply_box.set_halign(Gtk.Align.CENTER)
        self.reply_lbl = Gtk.Label(label="", xalign=0, wrap=True, max_width_chars=52)
        self.reply_lbl.set_line_wrap_mode(Pango.WrapMode.WORD_CHAR)
        self.reply_lbl.set_selectable(True)
        self.reply_box.pack_start(self.reply_lbl, True, True, 0)
        self.reply_close = Gtk.Button(label="×")
        self.reply_close.set_relief(Gtk.ReliefStyle.NONE)
        self.reply_close.set_valign(Gtk.Align.START)
        self.reply_close.connect("clicked", lambda _b: self.ctrl.send("dismiss-reply", {"id": self.worker_id}))
        self.reply_box.pack_end(self.reply_close, False, False, 0)
        self.reply_css = Gtk.CssProvider()
        self.reply_box.get_style_context().add_provider(self.reply_css, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
        root.pack_start(self.reply_box, False, False, 0)

        # Inline Review card (with 700ms key-guard grace period)
        self.review_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.review_box.get_style_context().add_class("airglide-review")
        self.review_box.set_size_request(380, -1)
        self.review_title = Gtk.Label(xalign=0, wrap=True, max_width_chars=46)
        self.review_target = Gtk.Label(xalign=0, wrap=True, max_width_chars=46)
        self.review_summary = Gtk.Label(xalign=0, wrap=True, max_width_chars=48)
        self.review_summary.set_line_wrap_mode(Pango.WrapMode.WORD_CHAR)
        self.review_summary.set_selectable(True)
        self.review_scope = Gtk.Label(xalign=0, wrap=True, max_width_chars=48)
        self.review_scope.get_style_context().add_class("dim-label")
        self.review_data = Gtk.Label(xalign=0, wrap=True, max_width_chars=48)
        self.review_data.get_style_context().add_class("dim-label")
        for lbl in (self.review_title, self.review_target, self.review_summary, self.review_scope, self.review_data):
            self.review_box.pack_start(lbl, False, False, 0)
        review_btns = Gtk.Box(spacing=8)
        self.decline_btn = Gtk.Button(label="Decline")
        self.decline_btn.connect("clicked", lambda _b: self.ctrl.send("review-decline"))
        review_btns.pack_start(self.decline_btn, False, False, 0)
        self.allow_app_btn = Gtk.Button(label="Allow for app")
        self.allow_app_btn.connect("clicked", self._on_approve_app)
        review_btns.pack_end(self.allow_app_btn, False, False, 0)
        self.allow_btn = Gtk.Button(label="Allow once")
        self.allow_btn.get_style_context().add_class("airglide-allow-btn")
        self.allow_btn.connect("clicked", self._on_approve)
        review_btns.pack_end(self.allow_btn, False, False, 0)
        self.review_box.pack_start(review_btns, False, False, 4)
        root.pack_start(self.review_box, False, False, 0)

        # Usage-pause recovery bar
        self.usage_box = Gtk.Box(spacing=8)
        self.usage_box.get_style_context().add_class("airglide-pill")
        self.usage_box.set_halign(Gtk.Align.CENTER)
        cont = Gtk.Button(label="Continue")
        cont.connect("clicked", lambda _b: self.ctrl.send("resume-usage", {"id": self.worker_id, "voice": False}))
        cont_v = Gtk.Button(label="Continue with voice")
        cont_v.connect("clicked", lambda _b: self.ctrl.send("resume-usage", {"id": self.worker_id, "voice": True}))
        self.usage_box.pack_start(cont, False, False, 0)
        self.usage_box.pack_start(cont_v, False, False, 0)
        root.pack_start(self.usage_box, False, False, 0)
        # update() hides the parts a worker doesn't use. Showing the rest now keeps present() from mapping an empty window.
        root.show_all()

        # On Wayland a change of width moves the mark, and the bar can't move itself back, so it keeps the composer's width.
        if self.wayland:
            root.parts = (self.composer, self.review_box, self.usage_box)
            root.get_preferred_width()

        # Only what the bar draws takes clicks. The clear space around it belongs to the windows below, as on Windows.
        self.input_parts = (mark_layer, self.composer, self.status_box, self.heard_lbl, self.reply_box, self.review_box, self.usage_box)
        if self.see_through:
            for widget in (self, *self.input_parts):
                widget.connect("size-allocate", lambda *_: self._queue_shape())

    def _icon_btn(self, glyph, tip, fn):
        btn = Gtk.Button(label=glyph)
        btn.set_relief(Gtk.ReliefStyle.NONE)
        btn.set_tooltip_text(tip)
        btn.get_style_context().add_class("airglide-icon-btn")
        btn.connect("clicked", lambda _b: fn())
        return btn

    def _queue_shape(self):
        if not self.shape_pending:
            self.shape_pending = True
            GLib.idle_add(self._shape_input)

    def _shape_input(self):
        self.shape_pending = False
        region = cairo.Region()
        if not self.passthrough:
            for part in self.input_parts:
                if part.get_visible():
                    a = part.get_allocation()
                    region.union(cairo.RectangleInt(a.x, a.y, a.width, a.height))
        self.input_shape_combine_region(region)
        return False

    def set_passthrough(self, passthrough):
        """Lets every click through to the windows below while the bar stays where it is."""
        if passthrough != self.passthrough:
            self.passthrough = passthrough
            self._shape_input()

    def _draw_transparent(self, _widget, cr):
        if not HAS_CAIRO:
            return False
        cr.set_operator(cairo.OPERATOR_SOURCE)
        cr.set_source_rgba(0, 0, 0, 0)
        cr.paint()
        cr.set_operator(cairo.OPERATOR_OVER)
        return False

    def _on_delete(self, *_):
        if self.is_primary:
            self.ctrl.send("hide")
        else:
            self.ctrl.send("close-worker", {"id": self.worker_id})
        return True

    def _on_close_btn(self, *_):
        if not self.is_primary:
            self.ctrl.send("close-worker", {"id": self.worker_id})
        elif self.expanded:
            self.ctrl.send("fold")
        else:
            self.ctrl.send("hide")

    def _on_enter(self, *_):
        self.ctrl.send("hover", {"id": self.worker_id, "over": True})
        return False

    def _on_leave(self, *_):
        self.ctrl.send("hover", {"id": self.worker_id, "over": False})
        return False

    def _on_mark_hover(self, _widget, _event, over):
        self.mark.hovered = over
        self.mark.queue_draw()
        self._hover_changed()
        return False

    def _on_close_hover(self, _widget, _event, over):
        self.close_hovered = over
        self._hover_changed()
        return False

    def _hover_changed(self):
        # The pointer reaches the close button by leaving the mark, so look again once both have heard of it.
        if not self.hover_pending:
            self.hover_pending = True
            GLib.idle_add(self._settle_hover)

    def _settle_hover(self):
        self.hover_pending = False
        self._update_close_visibility()
        return False

    def _on_mark_press(self, _widget, event):
        if event.button == 3:
            self.ctrl.popup_menu(event)
            return True
        if event.button == 1:
            self.ctrl.send("note-foreground")
            wx, wy = self.get_position()
            self.drag_start = (event.x_root, event.y_root, wx, wy, False)
            return True
        return False

    def _on_mark_motion(self, _widget, event):
        if not self.drag_start:
            return False
        sx, sy, wx, wy, dragging = self.drag_start
        dx, dy = event.x_root - sx, event.y_root - sy
        if not dragging and math.hypot(dx, dy) >= 6:
            dragging = True
            self.drag_start = (sx, sy, wx, wy, True)
            if self.wayland:
                # Only the desktop can move a window there. It takes the drag from here and ends it on release.
                self.drag_start = None
                self.docked_pos = (wx, wy)
                self.begin_move_drag(1, int(event.x_root), int(event.y_root), event.time)
                return True
        if dragging:
            nx, ny = int(wx + dx), int(wy + dy)
            self.docked_pos = (nx, ny)
            self.move(nx, ny)
        return True

    def _on_mark_release(self, _widget, event):
        if event.button != 1 or not self.drag_start:
            return False
        dragging = self.drag_start[4]
        self.drag_start = None
        if not dragging:
            self.ctrl.send("click-mark", {"id": self.worker_id})
        return True

    def _on_draft_changed(self, entry):
        if self.syncing:
            return
        self.ctrl.send("draft", {"id": self.worker_id, "text": entry.get_text()})

    def _submit(self):
        text = self.entry.get_text().strip()
        if not text:
            return
        self.ctrl.send("submit", {"id": self.worker_id, "text": text, "spoken": False})

    def _open_model_menu(self):
        self.ctrl.popup_model_menu()

    def _review_settled(self):
        return self.review_id is not None and time.monotonic() >= self.review_ready_at

    def _on_approve(self, *_):
        if self._review_settled():
            self.ctrl.send("review-approve")

    def _on_approve_app(self, *_):
        if self._review_settled():
            self.ctrl.send("review-approve-app")

    def _on_key(self, _window, event):
        keyval = event.keyval
        state = event.state
        ctrl_mod = bool(state & Gdk.ModifierType.CONTROL_MASK)
        alt_mod = bool(state & Gdk.ModifierType.MOD1_MASK)

        if self.review_id is not None:
            if keyval == Gdk.KEY_Escape:
                self.ctrl.send("review-cancel")
                return True
            if alt_mod and keyval in (Gdk.KEY_d, Gdk.KEY_D):
                self.ctrl.send("review-decline")
                return True
            if alt_mod and keyval in (Gdk.KEY_a, Gdk.KEY_A):
                self._on_approve()
                return True
            if alt_mod and keyval in (Gdk.KEY_u, Gdk.KEY_U):
                self._on_approve_app()
                return True
            return False

        if ctrl_mod and keyval in (Gdk.KEY_d, Gdk.KEY_D):
            self.ctrl.send("mic")
            return True
        if keyval == Gdk.KEY_Escape:
            if self.expanded:
                self.ctrl.send("fold")
            elif self.busy:
                self.ctrl.send("stop", {"id": self.worker_id})
            elif not self.is_primary:
                self.ctrl.send("close-worker", {"id": self.worker_id})
            elif self.reply_box.get_visible() or self.status_box.get_visible():
                self.ctrl.send("stop", {"id": self.worker_id})
            else:
                self.ctrl.send("hide")
            return True
        return False

    def _update_close_visibility(self):
        show = False
        if not self.expanded and self.review_id is None:
            if not self.is_primary:
                show = not self.busy
            else:
                show = self.mark.hovered or self.close_hovered
        self.close_btn.set_visible(show)

    def _set_review(self, review):
        if review is None:
            self.review_id = None
            if self.review_timer:
                GLib.source_remove(self.review_timer)
                self.review_timer = None
            self.review_box.hide()
            return
        rid = review["id"]
        is_new = rid != self.review_id
        self.review_id = rid
        self.review_title.set_markup(f"<b>{GLib.markup_escape_text(review.get('title') or 'Review action')}</b>")
        target = review.get("target") or ""
        self.review_target.set_text(target)
        self.review_target.set_visible(bool(target))
        self.review_summary.set_text(review.get("summary") or review.get("actionLabel") or "")
        scope = review.get("scope") or ""
        self.review_scope.set_text(scope)
        self.review_scope.set_visible(bool(scope))
        data_note = review.get("dataNote") or ""
        self.review_data.set_text(data_note)
        self.review_data.set_visible(bool(data_note))
        allow_app = bool(review.get("allowForApp"))
        if allow_app:
            app_name = review.get("appGrantName") or "this app"
            self.allow_app_btn.set_label(f"Allow in {app_name} until quit")
        self.allow_app_btn.set_visible(allow_app)
        self.review_box.show()
        if is_new:
            self.review_ready_at = time.monotonic() + 0.7
            self.allow_btn.set_sensitive(False)
            self.allow_app_btn.set_sensitive(False)
            if self.review_timer:
                GLib.source_remove(self.review_timer)
            self.review_timer = GLib.timeout_add(720, self._unlock_review)
            self.present()
            self.decline_btn.grab_focus()

    def _unlock_review(self):
        self.review_timer = None
        if self.review_id is not None:
            self.allow_btn.set_sensitive(True)
            self.allow_app_btn.set_sensitive(True)
        return False

    def update(self, worker_state, global_state):
        """Shows a worker's state. True when its composer just opened and should take the keyboard."""
        self.syncing = True
        try:
            self.last_state = worker_state
            self.busy = bool(worker_state.get("busy"))
            listening = bool(worker_state.get("listening"))
            self.mark.set_visual_state(self.busy, listening)

            want_expanded = not global_state.get("compact", True) and bool(worker_state.get("selected"))
            newly_expanded = want_expanded and not self.expanded
            self.expanded = want_expanded
            self.composer.set_visible(want_expanded)

            draft = worker_state.get("draft") or ""
            if self.entry.get_text() != draft:
                self.entry.set_text(draft)
                self.entry.set_position(len(draft))

            self.speak_btn.set_label("🔊" if global_state.get("speakEnabled") else "🔇")
            self.mic_btn.set_label("⏹" if listening else "🎙")

            status_text = worker_state.get("status") or ""
            if self.is_primary and not status_text:
                status_text = global_state.get("status") or ""
            show_status = bool(status_text) or self.busy or listening
            self.status_lbl.set_text(status_text or ("Listening…" if listening else "Working…"))
            self.status_box.set_visible(show_status)

            heard = global_state.get("heard") if self.is_primary else None
            if heard and heard.get("text"):
                self.heard_lbl.set_text("Heard: " + heard["text"])
                self.heard_lbl.show()
            else:
                self.heard_lbl.hide()

            reply = worker_state.get("reply")
            if reply and reply.get("text"):
                self.reply_lbl.set_text(reply["text"])
                rules = [
                    f"background-color: {reply.get('background', '#FFFFFF')}",
                    f"color: {reply.get('color', '#171A20')}",
                ]
                font_rules = [f"font-size: {max(75, int(float(reply.get('size', 1.0)) * 100))}%"]
                if reply.get("bold"):
                    font_rules.append("font-weight: bold")
                if reply.get("italic"):
                    font_rules.append("font-style: italic")
                if reply.get("underline"):
                    font_rules.append("text-decoration: underline")
                css = (
                    ".airglide-reply {" + ";".join(rules) + ";}"
                    ".airglide-reply label {" + ";".join(font_rules) + ";}"
                )
                self.reply_css.load_from_data(css.encode("utf-8"))
                self.reply_box.show()
            else:
                self.reply_box.hide()

            self._set_review(worker_state.get("review"))
            self.usage_box.set_visible(bool(worker_state.get("usageResume")))
            self._update_close_visibility()
        finally:
            self.syncing = False
        return newly_expanded


class DesktopApp:
    """Coordinates CoreBridge, floating bars, overlays, tray icon, and management windows."""

    def __init__(self, gtk_app, extra_args=None, demo=False, skip_welcome=False):
        self.gtk_app = gtk_app
        self.demo = demo
        self.skip_welcome = skip_welcome
        self.wayland = (
            os.environ.get("XDG_SESSION_TYPE") == "wayland"
            or "Wayland" in type(Gdk.Display.get_default()).__name__
        )
        self.state = None
        self.concealed = False
        self.bars_hidden = False
        # Bars that stepped aside to give the keyboard back to the app a request works in.
        self.aside = set()
        self.bars = {}
        self.bar_order = []
        self.viewers = {}
        self.sides = {}
        self.movies = {}
        self.permissions_win = None
        self.settings_win = None
        self.voice_win = None
        self.rules_win = None
        self.tray = None
        self.on_state_callbacks = []

        install_css()
        self.guidance = overlays.GuidanceOverlay()
        self.coaching = overlays.CoachingOverlay(lambda aid: self.send("annotation-dismiss", {"id": aid}))
        self._init_tray()
        self._watch_displays()

        self.bridge = shell.CoreBridge(
            extra_args=extra_args,
            on_event=self.on_event,
            on_ask=self.on_ask,
            on_exit=self.on_core_exit,
        )
        self.bridge.start()

    def send(self, cmd, data=None):
        self.bridge.send(cmd, data)

    def _init_tray(self):
        # Use Gtk.StatusIcon when available; Wayland/minimal desktops still have mark right-click menu.
        try:
            icon_path = str(shell.BASE / "airglide.svg")
            # GTK's tray icon is an X11 window. Asking a Wayland display for one only logs an error.
            if hasattr(Gtk, "StatusIcon") and "Wayland" not in type(Gdk.Display.get_default()).__name__:
                tray = Gtk.StatusIcon.new_from_file(icon_path)
                tray.set_tooltip_text("Airglide · Ctrl+Alt+G")
                tray.connect("activate", lambda _t: self.send("toggle"))
                tray.connect("popup-menu", lambda _t, btn, when: self.popup_menu(None, btn, when))
                self.tray = tray
        except Exception:
            self.tray = None

    def _watch_displays(self):
        screen = Gdk.Screen.get_default()
        if screen:
            screen.connect("monitors-changed", lambda _s: self._push_displays())
            screen.connect("size-changed", lambda _s: self._push_displays())

    def _primary_bounds(self):
        displays = shell.read_displays()
        primary = next((d for d in displays if d.get("primary")), displays[0])
        b = primary["bounds"]
        return b["x"], b["y"], b["width"], b["height"]

    def _push_displays(self):
        displays = shell.read_displays()
        bx, by, bw, bh = self._primary_bounds()
        self.guidance.set_bounds(bx, by, bw, bh)
        self.coaching.set_bounds(bx, by, bw, bh)
        self.send("displays", {"displays": displays})

    def on_event(self, name, data):
        if name == "ready":
            displays = shell.read_displays()
            bx, by, bw, bh = self._primary_bounds()
            self.guidance.set_bounds(bx, by, bw, bh)
            self.coaching.set_bounds(bx, by, bw, bh)
            self.send("start", {
                "demo": self.demo,
                "skipWelcome": self.skip_welcome,
                "displays": displays,
            })
        elif name == "state":
            self._apply_state(data or {})
        elif name == "meter":
            level = float((data or {}).get("level") or 0.0)
            listening = bool((data or {}).get("listening"))
            for bar in self.bars.values():
                if bar.last_state and bar.last_state.get("listening"):
                    bar.mark.set_visual_state(bar.busy, listening, level)
                else:
                    bar.mark.set_visual_state(bar.busy, False, 0.0)
        elif name == "annotations":
            self.coaching.update(data or [])
        elif name == "bars":
            self.bars_hidden = not bool(data)
            self._sync_bar_visibility()
        elif name == "yield":
            self._yield_focus()
        elif name == "forward":
            self._bring_forward()
        elif name == "outline" and data and not self.wayland:
            self.guidance.show_outline(data)
        elif name == "view" and data:
            key = data["key"]
            win = self.viewers.get(key)
            if win is None:
                self.viewers[key] = overlays.ViewerWindow(key, data, lambda k: self.viewers.pop(k, None))
            else:
                win.update_content(data)
        elif name == "side" and data:
            sid = str(data["id"])
            win = self.sides.get(sid)
            if win is None:
                self.sides[sid] = overlays.SideDeskWindow(sid, data, self._on_side_closed)
            else:
                win.update_content(data)
        elif name == "side-close" and data:
            win = self.sides.pop(str(data["id"]), None)
            if win:
                win.destroy()
        elif name == "movie" and data:
            mid = str(data["id"])
            win = self.movies.get(mid)
            if win is None:
                self.movies[mid] = overlays.MovieDeskWindow(mid, data, self.send)
            else:
                win.update_state(data)
        elif name == "movie-front" and data:
            win = self.movies.get(str(data["id"]))
            if win:
                win.present()
        elif name == "movie-play" and data:
            win = self.movies.get(str(data["id"]))
            if win:
                win.play(data["url"])
            else:
                shell.play_outside(data["url"])
        elif name == "movie-pause" and data:
            win = self.movies.get(str(data["id"]))
            if win:
                win.stop_playback()
        elif name == "movie-close" and data:
            win = self.movies.pop(str(data["id"]), None)
            if win:
                win.destroy()
        elif name == "permissions":
            if data is None:
                if self.permissions_win:
                    self.permissions_win.destroy()
                    self.permissions_win = None
            else:
                if self.permissions_win is None:
                    self.permissions_win = windows.PermissionsWindow(self.send)
                self.permissions_win.update(data)
        elif name == "settings":
            if data is None:
                if self.settings_win:
                    self.settings_win.destroy()
                    self.settings_win = None
            else:
                if self.settings_win is None:
                    self.settings_win = windows.SettingsWindow(self.send)
                self.settings_win.update(data)
        elif name == "voice":
            if data is None:
                if self.voice_win:
                    self.voice_win.destroy()
                    self.voice_win = None
            else:
                if self.voice_win is None:
                    self.voice_win = windows.VoiceWindow(self.send)
                self.voice_win.update(data)
        elif name == "rules":
            if data is None:
                if self.rules_win:
                    self.rules_win.destroy()
                    self.rules_win = None
            else:
                if self.rules_win is None:
                    self.rules_win = windows.RulesWindow(self.send)
                self.rules_win.update(data)
        elif name == "notice" and data:
            if self.state is not None:
                self.state["status"] = str(data)
        elif name == "relaunch":
            self.quit(relaunch=True)
        elif name == "quit":
            self.gtk_app.quit()

    def on_ask(self, name, data):
        if name == "conceal":
            self.concealed = bool(data)
            self._sync_bar_visibility()
            if self.concealed:
                self.guidance.hide()
                self.coaching.hide_all()
            else:
                self.coaching.show_all()
            while Gtk.events_pending():
                Gtk.main_iteration_do(False)
            return True
        if name == "yield":
            self._step_aside()
            return True
        if name == "launch":
            return shell.launch_desktop_app(str(data or ""))
        if name == "open":
            return shell.open_path_or_uri(str(data or ""))
        if name == "reveal":
            return shell.reveal_file(str(data or ""))
        if name == "settings":
            return shell.open_desktop_settings(str(data or ""))
        if name == "pick-movie":
            parent = next(iter(self.bars.values()), None)
            return shell.pick_movie_dialog(parent)
        return None

    def _on_side_closed(self, sid):
        self.sides.pop(sid, None)
        self.send("side-closed", {"id": sid})

    def _yield_focus(self):
        for bar in self.bars.values():
            if bar.get_visible() and bar.get_window():
                bar.get_window().lower()

    def _step_aside(self):
        """Gives the keyboard back to the app that had it before a bar took it. The bar returns with the result."""
        self._yield_focus()
        # A Wayland app can't hand the keyboard to another app. The desktop gives it back once the bar that has it is gone.
        holders = {wid for wid, bar in self.bars.items() if bar.get_visible() and bar.is_active()}
        if not holders:
            return
        self.aside |= holders
        self._sync_bar_visibility()
        display = Gdk.Display.get_default()
        if display:
            display.flush()

    def toggle(self):
        """Ctrl+Alt+G. On Wayland other windows can cover the bars, and then they come forward instead of hiding."""
        shown = [bar for bar in self.bars.values() if bar.get_visible()]
        forward = self.wayland and bool(shown) and not any(bar.is_active() for bar in shown)
        self.send("toggle", {"forward": True} if forward else None)

    def _bring_forward(self):
        # Wayland raises a window and gives it the keyboard only as it maps it.
        shown = [bar for bar in self.bars.values() if bar.get_visible()]
        for bar in shown:
            bar.hide()
        # The bar mapped last gets the keyboard, so that is the selected one.
        shown.sort(key=lambda bar: bool(bar.last_state and bar.last_state.get("selected")))
        for bar in shown:
            bar.show_all()
            bar.update(bar.last_state or {}, self.state or {})

    def _apply_state(self, state):
        self.state = state
        assistants = state.get("assistants") or []
        live_ids = [item["id"] for item in assistants]
        self.bar_order = live_ids

        for gone in list(self.bars.keys()):
            if gone not in live_ids:
                self.bars.pop(gone).destroy()

        flights = []
        opened = None
        for idx, item in enumerate(assistants):
            wid = item["id"]
            bar = self.bars.get(wid)
            if bar is None:
                bar = AssistantBar(self, wid, is_primary=(idx == 0))
                self.bars[wid] = bar
            bar.is_primary = (idx == 0)
            if bar.update(item, state):
                opened = bar
            if item.get("flight"):
                flights.append(item["flight"])

        # A bar that stepped aside comes back with a review to answer, or once its work is done.
        self.aside &= set(live_ids)
        if not state.get("visible") or any(item.get("review") for item in assistants) or not any(item.get("busy") for item in assistants):
            self.aside.clear()
        self._arrange_bars()
        self._sync_bar_visibility()
        # Raised only after it is placed and shown, so it doesn't flash in a corner or appear during a capture.
        if opened is not None and opened.get_visible():
            opened.present()
            opened.entry.grab_focus()
        if not self.concealed:
            # A Wayland window can't be placed over the whole screen, so its pointer would land in a corner.
            self.guidance.set_flights([] if self.wayland else flights)
            self.coaching.avoid(self.guidance.label_rects())

        for cb in list(self.on_state_callbacks):
            cb(state)

    def _arrange_bars(self):
        count = len(self.bar_order)
        if count == 0:
            return
        bx, by, bw, _bh = self._primary_bounds()
        cols = max(1, min(count, bw // 410))
        for idx, wid in enumerate(self.bar_order):
            bar = self.bars.get(wid)
            if bar is None or bar.docked_pos is not None:
                continue
            row = idx // cols
            in_row = min(cols, count - row * cols)
            cell = bw / in_row
            center = bx + ((idx % cols) + 0.5) * cell
            pref = bar.get_preferred_size()[1]
            width = max(90, pref.width)
            bar.move(int(center - width / 2), int(by + 10 + row * 180))

    def _sync_bar_visibility(self):
        # The desktop places a Wayland window again each time it maps, so there bars stay put for input and let it through.
        through = self.bars_hidden and self.wayland and HAS_CAIRO
        show = bool(self.state and self.state.get("visible")) and not self.concealed and (through or not self.bars_hidden)
        for wid, bar in self.bars.items():
            if HAS_CAIRO:
                bar.set_passthrough(through)
            if show and wid not in self.aside:
                if not bar.get_visible():
                    bar.show_all()
                    bar.update(bar.last_state or {}, self.state or {})
            else:
                bar.hide()

    def popup_model_menu(self):
        menu = Gtk.Menu()
        models = (self.state or {}).get("models") or []
        for m in models:
            item = Gtk.CheckMenuItem(label=m["title"])
            item.set_active(bool(m.get("selected")))
            mid = m["id"]
            item.connect("activate", lambda _i, i=mid: self.send("switch-model", {"id": i}))
            menu.append(item)
        menu.append(Gtk.SeparatorMenuItem())
        manage = Gtk.MenuItem(label="Manage models and voice…")
        manage.connect("activate", lambda _i: self.send("open-settings"))
        menu.append(manage)
        menu.show_all()
        menu.popup_at_pointer(None)

    def popup_menu(self, event=None, _button=0, _time=0):
        menu = Gtk.Menu()
        st = self.state or {}

        def add_item(label, fn):
            item = Gtk.MenuItem(label=label)
            item.connect("activate", lambda _i: fn())
            menu.append(item)
            return item

        add_item("Show or Hide Airglide    Ctrl+Alt+G", lambda: self.send("toggle"))
        add_item("Toggle Command Field", lambda: self.send("toggle-command"))
        add_item("Stop All", lambda: self.send("stop-all"))

        approvals = st.get("approvals") or []
        if approvals:
            sub = Gtk.Menu()
            for grant in approvals:
                app_id = grant["app"]
                gitem = Gtk.MenuItem(label=f"{grant['name']}  ×")
                gitem.connect("activate", lambda _i, a=app_id: self.send("revoke-app", {"app": a}))
                sub.append(gitem)
            parent = Gtk.MenuItem(label="Apps allowed until you quit")
            parent.set_submenu(sub)
            menu.append(parent)

        menu.append(Gtk.SeparatorMenuItem())
        for m in st.get("models") or []:
            item = Gtk.CheckMenuItem(label=m["title"])
            item.set_active(bool(m.get("selected")))
            mid = m["id"]
            item.connect("activate", lambda _i, i=mid: self.send("switch-model", {"id": i}))
            menu.append(item)

        paces = st.get("paces") or []
        if paces:
            pace_sub = Gtk.Menu()
            cur = st.get("pace")
            for p in paces:
                pitem = Gtk.CheckMenuItem(label=p["label"])
                pitem.set_active(p["value"] == cur)
                val = p["value"]
                pitem.connect("activate", lambda _i, v=val: self.send("pace", {"value": v}))
                pace_sub.append(pitem)
            pace_parent = Gtk.MenuItem(label="Action Pace")
            pace_parent.set_submenu(pace_sub)
            menu.append(pace_parent)

        add_item("Play Offline Preview", lambda: self.send("demo"))
        menu.append(Gtk.SeparatorMenuItem())

        speak = Gtk.CheckMenuItem(label="Speak Replies")
        speak.set_active(bool(st.get("speakEnabled")))
        speak.connect("activate", lambda _i: self.send("toggle-voice"))
        menu.append(speak)

        add_item("Rules…", lambda: self.send("open-rules"))
        add_item("Permissions…", lambda: self.send("open-permissions"))
        add_item("Settings…", lambda: self.send("open-settings"))
        add_item("Copy Last Status", self._copy_status)
        menu.append(Gtk.SeparatorMenuItem())
        add_item("Quit Airglide", self.quit)

        menu.show_all()
        menu.popup_at_pointer(event)

    def _copy_status(self):
        text = (self.state or {}).get("status") or ""
        if not text and self.bar_order:
            first = self.bars.get(self.bar_order[0])
            if first and first.last_state:
                text = first.last_state.get("status") or (first.last_state.get("reply") or {}).get("text") or ""
        Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).set_text(text, -1)

    def on_core_exit(self):
        self.cleanup()
        self.gtk_app.quit()

    def cleanup(self):
        self.coaching.close_all()
        self.guidance.destroy()
        for win in list(self.bars.values()):
            win.destroy()
        self.bars.clear()
        for group in (self.viewers, self.sides, self.movies):
            for win in list(group.values()):
                win.destroy()
            group.clear()
        for win in (self.permissions_win, self.settings_win, self.voice_win, self.rules_win):
            if win:
                win.destroy()

    def quit(self, relaunch=False):
        self.bridge.stop()
        self.cleanup()
        self.gtk_app.quit()
        if relaunch:
            os.execv(sys.executable, [sys.executable, "-I", str(shell.BASE / "airglide")])
