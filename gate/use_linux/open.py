"""Open a file, a folder or a web page in its usual app.

    python3 -m use_linux open "<path or web address>"
    python3 -m use_linux open --for-work "<web address>"

The agent finds things with the terminal, which is quicker than looking for
them on screen. Opening one goes through the gate like every other action,
so it takes its turn on the screen and the user can stop it. The app starts
in a session of its own: stopping the agent leaves it open.

With `--for-work` a page opens in a browser window of its own, which Steer can
close when the task ends without touching the user's tabs (see tidy.py).

The answer names the window that came up or changed, so the agent can tell
that it worked. An app may take longer than this waits; then `window` is null.
"""
import json
import shutil
import subprocess
import sys
import time
from pathlib import Path
from typing import Any, Dict, List, Optional
from urllib.parse import urlparse

WAIT_S = 5.0


def windows(tool_dir: Path) -> Optional[Dict[int, str]]:
    """Every open window's title by its id, or None when they cannot be read."""
    out = subprocess.run([sys.executable, "-m", "use_linux", "state"], cwd=tool_dir, capture_output=True, text=True)
    try:
        return {w["id"]: w["title"] for w in json.loads(out.stdout)["windows"]}
    except (ValueError, KeyError, TypeError):
        return None


def target(text: str) -> Optional[str]:
    """The address, or the full path of something that exists."""
    if urlparse(text).scheme in ("http", "https"):
        return text
    path = Path(text.removeprefix("file://")).expanduser()
    return str(path.resolve()) if path.exists() else None


def own_window(address: str) -> Optional[List[str]]:
    """The command that shows a page in a new window of the usual browser."""
    usual = subprocess.run(["xdg-settings", "get", "default-web-browser"], capture_output=True, text=True).stdout.lower()
    for browser in ("firefox", "google-chrome", "chromium", "brave-browser", "microsoft-edge"):
        if browser in usual and shutil.which(browser):
            return [browser, "--new-window", address]
    return None


def open_it(tool_dir: Path, text: str, for_work: bool = False) -> Dict[str, Any]:
    what = target(text)
    if what is None:
        return {"ok": False, "error": f"There is no file or folder {text!r}. Find its path with the terminal first."}
    command = own_window(what) if for_work and "://" in what else None
    before = windows(tool_dir)
    opener = subprocess.Popen(command or ["xdg-open", what], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL, start_new_session=True)
    window = None
    until = time.monotonic() + WAIT_S
    while before is not None and window is None and time.monotonic() < until:
        time.sleep(0.2)
        if opener.poll():
            return {"ok": False, "error": f"No app could open {what} (xdg-open answered {opener.returncode})."}
        now = windows(tool_dir) or {}
        window = next(({"id": i, "title": t, "new": i not in before} for i, t in now.items() if before.get(i) != t), None)
    return {"ok": True, "opened": what, "window": window}


def run(tool_dir: Path, argv: List[str]) -> int:
    for_work = argv[:1] == ["--for-work"]
    argv = argv[1:] if for_work else argv
    if len(argv) != 1 or argv[0] in ("-h", "--help"):
        print(json.dumps({"ok": False, "error": 'Usage: python3 -m use_linux open "<path or web address>"'}))
        return 2
    result = open_it(tool_dir, argv[0], for_work)
    print(json.dumps(result, indent=2))
    return 0 if result["ok"] else 1
