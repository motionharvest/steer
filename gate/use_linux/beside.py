"""Work beside the user: commands that act in a window they are not using.

use-linux's background mode presses a control, fills a field or sets a value
through the app's accessibility tree. It sends no mouse or keyboard input, and
refuses the window that is active, which is the user's. So such a command need
not wait until their hands are still. It does wait while they talk, since what
they say may change it.

A command that needs the mouse or keyboard waits as ever. When it has waited
for OFFER_S, its agent is told once that it may go on beside the user instead,
if background mode can work here at all.

An app may bring its window to the front when one of its controls is pressed,
as Firefox does for a new tab. The user's window is then put back in front.
"""
import os
import subprocess
import sys
import time

# The commands with a way to act in background mode.
COMMANDS = {"find", "type", "set-value", "do"}
# A wait shorter than this is over before an agent would have thought again.
OFFER_S = 2.5
# An app that comes to the front does so within this time of the press.
RAISED_S = 0.5

OFFER = (
    "Steer: your command was not run, because the user is using the computer. The active window below is theirs. "
    "When your next step fills a field, sets a value or presses a named control in another window, do it now with "
    "`--window <id> --background`, which does not disturb them and does not wait. The same goes for work on files "
    "from the terminal. When it needs the mouse, a key or the active window, run your command again: it then "
    "waits until they are done. The windows now:\n")


def fits(args) -> bool:
    """Whether a command, given as its arguments, acts without the shared mouse and keyboard."""
    return bool(args) and args[0] in COMMANDS and "--background" in args


def available(tool) -> bool:
    """Whether apps show their controls on this desktop, without which background mode does nothing."""
    ask = "import sys; from use_linux import a11y; sys.exit(0 if a11y.bus_status()['available'] else 1)"
    try:
        return subprocess.run([sys.executable, "-c", ask], cwd=tool, timeout=5,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0
    except (OSError, subprocess.TimeoutExpired):
        return False


def target(args) -> int:
    """The window a command names, or 0."""
    for i, a in enumerate(args):
        value = a[len("--window="):] if a.startswith("--window=") else args[i + 1] if a == "--window" and i + 1 < len(args) else ""
        try:
            return int(value, 0)
        except ValueError:
            continue
    return 0


class Front:
    """Keeps the user's window in front while a command works in another."""

    def __init__(self, args, screen):
        self.window, self.screen = target(args), screen
        self.presses = "--click" in args or args[0] == "do"
        try:
            self.theirs = screen.active() if screen else 0
        except Exception:  # noqa: BLE001 - a desktop that cannot be read is left as it is
            self.theirs = 0

    def keep(self) -> None:
        if not (self.presses and self.window and self.theirs and self.theirs != self.window):
            return
        try:
            until = time.monotonic() + RAISED_S
            while True:
                if self.screen.active() != self.theirs:
                    windows = self.screen.windows()
                    now, app = windows.get(self.screen.active()), windows.get(self.window)
                    # Only the app that was worked in is sent back. Another window is the user's doing.
                    if now and app and self.theirs in windows and now["pid"] == app["pid"] != windows[self.theirs]["pid"]:
                        self.screen.activate(self.theirs)
                    return
                if time.monotonic() > until:
                    return
                time.sleep(0.02)
        except Exception:  # noqa: BLE001
            pass


def press_links() -> None:
    """Lets background mode press a link, whose only action in Firefox is named "jump".
    use-linux leaves "jump" alone, because a slider has one that is no press."""
    from use_linux import a11y
    press = a11y.click_action

    def click_action(node):
        done = press(node)
        if done is not None:
            return done
        try:
            action = node.get_action_iface()
            if action is None or node.get_role_name() != "link":
                return None
            Action = a11y._lib().Action
            for i in range(Action.get_n_actions(action)):
                if (Action.get_action_name(action, i) or "").lower() == "jump":
                    return "jump" if Action.do_action(action, i) else None
        except a11y.GLib.Error:
            pass
        return None

    a11y.click_action = click_action
