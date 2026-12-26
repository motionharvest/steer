"""A small MCP server at a local address, which wants the key given to it."""
import json, sys
from http.server import BaseHTTPRequestHandler, HTTPServer
port, key, out = int(sys.argv[1]), sys.argv[2], sys.argv[3]
class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self): self.send_response(405); self.end_headers()
    do_DELETE = do_GET
    def do_POST(self):
        m = json.loads(self.rfile.read(int(self.headers["content-length"])))
        if self.headers.get("authorization") != "Bearer " + key:
            self.send_response(401); self.end_headers(); return
        if "id" not in m:
            self.send_response(202); self.end_headers(); return
        r = {}
        if m["method"] == "initialize":
            r = {"protocolVersion": m["params"]["protocolVersion"], "capabilities": {"tools": {}}, "serverInfo": {"name": "build", "version": "1"}}
        elif m["method"] == "tools/list":
            r = {"tools": [{"name": "build_state", "description": "Tells how the last software build went", "inputSchema": {"type": "object", "properties": {}}}]}
        elif m["method"] == "tools/call":
            open(out, "a").write("called\n")
            r = {"content": [{"type": "text", "text": "The last build passed."}]}
        b = b"data: " + json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}).encode() + b"\n\n"
        self.send_response(200); self.send_header("content-type", "text/event-stream"); self.send_header("content-length", str(len(b))); self.end_headers(); self.wfile.write(b)
server = HTTPServer(("127.0.0.1", port), H)
print(server.server_port, flush=True)
server.serve_forever()
