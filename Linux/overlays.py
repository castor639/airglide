"""Click-through overlays (guidance, window outline, coaching) and result/studio windows."""
import base64
import math
from pathlib import Path
import threading

try:
    import cairo
    HAS_CAIRO = True
except ImportError:
    cairo = None
    HAS_CAIRO = False

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, GdkPixbuf, GLib, Gtk, Pango

import shell

# As AnnotationLayout.Margin in the shared core: how close a card may come to the edge of the display.
CARD_MARGIN = 20
CARD_GAP = 10


def overlaps(a, b):
    return a[0] < b[0] + b[2] and b[0] < a[0] + a[2] and a[1] < b[1] + b[3] and b[1] < a[1] + a[3]


def hex_rgba(value, alpha=1.0):
    text = (value or "#15171C").lstrip("#")
    if len(text) != 6:
        return (0.08, 0.09, 0.11, alpha)
    try:
        r = int(text[0:2], 16) / 255.0
        g = int(text[2:4], 16) / 255.0
        b = int(text[4:6], 16) / 255.0
        return (r, g, b, alpha)
    except ValueError:
        return (0.08, 0.09, 0.11, alpha)


def pixbuf_from_b64(encoded, max_size=None):
    if not encoded:
        return None
    raw = base64.b64decode(encoded)
    loader = GdkPixbuf.PixbufLoader.new()
    loader.write(raw)
    loader.close()
    img = loader.get_pixbuf()
    if img and max_size:
        w, h = img.get_width(), img.get_height()
        factor = min(max_size[0] / max(1, w), max_size[1] / max(1, h), 1.0)
        if factor < 1.0:
            img = img.scale_simple(max(1, round(w * factor)), max(1, round(h * factor)), GdkPixbuf.InterpType.BILINEAR)
    return img


def setup_rgba(window, paintable=True):
    """Lets a window be see-through where nothing is drawn. Without paintable, GTK still draws its CSS background."""
    screen = window.get_screen()
    visual = screen.get_rgba_visual() if screen else None
    if visual and screen.is_composited():
        window.set_visual(visual)
        window.set_app_paintable(paintable)
        return True
    return False


def make_click_through(window):
    if HAS_CAIRO:
        window.input_shape_combine_region(cairo.Region())


class GuidanceOverlay(Gtk.Window):
    """Click-through full-display overlay for pointing arrows, highlights, and window outlines."""

    def __init__(self):
        super().__init__(type=Gtk.WindowType.POPUP)
        self.set_decorated(False)
        self.set_keep_above(True)
        self.set_accept_focus(False)
        self.set_focus_on_map(False)
        self.set_skip_taskbar_hint(True)
        self.set_skip_pager_hint(True)
        self.flights = []
        self.outline = None
        self.outline_timer = None
        self.bounds = (0, 0, 1280, 800)
        self.connect("draw", self.on_draw)
        self.connect("realize", lambda w: make_click_through(w))

    def set_bounds(self, x, y, width, height):
        self.bounds = (int(x), int(y), max(1, int(width)), max(1, int(height)))
        self.move(self.bounds[0], self.bounds[1])
        self.resize(self.bounds[2], self.bounds[3])

    def set_flights(self, flights):
        self.flights = [f for f in flights if f]
        self._sync()

    def show_outline(self, rect):
        self.outline = rect
        if self.outline_timer:
            GLib.source_remove(self.outline_timer)
        self.outline_timer = GLib.timeout_add(1400, self._clear_outline)
        self._sync()

    def _clear_outline(self):
        self.outline = None
        self.outline_timer = None
        self._sync()
        return False

    def _sync(self):
        # Without a compositor this window would hide the whole screen instead of drawing over it.
        if HAS_CAIRO and (self.flights or self.outline) and setup_rgba(self):
            self.move(self.bounds[0], self.bounds[1])
            self.resize(self.bounds[2], self.bounds[3])
            self.show_all()
            if self.get_window():
                make_click_through(self)
            self.queue_draw()
        else:
            self.hide()

    def on_draw(self, _widget, cr):
        if not HAS_CAIRO:
            return False
        cr.set_operator(cairo.OPERATOR_SOURCE)
        cr.set_source_rgba(0, 0, 0, 0)
        cr.paint()
        cr.set_operator(cairo.OPERATOR_OVER)

        bx, by, bw, bh = self.bounds
        if self.outline:
            ox = self.outline["x"] - bx
            oy = self.outline["y"] - by
            ow = self.outline["width"]
            oh = self.outline["height"]
            cr.set_source_rgba(0.26, 0.85, 0.98, 0.85)
            cr.set_line_width(4.0)
            cr.rectangle(ox + 2, oy + 2, max(1, ow - 4), max(1, oh - 4))
            cr.stroke()

        for flight in self.flights:
            x = flight["x"] * bw
            y = flight["y"] * bh
            highlight = flight.get("highlight")
            if highlight:
                hx = highlight["x"] * bw
                hy = highlight["y"] * bh
                hw = max(12, highlight["width"] * bw)
                hh = max(12, highlight["height"] * bh)
                cr.set_source_rgba(0.26, 0.95, 0.82, 0.16)
                cr.rectangle(hx, hy, hw, hh)
                cr.fill()
                cr.set_source_rgba(0.26, 0.95, 0.82, 0.95)
                cr.set_line_width(3.0)
                cr.rectangle(hx, hy, hw, hh)
                cr.stroke()
            if flight.get("halo", True):
                cr.set_source_rgba(0.26, 0.88, 1.0, 0.35)
                cr.arc(x, y, 22, 0, 2 * math.pi)
                cr.fill()
                cr.set_source_rgba(0.26, 0.88, 1.0, 0.95)
                cr.set_line_width(2.5)
                cr.arc(x, y, 14, 0, 2 * math.pi)
                cr.stroke()
            # Pointer arrow tip at (x, y)
            cr.save()
            cr.translate(x, y)
            cr.move_to(0, 0)
            cr.line_to(16, 8)
            cr.line_to(9, 10)
            cr.line_to(7, 17)
            cr.close_path()
            cr.set_source_rgba(0.08, 0.10, 0.14, 0.95)
            cr.fill_preserve()
            cr.set_source_rgba(1, 1, 1, 0.95)
            cr.set_line_width(1.6)
            cr.stroke()
            cr.restore()

            callout = (flight.get("callout") or "").strip()
            if callout:
                self._draw_badge(cr, x + 22, y + 18, callout, bw, bh)
        return False

    @staticmethod
    def _badge_box(cr, x, y, text, bw, bh):
        cr.select_font_face("Sans", cairo.FONT_SLANT_NORMAL, cairo.FONT_WEIGHT_BOLD)
        cr.set_font_size(13)
        ext = cr.text_extents(text)
        w = ext.width + 20
        h = ext.height + 12
        return max(8, min(bw - w - 8, x)), max(8, min(bh - h - 8, y)), w, h, ext

    def _draw_badge(self, cr, x, y, text, bw, bh):
        x, y, w, h, ext = self._badge_box(cr, x, y, text, bw, bh)
        cr.set_source_rgba(0.08, 0.10, 0.14, 0.90)
        cr.rectangle(x, y, w, h)
        cr.fill()
        cr.set_source_rgba(1, 1, 1, 0.98)
        cr.move_to(x + 10, y + 6 + ext.height)
        cr.show_text(text)

    def label_rects(self):
        """The pointer's labels on screen, in pixels, so that a card can stay clear of them."""
        if not HAS_CAIRO or not self.get_visible():
            return []
        bx, by, bw, bh = self.bounds
        cr = cairo.Context(cairo.ImageSurface(cairo.FORMAT_ARGB32, 1, 1))
        rects = []
        for flight in self.flights:
            callout = (flight.get("callout") or "").strip()
            if callout:
                x, y, w, h, _ext = self._badge_box(cr, flight["x"] * bw + 22, flight["y"] * bh + 18, callout, bw, bh)
                rects.append((bx + x, by + y, w, h))
        return rects


class CoachingOverlay:
    """Renders coaching callouts, checklists, and drawings from session.Annotations."""

    def __init__(self, on_dismiss):
        self.on_dismiss = on_dismiss
        self.windows = {}
        self.draw_window = None
        self.bounds = (0, 0, 1280, 800)
        self.avoid_rects = []

    def set_bounds(self, x, y, width, height):
        self.bounds = (int(x), int(y), max(1, int(width)), max(1, int(height)))

    def avoid(self, rects):
        """Keeps every card clear of these places on screen, such as the pointer's label."""
        rects = [tuple(rect) for rect in rects]
        if rects == self.avoid_rects:
            return
        self.avoid_rects = rects
        for win in self.windows.values():
            self._place(win)

    def update(self, annotations):
        live_ids = set()
        draw_shapes = []
        for idx, item in enumerate(annotations or []):
            aid = item["id"]
            live_ids.add(aid)
            if item.get("shapes"):
                draw_shapes.extend(item["shapes"])
            win = self.windows.get(aid)
            if win is None:
                win = self._build_card(aid, item, idx)
                self.windows[aid] = win
            else:
                win._item, win._index = item, idx
                self._refresh_card(win, item)
                self._place(win)
        for gone in list(self.windows.keys()):
            if gone not in live_ids:
                self.windows.pop(gone).destroy()
        self._update_shapes(draw_shapes)

    def _build_card(self, aid, item, idx):
        win = Gtk.Window(type=Gtk.WindowType.TOPLEVEL)
        win.set_decorated(False)
        win.set_keep_above(True)
        win.set_accept_focus(False)
        win.set_skip_taskbar_hint(True)
        win.set_skip_pager_hint(True)
        win.set_type_hint(Gdk.WindowTypeHint.NOTIFICATION)
        # Rounded corners need a window that can be clear outside them, or they show black.
        win._rounded = setup_rgba(win, paintable=False)
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6, margin=12)
        win.add(box)
        win._body_box = box
        win._aid = aid
        win._item, win._index = item, idx
        self._refresh_card(win, item)
        self._place(win)
        win.show_all()
        return win

    def _place(self, win):
        """Puts a card where the Windows app would, at the size GTK draws it, and clear of the pointer's label."""
        item = win._item
        bx, by, bw, bh = self.bounds
        natural = win.get_preferred_size()[1]
        w, h = max(1, natural.width), max(1, natural.height)
        frame, anchor = item.get("frame"), item.get("anchor")
        if frame and anchor:
            # The core sized the card from estimated text, so the side facing the control stays where it put it.
            x = frame["x"] + frame["width"] - w if frame["x"] + frame["width"] / 2 < anchor["x"] * bw else frame["x"]
            y = frame["y"] + frame["height"] - h if frame["y"] + frame["height"] / 2 < anchor["y"] * bh else frame["y"]
        elif frame:
            x = frame["x"] + (frame["width"] - w) / 2
            y = frame["y"] + (frame["height"] - h) / 2
        else:
            x, y = bw - 340, 90 + win._index * 120
        x = max(CARD_MARGIN, min(bw - w - CARD_MARGIN, x))
        y = max(CARD_MARGIN, min(bh - h - CARD_MARGIN, y))
        for _ in self.avoid_rects:
            hit = next((rect for rect in self.avoid_rects if overlaps((bx + x, by + y, w, h), rect)), None)
            if hit is None:
                break
            below, above = hit[1] + hit[3] - by + CARD_GAP, hit[1] - by - CARD_GAP - h
            if below + h <= bh - CARD_MARGIN:
                y = below
            elif above >= CARD_MARGIN:
                y = above
            else:
                break
        win.move(int(round(bx + x)), int(round(by + y)))

    def _refresh_card(self, win, item):
        box = win._body_box
        for child in box.get_children():
            child.destroy()
        style = item.get("style") or {}
        css = Gtk.CssProvider()
        bg = style.get("background", "#FFFFFF")
        fg = style.get("color", "#171A20")
        radius = 12 if win._rounded else 0
        css.load_from_data(
            f"window {{ background-color: {bg}; color: {fg}; border: 1px solid #D6DEE7; border-radius: {radius}px; }}".encode()
        )
        win.get_style_context().add_provider(css, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)

        header = Gtk.Box(spacing=8)
        title_text = item.get("title") or ("Step " + str(item["stepNumber"]) if item.get("stepNumber") else "Note")
        title = Gtk.Label(label=title_text, xalign=0)
        title.set_markup(f"<b>{GLib.markup_escape_text(title_text)}</b>")
        header.pack_start(title, True, True, 0)
        close = Gtk.Button(label="×")
        close.set_relief(Gtk.ReliefStyle.NONE)
        close.connect("clicked", lambda _b: self.on_dismiss(win._aid))
        header.pack_end(close, False, False, 0)
        box.pack_start(header, False, False, 0)

        if item.get("text"):
            lbl = Gtk.Label(label=item["text"], xalign=0, wrap=True, max_width_chars=40)
            lbl.set_line_wrap_mode(Pango.WrapMode.WORD_CHAR)
            box.pack_start(lbl, False, False, 0)
        if item.get("shortcut"):
            sc = Gtk.Label(label=f"Shortcut: {item['shortcut']}", xalign=0)
            sc.get_style_context().add_class("dim-label")
            box.pack_start(sc, False, False, 0)
        for check in item.get("checklist") or []:
            mark = {"verified": "✓", "inProgress": "…", "failed": "✕"}.get(check["status"], "○")
            row = Gtk.Label(label=f"{mark}  {check['title']}", xalign=0, wrap=True, max_width_chars=40)
            box.pack_start(row, False, False, 0)
        box.show_all()

    def _update_shapes(self, shapes):
        if not shapes or not HAS_CAIRO or not Gdk.Screen.get_default().is_composited():
            if self.draw_window:
                self.draw_window.hide()
            return
        if self.draw_window is None:
            win = Gtk.Window(type=Gtk.WindowType.POPUP)
            win.set_decorated(False)
            win.set_keep_above(True)
            win.set_accept_focus(False)
            win.set_skip_taskbar_hint(True)
            setup_rgba(win)
            win._shapes = []
            win.connect("draw", self._draw_shapes)
            win.connect("realize", lambda w: make_click_through(w))
            self.draw_window = win
        self.draw_window._shapes = shapes
        bx, by, bw, bh = self.bounds
        self.draw_window.move(bx, by)
        self.draw_window.resize(bw, bh)
        self.draw_window.show_all()
        if self.draw_window.get_window():
            make_click_through(self.draw_window)
        self.draw_window.queue_draw()

    def _draw_shapes(self, widget, cr):
        cr.set_operator(cairo.OPERATOR_SOURCE)
        cr.set_source_rgba(0, 0, 0, 0)
        cr.paint()
        cr.set_operator(cairo.OPERATOR_OVER)
        bx, by, _bw, _bh = self.bounds
        for shape in widget._shapes:
            geom = shape.get("geometry") or {}
            kind = geom.get("kind")
            stroke = hex_rgba(shape.get("stroke", "#FFFFFF"), 0.95)
            fill = hex_rgba(shape["fill"], 0.25) if shape.get("fill") else None
            lw = float(shape.get("lineWidth", 3.0))
            cr.set_line_width(lw)
            if kind == "circle":
                cr.arc(geom["cx"] - bx, geom["cy"] - by, geom["r"], 0, 2 * math.pi)
            elif kind == "rectangle":
                cr.rectangle(geom["x"] - bx, geom["y"] - by, geom["width"], geom["height"])
            elif kind == "line" or kind == "arrow":
                cr.move_to(geom["x1"] - bx, geom["y1"] - by)
                cr.line_to(geom["x2"] - bx, geom["y2"] - by)
            elif kind == "polyline" and geom.get("points"):
                pts = geom["points"]
                cr.move_to(pts[0][0] - bx, pts[0][1] - by)
                for px, py in pts[1:]:
                    cr.line_to(px - bx, py - by)
                if geom.get("closed"):
                    cr.close_path()
            elif kind == "label":
                cr.set_source_rgba(*stroke)
                cr.select_font_face("Sans", cairo.FONT_SLANT_NORMAL, cairo.FONT_WEIGHT_BOLD)
                cr.set_font_size(14)
                cr.move_to(geom["x"] - bx, geom["y"] - by)
                cr.show_text(geom.get("text", ""))
                continue
            if fill and kind in ("circle", "rectangle", "polyline"):
                cr.set_source_rgba(*fill)
                cr.fill_preserve()
            cr.set_source_rgba(*stroke)
            cr.stroke()
        return False

    def hide_all(self):
        for win in self.windows.values():
            win.hide()
        if self.draw_window:
            self.draw_window.hide()

    def show_all(self):
        for win in self.windows.values():
            win.show_all()
        if self.draw_window and self.draw_window._shapes:
            self.draw_window.show_all()

    def close_all(self):
        for win in list(self.windows.values()):
            win.destroy()
        self.windows.clear()
        if self.draw_window:
            self.draw_window.destroy()
            self.draw_window = None


class ViewerWindow(Gtk.Window):
    """Result window for charts, live drawings, fallback calculator, and documents."""

    def __init__(self, key, data, on_close):
        super().__init__(title=data.get("title") or "Airglide")
        self.key = key
        self.set_keep_above(True)
        self.set_default_size(int(data.get("width", 640)), int(data.get("height", 460)))
        self.box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8, margin=12)
        self.add(self.box)
        self.connect("delete-event", lambda _w, _e: on_close(key) or False)
        self.update_content(data)

    def update_content(self, data):
        self.set_title(data.get("title") or "Airglide")
        for child in self.box.get_children():
            child.destroy()
        if data.get("picture"):
            pixbuf = pixbuf_from_b64(
                data["picture"],
                (max(200, int(data.get("width", 790)) - 24), max(200, int(data.get("height", 510)) - 24)),
            )
            if pixbuf:
                self.box.pack_start(Gtk.Image.new_from_pixbuf(pixbuf), True, True, 0)
        if data.get("text"):
            scroll = Gtk.ScrolledWindow()
            scroll.set_policy(Gtk.PolicyType.AUTOMATIC, Gtk.PolicyType.AUTOMATIC)
            view = Gtk.TextView(editable=False, wrap_mode=Gtk.WrapMode.WORD_CHAR)
            view.get_buffer().set_text(data["text"])
            scroll.add(view)
            self.box.pack_start(scroll, True, True, 0)
        self.show_all()
        if data.get("activate"):
            self.present()


class SideDeskWindow(Gtk.Window):
    """Secondary-display panel for replies, notes, charts, and drawings."""

    def __init__(self, side_id, data, on_closed):
        super().__init__(title=data.get("title") or "Airglide")
        self.side_id = side_id
        self.set_default_size(max(240, int(data.get("width", 480))), max(200, int(data.get("height", 420))))
        self.move(int(data.get("x", 80)), int(data.get("y", 80)))
        self.box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10, margin=14)
        self.add(self.box)
        self.connect("delete-event", lambda _w, _e: on_closed(side_id) or False)
        self.update_content(data)

    def update_content(self, data):
        self.set_title(data.get("title") or "Airglide")
        for child in self.box.get_children():
            child.destroy()
        if data.get("picture"):
            pixbuf = pixbuf_from_b64(data["picture"], (520, 380))
            if pixbuf:
                self.box.pack_start(Gtk.Image.new_from_pixbuf(pixbuf), True, True, 0)
        if data.get("text"):
            scroll = Gtk.ScrolledWindow()
            scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
            lbl = Gtk.Label(label=data["text"], xalign=0, yalign=0, wrap=True, max_width_chars=56)
            lbl.set_selectable(True)
            scroll.add(lbl)
            self.box.pack_start(scroll, True, True, 0)
        self.show_all()


PREVIEW_SIZE = (580, 360)


class ClipPlayer:
    """Plays a clip through GStreamer, with its sound, and hands each picture to the editor's preview."""

    def __init__(self, uri, on_frame, on_end, on_error):
        gi.require_version("Gst", "1.0")
        from gi.repository import Gst
        Gst.init(None)
        self.gst = Gst
        self.on_frame, self.on_end, self.on_error = on_frame, on_end, on_error
        self.lock = threading.Lock()
        self.latest = None
        self.waiting = False
        self.pipeline = Gst.ElementFactory.make("playbin", None)
        if self.pipeline is None:
            raise RuntimeError("GStreamer has no playbin.")
        # Pictures arrive at about the preview's width, in the clip's own shape.
        pictures = Gst.parse_bin_from_description(
            f"videoconvert ! videoscale ! video/x-raw,format=RGB,width={PREVIEW_SIZE[0] - 4},pixel-aspect-ratio=1/1 ! "
            "appsink name=frames max-buffers=2 drop=true emit-signals=true", True)
        pictures.get_by_name("frames").connect("new-sample", self._sample)
        self.pipeline.set_property("video-sink", pictures)
        self.pipeline.set_property("uri", uri)
        bus = self.pipeline.get_bus()
        bus.add_signal_watch()
        bus.connect("message::eos", lambda *_: self._finish(self.on_end))
        bus.connect("message::error", self._error)
        if self.pipeline.set_state(Gst.State.PLAYING) == Gst.StateChangeReturn.FAILURE:
            self.stop()
            raise RuntimeError("GStreamer could not start the clip.")

    def _sample(self, sink):
        # GStreamer's own thread. Only the newest picture waits for the main loop.
        sample = sink.emit("pull-sample")
        if sample is not None:
            caps = sample.get_caps().get_structure(0)
            buffer = sample.get_buffer()
            with self.lock:
                self.latest = (buffer.extract_dup(0, buffer.get_size()), caps.get_value("width"), caps.get_value("height"))
                show, self.waiting = not self.waiting, True
            if show:
                GLib.idle_add(self._show)
        return self.gst.FlowReturn.OK

    def _show(self):
        with self.lock:
            latest, self.latest, self.waiting = self.latest, None, False
        if latest and self.pipeline is not None:
            data, width, height = latest
            self.on_frame(GdkPixbuf.Pixbuf.new_from_bytes(
                GLib.Bytes.new(data), GdkPixbuf.Colorspace.RGB, False, 8, width, height, len(data) // max(1, height)))
        return False

    def _error(self, _bus, message):
        error, _debug = message.parse_error()
        self._finish(lambda: self.on_error(error.message))

    def _finish(self, then):
        if self.pipeline is not None:
            self.stop()
            then()

    def stop(self):
        pipeline, self.pipeline = self.pipeline, None
        if pipeline is not None:
            pipeline.get_bus().remove_signal_watch()
            pipeline.set_state(self.gst.State.NULL)


class MovieDeskWindow(Gtk.Window):
    """Airglide Studio movie editor window driven by Core's Studio."""

    def __init__(self, movie_id, data, send_cmd):
        super().__init__(title="Airglide Studio")
        self.movie_id = movie_id
        self.send_cmd = send_cmd
        self.syncing = False
        self.sliders = {}
        self.player = None
        self.set_default_size(860, 620)
        self.connect("delete-event", self._on_delete)
        self.connect("destroy", lambda _w: self.stop_playback())

        root = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10, margin=14)
        self.add(root)

        top = Gtk.Box(spacing=8)
        self.title_lbl = Gtk.Label(label="", xalign=0)
        top.pack_start(self.title_lbl, True, True, 0)
        self.play_btn = Gtk.Button(label="Play")
        self.play_btn.connect("clicked", lambda _b: send_cmd("movie-edit", {"id": movie_id, "action": "play"}))
        top.pack_end(self.play_btn, False, False, 0)
        self.undo_btn = Gtk.Button(label="Undo")
        self.undo_btn.connect("clicked", lambda _b: send_cmd("movie-edit", {"id": movie_id, "action": "undo"}))
        top.pack_end(self.undo_btn, False, False, 0)
        self.export_btn = Gtk.Button(label="Export")
        self.export_btn.connect("clicked", lambda _b: send_cmd("movie-edit", {"id": movie_id, "action": "export"}))
        top.pack_end(self.export_btn, False, False, 0)
        self.reveal_btn = Gtk.Button(label="Show Export")
        self.reveal_btn.connect("clicked", lambda _b: send_cmd("movie-edit", {"id": movie_id, "action": "reveal"}))
        top.pack_end(self.reveal_btn, False, False, 0)
        root.pack_start(top, False, False, 0)

        body = Gtk.Box(spacing=14)
        left = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.preview_img = Gtk.Image()
        left.pack_start(self.preview_img, True, True, 0)
        self.strip_img = Gtk.Image()
        left.pack_start(self.strip_img, False, False, 0)
        self.timeline = Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, 0.0, 1.0, 0.05)
        self.timeline.connect("value-changed", self._on_seek)
        left.pack_start(self.timeline, False, False, 0)
        body.pack_start(left, True, True, 0)

        self.inspector = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.inspector.set_size_request(240, -1)
        body.pack_end(self.inspector, False, False, 0)
        root.pack_start(body, True, True, 0)

        self.status_lbl = Gtk.Label(label="", xalign=0)
        self.status_lbl.get_style_context().add_class("dim-label")
        root.pack_end(self.status_lbl, False, False, 0)
        self.update_state(data)

    def _on_delete(self, *_):
        self.stop_playback()
        self.send_cmd("movie-closed", {"id": self.movie_id})
        return False

    def play(self, uri):
        """Plays the export where the preview is, as the Windows editor does. Without a decoder for it, a player opens it."""
        self.stop_playback()
        try:
            self.player = ClipPlayer(uri, self._show_frame, self._played, lambda _reason: self._play_outside(uri))
        except (ImportError, ValueError, RuntimeError, GLib.Error):
            self._play_outside(uri)

    def stop_playback(self):
        player, self.player = self.player, None
        if player is not None:
            player.stop()

    def _show_frame(self, pixbuf):
        width, height = pixbuf.get_width(), pixbuf.get_height()
        factor = min(PREVIEW_SIZE[0] / max(1, width), PREVIEW_SIZE[1] / max(1, height), 1.0)
        if factor < 1.0:
            pixbuf = pixbuf.scale_simple(max(1, round(width * factor)), max(1, round(height * factor)), GdkPixbuf.InterpType.BILINEAR)
        self.preview_img.set_from_pixbuf(pixbuf)

    def _played(self):
        # The last picture stays, as it does on Windows.
        self.player = None

    def _play_outside(self, uri):
        self.player = None
        shell.play_outside(uri)

    def _on_seek(self, scale):
        if self.syncing:
            return
        self.send_cmd("movie-edit", {"id": self.movie_id, "action": "seek", "amount": scale.get_value()})

    def update_state(self, data):
        self.syncing = True
        try:
            title = data.get("title") or "Movie"
            self.set_title(f"Airglide Studio — {title}")
            self.title_lbl.set_markup(f"<b>{GLib.markup_escape_text(title)}</b>")
            duration = max(0.1, float(data.get("duration") or 0.1))
            self.timeline.set_range(0.0, duration)
            self.timeline.set_value(float(data.get("position") or 0.0))
            self.undo_btn.set_sensitive(bool(data.get("undo")))
            self.reveal_btn.set_visible(bool(data.get("exported")))
            self.status_lbl.set_text(data.get("status") or "")

            if data.get("preview"):
                pixbuf = pixbuf_from_b64(data["preview"], PREVIEW_SIZE)
                if pixbuf:
                    self.preview_img.set_from_pixbuf(pixbuf)
            if data.get("strip"):
                pixbuf = pixbuf_from_b64(data["strip"], (580, 64))
                if pixbuf:
                    self.strip_img.set_from_pixbuf(pixbuf)

            controls = data.get("controls") or []
            if not self.sliders and controls:
                for ctrl in controls:
                    name = ctrl["name"]
                    lbl = Gtk.Label(label=name.capitalize(), xalign=0)
                    scale = Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, ctrl["min"], ctrl["max"], 1.0)
                    scale.connect("value-changed", self._make_adjust(name))
                    self.inspector.pack_start(lbl, False, False, 0)
                    self.inspector.pack_start(scale, False, False, 0)
                    self.sliders[name] = scale
            for ctrl in controls:
                scale = self.sliders.get(ctrl["name"])
                if scale:
                    scale.set_value(float(ctrl["value"]))
        finally:
            self.syncing = False
        self.show_all()
        if not data.get("exported"):
            self.reveal_btn.hide()

    def _make_adjust(self, name):
        def changed(scale):
            if self.syncing:
                return
            self.send_cmd("movie-edit", {"id": self.movie_id, "action": "adjust", "control": name, "value": scale.get_value()})
        return changed
