"""One MCP server reads every page twice: mcp_all.py PAGES PROGRAM... Prints answers digest and peak memory."""
import glob, hashlib, json, subprocess, sys, time
files = sorted(glob.glob(sys.argv[1] + "/*.html"))
for prog in sys.argv[2:]:
    p = subprocess.Popen([prog, "--mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    def ask(m):
        p.stdin.write(json.dumps(m).encode() + b"\n"); p.stdin.flush()
        return json.loads(p.stdout.readline())
    ask({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}})
    h, t = hashlib.md5(), time.time()
    grab = lambda k: next(int(l.split()[1]) // 1024 for l in open(f"/proc/{p.pid}/status") if l.startswith(k))
    idle, peak = grab("VmRSS"), []
    for turn in range(3):
        for f in files:
            r = ask({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "web_fetch", "arguments": {"url": f, "selector": "body"}}})
            assert not r["result"]["isError"]
            h.update(json.dumps(json.loads(r["result"]["content"][0]["text"]), sort_keys=True).encode() if turn == 0 else b"")
        peak.append(f"{grab('VmRSS')}/{grab('VmHWM')}")
    print(prog.split("/")[-1], h.hexdigest()[:10], f"idle {idle} MB; now/peak after each round {peak}; {time.time() - t:.1f} s")
    p.stdin.close(); p.wait()
