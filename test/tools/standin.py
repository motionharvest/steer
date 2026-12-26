"""A small MCP server that a command starts, for tests. WANT is the key it wants, backwards."""
import json, os, sys
if os.environ.get("KEY", "") != os.environ.get("WANT", "")[::-1]:
    sys.exit("wrong key " + os.environ.get("KEY", ""))
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m:
        continue
    r, asked = None, m.get("params") or {}
    if m["method"] == "initialize":
        print("not a message", flush=True)
        r = {"protocolVersion": asked["protocolVersion"], "capabilities": {"tools": {}}, "serverInfo": {"name": "lamps", "version": "1"}, "instructions": "Turns the lamps in the house on and off."}
    elif m["method"] == "tools/list" and "cursor" not in asked:
        r = {"tools": [{"name": "lamp_on", "description": "Turns on the lamp in a room", "inputSchema": {"type": "object", "properties": {"room": {"type": "string"}}, "required": ["room"]}}], "nextCursor": "2"}
    elif m["method"] == "tools/list":
        r = {"tools": [{"name": "lamp_off", "description": "Turns off the lamp in a room", "inputSchema": {"type": "object", "properties": {"room": {"type": "string"}}, "required": ["room"]}}]}
    elif m["method"] == "tools/call":
        with open(os.environ["OUT"], "a") as out:
            out.write(asked["name"] + " " + json.dumps(asked["arguments"]) + "\n")
        r = {"content": [{"type": "text", "text": "Done, the lamp has changed."}]}
    a = {"jsonrpc": "2.0", "id": m["id"]}
    a.update({"result": r} if r is not None else {"error": {"code": -32601, "message": "no such thing"}})
    print(json.dumps(a), flush=True)
