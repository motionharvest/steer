"""A stand-in for `codex exec --json` in tests. It prints Codex-style events and
runs `python3 -m use_linux step-<n>` from its working directory (the gate),
one command every STEP_MS, until it has run FAKE_STEPS or a command is refused.

  python3 fake_agent.py [threadId]      (the brief comes on its input)

Like Codex, it goes on for a while after its last word: FAKE_LINGER_MS.

A request that holds "off screen" runs its steps without use-linux, each
adding its time to FAKE_OFF_SCREEN_LOG. A command that Steer paused for the
user is run again, as an agent does once it has looked at the screen afresh.
"""
import json, os, re, subprocess, sys, time

prompt = sys.stdin.read()
thread_id = sys.argv[1] if len(sys.argv) > 1 else None
steps = int(os.environ.get("FAKE_STEPS", "3"))
ending = os.environ.get("FAKE_ENDING", "RESULT: done")
# FAKE_ENDING_IF="<words>|<ending>": that ending when the brief holds the words.
if "|" in os.environ.get("FAKE_ENDING_IF", ""):
    words, other = os.environ["FAKE_ENDING_IF"].split("|", 1)
    if words in prompt:
        ending = other
with open(os.environ["FAKE_AGENT_LOG"], "a") as log:
    log.write(json.dumps({"pid": os.getpid(), "prompt": prompt, "threadId": thread_id, "model": os.environ.get("FAKE_MODEL")}) + "\n")


# FAKE_DIES="<n>": the first n agents are killed after their first words.
if len(open(os.environ["FAKE_AGENT_LOG"]).readlines()) <= int(os.environ.get("FAKE_DIES", "0")):
    os.kill(os.getpid(), 9)
# FAKE_NO_SESSION: the session to resume is not there any more.
if thread_id and os.environ.get("FAKE_NO_SESSION"):
    sys.exit(1)


# Started ahead of its task, it is held before it does anything.
while os.path.exists(os.path.join(os.environ.get("STEER_GATE_DIR", "/nonexistent"), "ahead")):
    time.sleep(0.01)


def out(event):
    sys.stdout.write(json.dumps(event) + "\n")
    sys.stdout.flush()


out({"type": "thread.started", "thread_id": thread_id or f"thread-{os.getpid()}"})
# FAKE_REFUSED="<model>": the plan does not have it. Codex warns in an item
# first, starts the turn and fails it, in these words.
refused, model = os.environ.get("FAKE_REFUSED"), os.environ.get("FAKE_MODEL", "")
if thread_id:
    out({"type": "item.completed", "item": {"type": "error", "message": "This session was recorded with another model."}})
if refused and refused in model:
    message = f"The '{model}' model is not supported when using Codex with a ChatGPT account."
    out({"type": "turn.started"})
    out({"type": "error", "message": message})
    out({"type": "turn.failed", "error": {"message": message}})
    sys.exit(1)
# FAKE_FIRST: a command for the tool, as a JSON list, run before all else.
if os.environ.get("FAKE_FIRST"):
    subprocess.run([sys.executable, "-m", "use_linux", *json.loads(os.environ["FAKE_FIRST"])], capture_output=True)
# FAKE_MARKS: given several requests, it does one step for each and crosses it
# out, all but those whose words hold FAKE_UNMARKED.
several = re.findall(r"^(\d+): (.*)$", prompt.split("Each has a number:")[-1], re.M) if "Each has a number:" in prompt else []
if several and os.environ.get("FAKE_MARKS"):
    steps = 0
    for number, words in several:
        if os.environ.get("FAKE_UNMARKED", "\0") in words:
            continue
        r = subprocess.run([sys.executable, "-m", "use_linux", f"step-{number}"], capture_output=True, text=True)
        if r.returncode != 0:
            break
        subprocess.run([sys.executable, "-m", "use_linux", "done", number, f"{words} is done."], capture_output=True)
        time.sleep(int(os.environ.get("STEP_MS", "150")) / 1000)
time.sleep(int(os.environ.get("FAKE_THINK_MS", "0")) / 1000)  # the first turn, before the session holds the brief
for i in range(1, steps + 1):
    if "off screen" in prompt.split("Request:")[-1]:
        out({"type": "item.started", "item": {"type": "command_execution", "command": "date"}})
        with open(os.environ["FAKE_OFF_SCREEN_LOG"], "a") as log:
            log.write(json.dumps({"at": time.time() * 1000, "step": i}) + "\n")
        out({"type": "item.completed", "item": {"type": "command_execution", "command": "date", "exit_code": 0}})
        time.sleep(int(os.environ.get("STEP_MS", "150")) / 1000)
        continue
    command = f"python3 -m use_linux step-{i}"
    out({"type": "item.started", "item": {"type": "command_execution", "command": command}})
    while True:
        r = subprocess.run([sys.executable, "-m", "use_linux", f"step-{i}"], capture_output=True, text=True,
                           env={**os.environ, "FAKE_AGENT_ID": str(os.getpid())})
        with open(os.environ["FAKE_AGENT_LOG"] + ".out", "a") as log:
            log.write(json.dumps({"pid": os.getpid(), "output": r.stdout}) + "\n")
        if not r.stdout.startswith("Steer: paused"):
            break
    out({"type": "item.completed", "item": {"type": "command_execution", "command": command,
                                            "aggregated_output": r.stdout, "exit_code": r.returncode}})
    if r.returncode != 0:
        out({"type": "item.completed", "item": {"type": "agent_message", "text": "Stopped.\nRESULT: stuck: stopped by the user"}})
        sys.exit(0)
    time.sleep(int(os.environ.get("STEP_MS", "150")) / 1000)
out({"type": "item.completed", "item": {"type": "agent_message", "text": ending}})
out({"type": "turn.completed", "usage": {}})
time.sleep(int(os.environ.get("FAKE_LINGER_MS", "0")) / 1000)
