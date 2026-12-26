"""A stand-in for Codex that does what test/still/run.py wrote in PLAN: for a
request, a list of use-linux commands, or "off" for steps that need no screen.
Told that a typed line was cut short, it types the rest, from the count it is
given, also when it is told so after it was put to rest; told that a command
was not run, it runs it."""
import json, os, re, subprocess, sys, time

prompt = sys.stdin.read()
thread = sys.argv[1] if len(sys.argv) > 1 else f"thread-{os.getpid()}"
request = re.findall(r"Request: (.*)", prompt)[-1].strip()
plan = json.load(open(os.environ["PLAN"]))[request]
done_file = os.environ["PLAN"] + "." + re.sub(r"\W", "", request)  # its session
at = json.load(open(done_file)) if len(sys.argv) > 1 and os.path.exists(done_file) else 0


def out(event):
    print(json.dumps(event), flush=True)


def note(**line):
    with open(os.environ["PLAN"] + ".log", "a") as f:
        f.write(json.dumps({"t": time.time(), "request": request, **line}) + "\n")


note(resumed=len(sys.argv) > 1, prompt=prompt if len(sys.argv) > 1 else "")
out({"type": "thread.started", "thread_id": thread})
out({"type": "item.started", "item": {"type": "command_execution", "command": "look"}})
if plan == "off":
    for i in range(40):
        note(off=i)
        time.sleep(0.1)
    plan = []
if left := re.search(r"It was cut short: .* It had pressed (\d+) keys", prompt):
    left = [plan[at][0], plan[at][1][int(left[1]):]]
while at < len(plan):
    args, left = left or plan[at], None
    while args:
        r = subprocess.run([sys.executable, "-m", "use_linux", *args], capture_output=True, text=True)
        note(args=args, rc=r.returncode, out=r.stdout[:6000])
        if "Stopped by the user" in r.stdout:
            sys.exit(0)
        if "Steer: paused" not in r.stdout:
            break
        typed = re.search(r"It had pressed (\d+) keys", r.stdout)
        if typed and args[0] == "type":
            args = ["type", args[1][int(typed[1]):]] if len(args[1]) > int(typed[1]) else None
    at += 1
    json.dump(at, open(done_file, "w"))
out({"type": "item.completed", "item": {"type": "agent_message", "text": "RESULT: done"}})
out({"type": "turn.completed", "usage": {}})
