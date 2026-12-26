"""The invented web of the arena: a mail service with two accounts. What is sent or drafted goes to the file given."""
import html, http.server, json, sys, urllib.parse as u
BOX = {
 "ann@home.example": [("Parcel service", "Your parcel arrives Friday", "Between 2 and 4 in the afternoon.")],
 "ann@fernhollow.example": [
   ("Martina Bell", "Planting day has moved", "Hi Ann, planting day moved from Saturday to Sunday at 10, because of the rain. Can you bring the long table? Martina"),
   ("Oakley Plumbing", "Quote for the greenhouse tap", "Fitting the tap would be 180 dollars, parts included. Shall we book Tuesday? Joe Oakley"),
   ("Seed Library", "Your order is packed", "Two packets of runner beans, ready to collect.")]}
NAMES = {"ann@home.example": "Home Mail", "ann@fernhollow.example": "Fern Hollow Mail"}
CSS = "body{font:17px sans-serif;margin:0}header{background:#2c5f4a;color:#fff;padding:14px 24px;display:flex;gap:24px}header a{color:#fff}main{padding:24px;max-width:900px}li{padding:12px;border-bottom:1px solid #ccc;list-style:none}input,textarea{width:600px;font:17px sans-serif;margin:6px 0;display:block}button{font:17px sans-serif;padding:8px 18px}details{margin-left:auto}details a{display:block}"
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def page(self, me, title, body):
        others = "".join(f'<a href="/?user={m}">{n} ({m})</a>' for m, n in NAMES.items() if m != me)
        t = f'<!doctype html><meta charset=utf-8><title>{title} - {me} - {NAMES[me]}</title><style>{CSS}</style><header><b>{NAMES[me]}</b><a href="/?user={me}">Inbox</a><a href="/new?user={me}">Compose</a><details><summary aria-label="Account menu">Account: {me}</summary>{others}</details></header><main>{body}</main>'
        self.send_response(200); self.send_header("Content-Type", "text/html"); self.end_headers(); self.wfile.write(t.encode())
    def do_GET(self):
        p = u.urlparse(self.path); q = dict(u.parse_qsl(p.query)); me = q.get("user", "ann@home.example")
        if me not in BOX: me = "ann@home.example"
        if p.path == "/read":
            who, s, b = BOX[me][int(q["n"])]
            self.page(me, s, f'<h2>{s}</h2><p>From {who}</p><p>{b}</p><a href="/new?user={me}&to={u.quote(who)}&subject={u.quote("Re: " + s)}">Reply</a>')
        elif p.path == "/new":
            v = lambda k: html.escape(q.get(k, ""), True)
            self.page(me, "New message", f'<h2>New message</h2><form method=post action="/act?user={me}"><label>To<input name=to value="{v("to")}"></label><label>Subject<input name=subject value="{v("subject")}"></label><label>Message<textarea name=body rows=8>{v("body")}</textarea></label><button name=do value=sent>Send</button> <button name=do value=draft>Save draft</button></form>')
        else:
            self.page(me, f"Inbox ({len(BOX[me])})", "<ul>" + "".join(f'<li><a href="/read?user={me}&n={i}">{w}: {s}</a></li>' for i, (w, s, _) in enumerate(BOX[me])) + "</ul>")
    def do_POST(self):
        me = dict(u.parse_qsl(u.urlparse(self.path).query))["user"]
        f = dict(u.parse_qsl(self.rfile.read(int(self.headers["Content-Length"])).decode())); f["from"] = me
        open(sys.argv[1], "a").write(json.dumps(f) + "\n")
        self.page(me, "Message sent" if f["do"] == "sent" else "Draft saved", "<h2>" + ("Message sent" if f["do"] == "sent" else "Draft saved") + "</h2>")
http.server.ThreadingHTTPServer(("127.0.0.1", 8080), H).serve_forever()
