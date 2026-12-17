"""Private .NET worker, non-secret preferences and Secret Service integration."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import tempfile

BASE = Path(__file__).resolve().parent
CORE = BASE / "lib/airglide-core"
VOICE = Path(os.getenv("XDG_DATA_HOME") or Path.home() / ".local/share") / "airglide/voice"
MODEL = VOICE / "ggml-tiny-q5_1.bin"
ENDPOINTS = {
    "Offline preview": "",
    "OpenAI compatible": "https://api.openai.com/v1/chat/completions",
    "Anthropic": "https://api.anthropic.com/v1/messages",
    "Gemini": "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent",
    "Custom JSON": "http://127.0.0.1:8080/step",
}
CONFIG = Path(os.getenv("XDG_CONFIG_HOME") or Path.home() / ".config") / "airglide/settings.json"


def defaults():
    return dict(kind="Offline preview", endpoint="", model="", path="", control=False,
                whisper=str(MODEL) if MODEL.is_file() else "", language="", remember=False, speak=False)


def load():
    if not CONFIG.exists():
        return defaults()
    data = json.loads(CONFIG.read_text(encoding="utf-8"))
    if not data.get("whisper"):
        data.pop("whisper", None)
    return {k: data.get(k, v) for k, v in defaults().items()}


def save(settings):
    CONFIG.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    with tempfile.NamedTemporaryFile("w", dir=CONFIG.parent, delete=False) as f:
        json.dump({k: settings[k] for k in defaults()}, f)
    os.replace(f.name, CONFIG)


def account(settings):
    scope = settings["kind"] + "\n" + settings["endpoint"]
    return hashlib.sha256(scope.encode()).hexdigest()


def secret(settings, operation, key=""):
    if not shutil.which("secret-tool"):
        raise RuntimeError("Install secret-tool and unlock a Secret Service keyring, or keep the key in memory.")
    args = ["secret-tool", operation]
    if operation == "store":
        args.append("--label=Airglide model key")
    result = subprocess.run(args + ["application", "airglide", "endpoint", account(settings)],
                            input=key, capture_output=True, timeout=45, text=True)
    if result.returncode:
        raise RuntimeError("Keyring unavailable. Unlock it or enter a session key in Settings.")
    return result.stdout.strip()


class Engine:
    def __init__(self):
        self.proc = None

    def call(self, op, **data):
        if self.proc is None:
            if not CORE.is_file():
                raise RuntimeError("Build the Linux package first, then start its airglide launcher.")
            # Keep temporary Whisper WAVs private and remove them even on cancellation.
            self.temp = tempfile.TemporaryDirectory(prefix="airglide-")
            self.proc = subprocess.Popen([CORE], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                         encoding="utf-8", start_new_session=True,
                                         env=dict(os.environ, TMPDIR=self.temp.name,
                                                  PATH=str(VOICE) + os.pathsep + os.environ.get("PATH", "")))
        proc = self.proc
        proc.stdin.write(json.dumps(dict(op=op, **data)) + "\n")
        proc.stdin.flush()
        line = proc.stdout.readline()
        if not line:
            self.stop()
            raise RuntimeError("The Linux core stopped. Check the package architecture and system libraries.")
        packet = json.loads(line)
        if "error" in packet:
            raise RuntimeError(packet["error"])
        return packet

    def stop(self):
        proc, self.proc = self.proc, None
        if proc:
            if proc.poll() is None:
                try:
                    os.killpg(proc.pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
            proc.wait(timeout=3)
            proc.stdin.close()
            proc.stdout.close()
            self.temp.cleanup()
