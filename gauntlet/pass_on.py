"""Stands in for `python3 -m use_linux` outside the arena: the command is carried out inside it,
by inside.py, through a file each way. The job file stays locked while this waits, so a command
whose agent was stopped is stopped too."""
import fcntl, json, os, sys, time, uuid
QUEUE = os.environ["ARENA"] + "/queue"
job = f"{QUEUE}/{time.time_ns()}-{uuid.uuid4().hex[:6]}"
reads = sys.argv[1:2] == ["do"] and not sys.stdin.isatty()
env = {k: v for k, v in os.environ.items() if k.startswith(("STEER_", "USE_LINUX_")) or k == "TMPDIR"}
with open(job + ".new", "w") as f:
    fcntl.flock(f, fcntl.LOCK_EX)
    json.dump({"args": sys.argv[1:], "cwd": os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "stdin": sys.stdin.read() if reads else "", "env": env}, f); f.flush()
    os.rename(job + ".new", job + ".job")
    while not os.path.exists(job + ".done"): time.sleep(0.01)
r = json.load(open(job + ".done"))
sys.stdout.write(r["out"]); sys.stderr.write(r["err"]); sys.exit(r["code"])
