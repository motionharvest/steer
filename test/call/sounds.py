"""Makes the sound of an invented call, for trying the transcript.

  python3 test/call/sounds.py <folder>

Kokoro, the voice service Screen Prompt 3 runs, speaks each part in its own
voice. Three files come out, raw s16le mono at 16 kHz, that start together:

  desktop.raw   the others, as the call plays them
  headset.raw   the user alone, as a microphone hears them with headphones on
  speakers.raw  the same microphone with the speakers on: the others too, late,
                echoing in a room, and about as loud as the user

and said.json, which has who said what and when. Nobody in it is real.
"""
import json, os, socket, sys
import numpy as np

RATE = 16000
# Who, seconds after the last one ended (less than zero talks over them), words.
CALL = [
    ("a", 1.0, "Good morning everyone. Thanks for joining. I wanted to go over the plan for the garden wall."),
    ("me", 0.6, "Morning. I have the drawings open here."),
    ("b", 0.7, "Great. I looked at the budget last night, and the bricks cost more than we expected."),
    ("a", 0.5, "How much more are we talking about?"),
    ("b", 0.4, "About four hundred dollars, if we keep the curved section by the gate."),
    ("me", 0.6, "I would rather keep the curve and find cheaper bricks."),
    ("a", 0.5, "That makes sense to me. Can you send the new drawings by Thursday afternoon?"),
    ("me", 0.4, "By Thursday afternoon, yes. I can do that."),
    ("b", 0.6, "While you do that, I will ring the supplier and ask about a discount for the whole order, because they offered one last spring."),
    ("me", -3.0, "Ask them about delivery too."),
    ("a", 1.2, "Then we are finished for today. Thank you both, and have a lovely weekend."),
    ("me", 0.5, "You too. Goodbye."),
    # Said to Steer: it names the second voice, and is not written down.
    ("me", 1.5, "Voice two is Martina."),
]
VOICES = {"me": "am_michael", "a": "af_heart", "b": "bm_george"}


def speak(text, voice):
    base = os.environ.get("TALK_STATE_DIR") or os.path.join(os.environ["XDG_RUNTIME_DIR"], "claude-talk")
    info = json.load(open(os.path.join(base, "kokoro.json")))
    s = socket.create_connection(("127.0.0.1", info["port"]))
    f = s.makefile("rwb")
    f.write((json.dumps({"cmd": "stream", "text": text, "voice": voice, "speed": 1.0, "token": info["token"]}) + "\n").encode())
    f.flush()
    out = b""
    while True:
        head = json.loads(f.readline())
        if "error" in head:
            raise SystemExit(head["error"])
        if head.get("end"):
            break
        out += f.read(head["bytes"])[44:]
    x = np.frombuffer(out, "<i2").astype(float) / 32768
    # 24 kHz to 16 kHz, with everything above 8 kHz taken out.
    spec = np.fft.rfft(x)
    n = int(len(x) * RATE / 24000)
    y = np.fft.irfft(spec[: n // 2 + 1], n) * n / len(x)
    loud = np.abs(y) > 0.01
    y = y[loud.argmax(): len(y) - loud[::-1].argmax()]
    return y / np.sqrt(np.mean(y**2)) * 0.08


def room(x, rng):
    """The sound from the speakers as the microphone gets it."""
    t = np.arange(int(0.35 * RATE)) / RATE
    # A furnished room: a third of a second until it is still, with as much
    # sound coming off the walls as straight from the speaker.
    tail = rng.normal(size=len(t)) * np.exp(-t * 6.9 / 0.35)
    tail[0] = 0
    tail /= np.sqrt(np.sum(tail**2)) * np.sqrt(2)
    tail[0] = np.sqrt(0.5)
    n = len(x) + len(tail)
    y = np.fft.irfft(np.fft.rfft(np.tanh(x * 1.5) / 1.5, n) * np.fft.rfft(tail, n), n)[: len(x)]
    late = int(0.04 * RATE)
    return np.concatenate([np.zeros(late), y])[: len(x)]


def main(folder):
    os.makedirs(folder, exist_ok=True)
    rng = np.random.default_rng(1)
    at, said, tracks = 0.0, [], {"me": [], "others": []}
    for who, gap, text in CALL:
        x = speak(text, VOICES[who])
        start = at + gap
        said.append({"who": who, "at": round(start, 2), "end": round(start + len(x) / RATE, 2), "text": text})
        tracks["me" if who == "me" else "others"].append((start, x))
        at = max(at, start + len(x) / RATE)
    total = int((at + 3) * RATE)

    def track(parts):
        y = np.zeros(total)
        for start, x in parts:
            i = int(start * RATE)
            y[i:i + len(x)] += x
        return y

    me, others = track(tracks["me"]), track(tracks["others"])
    hiss = rng.normal(size=total) * 0.0008
    for name, y in {"desktop": others, "headset": me + hiss, "speakers": me + room(others, rng) + hiss}.items():
        (np.clip(y, -1, 1) * 32767).astype("<i2").tofile(os.path.join(folder, name + ".raw"))
    json.dump({"seconds": total / RATE, "said": said}, open(os.path.join(folder, "said.json"), "w"), indent=1)
    print(f"{total / RATE:.0f} seconds")


main(sys.argv[1])
