"""Steer's gate in front of use-linux.

The worker starts each task's agent in the `gate` folder, so the agent's
`python3 -m use_linux <command>` finds this package first. Each command is
let through to the real tool unless the worker has closed that task's gate,
which it does as soon as a skip, a switch or a new instruction arrives for the
task. A refused command takes no effect, so the change lands before the
agent's next action.

Several tasks run at once, each with its own gate folder, and the screen is
one lock between them: a command holds the screen lock (a real flock on one
shared file) for the length of that one command, so tasks that drive the
desktop take turns between steps. A task that runs no desktop command never
takes the lock.

The worker also leaves each finished utterance in the gate's `heard` file
while the agent works. The gate hands those words over once, after the
result of the agent's next command, so the agent hears the user as it goes
without being stopped.

While the user talks, or uses the mouse or keyboard, no command acts on their
screen. Steer keeps a mark file from their first word or movement until they
have been quiet and still for the quiet time (see rust/still.rs). A command
that acts waits here until the mark is gone, and one already running ends at
its next safe point (see quiet.py) and then waits here too. Commands that only
look go on, and so do those that act in a window the user is not using, without
the mouse or keyboard, unless the user talks (see beside.py). Work that runs no desktop command never comes here at all.

A command that waited is not simply run afterwards when the screen may no
longer be the one it was planned on: when the user's hands did something since
the agent last looked, when they said something, or when the command had
already begun. Then the agent gets the windows as they are now and the user's
words instead, and decides afresh. A wait that grows long leaves the file
`resting` old enough for the worker to notice, which stops the agent and
starts it again, with a fresh look, once the user is still.

The order matters. A command marks itself waiting, takes the screen lock,
then marks itself busy and only then looks at the gate; the worker first
closes the gate and only then waits for every busy mark to clear. Whichever
of the two comes first, a command either sees the gate closed or is waited
for, so no action slips past a close. A command still waiting for the lock
has done nothing yet, so the worker need not wait for it.

Every command that reaches the tool runs through quiet.py, which sends the
tool's overlay events to Steer, so nothing is drawn over the screen, and makes
the pointer glide. An agent's own `overlay` command does nothing.

Four commands are Steer's own and never reach the tool: `locate "<target>"`
asks Qwen 3.5 4B in LM Studio where a named target is (see locate.py), and
`open "<path or address>"` opens a file, folder or web page in its usual app
(see open.py), and `done <number> "<what changed>"` crosses out one of several
requests that one agent was given (see `batch` in rust/brief.rs), and `tidy`,
which only Steer runs, closes what a task opened for its work (see tidy.py).

  STEER_GATE_DIR       this task's gate files (closed, wait-<pid>, busy-<pid>, resting,
                       and looked, when the agent last saw the screen)
  STEER_PERSON         the mark that stands while the user talks or uses the computer
  STEER_TALKING        the mark that stands while they talk
  STEER_HANDS          when their hands last did something, in seconds
  STEER_SCREEN_LOCK    the screen lock shared by every task's gate
  STEER_USE_LINUX_DIR  the real tool's folder
"""
import fcntl
import os
import subprocess
import sys
import time
from pathlib import Path

from use_linux import beside, quiet, tidy

GATE = Path(os.environ.get("STEER_GATE_DIR") or Path.home() / ".local" / "state" / "steer" / "gate")
LOCK = Path(os.environ.get("STEER_SCREEN_LOCK") or GATE.parent / "screen.lock")
TOOL = Path(os.environ.get("STEER_USE_LINUX_DIR") or Path.home() / "lab" / "screen-prompt-3" / "use-linux")
PERSON = os.environ.get("STEER_PERSON", "")
TALKING = os.environ.get("STEER_TALKING", "")
HANDS = os.environ.get("STEER_HANDS", "")


def there(mark: str = PERSON) -> bool:
    """Whether the user is talking or using the computer, or with TALKING, only the first. A mark left by a
    Steer that has ended closes the gate: nobody would take it away."""
    try:
        steer = int(Path(mark).read_text() or 0) if mark else 0
    except (OSError, ValueError):
        return bool(mark) and os.path.exists(mark)
    if steer and not os.path.exists(f"/proc/{steer}"):
        (GATE / "closed").write_text("Steer has ended")
    return bool(steer)


def when(path) -> float:
    try:
        return float(Path(path).read_text())
    except (OSError, ValueError):
        return 0.0


def wait_for_user(mark: str = PERSON, offer: bool = False) -> bool:
    """Returns once the user is quiet and still, or the gate is closed. With
    `offer`, it is true as soon as the agent should be told that it may go on
    beside them: they have been at work for a while, and do not talk."""
    resting = GATE / "resting"
    if not there(mark):
        return False
    resting.touch()
    at = time.monotonic()
    try:
        while there(mark) and not (GATE / "closed").exists():
            if offer and time.monotonic() - at > beside.OFFER_S and not there(TALKING):
                if beside.available(TOOL):
                    return True
                offer = False
            time.sleep(0.03)
    finally:
        resting.unlink(missing_ok=True)
    return False


def windows() -> str:
    """The windows now, as the tool gives them."""
    return subprocess.run(quiet.command("state"), cwd=TOOL, start_new_session=True, capture_output=True, text=True).stdout.strip()


def look_again(how: str) -> int:
    """Gives the agent the screen as it is now, in place of the command."""
    at = time.time()
    now = windows()
    (GATE / "looked").write_text(f"{at:.3f}")
    print("Steer: paused, because the user was talking or using the computer. They are done now. " + how +
          " The screen may have changed, so look at what you need again, then go on with your request from where "
          "it stands. The windows now:\n" + now, flush=True)
    return 1


def refused() -> int:
    why = (GATE / "closed").read_text().strip() or "the user changed the plan"
    print('{"ok": false, "error": "Stopped by the user: %s. Run no more commands and end your turn now."}'
          % why.replace('"', "'"))
    return 1


def heard() -> str:
    """The words the worker left for this agent since it last heard, taken once."""
    taken = GATE / f"heard-{os.getpid()}"
    try:
        os.replace(GATE / "heard", taken)
    except FileNotFoundError:
        return ""
    try:
        lines = [l.strip() for l in taken.read_text().splitlines() if l.strip()]
    finally:
        taken.unlink(missing_ok=True)
    if not lines:
        return ""
    said = "\n".join(f'- "{l}"' for l in lines)
    try:
        others = (GATE / "others").read_text().strip()
    except FileNotFoundError:
        others = ""
    note = ("\nSteer: while you worked, the user said, oldest first:\n" + said +
            "\nWords that tell you how to do your own request, such as a detail, a correction or an answer, "
            "change what you do next. A new request is never yours, even one joined to yours with \"and\": "
            "Steer gives it to another agent, so do none of it.")
    if others:
        note += "\nSteer's other tasks now, which other agents do:\n" + others
    return note


def main() -> int:
    rc = run()
    note = heard()
    if note:
        print(note, flush=True)
    return rc


def run() -> int:
    GATE.mkdir(parents=True, exist_ok=True)
    if sys.argv[1:2] == ["done"]:  # it says what has happened, so a closed gate does not matter
        return cross_out(sys.argv[2:])
    LOCK.parent.mkdir(parents=True, exist_ok=True)
    args = " ".join(sys.argv[1:])
    waiting = GATE / f"wait-{os.getpid()}"
    busy = GATE / f"busy-{os.getpid()}"
    waiting.write_text(args)
    paused = GATE / f"paused-{os.getpid()}"
    changes = not quiet.looks(sys.argv[1:]) and sys.argv[1:3] != ["tidy", "list"]
    apart = changes and beside.fits(sys.argv[1:])  # it leaves the mouse, the keyboard and the user's window alone
    acts = changes and not apart
    mark = TALKING if apart else PERSON
    offered = GATE / "offered"
    tidies = sys.argv[1:2] == ["tidy"]  # it looks for itself, and is no agent to tell
    waited = False
    try:
        while True:
            if apart:
                there()  # closes the gate when Steer has ended
            if (GATE / "closed").exists():
                return refused()
            if changes and there(mark):
                waited = True
                if wait_for_user(mark, offer=acts and not tidies and not offered.exists()):
                    offered.touch()
                    print(beside.OFFER + windows(), flush=True)
                    return 1
                continue
            with open(LOCK, "a") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                if changes and there(mark):  # they came while another task had the screen
                    continue
                os.replace(waiting, busy)
                if (GATE / "closed").exists():
                    return refused()
                touched = when(HANDS) > when(GATE / "looked")
                if changes and not tidies and (acts and touched or waited and (GATE / "heard").exists()):
                    return look_again("Your command was not run.")
                at = time.time()
                watch = tidy.Watch(sys.argv[1:]) if changes and not tidies else None
                front = beside.Front(sys.argv[1:], tidy.screen()) if apart else None
                rc = through(paused, mark)
                if front:
                    front.keep()
                elif acts:
                    offered.unlink(missing_ok=True)
                if watch:
                    watch.end(there() or when(HANDS) > at)
                (GATE / "looked").write_text(f"{at:.3f}")
            if not paused.exists():
                return rc
            how = paused.read_text()
            os.replace(busy, waiting)  # it is over, and holds nothing back
            wait_for_user(mark)
            if (GATE / "closed").exists():
                return refused()
            with open(LOCK, "a") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                return look_again("Your command was cut short. " + how)
    finally:
        waiting.unlink(missing_ok=True)
        busy.unlink(missing_ok=True)
        paused.unlink(missing_ok=True)


def cross_out(args) -> int:
    """Crosses out one of the requests this agent has. The worker reads the file."""
    if not args or not args[0].isdigit():
        print('{"ok": false, "error": "Give the number of the request, then what you changed."}')
        return 1
    with open(GATE / "done", "a") as out:
        out.write(args[0] + "\t" + " ".join(" ".join(args[1:]).split()) + "\n")
    print('{"ok": true, "crossed_out": %s}' % int(args[0]))
    return 0


def through(paused: Path, mark: str) -> int:
    """Runs the command, holding the screen lock."""
    os.environ["STEER_PAUSED"] = str(paused)
    os.environ["STEER_PERSON"] = mark
    # The agent's own temporary folder goes when its task ends. An app may stay.
    if os.environ.get("STEER_OWN") and os.environ.get("TMPDIR", "").startswith(os.environ["STEER_OWN"]):
        os.environ.pop("TMPDIR")
    if sys.argv[1:2] == ["overlay"]:  # Steer shows none of the tool's overlay
        print('{"ok": true, "note": "Steer keeps the overlay off."}')
        return 0
    if sys.argv[1:2] == ["tidy"]:
        return tidy.run(sys.argv[2:])
    if sys.argv[1:2] == ["locate"]:  # Steer's own command: Qwen finds the target (see locate.py)
        from use_linux import locate
        return locate.run(TOOL, sys.argv[2:])
    if sys.argv[1:2] == ["open"]:  # Steer's own command: a file, folder or page in its usual app
        from use_linux import open as opener
        return opener.run(TOOL, sys.argv[2:])
    # The tool runs in a session of its own. Codex ends each command's
    # process group once the command returns, and an app the tool
    # starts (`ready`, `launch`) would be in that group and close
    # with it. A stopped agent still ends here: this gate process is
    # in its group, and the tool's one command finishes alone.
    # quiet.py runs the tool with its overlay events sent to Steer and
    # its pointer gliding (see quiet.py).
    return subprocess.run(quiet.command(*sys.argv[1:]), cwd=TOOL, start_new_session=True).returncode


if __name__ == "__main__":
    sys.exit(main())
