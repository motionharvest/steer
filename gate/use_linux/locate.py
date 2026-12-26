"""Find a named target on screen with Qwen 3.5 4B in LM Studio, and optionally click it.

    python3 -m use_linux locate "<target>" [--monitor NAME] [--click]

use-linux's find reads the accessibility tree and OCR, so it cannot see an
icon, a canvas or a control with no name. Before this command, the agent then
took a screenshot and looked at it itself, a round trip through the big
model. locate asks a small local model instead, in about two and a half
seconds:

1. It captures one monitor (the one holding the active window, unless
   --monitor names one) with the real tool's own screen reader, once the
   screen has settled.
2. It sends the picture and the target's words to Qwen, which answers with a
   point in coordinates from 0 to 1000 across the picture.
3. It scales that point to the monitor's pixels and adds the monitor's place
   on the desktop.
4. It reads the words round the point, and names the accessibility control
   under it when the tree is on, so the agent can see a miss before it costs
   anything: on real text targets Qwen hit about half (test/locate/measure.py).
5. With --click, it clicks the point through the real tool.

locate never loads a model: the GPU holds one such model beside the desktop,
and loading one could push out another. When LM Studio is down, Qwen is not
loaded, or the answer has no point, locate fails and says so, and the agent
falls back to its screenshot.

  STEER_LOCATE_URL    LM Studio's address (default http://localhost:1234)
  STEER_LOCATE_MODEL  the model id (default qwen3.5-4b)
"""
import base64
import json
import os
import re
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

URL = os.environ.get("STEER_LOCATE_URL") or "http://localhost:1234"
MODEL = os.environ.get("STEER_LOCATE_MODEL") or "qwen3.5-4b"
TIMEOUT_S = 30
# A 1920x1080 picture takes about 2,100 tokens; a smaller context fails on it.
MIN_CONTEXT = 4096

PROMPT = ('Locate {target} in this screenshot. Reply only with JSON {{"point_2d":[x,y]}} '
          "using coordinates normalized to 0-1000.")


def tool(tool_dir: Path, *args: str) -> Dict[str, Any]:
    """Run one real use-linux command and read its JSON answer."""
    from use_linux import quiet
    out = subprocess.run(quiet.command(*args), cwd=tool_dir,
                         capture_output=True, text=True)
    try:
        return json.loads(out.stdout)
    except json.JSONDecodeError:
        return {"ok": False, "error": (out.stderr or out.stdout).strip()[-300:] or "no answer"}


def model_ready() -> Optional[str]:
    """None when Qwen is loaded with room for a picture, otherwise why not."""
    try:
        with urllib.request.urlopen(f"{URL}/api/v0/models", timeout=3) as r:
            models = json.load(r)["data"]
    except (OSError, ValueError, KeyError) as exc:
        return f"LM Studio does not answer at {URL} ({type(exc).__name__})"
    found = next((m for m in models if m.get("id") == MODEL), None)
    if found is None:
        return f"LM Studio has no model {MODEL}"
    if found.get("state") != "loaded":
        return f"{MODEL} is not loaded in LM Studio (lms load {MODEL} --context-length 8192 -y)"
    if (found.get("loaded_context_length") or 0) < MIN_CONTEXT:
        return f"{MODEL} is loaded with a context of {found.get('loaded_context_length')}, too small for a screenshot"
    return None


def ask(png: bytes, target: str) -> Tuple[str, int]:
    """Qwen's raw answer for one picture and target, and how long it took in ms."""
    body = {
        "model": MODEL,
        "temperature": 0,
        "reasoning_effort": "none",  # without it Qwen thinks for 10 to 40 seconds
        "max_tokens": 64,
        "messages": [{"role": "user", "content": [
            {"type": "image_url", "image_url": {"url": "data:image/png;base64," + base64.b64encode(png).decode()}},
            {"type": "text", "text": PROMPT.format(target=target)},
        ]}],
    }
    req = urllib.request.Request(f"{URL}/v1/chat/completions", json.dumps(body).encode(),
                                 {"Content-Type": "application/json"})
    started = time.monotonic()
    with urllib.request.urlopen(req, timeout=TIMEOUT_S) as r:
        reply = json.load(r)
    return reply["choices"][0]["message"]["content"] or "", round((time.monotonic() - started) * 1000)


def parse_point(text: str) -> Optional[Tuple[float, float]]:
    """The first two numbers of the answer, skipping the 2 in the key point_2d.

    Qwen sometimes wraps the JSON in a code fence or adds a label, so the
    numbers are read from the text rather than parsed as JSON.
    """
    numbers = [float(n) for n in re.findall(r"-?\d+(?:\.\d+)?", text.replace("point_2d", ""))]
    if len(numbers) < 2:
        return None
    x, y = numbers[0], numbers[1]
    if not (0 <= x <= 1000 and 0 <= y <= 1000):
        return None
    return x, y


def to_desktop(point: Tuple[float, float], rect: Dict[str, int]) -> Dict[str, int]:
    """Scale a 0-1000 point to the captured monitor and add the monitor's place on the desktop."""
    return {"x": rect["x"] + min(round(point[0] * rect["width"] / 1000), rect["width"] - 1),
            "y": rect["y"] + min(round(point[1] * rect["height"] / 1000), rect["height"] - 1)}



CAPTURE = r"""
import json, sys
from use_linux import desktop
x11 = desktop.x11()
monitors = x11.monitors()
name, out = sys.argv[1] or None, sys.argv[2]
inside = lambda p, r: r["x"] <= p[0] < r["x"] + r["width"] and r["y"] <= p[1] < r["y"] + r["height"]
if name is None:  # the monitor holding the centre of the active window, else the pointer's
    win = x11.active_window_id() and desktop.get_window(x11.active_window_id())
    f = win and win["frame_rect"]
    p = (f["x"] + f["width"] // 2, f["y"] + f["height"] // 2) if f else x11.pointer()
    chosen = next((m for m in monitors if inside(p, m)), None)
elif name == "primary":
    chosen = next((m for m in monitors if m["primary"]), None)
else:
    chosen = next((m for m in monitors if m["name"] == name), None)
if chosen is None:
    print(json.dumps({"ok": False, "error": f"No monitor {name!r}; the monitors are "
                      + ", ".join(m["name"] for m in monitors)}))
    sys.exit()
desktop.settle_screen()
r = {k: chosen[k] for k in ("x", "y", "width", "height")}
desktop.grab((r["x"], r["y"], r["x"] + r["width"], r["y"] + r["height"])).save(out)
print(json.dumps({"ok": True, "monitor": chosen["name"], "rect": r}))
"""


def capture(tool_dir: Path, monitor: Optional[str], out: Path) -> Dict[str, Any]:
    """Save one monitor's pixels to out, and say which monitor and where it sits on the desktop.

    The picture goes only to the model on this computer, so it is not
    redacted: redaction reads every word first, which takes about three
    seconds, and exists for pictures that leave the computer.
    """
    done = subprocess.run([sys.executable, "-c", CAPTURE, monitor or "", str(out)], cwd=tool_dir,
                          capture_output=True, text=True, timeout=20)
    try:
        return json.loads(done.stdout)
    except json.JSONDecodeError:
        return {"ok": False, "error": done.stderr.strip()[-300:] or "no answer"}


UNDER = r"""
import json, os, sys, tempfile
from use_linux import a11y, desktop, ocr
x, y = int(sys.argv[1]), int(sys.argv[2])
inside = lambda r: r["x"] <= x < r["x"] + r["width"] and r["y"] <= y < r["y"] + r["height"]
desk = desktop.x11().current_desktop()
wins = [w for w in desktop.windows(include_shell=True)  # topmost first
        if not w["minimized"] and w["desktop"] in (desk, desktop.ALL_DESKTOPS, None) and inside(w["frame_rect"])]
win = wins[0] if wins else None
out = {"window": win and win["title"], "control": None, "text_near": None}
tree = a11y.controls(win) if win else {"available": False}
if tree["available"]:
    hits = [c for c in tree["controls"] if inside(c)]
    if hits:
        c = min(hits, key=lambda c: c["width"] * c["height"])
        out["control"] = {"role": c.get("role"), "name": c.get("name")}
# The words in a strip round the point, nearest first, read from a small picture.
sw, sh = 320, 48
left, top = max(x - sw // 2, 0), max(y - sh // 2, 0)
with tempfile.TemporaryDirectory() as d:
    path = os.path.join(d, "near.png")
    desktop.grab((left, top, left + sw, top + sh), announce=False).resize((sw * 2, sh * 2)).save(path)
    words = ocr.words(path)
dist = lambda w: abs(left + (w["x"] + w["width"] / 2) / 2 - x) + abs(top + (w["y"] + w["height"] / 2) / 2 - y)
words = sorted(words, key=dist)[:6]
out["text_near"] = " ".join(w["text"] for w in sorted(words, key=lambda w: (w["y"] // 20, w["x"]))) or None
print(json.dumps(out))
"""


def under_point(tool_dir: Path, p: Dict[str, int]) -> Dict[str, Any]:
    """What is at the point: its window, the words read round it, and its accessibility control when the tree is on.

    Qwen gives no confidence, and on real text targets about half its points
    miss. These let the agent see a miss before it clicks.
    """
    out = subprocess.run([sys.executable, "-c", UNDER, str(p["x"]), str(p["y"])], cwd=tool_dir,
                         capture_output=True, text=True, timeout=10)
    try:
        return json.loads(out.stdout)
    except json.JSONDecodeError:
        return {"window": None, "control": None, "text_near": None, "error": out.stderr.strip()[-200:]}


def locate(tool_dir: Path, target: str, monitor: Optional[str] = None, click: bool = False) -> Dict[str, Any]:
    started = time.monotonic()
    why = model_ready()
    if why:
        return {"ok": False, "found": False, "error": f"{why}. Take a screenshot and look instead."}
    with tempfile.TemporaryDirectory(prefix="steer-locate-") as tmp:
        shot = capture(tool_dir, monitor, Path(tmp) / "screen.png")
        if not shot.get("ok"):
            return {"ok": False, "found": False, "error": f"screenshot failed: {shot.get('error')}"}
        png = (Path(tmp) / "screen.png").read_bytes()
    rect, monitor = shot["rect"], shot["monitor"]
    try:
        answer, model_ms = ask(png, target)
    except (OSError, ValueError, KeyError) as exc:
        return {"ok": False, "found": False, "error": f"Qwen failed: {type(exc).__name__}: {exc}"[:300]
                + ". Take a screenshot and look instead."}
    point = parse_point(answer)
    if point is None:
        return {"ok": False, "found": False, "answer": answer[:200], "model_ms": model_ms,
                "error": "Qwen gave no point. Take a screenshot and look instead."}
    p = to_desktop(point, rect)
    result: Dict[str, Any] = {"ok": True, "found": True, "target": target, "monitor": monitor,
                              "point": p, "model_ms": model_ms}
    result.update(under_point(tool_dir, p))
    if click:
        result["clicked"] = tool(tool_dir, "click", str(p["x"]), str(p["y"]))
        result["ok"] = bool(result["clicked"].get("ok"))
    result["ms"] = round((time.monotonic() - started) * 1000)
    return result


def run(tool_dir: Path, argv: List[str]) -> int:
    import argparse
    parser = argparse.ArgumentParser(prog="use_linux locate",
                                     description="Find a named target on screen with Qwen, and optionally click it")
    parser.add_argument("target", help='The target in words, such as "the blue Send button"')
    parser.add_argument("--monitor", help="A RandR monitor name (default: the active window's monitor)")
    parser.add_argument("--click", action="store_true", help="Click the point Qwen gives")
    args = parser.parse_args(argv)
    result = locate(tool_dir, args.target, args.monitor, args.click)
    print(json.dumps(result, indent=2))
    return 0 if result["ok"] else 1
