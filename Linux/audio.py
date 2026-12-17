"""Push-to-talk. Local PCM and speech pass through pipes, never the command line."""
import shutil
import subprocess
import threading

RECORDERS = [
    ["parec", "--raw", "--format=s16le", "--rate=16000", "--channels=1"],
    ["pw-record", "--format=s16", "--rate=16000", "--channels=1", "-"],
    ["arecord", "-q", "-t", "raw", "-f", "S16_LE", "-r", "16000", "-c", "1"],
]


class Recorder:
    def __init__(self):
        command = next((c for c in RECORDERS if shutil.which(c[0])), None)
        if not command:
            raise RuntimeError("Install PulseAudio utilities, PipeWire tools or ALSA utilities for the microphone.")
        self.proc = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        self.data = b""
        self.reader = threading.Thread(target=self.read, daemon=True)
        self.reader.start()

    def read(self):
        self.data = self.proc.stdout.read(60 * 32000)

    def finish(self):
        if self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=1)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        self.reader.join()
        self.proc.stdout.close()
        if not self.data:
            raise RuntimeError("No microphone audio. Check your default input and desktop permissions.")
        return self.data


def speak(text):
    if shutil.which("espeak-ng"):
        args = ["espeak-ng", "--stdin"]
    elif shutil.which("spd-say"):
        args = ["spd-say", "--pipe-mode", "--wait"]
    else:
        raise RuntimeError("Install espeak-ng or Speech Dispatcher to hear replies.")
    proc = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    proc.stdin.write(text[:2048].encode())
    proc.stdin.close()
    return proc
