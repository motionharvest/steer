"""The microphone in the arena: silence in real time, and each recording put in the folder given as it comes."""
import os, sys, time
SAY, FRAME = sys.argv[1], 640  # 20 ms of 16 kHz s16le
due, buf, name = time.monotonic(), b"", None
while True:
    if not buf:
        if name:
            os.rename(f"{SAY}/{name}", f"{SAY}/{name}.said"); name = None
        ready = sorted(f for f in os.listdir(SAY) if f.endswith(".raw"))
        if ready:
            name = ready[0]; buf = open(f"{SAY}/{name}", "rb").read()
    out, buf = buf[:FRAME], buf[FRAME:]
    sys.stdout.buffer.write(out.ljust(FRAME, b"\0")); sys.stdout.buffer.flush()
    due += 0.02
    time.sleep(max(0, due - time.monotonic()))
