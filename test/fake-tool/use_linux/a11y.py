"""Whether the stand-in desktop's apps show their controls: only with FAKE_BESIDE set."""
import os


def bus_status():
    return {"available": bool(os.environ.get("FAKE_BESIDE"))}
