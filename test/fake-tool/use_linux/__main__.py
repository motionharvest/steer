"""A stand-in for use-linux in tests: logs each command it receives, with the time, and succeeds.

With FAKE_STEP_BUSY_MS set, each step command takes that long after it is
logged, as a real click or typed line does, so the gate shows the agent busy
for that time. With FAKE_TOOL_SPANS set, each command also writes one line
there when it ends, with its start and end, so a test can see whether two
commands ever ran at the same time."""
import json, os, sys, time
start = time.time() * 1000
agent = os.environ.get("FAKE_AGENT_ID")
with open(os.environ["FAKE_TOOL_LOG"], "a") as log:
    log.write(json.dumps({"at": start, "agent": agent, "args": sys.argv[1:]}) + "\n")
if sys.argv[1:2] and sys.argv[1].startswith("step-"):
    time.sleep(int(os.environ.get("FAKE_STEP_BUSY_MS", "0") or 0) / 1000)
if os.environ.get("FAKE_TOOL_SPANS"):
    with open(os.environ["FAKE_TOOL_SPANS"], "a") as spans:
        spans.write(json.dumps({"start": start, "end": time.time() * 1000, "agent": agent, "args": sys.argv[1:]}) + "\n")
# With a stand-in desktop (see STEER_WINDOWS in gate/use_linux/tidy.py), a
# command may change it: `launch '{"windows": {...}, "active": 5}'`.
if os.environ.get("STEER_WINDOWS") and sys.argv[1:2] and sys.argv[1] in ("launch", "click", "key", "find"):
    try:
        change = json.loads(sys.argv[-1])
    except ValueError:
        change = {}
    with open(os.environ["STEER_WINDOWS"]) as f:
        desk = json.load(f)
    for i, w in change.pop("windows", {}).items():
        desk["windows"][i] = {**desk["windows"].get(i, {}), **w}
    desk.update(change)
    with open(os.environ["STEER_WINDOWS"], "w") as f:
        json.dump(desk, f)
# What the worker looks at before an agent starts.
window = {"id": 7, "wm_class": "Xed", "title": "notes.txt", "minimized": False, "desktop": 0,
          "frame_rect": {"x": 10, "y": 20, "width": 300, "height": 200}}
answers = {
    "state": {"monitors": [{"name": "FAKE-1", "x": 0, "y": 0, "width": 1920, "height": 1080, "primary": True}],
              "current_desktop": 0, "active_window": window, "windows": [window]},
    "apps": {"apps": [{"id": "org.x.editor.desktop", "name": "Text Editor"}]},
    "recall": {"found": False},
}
print(json.dumps(answers.get(sys.argv[1] if len(sys.argv) > 1 else "", {"ok": True})))
