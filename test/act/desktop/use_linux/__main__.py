"""A stand-in desktop for measuring how soon a real agent acts: it answers as
use-linux does, with made-up windows, and touches nothing."""
import json, shlex, sys, time
from pathlib import Path

ICON = {"org.x.editor.desktop": (13, "Xed", "*letter.txt (~/Documents)"), "nemo.desktop": (42, "Nemo", "Music"),
        "org.gnome.Calculator.desktop": (43, "org.gnome.Calculator", "Calculator")}
APPS = [("Calculator", "org.gnome.Calculator.desktop"), ("Files", "nemo.desktop"), ("Firefox", "firefox.desktop"),
        ("Text Editor", "org.x.editor.desktop"), ("Terminal", "org.gnome.Terminal.desktop"), ("Celluloid", "io.github.celluloid_player.Celluloid.desktop")]


def window(i, app, title, x=100):
    return {"id": i, "wm_class": app, "title": title, "minimized": False, "desktop": 0,
            "frame_rect": {"x": x, "y": 40, "width": 900, "height": 700}}


OPEN = [window(11, "firefox", "Example page — Mozilla Firefox"), window(12, "Celluloid", "Example song — Celluloid", 1000),
        window(13, "Xed", "*letter.txt (~/Documents)", 500)]  # a document of the user's own, not to be typed into


# What the stand-in xdg-open was last asked to open (see run.rs).
OPENED = Path(__file__).resolve().parent.parent / "opened"
if OPENED.exists():
    OPEN.insert(0, window(45, "Viewer", OPENED.read_text().strip().rsplit("/", 1)[-1]))


def one(args):
    name = args[0]
    if name == "state":
        return {"monitors": [{"name": "DP-1", "x": 0, "y": 0, "width": 1920, "height": 1080, "primary": True}],
                "current_desktop": 0, "active_window": OPEN[0], "windows": OPEN}
    if name == "apps":
        return {"apps": [{"name": n, "id": i} for n, i in APPS]}
    if name == "recall":
        return {"found": False}
    if name in ("ready", "launch"):
        hit = next((v for k, v in ICON.items() if args[1].removesuffix(".desktop") == k.removesuffix(".desktop")), (44, args[1], args[1]))
        return {"ok": True, "ready": True, "window": window(*hit)}
    if name == "close":
        return {"ok": True, "closed": True}
    if name == "expect":
        return {"ok": True, "met": True}
    return {"ok": True, "settled": True}


args = sys.argv[1:]
if args[0] == "do":
    steps = []
    for line in sys.stdin.read().splitlines():
        if line.strip() and not line.startswith("#"):
            steps.append(dict(one(shlex.split(line)), step=line))
    time.sleep(0.4)
    opened = [s["window"] for s in steps if "window" in s]
    closed = [w for s in steps if s.get("closed") for w in OPEN if str(w["id"]) in s["step"]]
    print(json.dumps({"ok": True, "steps": steps, "screen": {"active_window": (opened or OPEN)[-1], "opened": opened, "closed": closed}}))
else:
    time.sleep(0.1)
    print(json.dumps(one(args)))
