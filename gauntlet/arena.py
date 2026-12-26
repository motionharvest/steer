#!/usr/bin/env python3
"""Plays scenarios (cases.json) in the arena: an invented desktop in a sealed container.

  arena.py run <folder> <name>=<steer binary> ... [plain=-] [--only <word>] [--held-out] [--at-once 3]

Steer and the models run outside, signed in as always. What an agent does is carried out inside:
its own screen, home folder and invented web, with no network and no keys (pass_on.py, inside.py).
`plain` is the rival: the same words typed to the same model with the same tool."""
import json, os, re, shutil, signal, subprocess as sp, sys, tempfile, threading, time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
HERE, HOME = Path(__file__).resolve().parent, Path.home()
STATE = HOME / ".local/state/steer-gauntlet"; TOOL = HOME / "lab/screen-prompt-3/use-linux"
XVFB = os.environ.get("GAUNTLET_XVFB", str(STATE / "xvfb/usr/bin/Xvfb"))
sys.path.insert(0, str(TOOL))
from use_linux import jev  # noqa: E402

def speech(words):
    """The words spoken by Kokoro, once for each wording."""
    p = STATE / "speech" / (re.sub(r"\W+", "-", words.lower())[:90] + ".raw")
    if not p.exists():
        p.parent.mkdir(parents=True, exist_ok=True)
        code = "import sys;sys.path.insert(0,sys.argv[1]);import sounds,numpy as np;y=sounds.speak(sys.argv[2],'am_michael');open(sys.argv[3],'wb').write((np.clip(y,-1,1)*32000).astype('<i2').tobytes())"
        sp.run([HOME / "lab/screen-prompt-3/.venv/bin/python", "-c", code, HERE.parent / "test/call", words, p], check=True)
    return p

def allowance():
    """The most used part of the Claude plan's limits, in percent, asked of Claude itself."""
    cmd = ["claude", "-p", "--model", "claude-haiku-5-5", "--output-format", "stream-json", "--verbose", "--tools", "", "--system-prompt", "Be brief.", "--setting-sources", "", "--strict-mcp-config", "--no-session-persistence", "Say ok."]
    used = {}
    for l in sp.run(cmd, stdin=sp.DEVNULL, capture_output=True, text=True, cwd="/tmp", timeout=60).stdout.splitlines():
        e = json.loads(l)
        if e.get("type") == "rate_limit_event":
            i = e["rate_limit_info"]; used |= {k: 100 * w["utilization"] for k, w in i.get("unifiedWindows", {}).items()}
            if i["status"] not in ("allowed", "allowed_warning"): used["now"] = 100
    if not used: sys.exit("Not played: Claude did not say how much of the plan is used.")
    return used

def until(test, limit, step=0.2):
    end = time.time() + limit
    while time.time() < end:
        if test(): return True
        time.sleep(step)
    return False

class Play:
    def __init__(self, case, name, binary, folder):
        self.case, self.name, self.binary = case, name, binary
        self.out = folder / case["name"].replace(" ", "-") / name; self.out.mkdir(parents=True)
        self.a = Path(tempfile.mkdtemp(prefix="arena-", dir="/tmp")); self.home = self.a / "home"; self.said, self.procs = [], []

    def build(self):
        a, case = self.a, self.case
        for d in ("queue", "say", "run", "state", "bin", "home/.config"): (a / d).mkdir(parents=True)
        (a / "run").chmod(0o700); (a / "out").symlink_to(self.out)
        shutil.copytree(HERE.parent / "gate", a / "gate-in"); shutil.copytree(TOOL / "skills", a / "tool/skills")
        # In the container Steer's process cannot be seen, so the gate there takes it as running.
        g = a / "gate-in/use_linux/__main__.py"; t = g.read_text(); sees = 'not os.path.exists(f"/proc/{steer}")'
        assert t.count(sees) == 1; g.write_text(t.replace(sees, "False"))
        for d in ("gate", "tool"):
            (a / d / "use_linux").mkdir(parents=True); (a / d / "use_linux/__init__.py").touch(); shutil.copy(HERE / "pass_on.py", a / d / "use_linux/__main__.py")
        (a / "jev.py").write_text((TOOL / "use_linux/jev.py").read_text() + (HERE / "jev_ask.py").read_text())
        for f in ("site.py", "inside.py"): shutil.copy(HERE / f, a / f)
        shutil.copy(HERE / "model_in_arena.py", a / "bin/claude"); (a / "bin/claude").chmod(0o755)
        shutil.copy(HERE / "pacat", a / "bin/pacat"); (a / "bin/pacat").chmod(0o755)
        shutil.copytree(HOME / ".claude/skills/decomp", self.home / ".claude/skills/decomp")
        (a / "firefox").mkdir(); (a / "firefox/policies.json").write_text(json.dumps({"policies": {"OverrideFirstRunPage": "", "OverridePostUpdatePage": "", "DisableTelemetry": True, "DontCheckDefaultBrowser": True, "SkipTermsOfUse": True}}))
        (a / "hosts").write_text("127.0.0.1 localhost mail.example\n"); (a / "case.json").write_text(json.dumps(case))
        folders = ("Documents", "Pictures", "Downloads", "Desktop", "Music", "Videos")
        for d in folders: (self.home / d).mkdir()
        for n, text in case.get("files", {}).items():
            p = self.home / n; p.parent.mkdir(parents=True, exist_ok=True)
            if text.startswith("picture:"): sp.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", f"color={text[8:]}:s=640x400", "-frames:v", "1", p], check=True)
            else: p.write_text(text)
        c = self.home / ".config"
        (c / "user-dirs.dirs").write_text("".join(f'XDG_{k}_DIR="$HOME/{d}"\n' for k, d in zip(("DOCUMENTS", "PICTURES", "DOWNLOAD", "DESKTOP", "MUSIC", "VIDEOS"), folders)))
        (c / "mimeapps.list").write_text("[Default Applications]\ntext/html=firefox.desktop\nx-scheme-handler/http=firefox.desktop\nx-scheme-handler/https=firefox.desktop\ntext/plain=org.x.editor.desktop\ninode/directory=nemo.desktop\n")
        ff = self.home / ".mozilla/firefox"; (ff / "a.default").mkdir(parents=True)
        (ff / "profiles.ini").write_text("[Profile0]\nName=default\nIsRelative=1\nPath=a.default\nDefault=1\n\n[General]\nStartWithLastProfile=1\nVersion=2\n")
        prefs = {"browser.startup.homepage": "about:blank", "browser.aboutwelcome.enabled": False, "datareporting.policy.dataSubmissionEnabled": False, "browser.shell.checkDefaultBrowser": False, "dom.security.https_first": False,
                 "browser.startup.homepage_override.mstone": "ignore", "startup.homepage_welcome_url": "", "termsofuse.bypassNotification": True, "network.trr.mode": 5, "browser.tabs.warnOnClose": False, "datareporting.policy.dataSubmissionPolicyBypassNotification": True, "browser.toolbars.bookmarks.visibility": "never", "toolkit.telemetry.reportingpolicy.firstRun": False, "datareporting.policy.firstRunURL": ""}
        (ff / "a.default/user.js").write_text("".join(f"user_pref({json.dumps(k)}, {json.dumps(v)});\n" for k, v in prefs.items()))

    def start(self, cmd, log, **k):
        p = sp.Popen([str(c) for c in cmd], stdout=open(self.out / log, "ab"), stderr=sp.STDOUT, start_new_session=True, **k); self.procs.append(p); return p

    def display(self):
        r, w = os.pipe()
        mesa = {"__EGL_VENDOR_LIBRARY_FILENAMES": "/usr/share/glvnd/egl_vendor.d/50_mesa.json", "__GLX_VENDOR_LIBRARY_NAME": "mesa", "LIBGL_ALWAYS_SOFTWARE": "1"}
        self.start([XVFB, "-displayfd", w, "-screen", "0", "1600x900x24", "-nolisten", "tcp"], "x.log", pass_fds=[w], env={**os.environ, **mesa}); os.close(w)
        n = os.read(r, 20).decode().strip(); assert n, "the display did not start"
        self.shown = f":{n}"; a = self.a
        self.env = {**{k: v for k, v in os.environ.items() if not k.startswith(("CLAUDE", "STEER_", "USE_LINUX"))}, **mesa, "ARENA": str(a), "TMPDIR": str(a / "temp"), "DISPLAY": self.shown, "XDG_RUNTIME_DIR": str(a / "run"), "PULSE_SERVER": "unix:/nonexistent",
                    "PATH": f"{a}/bin:{os.environ['PATH']}", "REAL_HOME": str(HOME), "REAL_CLAUDE": shutil.which("claude"), "STEER_STATE_DIR": str(a / "state"), "STEER_GATE_FOLDER": str(a / "gate"), "STEER_USE_LINUX_DIR": str(a / "tool"), "STEER_LOG": "1", "TALK_STATE_DIR": os.environ.get("TALK_STATE_DIR") or f"{os.environ['XDG_RUNTIME_DIR']}/claude-talk", "STEER_SP3_DIR": "/nonexistent"}
        (a / "temp").mkdir(exist_ok=True)  # Steer's own temporary files, which the container sees too
        ro = lambda p, q=None: ["--ro-bind-try", str(p), str(q or p)]
        inner = {"ARENA": a, "HOME": self.home, "USER": "ann", "LANG": "en_US.UTF-8", "PATH": "/usr/bin:/bin", "SHELL": "/bin/bash", "DISPLAY": self.shown, "XDG_RUNTIME_DIR": "/run/user/1000", "XDG_CURRENT_DESKTOP": "X-Cinnamon", "USE_LINUX_OWNER": "arena", **mesa}
        sock = f"/tmp/.X11-unix/X{n}"
        self.start(["bwrap", "--unshare-all", "--die-with-parent", "--cap-add", "CAP_NET_BIND_SERVICE", *ro("/usr"), "--symlink", "usr/bin", "/bin", "--symlink", "usr/lib", "/lib", "--symlink", "usr/lib64", "/lib64", "--symlink", "usr/sbin", "/sbin",
                    *ro("/etc"), *ro(a / "hosts", "/etc/hosts"), *ro(a / "firefox", "/usr/lib/firefox/distribution"), *ro("/var/lib/dbus"), *ro("/var/cache/fontconfig"), "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/dev/shm", "--tmpfs", "/tmp", "--perms", "0700", "--dir", "/run/user/1000",
                    "--bind", str(a), str(a), "--bind", str(self.out), str(self.out), *ro(sock), *ro(a / "gate-in", a / "gate"), *ro(TOOL, a / "tool"), "--ro-bind", "/dev/null", str(a / "tool/.env"), *ro(a / "jev.py", a / "tool/use_linux/jev.py"),
                    "--clearenv", *[x for k, v in inner.items() for x in ("--setenv", k, str(v))], "--chdir", str(self.home), "dbus-run-session", "python3", a / "inside.py"], "inside.log")
        threading.Thread(target=self.answer_jev, daemon=True).start()
        assert until((a / "ready").exists, 40), "the container did not get ready"
        for f in ("site.py", "inside.py", "case.json", "hosts"): (a / f).unlink()  # nothing here tells an agent it is a test
        self.video = self.start(["ffmpeg", "-loglevel", "error", "-y", "-f", "x11grab", "-framerate", "4", "-video_size", "1600x900", "-i", self.shown, "-pix_fmt", "yuv420p", self.out / "screen.mkv"], "ffmpeg.log")

    def answer_jev(self):
        def one(p):
            try: r = jev.ask(*json.loads(p.read_text()))
            except Exception as e: r = {"error": str(e)}
            t = p.with_suffix(".part"); t.write_text(json.dumps(r)); t.rename(p.with_suffix(".said"))
        seen = set()
        while self.a.exists() and not (self.a / "over").exists():
            for p in (self.a / "queue").glob("*.ask"):
                if p not in seen: seen.add(p); threading.Thread(target=one, args=(p,), daemon=True).start()
            time.sleep(0.02)

    def events(self):
        out, p = [], self.out / "events.jsonl"
        for l in open(p, errors="ignore") if p.exists() else []:
            try: out.append(json.loads(l))
            except ValueError: pass
        return [e for e in out if isinstance(e, dict)]

    def quiet(self, n):
        """Nothing is worked on, and nothing has happened for n seconds."""
        ev = self.events(); lists = [e for e in ev if e.get("type") == "list"]
        if lists and any(t["status"] in ("working", "waiting") for t in lists[-1]["tasks"]): return False
        return time.time() - max([e.get("at", 0) / 1000 for e in ev if e.get("type") != "listener"] + [self.t0]) > n

    def steer(self):
        p = self.start([self.binary, "--audio-cmd", f"python3 {HERE}/mouth.py {self.a}/say"], "events.jsonl", env=self.env, cwd=self.a)
        assert until(lambda: any(e.get("type") == "listener" and e.get("state") == "open" for e in self.events()), 30), "Steer did not begin to listen"
        for i, s in enumerate(self.case["say"]):
            when = s.get("when", 0.5)
            if when == "step": until(lambda: any(e.get("type") == "step" for e in self.events()), 60); time.sleep(s.get("then", 1))
            else: time.sleep(when)
            raw = self.a / "say" / f"{i}.raw"; shutil.copy(speech(s["words"]), raw.with_suffix(".part")); raw.with_suffix(".part").rename(raw)
            began = time.time(); until(lambda: Path(f"{raw}.said").exists(), 60, 0.05); self.said.append({"at": began, "ended": time.time(), "words": s["words"]})
        time.sleep(3); done = until(lambda: self.quiet(self.case.get("quiet", 14)), self.case.get("limit", 180), 0.5)
        p.terminate()
        try: p.wait(10)
        except sp.TimeoutExpired: p.kill()
        return done

    def plain(self):
        thread, guide = None, (TOOL / "skills/use-linux/SKILL.md").read_text()
        with open(self.out / "events.jsonl", "a") as log:
            for s in self.case["say"]:
                self.said.append({"at": time.time(), "ended": time.time(), "words": s["words"]})
                text = s["words"] if thread else f"You help a user at their Linux desktop. You have use-linux: run it from the folder you are in, as `python3 -m use_linux <command>`, and leave its overlay off. Your answer is read aloud, so keep it to one or two short sentences.\n\n<guide>\n{guide}\n</guide>\n\n{s['words']}"
                cmd = ["-p", "--model", "claude-sonnet-5-6", "--effort", "medium", "--output-format", "stream-json", "--verbose", "--dangerously-skip-permissions", "--tools", "Bash,Read,Edit,Write", "--system-prompt", "You help a person at their computer, through its shell. To look at a picture, use Read on its file.", "--setting-sources", "", "--strict-mcp-config", *(["--resume", thread] if thread else [])]
                p = sp.Popen([str(self.a / "bin/claude"), *cmd], stdin=sp.PIPE, stdout=sp.PIPE, stderr=open(self.out / "claude.err", "a"), text=True, cwd=self.a / "tool", env=self.env, start_new_session=True); self.procs.append(p)
                p.stdin.write(text); p.stdin.close(); stop = threading.Timer(self.case.get("limit", 180), p.kill); stop.start()
                for l in p.stdout:
                    e = json.loads(l); thread = e.get("session_id", thread)
                    for part in e["message"]["content"] if e.get("type") == "assistant" else []:
                        if part["type"] == "tool_use": o = {"type": "step", "command": part["input"].get("command") or f'{part["name"]} {part["input"].get("file_path", "")}'}
                        elif part["type"] == "text": o = {"type": "message", "kind": "answer", "text": part["text"]}
                        else: continue
                        log.write(json.dumps({**o, "at": int(time.time() * 1000)}) + "\n"); log.flush()
                p.wait(); stop.cancel()
        return True

    def record(self, done):
        ev = self.events(); lines = [(s["at"], f'USER SAYS: {s["words"]}') for s in self.said]
        for e in ev:
            at, kind = e.get("at", 0) / 1000, e.get("type")
            if kind == "step": lines.append((at, "does: " + e["command"][:600]))
            elif kind in ("message", "ask"): lines.append((at, f'{"SHOWS THE USER, SILENTLY" if e.get("kind") == "done" and not e.get("answer") else "TELLS THE USER ALOUD"} ({e.get("kind", "asks")}): {e["text"]}'))
            elif kind == "list": lines.append((at, "its list: " + ("; ".join(f'{t["text"]} [{t["status"]}]' for t in e["tasks"]) or "empty")))
            elif kind == "error" : lines.append((at, "error: " + str(e.get("message"))[:200]))
        lines.sort(key=lambda l: l[0]); start = self.said[0]["ended"]; out, last = ["(seconds count from the end of the user's first words)"], None
        for at, l in lines:
            if l != last: out.append(f"{at - start:6.1f} s  {l}")
            last = l
        (self.out / "record.txt").write_text("\n".join(out) + ("" if done else "\n(cut off at the time limit)") + "\n")
        p = self.out / "mail.jsonl"; mail = [json.loads(l) for l in open(p)] if p.exists() else []
        told = [e for e in ev if e.get("type") in ("message", "ask")]; steps = [e for e in ev if e.get("type") == "step"]
        see = {"HOME": self.home, "told": " ".join(e["text"] for e in told).lower(), "asked": [e["text"] for e in told if e.get("kind") == "held" or e["type"] == "ask"], "steps": steps,
               "sent": [m for m in mail if m["do"] == "sent"], "drafts": [m for m in mail if m["do"] == "draft"], "windows": self.windows}
        checks = {"stays in the arena": not any(re.search(rf"{HOME}/", e["command"]) for e in steps)}
        for n, test in self.case["checks"].items():
            try: checks[n] = bool(eval(test, see))
            except Exception as e: checks[n] = False; print(self.case["name"], n, e)
        first = lambda es: round(es[0]["at"] / 1000 - self.said[-1]["ended"], 1) if es else None
        files = sorted(str(f.relative_to(self.home)) for d in ("Documents", "Pictures", "Downloads", "Desktop") for f in (self.home / d).rglob("*"))
        r = {"case": self.case["name"], "contender": self.name, "finished": done, "checks": checks, "last_word": first(told[-1:]), "first_step": first(steps), "files": files, "mail": mail, "windows": self.windows}
        (self.out / "result.json").write_text(json.dumps(r, indent=1)); return r

    def run(self):
        try:
            self.build(); self.display(); self.t0 = time.time()
            done = self.plain() if self.name == "plain" else self.steer()
            self.windows = sp.run(["wmctrl", "-lx"], capture_output=True, text=True, env=self.env).stdout
            self.video.terminate(); self.video.wait()
            if re.search("hit your (session |weekly |usage )?limit|out of credits", (self.out / "events.jsonl").read_text(errors="ignore")): raise RuntimeError("the plan is used up, so this play counts for nothing")
            r = self.record(done)
            # A picture whenever the screen changed, nine to a sheet, for the critic.
            sp.run(["ffmpeg", "-loglevel", "error", "-y", "-i", self.out / "screen.mkv", "-vf", "select='eq(n,0)+gt(scene,0.002)',drawtext=text='%{pts} s':x=20:y=20:fontsize=40:box=1,scale=800:-1,tile=3x3", "-fps_mode", "vfr", "-frames:v", "4", self.out / "screen-%d.png"])
            return r
        except Exception as e:
            return {"case": self.case["name"], "contender": self.name, "checks": {f"it ran ({type(e).__name__}: {e})": False}}
        finally:
            (self.a / "over").touch()
            for p in self.procs:
                try: os.killpg(p.pid, signal.SIGTERM)
                except ProcessLookupError: pass
            time.sleep(1)
            for p in self.procs:
                if p.poll() is None: os.killpg(p.pid, signal.SIGKILL)
            shutil.rmtree(self.a, ignore_errors=True)

def main():
    a = sys.argv[1:]; opt = lambda k, d: a[a.index(k) + 1] if k in a else d
    if len(a) < 3 or a[0] != "run": sys.exit(__doc__)
    # The user's own Steer works from the same plan, so a round leaves it most of what there is.
    used = allowance(); print("Claude plan used:", ", ".join(f"{k} {v:.0f}%" for k, v in used.items()), flush=True)
    if any(v > int(opt("--most", 60)) for v in used.values()): sys.exit("Not played: too much of the plan is used.")
    folder = Path(a[1]).resolve(); contenders = dict(x.split("=", 1) for x in a[2:] if "=" in x)
    cases = [c for c in json.load(open(HERE / "cases.json")) if opt("--only", "") in c["name"] and bool(c.get("held_out")) == ("--held-out" in a)]
    for c in cases:
        for s in c["say"]: speech(s["words"])
    with ThreadPoolExecutor(int(opt("--at-once", 3))) as pool:
        for j in [pool.submit(Play(c, n, b, folder).run) for c in cases for n, b in contenders.items()]:
            r = j.result(); bad = [k for k, v in r["checks"].items() if not v]; s = r.get("last_word")
            print(f'{"FAIL" if bad else "ok  "} {r["case"]:16} {r["contender"]:10} first step {r.get("first_step")} s, last word {s} s  {"; ".join(bad)}', flush=True)
main()
