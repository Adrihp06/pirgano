#!/usr/bin/env python3
"""Talk to `pirgano mcp` over stdio like an agent: list tools (with their context cost) and call them.
usage: mcp_smoke.py [--full] [--bin PATH] [tool JSON_ARGS]...   e.g. mcp_smoke.py web_search '{"query":"heat pump"}'"""
import json, subprocess, sys
args = sys.argv[1:]
full = "--full" in args; args = [a for a in args if a != "--full"]
bin_ = "pirgano"
if "--bin" in args:
    i = args.index("--bin"); bin_ = args[i + 1]; del args[i:i + 2]
p = subprocess.Popen([bin_, "mcp"] + (["--full"] if full else []), stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
n = 0
def rpc(method, params=None, notify=False):
    global n
    msg = {"jsonrpc": "2.0", "method": method, "params": params or {}}
    if not notify:
        n += 1; msg["id"] = n
    p.stdin.write(json.dumps(msg) + "\n"); p.stdin.flush()
    if notify: return None
    while True:
        d = json.loads(p.stdout.readline())
        if d.get("id") == n: return d
init = rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "smoke", "version": "0"}})
rpc("notifications/initialized", notify=True)
instr = init["result"].get("instructions") or ""
tools = rpc("tools/list")["result"]["tools"]
total = len(json.dumps(tools)) + len(instr)
print(f"instructions {len(instr)} bytes; {len(tools)} tools, {total} bytes in context (~{total // 4} tokens)")
for t in tools:
    print(f"  {t['name']:18} {len(json.dumps(t)):6} bytes")
for name, raw in zip(args[::2], args[1::2]):
    r = rpc("tools/call", {"name": name, "arguments": json.loads(raw)})
    body = r.get("result", r)
    text = json.dumps(body.get("structuredContent", body), ensure_ascii=False)
    print(f"\n{name} -> {len(text)} bytes\n{text[:900]}")
p.terminate()
