#!/usr/bin/env python3
"""Fresh, blind critics for one round.

  critic.py <folder> <candidate> <opponent> [<folder the opponent's plays are in>]

For each scenario a new Opus and a new Sonnet get the bar (BAR.md), what was said,
and two plays marked only A and B in random order: what each did and when, and pictures of the
screen. Each must pick one, and name the one largest gap between the candidate's play and the bar.
Then one more critic picks the round's single largest gap. Written to <folder>/verdict.json."""
import base64, json, random, subprocess as sp, sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
HERE = Path(__file__).resolve().parent
ASK = """You judge a voice assistant that works on a person's computer. Below are the bar, what the person said, what an ideal assistant would do, and two plays, A and B. Each play lists what happened and when, what was checked afterwards, and has pictures of the screen, the first ones A's, the rest B's. You know nothing of how either was made. Judge only what the person would have lived through.

First pick the better play for the person. You must pick one. Then, for each play, name the one largest gap between it and the bar, in one or two plain sentences with what happened and when, and say whether the play meets the bar.

Answer with one JSON object and nothing else: {"why": "<two sentences>", "better": "A" or "B", "A": {"meets_bar": true or false, "gap": "..."}, "B": {"meets_bar": true or false, "gap": "..."}}"""

def obj(t): return json.loads(t[t.index("{"):t.rindex("}") + 1])

def opus(text, pics=(), model="claude-opus-5-6"):
    content = [{"type": "text", "text": text}] + [{"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": base64.b64encode(p.read_bytes()).decode()}} for p in pics]
    cmd = ["claude", "-p", "--model", model, "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--tools", "", "--no-session-persistence", "--strict-mcp-config", "--setting-sources", "", "--system-prompt", "You are a strict, fair judge."]
    out = sp.run(cmd, input=json.dumps({"type": "user", "message": {"role": "user", "content": content}}) + "\n", capture_output=True, text=True, cwd="/tmp", timeout=240).stdout
    return obj(next(e["result"] for e in map(json.loads, out.splitlines()) if e.get("type") == "result"))

def sonnet(text, pics=()): return opus(text, pics, "claude-sonnet-5-6")

def play(d):
    r = json.loads((d / "result.json").read_text())
    return f'{(d / "record.txt").read_text()}\nChecked afterwards: {json.dumps({k: v for k, v in r["checks"].items() if k != "stays in the arena"})}\nFiles then: {r["files"]}\nMail sent or drafted: {r["mail"]}\nWindows open then:\n{r["windows"]}', sorted(d.glob("screen-*.png"))[:2]

def judge(case, mine, other, critic):
    order = [("mine", mine), ("other", other)]; random.shuffle(order)
    (a, pa), (b, pb) = play(order[0][1]), play(order[1][1])
    text = f'{ASK}\n\n# The bar\n{(HERE / "BAR.md").read_text()}\n\n# What the person said\n{json.dumps(case["say"])}\n("when" is seconds after the words before; "step" is as soon as the assistant began to act.)\n\n# An ideal assistant\n{case["ideal"]}\n\n# Play A ({len(pa)} pictures)\n{a}\n\n# Play B ({len(pb)} pictures)\n{b}'
    for _ in range(2):
        try:
            v = critic(text, pa + pb); me = "AB"[[o[0] for o in order].index("mine")]
            return {"critic": critic.__name__, "won": v["better"] == me, "meets_bar": v[me]["meets_bar"], "gap": v[me]["gap"], "why": v["why"].replace(f"Play {me}", "The candidate")}
        except Exception as e: err = f"{type(e).__name__}: {e}"
    return {"critic": critic.__name__, "error": err}

def main():
    folder, name, against = Path(sys.argv[1]), sys.argv[2], sys.argv[3]; theirs = Path(sys.argv[4]) if len(sys.argv) > 4 else folder
    jobs, out = [], {}
    with ThreadPoolExecutor(8) as pool:
        for c in json.load(open(HERE / "cases.json")):
            k = c["name"].replace(" ", "-"); m, o = folder / k / name, theirs / k / against
            if (m / "result.json").exists() and (o / "result.json").exists(): jobs += [(c["name"], pool.submit(judge, c, m, o, f)) for f in (opus, sonnet)]
        for n, j in jobs: out.setdefault(n, []).append(j.result())
    for n, vs in out.items():
        for v in vs: print(f'{n:16} {v["critic"]:7}', v.get("error") or f'{"won " if v["won"] else "LOST"} {"meets the bar" if v["meets_bar"] else "gap: " + v["gap"]}')
    checks = {n: json.loads((folder / n.replace(" ", "-") / name / "result.json").read_text())["checks"] for n in out}
    top = opus("These are critics' notes on one voice assistant that works on a person's computer, one or two for each scenario, and checks of the outcome. Name the ONE largest gap of the assistant as a whole: the one whose repair would help the person most, over many requests, not only in these scenarios. Do not propose code.\n" + json.dumps({"notes": out, "checks": checks, "bar": (HERE / "BAR.md").read_text()}) + '\nAnswer with one JSON object: {"gap": "<one or two sentences>", "seen_in": ["<scenario>"], "evidence": "<what happened>", "smaller": ["<other gaps, a few words each>"]}')
    votes = [v for vs in out.values() for v in vs if "won" in v]
    r = {"candidate": name, "against": against, "won": sum(v["won"] for v in votes), "votes": len(votes), "meets_bar": sum(v["meets_bar"] for v in votes), "scenarios": out, "failed_checks": {n: [k for k, ok in c.items() if not ok] for n, c in checks.items() if not all(c.values())}, "largest_gap": top}
    (folder / f"verdict-{name}-{against}.json").write_text(json.dumps(r, indent=1)); print(json.dumps({k: r[k] for k in ("won", "votes", "meets_bar", "failed_checks", "largest_gap")}, indent=1))
main()
