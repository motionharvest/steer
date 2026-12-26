

def ask(state, questions, assets=None, model=None):  # noqa: F811 - in the arena, asked from outside it
    import time, uuid
    base = os.environ["ARENA"] + f"/queue/{uuid.uuid4().hex}"
    Path(base + ".tmp").write_text(json.dumps([state, questions, assets, model])); os.rename(base + ".tmp", base + ".ask")
    end = time.time() + 30
    while not os.path.exists(base + ".said"):
        if time.time() > end: raise RuntimeError("Jev did not answer")
        time.sleep(0.01)
    r = json.loads(Path(base + ".said").read_text())
    if "error" in r: raise RuntimeError(r["error"])
    return r
