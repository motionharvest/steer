"""Measure how often Qwen's locate lands on real on-screen targets. It reads the screen and never clicks.

    python3 test/locate/measure.py [--per-window 15] [--out DIR]

The ground truth is the accessibility tree. On each monitor the topmost
application window gives its named controls, each with its exact box. When
accessibility is switched off, as it is on the desktop where Steer runs,
the window's OCR text groups stand in, each with the box of its words, and
the target is `the text "<words>"`; that measures text targets, not icons. A
control counts only when no other window covers it, its name is unique in
the window (so its words name one thing), and it is between 8 pixels and a
third of the monitor across. For each control the script asks Qwen for
`the "<name>" <role>`, exactly as locate does, and counts a hit when the
point falls inside the control's box, widened by SLACK pixels.

Each monitor is captured once and every question about it uses that picture,
so the screen must hold still while it runs. The results, with each target,
point and time, are written to DIR as measure.json.
"""
import argparse
import importlib.util
import json
import os
import random
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("steer_locate", ROOT / "gate" / "use_linux" / "locate.py")
locate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(locate)

SLACK = 4

CONTROLS = r"""
import json, os, sys, tempfile
from use_linux import a11y, desktop, ocr
desk = desktop.x11().current_desktop()
mons = desktop.x11().monitors()
out = []
for m in mons:
    centre = lambda r: (r["x"] + r["width"] // 2, r["y"] + r["height"] // 2)
    on = lambda r: m["x"] <= centre(r)[0] < m["x"] + m["width"] and m["y"] <= centre(r)[1] < m["y"] + m["height"]
    wins = [w for w in desktop.windows() if not w["minimized"] and w["desktop"] in (desk, desktop.ALL_DESKTOPS)
            and on(w["frame_rect"])]
    if not wins:
        continue
    win = wins[0]
    covers = [w["frame_rect"] for w in desktop.covering_windows(win["id"])]
    tree = a11y.controls(win)
    controls, source = tree["controls"], "accessibility"
    if not tree["available"]:  # read the window's words instead: each OCR text group is a target
        with tempfile.TemporaryDirectory() as d:
            path = os.path.join(d, "w.png")
            shot = desktop.screenshot(path, region=win["frame_rect"])
            area = shot["rect"]
            controls = [dict(g, role="text", name=g["text"])
                        for g in ocr.offset(ocr.group_words(ocr.words(path)), area["x"], area["y"])]
        source = "ocr"
    out.append({"monitor": m["name"], "window": win["title"], "wm_class": win["wm_class"],
                "source": source, "controls": controls, "covers": covers})
print(json.dumps(out))
"""


def overlaps(a, b):
    return (min(a["x"] + a["width"], b["x"] + b["width"]) > max(a["x"], b["x"])
            and min(a["y"] + a["height"], b["y"] + b["height"]) > max(a["y"], b["y"]))


def usable(c, mon, covers, names):
    inside = (c["x"] >= mon["x"] and c["y"] >= mon["y"] and c["x"] + c["width"] <= mon["x"] + mon["width"]
              and c["y"] + c["height"] <= mon["y"] + mon["height"])
    size = 8 <= c["width"] <= mon["width"] / 3 and 8 <= c["height"] <= mon["height"] / 3
    name = c["name"].strip()
    if c["role"] == "text":  # OCR misreads icons as stray marks; keep groups that read as words
        words = re.findall(r"[A-Za-z]{3,}", name)
        letters = sum(ch.isalnum() or ch == " " for ch in name)
        if not words or letters < 0.8 * len(name):
            return False
    return (inside and size and 0 < len(name) <= 60 and names.count(name) == 1
            and not any(overlaps(c, r) for r in covers))


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--per-window", type=int, default=15)
    parser.add_argument("--out", type=Path, default=Path("."))
    parser.add_argument("--seed", type=int, default=7)
    args = parser.parse_args()
    why = locate.model_ready()
    if why:
        print(why)
        return 1
    tool_dir = Path(os.environ.get("STEER_USE_LINUX_DIR") or Path.home() / "lab" / "screen-prompt-3" / "use-linux")
    windows = json.loads(subprocess.run([sys.executable, "-c", CONTROLS], cwd=tool_dir,
                                        capture_output=True, text=True, timeout=120).stdout)
    rng = random.Random(args.seed)
    rows = []
    with tempfile.TemporaryDirectory(prefix="steer-measure-") as tmp:
        for w in windows:
            shot = locate.capture(tool_dir, w["monitor"], Path(tmp) / f"{w['monitor']}.png")
            if not shot.get("ok"):
                print("capture failed:", shot.get("error"))
                continue
            mon, png = shot["rect"], (Path(tmp) / f"{w['monitor']}.png").read_bytes()
            names = [c["name"].strip() for c in w["controls"]]
            pool = [c for c in w["controls"] if usable(c, mon, w["covers"], names)]
            picked = rng.sample(pool, min(args.per_window, len(pool)))
            print(f"{w['monitor']}: {w['wm_class']} ({w['source']}), {len(pool)} usable targets of {len(w['controls'])}, "
                  f"asking about {len(picked)}", flush=True)
            for c in picked:
                name = c["name"].strip()
                target = f'the text "{name}"' if c["role"] == "text" else f'the "{name}" {c["role"]}'
                answer, ms = locate.ask(png, target)
                point = locate.parse_point(answer)
                p = locate.to_desktop(point, mon) if point else None
                hit = bool(p) and (c["x"] - SLACK <= p["x"] < c["x"] + c["width"] + SLACK
                                   and c["y"] - SLACK <= p["y"] < c["y"] + c["height"] + SLACK)
                miss_px = None
                if p and not hit:
                    dx = max(c["x"] - p["x"], 0, p["x"] - (c["x"] + c["width"]))
                    dy = max(c["y"] - p["y"], 0, p["y"] - (c["y"] + c["height"]))
                    miss_px = round((dx * dx + dy * dy) ** 0.5)
                rows.append({"monitor": w["monitor"], "app": w["wm_class"], "target": target, "role": c["role"],
                             "box": {k: c[k] for k in ("x", "y", "width", "height")}, "point": p, "hit": hit,
                             "miss_px": miss_px, "model_ms": ms, "answer": answer[:80]})
                print(f"  {'hit ' if hit else 'MISS'} {ms:5d} ms  {target[:70]}"
                      + (f"  ({miss_px} px off)" if miss_px is not None else ""), flush=True)
    hits = sum(r["hit"] for r in rows)
    times = sorted(r["model_ms"] for r in rows)
    summary = {"when": time.strftime("%Y-%m-%d %H:%M"), "model": locate.MODEL, "slack_px": SLACK,
               "targets": len(rows), "hits": hits, "hit_rate": round(hits / len(rows), 3) if rows else None,
               "median_ms": times[len(times) // 2] if times else None,
               "by_role": {}}
    for r in rows:
        b = summary["by_role"].setdefault(r["role"], {"targets": 0, "hits": 0})
        b["targets"] += 1
        b["hits"] += r["hit"]
    args.out.mkdir(parents=True, exist_ok=True)
    (args.out / "measure.json").write_text(json.dumps({"summary": summary, "rows": rows}, indent=2))
    print(json.dumps(summary, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
