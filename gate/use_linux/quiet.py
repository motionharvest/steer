"""Runs one real use-linux command the way Steer wants it seen.

The gate runs every command that reaches the real tool through this file
instead of `python3 -m use_linux`. It changes five things about the tool for
that one process, and nothing on disk:

1. The tool's overlay events go to Steer instead of to use-linux's overlay.
   use-linux tells its overlay about each step (captures, OCR word boxes,
   clicks, the status line) so the overlay can draw them. Steer draws none of
   that. Its own listener at STEER_QUIET_SOCKET reads the same events only to
   learn when a step drives the real mouse or keyboard, and turns the pointer
   orange for that long. The listener answers a capture's "hide" at once,
   since nothing of Steer's is drawn over the screen.

2. The real pointer glides to each point instead of jumping. use-linux puts
   the pointer on a point in one step (`input.move`). Here it travels on a
   slight curve, easing in and out, so a move reads as a hand moving, not a
   teleport. Clicks, scrolls and the start of a drag all move through it.

3. The user can take the mouse back. When they shake it while a command
   drives input, Steer writes a mark file beside its socket, and from then
   on this command sends no more input: the next mouse move, button press
   or key press ends it with an error that says so. Releases still go
   through, so no button or key is left held down.

4. The command pauses for the user. While they talk, or use the mouse or
   keyboard themselves, Steer keeps a mark file (see rust/still.rs). At the
   first safe point after it appears, this command ends, leaving in the gate
   what it had done. A safe point is the start of a step that acts, or any
   moment before a pointer move, a press or a key when nothing is held down:
   never in the middle of a drag, a key combination or a double click. The
   gate then waits for the user and tells the agent (see __main__.py).

5. Background mode can press a link (see beside.py).

All of it is made by replacing functions on the tool's own modules
before its command line runs. A tool without those modules, such as the
tests' stand-in, runs unchanged.

  python3 quiet.py <use-linux arguments>     (run with the tool's folder as cwd)

  STEER_USE_LINUX_DIR  the real tool's folder (default: the working folder)
  STEER_QUIET_SOCKET   Steer's listener for the tool's events; unset leaves them as they were
  STEER_PERSON         the mark that stands while the user talks or uses the computer
  STEER_PAUSED         where to say how far the command had come when it paused
"""
import math
import os
import runpy
import sys
import time

TOOL = os.environ.get("STEER_USE_LINUX_DIR") or os.getcwd()

# The glide: its length in seconds grows with the distance, between these.
GLIDE_MIN_S = 0.16
GLIDE_MAX_S = 0.42
GLIDE_S_PER_PX = 1 / 3200
GLIDE_STEP_S = 1 / 120  # one motion event each 8 milliseconds
# The bend: the curve's middle sits this fraction of the distance to one side
# of the straight line, so a long move bows gently and a short one barely.
BEND = 0.12
GLIDE_MIN_PX = 6  # nearer than this, the pointer is simply placed


def ease_in_out(t: float) -> float:
    """Slow start, fast middle, slow end: a cubic, the same shape both halves."""
    t = min(1.0, max(0.0, t))
    return 4 * t * t * t if t < 0.5 else 1 - (-2 * t + 2) ** 3 / 2


def glide_points(fx: float, fy: float, tx: float, ty: float):
    """The pointer's path from (fx, fy) to (tx, ty): (x, y, seconds) for each step.

    The path is a quadratic curve whose control point sits off the line's
    middle, always to the same hand of the direction of travel, so moves bend
    the way a wrist swings. The last point is exactly the target.
    """
    dx, dy = tx - fx, ty - fy
    d = math.hypot(dx, dy)
    if d < GLIDE_MIN_PX:
        return [(round(tx), round(ty), 0.0)]
    # The perpendicular, turned so the bow is above a sideways move.
    nx, ny = -dy / d, dx / d
    if ny > 0:
        nx, ny = -nx, -ny
    cx, cy = fx + dx / 2 + nx * d * BEND, fy + dy / 2 + ny * d * BEND
    length = min(GLIDE_MAX_S, max(GLIDE_MIN_S, GLIDE_MIN_S + d * GLIDE_S_PER_PX))
    steps = max(2, round(length / GLIDE_STEP_S))
    out = []
    for i in range(1, steps + 1):
        u = ease_in_out(i / steps)
        x = (1 - u) ** 2 * fx + 2 * (1 - u) * u * cx + u * u * tx
        y = (1 - u) ** 2 * fy + 2 * (1 - u) * u * cy + u * u * ty
        out.append((round(x), round(y), length * i / steps))
    out[-1] = (round(tx), round(ty), length)
    return out


def _glide(input_mod):
    from Xlib import X
    from Xlib.ext import xtest

    def move(x, to_x: int, to_y: int) -> None:
        """Glide the pointer to a point (see glide_points), ending exactly on it."""
        try:
            fx, fy = x.pointer()
        except Exception:  # noqa: BLE001 - without the start, place it as the tool did
            fx, fy = to_x, to_y
        start = time.monotonic()
        for px, py, at in glide_points(fx, fy, to_x, to_y):
            wait = start + at - time.monotonic()
            if wait > 0:
                time.sleep(wait)
            xtest.fake_input(x.display, X.MotionNotify, x=px, y=py)
            x.display.sync()

    input_mod.move = move


TAKEN_BACK = '{"ok": false, "error": "Stopped: the user took back the mouse. Run no more commands and end your turn now."}'


def _yield_to_user(xtest, quiet: str) -> None:
    """Send no more presses or motion once the user has taken the mouse back."""
    from Xlib import X
    mark = quiet + ".yield"
    send = xtest.fake_input

    def fake_input(display, event_type, *args, **kwargs):
        if event_type in (X.MotionNotify, X.ButtonPress, X.KeyPress) and os.path.exists(mark):
            print(TAKEN_BACK, flush=True)
            os._exit(1)
        return send(display, event_type, *args, **kwargs)

    xtest.fake_input = fake_input


# Commands that only look or wait: they change nothing on the screen.
LOOKS = {"state", "apps", "find", "box-check", "expect", "recall", "wait", "settle", "watch", "timings",
         "turn", "screenshot", "overlay", "locate"}


def looks(args) -> bool:
    """Whether a command, given as its arguments, only looks. `--click` acts."""
    return not args or args[0] in LOOKS and "--click" not in args or args[0].startswith("-") \
        or "--help" in args or "-h" in args


# The second press of a double click comes this soon after the first's release.
SAME_CLICK_S = 0.2


class Pausing:
    """Ends the command at its first safe point once the user is there."""

    def __init__(self, mark: str, paused: str):
        self.mark, self.paused = mark, paused
        self.held = set()        # buttons and keys this command holds down
        self.clicked = None      # the button let go last, and when
        self.step = ""           # the step under way, as the agent would know it
        self.keys = 0            # characters typed in this step
        self.shift = None

    def end(self, how: str, display=None) -> None:
        if display is not None:
            display.sync()       # what was sent before arrives whole
        with open(self.paused, "w") as f:
            f.write(how)
        os._exit(1)

    def status(self, event: dict) -> None:
        """The tool starts a step."""
        command = event.get("command", "")
        n, of = event.get("step"), event.get("steps")
        self.step = f"step {n} of {of}, `{command}`" if n and of else f"`{command}`"
        self.keys = 0
        if command not in LOOKS and command != "do" and os.path.exists(self.mark):
            done = f" Steps 1 to {n - 1} were done." if n and n > 1 else ""
            self.end(f"It stopped before {self.step}, which was not begun.{done}")

    def input(self, X, display, event_type, detail) -> None:
        """The tool is about to send one input event."""
        acts = event_type in (X.MotionNotify, X.ButtonPress, X.KeyPress)
        again = (event_type == X.ButtonPress and self.clicked is not None and self.clicked[0] == detail
                 and detail <= 3 and time.monotonic() - self.clicked[1] < SAME_CLICK_S)
        if acts and not self.held and not again and os.path.exists(self.mark):
            typed = f" It had pressed {self.keys} keys." if self.keys else ""
            self.end(f"It stopped during {self.step or 'its input'}, which may be partly done.{typed}", display)
        key = event_type in (X.KeyPress, X.KeyRelease)
        if event_type in (X.ButtonPress, X.KeyPress):
            self.held.add((key, detail))
            if self.shift is None:
                self.shift = display.keysym_to_keycode(0xffe1)
            if key and detail != self.shift:
                self.keys += 1
        elif event_type in (X.ButtonRelease, X.KeyRelease):
            self.held.discard((key, detail))
            if not key:
                self.clicked = (detail, time.monotonic())


def _pause_for_user(mark: str, paused: str) -> None:
    pausing = Pausing(mark, paused)
    try:
        from use_linux import overlay
        tell = overlay.send

        def send(event):
            if event.get("kind") == "status":
                pausing.status(event)
            return tell(event)

        overlay.send = send
    except (ImportError, AttributeError):
        pass
    try:
        from Xlib import X
        from Xlib.ext import xtest
    except ImportError:
        return
    fake = xtest.fake_input

    def fake_input(display, event_type, detail=0, *args, **kwargs):
        pausing.input(X, display, event_type, detail)
        return fake(display, event_type, detail, *args, **kwargs)

    xtest.fake_input = fake_input


def prepare() -> None:
    """Point the tool's overlay events at Steer, make its pointer glide, and
    let the user take the mouse back or make the command pause."""
    import beside as links  # beside this file, so before the next line
    sys.path[0] = TOOL  # in place of this file's folder, the gate, whose modules must not shadow the tool's
    quiet = os.environ.get("STEER_QUIET_SOCKET")
    try:
        from use_linux import overlay
        if quiet:
            overlay.socket_path = lambda: quiet
    except ImportError:
        pass
    if quiet:
        try:
            from Xlib.ext import xtest
            _yield_to_user(xtest, quiet)
        except ImportError:
            pass
    mark, paused = os.environ.get("STEER_PERSON"), os.environ.get("STEER_PAUSED")
    if mark and paused:
        _pause_for_user(mark, paused)
    if "--background" in sys.argv:
        try:
            links.press_links()
        except (ImportError, AttributeError):
            pass
    try:
        from use_linux import input as input_mod
        _glide(input_mod)
    except ImportError:
        pass


def command(*args: str):
    """The argument list that runs one use-linux command through this file."""
    return [sys.executable, os.path.abspath(__file__), *args]


if __name__ == "__main__":
    prepare()
    sys.argv = ["use_linux", *sys.argv[1:]]
    runpy.run_module("use_linux", run_name="__main__", alter_sys=True)
