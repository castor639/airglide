#!/usr/bin/python3 -I
"""GStreamer playback and decoding helper for airglide-core."""
import json
import math
from pathlib import Path
import sys
import threading

import gi
gi.require_version("Gst", "1.0")
from gi.repository import GLib, Gst


def emit(packet):
    sys.stdout.write(json.dumps(packet) + "\n")
    sys.stdout.flush()


def run_play(uri, initial_state, initial_mute):
    Gst.init(None)
    playbin = Gst.ElementFactory.make("playbin", "player")
    if not playbin:
        emit({"error": "Install GStreamer base plugins for media playback."})
        return 1

    playbin.set_property("uri", uri)
    playbin.set_property("mute", initial_mute == "muted")

    # Discard video in audio helper; MovieDesk plays video visually in GTK when needed.
    fakesink = Gst.ElementFactory.make("fakesink", "video-null")
    if fakesink:
        playbin.set_property("video-sink", fakesink)

    # Attach an audio level element when available so the voice meter animates while speaking.
    if Gst.ElementFactory.find("level") and Gst.ElementFactory.find("autoaudiosink"):
        try:
            audio_bin = Gst.parse_bin_from_description(
                "level name=meter interval=50000000 post-messages=true ! autoaudiosink", True
            )
            playbin.set_property("audio-sink", audio_bin)
        except GLib.Error:
            pass

    loop = GLib.MainLoop()
    state = {"ready": False, "playing": initial_state == "playing"}

    def on_message(_bus, msg):
        t = msg.type
        if t == Gst.MessageType.ERROR:
            err, _debug = msg.parse_error()
            emit({"error": err.message if err else "Could not play this media file."})
            loop.quit()
        elif t == Gst.MessageType.EOS:
            state["playing"] = False
            emit({"ended": True})
            loop.quit()
        elif t == Gst.MessageType.ASYNC_DONE and not state["ready"]:
            state["ready"] = True
            emit({"ready": True})
        elif t == Gst.MessageType.ELEMENT:
            struct = msg.get_structure()
            if struct and struct.get_name() == "level":
                rms = struct.get_value("rms")
                if rms:
                    db = max(rms)
                    level = max(0.0, min(1.0, math.pow(10.0, db / 20.0)))
                    emit({"level": round(level, 4)})
        return True

    bus = playbin.get_bus()
    bus.add_signal_watch()
    bus.connect("message", on_message)

    def report_position():
        ok, pos = playbin.query_position(Gst.Format.TIME)
        if ok and pos >= 0:
            emit({"position": pos / float(Gst.SECOND), "playing": state["playing"]})
        return True

    GLib.timeout_add(100, report_position)

    def handle_command(packet):
        op = packet.get("op")
        value = packet.get("value")
        if op == "play":
            playbin.set_state(Gst.State.PLAYING)
            state["playing"] = True
        elif op == "pause":
            playbin.set_state(Gst.State.PAUSED)
            state["playing"] = False
        elif op == "mute":
            playbin.set_property("mute", bool(value))
        elif op == "seek" and value is not None:
            ns = max(0, int(float(value) * Gst.SECOND))
            playbin.seek_simple(Gst.Format.TIME, Gst.SeekFlags.FLUSH | Gst.SeekFlags.KEY_UNIT, ns)
        return False

    def stdin_loop():
        for line in sys.stdin:
            line = line.strip()
            if not line:
                continue
            try:
                packet = json.loads(line)
                GLib.idle_add(handle_command, packet)
            except json.JSONDecodeError:
                pass
        GLib.idle_add(loop.quit)

    threading.Thread(target=stdin_loop, daemon=True).start()

    target = Gst.State.PLAYING if initial_state == "playing" else Gst.State.PAUSED
    ret = playbin.set_state(target)
    if ret == Gst.StateChangeReturn.FAILURE:
        emit({"error": "Could not open this media file."})
        return 1

    try:
        loop.run()
    finally:
        playbin.set_state(Gst.State.NULL)
    return 0


def run_decode(path, rate):
    Gst.init(None)
    uri = Path(path).resolve().as_uri() if not path.startswith("file://") else path
    pipeline = Gst.parse_launch(
        f"uridecodebin name=src ! audioconvert ! audioresample ! "
        f"audio/x-raw,format=S16LE,channels=1,rate={int(rate)} ! appsink name=sink sync=false"
    )
    pipeline.get_by_name("src").set_property("uri", uri)
    sink = pipeline.get_by_name("sink")
    sink.set_property("emit-signals", False)
    ret = pipeline.set_state(Gst.State.PLAYING)
    if ret == Gst.StateChangeReturn.FAILURE:
        return 1
    out = sys.stdout.buffer
    try:
        while True:
            sample = sink.emit("pull-sample")
            if sample is None:
                break
            buf = sample.get_buffer()
            ok, info = buf.map(Gst.MapFlags.READ)
            if ok:
                try:
                    out.write(bytes(info.data))
                finally:
                    buf.unmap(info)
        out.flush()
    finally:
        pipeline.set_state(Gst.State.NULL)
    return 0


def main():
    if len(sys.argv) < 3:
        return 2
    mode = sys.argv[1]
    if mode == "play" and len(sys.argv) >= 5:
        return run_play(sys.argv[2], sys.argv[3], sys.argv[4])
    if mode == "decode" and len(sys.argv) >= 4:
        return run_decode(sys.argv[2], int(sys.argv[3]))
    return 2


if __name__ == "__main__":
    sys.exit(main())
