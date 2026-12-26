"""The window the pretend desktop holds: a note to type in, and a box to drag.
It keeps its text and the box's place in /tmp/app.json."""
import json, tkinter as tk

root = tk.Tk()
root.title("Order note")
root.geometry("900x600+100+60")
note = tk.Text(root, height=14, font=("monospace", 13), wrap="word")
note.pack(fill="x")
field = tk.Canvas(root, bg="#ddd")
field.pack(fill="both", expand=True)
box = field.create_rectangle(20, 60, 100, 140, fill="#d55")
last = {}
drops = []


def move(e):
    if last:
        field.move(box, e.x - last["x"], e.y - last["y"])
    last.update(x=e.x, y=e.y)


def drop(e):
    last.clear()
    drops.append(field.coords(box)[:2])


field.bind("<Button-1>", move)
field.bind("<B1-Motion>", move)
field.bind("<ButtonRelease-1>", drop)


def save():
    with open("/tmp/app.new", "w") as f:
        json.dump({"text": note.get("1.0", "end-1c"), "drops": drops}, f)
    __import__("os").replace("/tmp/app.new", "/tmp/app.json")
    root.after(50, save)


save()
root.mainloop()
