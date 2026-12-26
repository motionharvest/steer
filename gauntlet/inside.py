"""Runs inside the arena's container: the window manager, the invented web, the case's apps, and
the commands that pass_on.py hands in."""
import fcntl, json, os, signal, subprocess as sp, sys, threading, time
A = os.environ["ARENA"]; Q = A + "/queue"
case = json.load(open(A + "/case.json"))
bg = lambda cmd: sp.Popen(cmd, stdout=open(A + "/out/apps.log", "ab"), stderr=sp.STDOUT)

def left(job):
    """Whether whoever sent the job has gone."""
    with open(job) as f:
        try: fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB); return True
        except OSError: return False

def do(job):
    j = json.load(open(job)); base = job[:-4]
    with open(base + ".in", "w") as f: f.write(j["stdin"])
    with open(base + ".in") as i, open(base + ".o", "w") as o, open(base + ".e", "w") as e:
        p = sp.Popen([sys.executable, "-m", "use_linux", *j["args"]], cwd=j["cwd"], env={**os.environ, **j["env"]}, stdin=i, stdout=o, stderr=e, start_new_session=True)
        while p.poll() is None:
            if left(job): os.killpg(p.pid, signal.SIGKILL)
            time.sleep(0.01)
    r = {"out": open(base + ".o").read(), "err": open(base + ".e").read(), "code": p.returncode}
    with open(base + ".tmp", "w") as f: json.dump(r, f)
    os.rename(base + ".tmp", base + ".done")

sp.run(["gsettings", "set", "org.gnome.desktop.interface", "toolkit-accessibility", "true"], capture_output=True)
bg(["metacity", "--composite"]); bg(["python3", A + "/site.py", A + "/out/mail.jsonl"]); time.sleep(1)
for a in case.get("open", []): bg(["sh", "-c", a])
if case.get("open"): time.sleep(6)
open(A + "/ready", "w").close()
seen = set()
while not os.path.exists(A + "/over"):
    for f in sorted(os.listdir(Q)):
        if f.endswith(".job") and f not in seen:
            seen.add(f); threading.Thread(target=do, args=(f"{Q}/{f}",), daemon=True).start()
    time.sleep(0.01)
os._exit(0)
