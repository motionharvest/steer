#!/usr/bin/env python3
"""`claude` as Steer starts it, signed in from the real home folder. An agent works in Claude's own
sandbox: its commands write only in the arena, have no network, cannot read the real home folder's
own files, and have the arena's home."""
import json, os, sys
a, arena, real = sys.argv[1:], os.environ["ARENA"], os.environ["REAL_HOME"]
FREE = "--dangerously-skip-permissions"
if FREE in a:
    shell = f"{arena}/bin/shell"
    if not os.path.exists(shell):
        with open(f"{shell}.{os.getpid()}", "w") as f: f.write(f'#!/bin/bash\nexport HOME={arena}/home\nexec bash -c "$1"\n')
        os.chmod(f.name, 0o755); os.rename(f.name, shell)
    os.environ["CLAUDE_CODE_SHELL_PREFIX"] = shell
    hidden = [f"{real}/{d}" for d in ("Documents", "Pictures", "Downloads", "Desktop", "Music", "Videos", "lab") if os.path.isdir(f"{real}/{d}")]
    box = {"enabled": True, "autoAllowBashIfSandboxed": True, "allowUnsandboxedCommands": False, "filesystem": {"allowWrite": [arena], "denyRead": hidden}}
    # Its pictures of the screen lie in the arena, each agent's in a folder of its own, so that it may open them.
    os.environ["CLAUDE_CODE_TMPDIR"] = f"{arena}/tmp-{os.getpid()}"; os.makedirs(os.environ["CLAUDE_CODE_TMPDIR"], exist_ok=True)
    settings = {"sandbox": box}
    if "--settings" in a:
        i = a.index("--settings"); settings |= json.loads(a[i + 1]); del a[i:i + 2]
    i = a.index(FREE); a[i:i + 1] = ["--permission-mode", "dontAsk", "--allowedTools", "Bash", f"Read(/{arena}/**)", f"Edit(/{arena}/home/**)", "--settings", json.dumps(settings)]
    if "--tools" in a: a[a.index("--tools") + 1] = "Bash,Read,Edit,Write"
    # The brief names no folder outside the arena.
    told = os.memfd_create("brief"); os.write(told, sys.stdin.buffer.read().replace(real.encode(), f"{arena}/home".encode()))
    os.lseek(told, 0, 0); os.dup2(told, 0)
os.environ["HOME"] = real
os.execv(os.environ["REAL_CLAUDE"], ["claude", *a])
