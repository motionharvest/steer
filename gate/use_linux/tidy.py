"""What a task opened on the desktop, and closing it again when the task ends.

Every command an agent runs through the gate is watched: the windows before it
and after it are compared, and what is new is written down in the task's own
folder (`STEER_OWN`). The agent's word is not asked. When it is unclear who
opened something, it is not written down, and so it is never closed:

  - The user's hands were at work during the command.
  - The window belongs to a program that was open before and that the command
    had nothing to do with, such as a call that comes in.
  - A program that was not running came up with several windows, as a browser
    does that brings back the user's own.
  - A window came up between two commands, or on a terminal command's account,
    unless its program is marked as this task's.

A page opened in a browser that is open already is a new tab, which no window
list shows. It is written down with the titles its window had before and has
since, and is closed only while that window still shows it.

A background program is this task's when it carries the task's folder in its
environment, which every program its agent starts inherits.

When the task ends, `list` gives what is still there, untouched by the user
(`STEER_USED`: each window their hands last used, and when, written by Steer).
Steer decides which of it only served the work (see rust/tidy.rs), and `close`
closes that. It waits for the user to be still, checks everything again, and
leaves a window that holds unsaved work or asks something, and says so.
"""
import json
import os
import signal
import sys
import time
from pathlib import Path

OWN = os.environ.get("STEER_OWN", "")
USED = os.environ.get("STEER_USED", "")
# A stand-in desktop for tests: a JSON file in place of the X display.
STAND_IN = os.environ.get("STEER_WINDOWS", "")
OPENS = ("open", "launch", "ready")
UNSAVED = ("*", "•", "●")
CLOSING_S = 3.0


class Screen:
    """The windows of the X display."""

    def __init__(self):
        from Xlib import X, display
        from Xlib.protocol import event
        self.X, self.event = X, event
        self.d = display.Display()
        self.root = self.d.screen().root

    def prop(self, win, name):
        try:
            p = win.get_full_property(self.d.intern_atom(name), self.X.AnyPropertyType)
            return p.value if p is not None else None
        except Exception:  # the window has gone
            return None

    def windows(self) -> dict:
        out = {}
        for i in self.prop(self.root, "_NET_CLIENT_LIST") or []:
            win = self.d.create_resource_object("window", int(i))
            kinds = [self.d.get_atom_name(a) for a in self.prop(win, "_NET_WM_WINDOW_TYPE") or []]
            if any(k.endswith(("_DESKTOP", "_DOCK")) for k in kinds):
                continue
            title = self.prop(win, "_NET_WM_NAME") or self.prop(win, "WM_NAME") or b""
            title = title.decode("utf-8", "replace") if isinstance(title, bytes) else str(title)
            name = self.prop(win, "WM_CLASS") or b""
            name = name.decode("utf-8", "replace") if isinstance(name, bytes) else str(name)
            pid, owner = self.prop(win, "_NET_WM_PID"), self.prop(win, "WM_TRANSIENT_FOR")
            states = [self.d.get_atom_name(a) for a in self.prop(win, "_NET_WM_STATE") or []]
            out[int(i)] = {"title": title, "app": name.strip("\0").split("\0")[-1], "pid": int(pid[0]) if pid else self.owner(int(i)),
                           "for": int(owner[0]) if owner else 0, "hidden": "_NET_WM_STATE_HIDDEN" in states}
        return out

    def owner(self, window: int) -> int:
        """The program behind a window that does not name it, as the X server knows it."""
        try:
            from Xlib.ext import res
            got = self.d.res_query_client_ids([{"client": window, "mask": res.LocalClientPIDMask}])
            return next((int(i.value[0]) for i in got.ids if i.value), 0)
        except Exception:
            return 0

    def active(self) -> int:
        a = self.prop(self.root, "_NET_ACTIVE_WINDOW")
        return int(a[0]) if a else 0

    def tell(self, window: int, message: str, data: list) -> None:
        win = self.d.create_resource_object("window", window)
        e = self.event.ClientMessage(window=win, client_type=self.d.intern_atom(message), data=(32, (data + [0] * 5)[:5]))
        self.root.send_event(e, event_mask=self.X.SubstructureRedirectMask | self.X.SubstructureNotifyMask)
        self.d.sync()

    def close(self, window: int) -> None:
        self.tell(window, "_NET_CLOSE_WINDOW", [self.X.CurrentTime, 2])

    def activate(self, window: int) -> None:
        self.tell(window, "_NET_ACTIVE_WINDOW", [2, self.X.CurrentTime])

    def close_tab(self, window: int) -> None:
        from use_linux import quiet
        import subprocess
        subprocess.run(quiet.command("key", "ctrl+w", "--confirm"), cwd=os.environ.get("STEER_USE_LINUX_DIR"),
                       start_new_session=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


class StandIn:
    """{"active": id, "windows": {id: {title, app, pid, for, hidden, tabs, unsaved}}}"""

    def read(self) -> dict:
        return json.loads(Path(STAND_IN).read_text())

    def write(self, d) -> None:
        new = Path(STAND_IN + f".{os.getpid()}")
        new.write_text(json.dumps(d))
        os.replace(new, STAND_IN)

    def windows(self) -> dict:
        blank = {"title": "", "app": "", "pid": 0, "for": 0, "hidden": False}
        return {int(i): {**blank, **w} for i, w in self.read()["windows"].items()}

    def active(self) -> int:
        return self.read().get("active", 0)

    def close(self, window: int) -> None:
        d = self.read()
        if not d["windows"][str(window)].get("unsaved"):
            del d["windows"][str(window)]
            if d.get("active") == window:
                d["active"] = 0
            self.write(d)

    def activate(self, window: int) -> None:
        self.write({**self.read(), "active": window})

    def close_tab(self, window: int) -> None:
        d = self.read()
        w = d["windows"][str(window)]
        w["tabs"].pop()
        w["title"] = w["tabs"][-1]
        self.write(d)


def screen():
    """The desktop, or None when it cannot be read: then nothing is written down."""
    try:
        return StandIn() if STAND_IN else Screen()
    except Exception:
        return None


def number(path) -> float:
    try:
        return float(Path(path).read_text())
    except (OSError, ValueError):
        return 0.0


def used() -> dict:
    """When the user's hands last used each window."""
    out = {}
    try:
        for line in Path(USED).read_text().splitlines():
            window, at = line.split()
            out[int(window)] = float(at)
    except (OSError, ValueError):
        pass
    return out


def started(pid: int) -> float:
    """When a program started, in seconds as `time.time` counts them."""
    try:
        ticks = int(Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[19])
        up = float(Path("/proc/uptime").read_text().split()[0])
        return time.time() - up + ticks / os.sysconf("SC_CLK_TCK")
    except (OSError, ValueError, IndexError):
        return 0.0


def ours(pid: int) -> bool:
    """Whether a program was started by this task's agent, or by what it started."""
    try:
        return pid > 0 and f"STEER_OWN={OWN}".encode() in Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
    except OSError:
        return False


def read() -> dict:
    try:
        return json.loads((Path(OWN) / "opened.json").read_text())
    except (OSError, ValueError):
        return {"windows": {}, "tabs": []}


def write(book: dict) -> None:
    new = Path(OWN) / f"opened-{os.getpid()}"
    new.write_text(json.dumps(book))
    os.replace(new, Path(OWN) / "opened.json")


class Watch:
    """Looks before a command, and writes down after it what it opened."""

    def __init__(self, args):
        self.args = args
        self.at = time.time()
        self.screen = screen() if OWN and os.path.isdir(OWN) else None
        try:
            self.before = self.screen.windows() if self.screen else None
            self.active = self.screen.active() if self.screen else 0
        except Exception:
            self.screen = None

    def end(self, hands: bool) -> None:
        """`hands`: the user was at the computer at some time since it began."""
        if self.screen is None:
            return
        try:
            self.note(hands)
        except Exception:
            pass  # not written down, so not closed

    def note(self, hands: bool) -> None:
        now, active, book = self.screen.windows(), self.screen.active(), read()
        # What the user had in front as the task first acted.
        book.setdefault("front", {"id": self.active, **pick(self.before.get(self.active))} if self.active in self.before else None)
        words = " ".join(self.args).split()
        opens = any(w in OPENS for w in words)
        new = [i for i in now if i not in self.before]
        fresh = {i for i in new if started(now[i]["pid"]) >= self.at - 1}
        if not hands:
            for i in new:
                w = now[i]
                near = w["pid"] in (self.before.get(self.active, {}).get("pid"), now.get(active, {}).get("pid"))
                many = i in fresh and sum(now[j]["pid"] == w["pid"] and not now[j]["for"] for j in fresh) > 1
                if (ours(w["pid"]) or i in fresh or opens or near) and not many:
                    book["windows"][str(i)] = {**pick(w), "at": time.time()}
            self.note_tab(now, active, book, new, words)
        else:
            book["tabs"] = [t for t in book["tabs"] if now.get(t["window"], {}).get("title") == t["title"]]
        book["last"] = time.time()
        write(book)

    def note_tab(self, now, active, book, new, words) -> None:
        page = self.args[:1] == ["open"] and self.args[-1].startswith(("http://", "https://"))
        key = [w.strip("'\",") for w in words].count("ctrl+t") == 1
        w, was = now.get(active), self.before.get(active)
        tabs = [t for t in book["tabs"] if t["window"] in now]
        if (page or key) and not new and w and was and w["title"] != was["title"]:
            tabs.append({"window": active, "title": w["title"], "before": was["title"], **{k: w[k] for k in ("app", "pid")}, "at": time.time()})
        elif not (page or key):
            # A page that came up since the last command has its real title now.
            # A command that changes the title may have gone to another tab, so
            # it is unclear from then on which one is this task's.
            settle(tabs, self.before, book)
            tabs = [t for t in tabs if now[t["window"]]["title"] == self.before.get(t["window"], {}).get("title")]
        book["tabs"] = tabs


def settle(tabs: list, windows: dict, book: dict) -> None:
    """Takes the newest tab's title as it is now, when no hand and no command
    has been at work since the last one."""
    if tabs and tabs[-1]["window"] in windows and number(os.environ.get("STEER_HANDS", "")) < book.get("last", 0):
        tabs[-1]["title"] = windows[tabs[-1]["window"]]["title"]


def pick(w) -> dict:
    return {k: (w or {}).get(k) for k in ("title", "app", "pid")}


def programs(windows: dict) -> dict:
    """This task's programs that show no window and belong to none that does.
    None at all while a window's program is not known, since it may be one."""
    if any(not w["pid"] for w in windows.values()):
        return {}
    parents, mine = {}, set()
    for p in Path("/proc").iterdir():
        if p.name.isdigit():
            try:
                parents[int(p.name)] = int((p / "stat").read_text().rsplit(")", 1)[1].split()[1])
            except (OSError, ValueError, IndexError):
                continue
            if ours(int(p.name)):
                mine.add(int(p.name))

    def line(pid):
        while pid > 1:
            yield pid
            pid = parents.get(pid, 0)

    keep = set(line(os.getpid()))
    shown = {w["pid"] for w in windows.values()}
    for pid in mine:
        if shown & set(line(pid)):
            keep.add(pid)  # a window's helper
    for pid in shown:
        keep |= set(line(pid))
    out = {}
    for pid in mine - keep:
        try:
            words = Path(f"/proc/{pid}/cmdline").read_bytes().replace(b"\0", b" ").decode("utf-8", "replace").strip()
        except OSError:
            continue
        if words and parents.get(pid) not in mine - keep:  # what it started goes with it
            out[pid] = words[:200]
    return out


def in_use(folder: str) -> bool:
    for p in Path("/proc").iterdir():
        if not p.name.isdigit() or int(p.name) == os.getpid():
            continue
        try:
            if folder.encode() in (p / "cmdline").read_bytes() + (p / "environ").read_bytes():
                return True
            if os.readlink(p / "cwd").startswith(folder) or any(os.readlink(f).startswith(folder) for f in (p / "fd").iterdir()):
                return True
        except OSError:
            continue
    return False


def left(scr) -> list:
    """What this task opened that is still there and that the user never used."""
    book, now, hands = read(), scr.windows(), used()
    out = []

    def untouched(i, at):
        return all(hands.get(j, 0) <= at for j in [i] + [j for j, w in now.items() if w["for"] == i])

    for i, w in book["windows"].items():
        is_now = now.get(int(i))
        if is_now and (is_now["pid"], is_now["app"]) == (w["pid"], w["app"]) and untouched(int(i), w["at"]):
            out.append({"id": f"w{i}", "kind": "window", "app": w["app"], "title": is_now["title"]})
    # Terminal commands go round the watch, but their programs are marked.
    for i, w in now.items():
        alone = sum(v["pid"] == w["pid"] for v in now.values()) == 1
        if str(i) not in book["windows"] and alone and ours(w["pid"]) and i not in hands:
            out.append({"id": f"w{i}", "kind": "window", "app": w["app"], "title": w["title"]})
    windows = {o["id"] for o in out}
    for n, t in enumerate(book["tabs"]):
        w = now.get(t["window"])
        if w and w["pid"] == t["pid"] and f"w{t['window']}" not in windows and untouched(t["window"], t["at"]):
            out.append({"id": f"t{n}", "kind": "browser tab", "app": t["app"], "title": t["title"]})
    out += [{"id": f"p{pid}", "kind": "background program", "command": words} for pid, words in programs(now).items()]
    return out


def front(scr):
    """The window the user had in front, when another one is there now that
    they did not go to themselves."""
    book, now, active = read(), scr.windows(), scr.active()
    w = book.get("front")
    if not w or w["id"] == active or number(os.environ.get("STEER_HANDS", "")) > book.get("last", 0):
        return None
    is_now = now.get(w["id"])
    if not is_now or is_now["hidden"] or (is_now["pid"], is_now["app"]) != (w["pid"], w["app"]):
        return None
    return {"id": w["id"], "title": is_now["title"], "now": (now.get(active) or {}).get("title", "")}


def close(scr, ids: list, back: bool) -> list:
    """Closes these, newest first, and says what it left and why."""
    there_now = {o["id"]: o for o in left(scr)}
    was = front(scr)
    kept = []
    for i in sorted((i for i in ids if i in there_now), key=lambda i: (i[0] != "t", -int(i[1:]))):
        item, n = there_now[i], int(i[1:])
        if i[0] == "p":
            try:
                os.kill(n, signal.SIGTERM)
            except OSError:
                pass
        elif i[0] == "t":
            close_tab(scr, read()["tabs"][n])
        elif not close_window(scr, n, item["title"]):
            kept.append(item)
    if back and was and scr.active() != was["id"]:
        shown = {int(o["id"][1:]) for o in there_now.values() if o["id"][0] == "w" and o["id"] not in ids}
        if scr.active() not in shown:  # what they asked to see stays in front
            scr.activate(was["id"])
    return kept


def close_window(scr, n: int, title: str) -> bool:
    if title.startswith(UNSAVED) or "(modified)" in title.lower():
        return False
    before = set(scr.windows())
    scr.close(n)
    until = time.monotonic() + CLOSING_S
    while time.monotonic() < until:
        now = scr.windows()
        if n not in now:
            return True
        asks = [i for i, w in now.items() if i not in before and w["for"] == n]
        if asks:  # whether to save: the answer is the user's, so the question goes
            for i in asks:
                scr.close(i)
            return False
        time.sleep(0.1)
    return False


def close_tab(scr, t: dict) -> None:
    def title():
        return scr.windows().get(t["window"], {}).get("title")

    if title() != t["title"]:
        return
    if scr.active() != t["window"]:
        scr.activate(t["window"])
        time.sleep(0.4)
    if scr.active() == t["window"] and title() == t["title"]:
        scr.close_tab(t["window"])
        time.sleep(0.4)


def run(args) -> int:
    """`tidy list`, `tidy close <back|stay> <id>...`, or `tidy files`: whether a
    program still has the task's own temporary folder."""
    if args[:1] == ["files"]:
        print(json.dumps({"in_use": in_use(OWN + "/tmp")}))
        return 0
    scr = screen()
    if scr is None or not OWN:
        print('{"opened": [], "front": null, "left": []}')
        return 0
    if args[:1] == ["close"]:
        print(json.dumps({"left": close(scr, args[2:], args[1] == "back")}))
    else:
        book = read()
        settle(book["tabs"], scr.windows(), book)
        write(book)
        print(json.dumps({"opened": left(scr), "front": front(scr)}))
    return 0
