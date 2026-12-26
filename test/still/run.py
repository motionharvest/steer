"""Checks that Steer keeps off the screen while the user is there, with real
input on a pretend desktop. Run it where Docker runs, never on a desktop in use:

  python3 test/still/run.py <still_drive program> <use-linux folder> <docker image> <folder for the results>

The image is built from the Dockerfile beside this file.
Xephyr shows the pretend desktop, :71, in a window on Xvfb, :70 (STILL_DISPLAY
gives another number). What xdotool does on :70 reaches :71 through Xephyr's own mouse and keyboard, as a user's
hands would; what Steer does on :71 comes from XTEST. `xinput test-xi2` tells
the two apart, and its log is what is checked. Xephyr's mouse gives places and
not movements, so a shake cannot be made here; rust/shake.rs tests it."""
import json, os, re, subprocess, sys, tempfile, threading, time

DRIVE, TOOL, IMAGE, OUT = sys.argv[1:5]
HERE = os.path.dirname(os.path.abspath(__file__))
OUTER = int(os.environ.get("STILL_DISPLAY", "70"))  # two runs side by side take different ones
INNER = OUTER + 1
BOX = f"steer-still-{OUTER}"
QUIET = 2.0
TEXT = ("Two kayaks, one canoe and four paddles for Saturday. Please leave them by the north dock "
        "before nine, with the key under the blue mat. ") * 3
NOTE, DRAG = ["click", "400", "200"], ["drag", "170", "520", "700", "560", "--steps", "60"]


def sh(*args, **kw):
    return subprocess.run(args, capture_output=True, text=True, **kw).stdout


def on(display, *args):
    return sh("docker", "exec", "-e", f"DISPLAY=:{display}", BOX, *args)


def hand(*args):
    on(OUTER, "xdotool", *map(str, args))


class Run:
    def __init__(self, name, plan):
        self.name = name
        self.dir = tempfile.mkdtemp(prefix="still-")
        self.plan = os.path.join(self.dir, "plan.json")
        json.dump(plan, open(self.plan, "w"))
        on(INNER, "sh", "-c", "pkill -f [a]pp.py; pkill -f [t]est-xi2; rm -f /tmp/app.json")
        subprocess.Popen(["docker", "exec", "-e", f"DISPLAY=:{INNER}", BOX, "python3", "/still/app.py"])
        self.input = []  # (time, "steer" or "hand", kind)
        self.watch = subprocess.Popen(["docker", "exec", "-e", f"DISPLAY=:{INNER}", BOX, "stdbuf", "-oL", "xinput", "test-xi2", "--root"], stdout=subprocess.PIPE, text=True)
        threading.Thread(target=self.read, daemon=True).start()
        env = {**os.environ, "DISPLAY": f":{INNER}", "STEER_USE_LINUX_DIR": TOOL, "PLAN": self.plan, "STILL_AGENT": os.path.join(HERE, "agent.py"),
               "XDG_STATE_HOME": self.dir, "XDG_RUNTIME_DIR": self.dir, "STEER_STATE_DIR": self.dir}
        self.events = open(os.path.join(self.dir, "events.jsonl"), "w+")
        self.steer = subprocess.Popen(["dbus-run-session", DRIVE], stdin=subprocess.PIPE, stdout=self.events, stderr=open(os.path.join(self.dir, "err"), "w"), text=True, env=env)
        time.sleep(1.2)
        self.tell(f"talk {int(QUIET * 1000)}")  # sets the quiet time
        time.sleep(QUIET + 0.2)

    def read(self):
        kind = None
        for line in self.watch.stdout:
            if m := re.search(r"EVENT type \d+ \((\w+)\)", line):
                kind = m[1]
            elif kind and kind.startswith("Raw") and (m := re.search(r"device: \d+ \((\d+)\)", line)):
                self.input.append((time.time(), "steer" if m[1] in ("4", "5") else "hand", kind))
                kind = None

    def tell(self, line):
        self.steer.stdin.write(line + "\n")
        self.steer.stdin.flush()

    def talk(self, seconds):
        start = time.time()
        while time.time() - start < seconds:
            self.tell(f"talk {int(QUIET * 1000)}")
            time.sleep(0.1)
        return start, time.time() - 0.1

    def until(self, ok, seconds=15):
        end = time.time() + seconds
        while time.time() < end and not ok():
            time.sleep(0.02)
        return ok()

    def steers(self, after=0.0):
        return [t for t, who, _ in self.input if who == "steer" and t > after]

    def app(self):
        return json.loads(on(INNER, "cat", "/tmp/app.json") or "{}")

    def log(self):
        try:
            return [json.loads(l) for l in open(self.plan + ".log")]
        except FileNotFoundError:
            return []

    def told(self):
        """Every event so far."""
        self.events.flush()
        return [json.loads(l)["event"] for l in open(self.events.name)]

    def messages(self):
        """What Steer said of the first task."""
        return [e for e in self.told() if e.get("type") == "message" and e["id"] == 1]

    def picture(self, name):
        on(INNER, "import", "-window", "root", f"/tmp/{name}.png")
        subprocess.run(["docker", "cp", "-q", f"{BOX}:/tmp/{name}.png", os.path.join(OUT, f"{name}.png")])

    def end(self):
        self.steer.stdin.close()
        self.steer.wait(10)
        self.watch.kill()


results = []


def check(run, what, ok, detail=""):
    results.append(ok)
    print(f"{'ok  ' if ok else 'FAIL'} {run.name}: {what}{' - ' + detail if detail else ''}", flush=True)


def paused(run, start, last):
    """Steer's input stopped at `start` and came back no sooner than the quiet
    time after `last`."""
    during = [t for t in run.steers(start) if t < last + QUIET - 0.02]
    check(run, "its input stops at once", not during or during[-1] - start < 0.25, f"last {1000 * (during[-1] - start) if during else 0:.0f} ms after the user began")
    run.until(lambda: run.steers(last + QUIET - 0.02))
    back = run.steers(last + QUIET - 0.02)
    check(run, "it goes on after the quiet time", bool(back), f"{back[0] - last:.2f} s after they were done (quiet time {QUIET:.0f} s)" if back else "never")


def typed_whole(run):
    run.until(lambda: run.messages(), 20)
    text = run.app().get("text", "")
    check(run, "the note holds every letter once", text == TEXT, "" if text == TEXT else repr(text[-80:]))


def typing(name, user):
    run = Run(name, {"type": [NOTE, ["type", TEXT]], "off": "off"})
    run.tell("add type")
    run.until(lambda: len(run.steers()) > 120)
    if name == "talking":
        run.tell("add off")
        time.sleep(0.4)
    start, last = user(run)
    if name == "talking":
        run.tell("say leave them at the south dock instead")
        run.picture("paused-while-he-talks")
    paused(run, start, last)
    typed_whole(run)
    if name == "talking":
        off = [l["t"] for l in run.log() if "off" in l and start < l["t"] < last + QUIET]
        check(run, "work that needs no screen goes on", len(off) >= 10, f"{len(off)} steps meanwhile")
        told = [l["out"] for l in run.log() if "Steer: paused" in l.get("out", "")]
        check(run, "its agent is given the windows and his words", bool(told) and "Order note" in told[0] and "south dock" in told[0])
        run.picture("went-on-and-finished")
    return run


def move(run):
    start = time.time()
    for i in range(12):
        hand("mousemove", 1000 + 10 * (i % 4), 650 + 5 * i)
    return start, max(t for t, who, _ in run.input if who == "hand")


def press(run):
    start = time.time()
    hand("key", "Shift_L")
    time.sleep(0.2)
    return start, max(t for t, who, _ in run.input if who == "hand")


def go():
    """He talks, says "go ahead", and later goes on talking."""
    run = Run("go ahead", {"type": [NOTE, ["type", TEXT]]})
    run.tell("add type")
    run.until(lambda: len(run.steers()) > 60)
    start, last = run.talk(1)
    run.tell("go")
    said = time.time()
    run.until(lambda: run.steers(said))
    check(run, "its input stopped while he talked", not [t for t in run.steers(start + 0.25) if t < said])
    back = run.steers(said)
    check(run, "it goes on at once", bool(back) and back[0] - said < 1.2, f"{back[0] - said:.2f} s after (quiet time {QUIET:.0f} s)" if back else "never")
    run.until(lambda: len(run.steers(said)) > 30)
    paused(run, *run.talk(1))
    typed_whole(run)
    return run


def sound():
    """Something sounds like a voice, and no words come."""
    run = Run("a voice without words", {"type": [NOTE, ["type", TEXT]]})
    run.tell("add type")
    run.until(lambda: len(run.steers()) > 60)
    start = time.time()
    run.tell("voice")
    time.sleep(0.5)
    check(run, "its input stops at once", not run.steers(start + 0.25))
    run.until(lambda: run.steers(start + 0.5))
    back = run.steers(start + 0.5)
    check(run, "it goes on when no words follow", bool(back) and 1.1 < back[0] - start < 2.0, f"after {back[0] - start:.2f} s" if back else "never")
    typed_whole(run)
    return run


def alone():
    run = Run("no one there", {"type": [NOTE, ["type", TEXT], DRAG]})
    run.tell("add type")
    typed_whole(run)
    gaps = [b - a for a, b in zip(run.steers(), run.steers()[1:])]
    check(run, "Steer's own input never pauses it", not [l for l in run.log() if "Steer: paused" in l.get("out", "")], f"longest gap {max(gaps):.2f} s")
    return run


def drag():
    run = Run("in a drag", {"drag": [DRAG, NOTE]})
    run.tell("add drag")
    run.until(lambda: any(k == "RawButtonPress" for _, w, k in run.input if w == "steer"))
    start, last = run.talk(1.5)
    drops = run.app().get("drops")
    let_go = [t for t, w, k in run.input if w == "steer" and k == "RawButtonRelease"]
    check(run, "the box is let go where it was going", len(drops) == 1 and 540 < drops[0][0] < 560, f"at {drops}, {1000 * (let_go[0] - start):.0f} ms after he began")
    check(run, "nothing follows the drag", not [t for t in run.steers(let_go[0] + 0.02) if t < last + QUIET - 0.02])
    run.until(lambda: run.messages())
    check(run, "the next step comes after the quiet time", run.steers(let_go[0] + 0.02)[0] >= last + QUIET - 0.02)
    return run


def rests():
    run = Run("talking for long", {"type": [NOTE, ["type", TEXT], NOTE]})
    run.tell("add type")
    run.until(lambda: len(run.steers()) > 120)
    start = time.time()
    run.talk(5)
    run.tell("say leave them at the south dock instead")
    _, last = run.talk(5)
    status = [json.loads(l)["event"] for l in open(run.events.name)]
    lists = [e for e in status if e.get("type") == "list"]
    check(run, "the task shows as waiting", lists[-1]["tasks"][0]["status"] == "waiting", lists[-1]["tasks"][0]["status"])
    paused(run, start, last)
    again = [l for l in run.log() if l.get("resumed")]
    check(run, "the same session goes on with a fresh look and his words", len(again) == 1 and "Look at the screen afresh" in again[0]["prompt"]
          and "Order note" in again[0]["prompt"] and "south dock" in again[0]["prompt"])
    typed_whole(run)
    return run


CASES = {"alone": alone, "talk": lambda: typing("talking", lambda r: r.talk(1.5)), "move": lambda: typing("moving the mouse", move),
         "press": lambda: typing("pressing a key", press), "drag": drag, "rest": rests, "go": go, "voice": sound}
os.makedirs(OUT, exist_ok=True)
sh("docker", "rm", "-f", BOX)
sh("docker", "run", "-d", "--name", BOX, "-v", "/tmp/.X11-unix:/tmp/.X11-unix", "-v", f"{HERE}:/still:ro", IMAGE, "sh", "-c",
   f"Xvfb :{OUTER} -screen 0 1280x800x24 -ac & sleep 1; DISPLAY=:{OUTER} Xephyr :{INNER} -ac -screen 1280x800 -no-host-grab & sleep 1; "
   f"DISPLAY=:{INNER} openbox & sleep infinity")
time.sleep(3)
try:
    for name in sys.argv[5:] or CASES:
        CASES[name]().end()
finally:
    sh("docker", "rm", "-f", BOX)
print(f"{sum(results)} of {len(results)} checks passed")
sys.exit(not all(results))
