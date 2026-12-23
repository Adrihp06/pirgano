"""Offline strict renderer integration fixture; see the browser README for launcher."""

import collections
import http.server
import json
import os
import pathlib
import socket
import subprocess
import tempfile
import threading
import time

# Isolated test aliases, never used outside a network namespace with only loopback.
SITE = '93.184.215.14'
OTHER = '93.184.215.15'
assert [l['ifname'] for l in json.loads(subprocess.check_output(['ip','-j','link']))] == ['lo']
assert not subprocess.check_output(['ip','route','show','default']).strip()
assert not subprocess.check_output(['ip','-6','route','show','default']).strip()
chromium = os.environ["PIRGANO_BROWSER_CHROMIUM"]
renderer_bin = os.environ["PIRGANO_BROWSER_BIN"]
pirgano_bin = os.environ["PIRGANO_BIN"]
launch = ['setpriv','--ambient-caps=-all','--inh-caps=-all','--']
seen = collections.Counter()
lock = threading.Lock()

class Fixture(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        with lock:
            seen[(self.server.server_address[0], self.path)] += 1
        routes = {
            '/robots.txt': ('text/plain', 'User-agent: *\nDisallow: /robots-denied.js\n'),
            '/': ('text/html', '<html><body><div id="app"></div><script src="/allowed.js"></script><script src="/robots-denied.js"></script></body></html>'),
            '/allowed.js': ('text/javascript', "document.getElementById('app').innerHTML='<main><h1>Local Fixture Museum</h1><p>The local mining museum opened in 1970. It displays maps, lamps and tools from the historic galleries. Tours start in the entrance and explain how workers used the machinery.</p></main>'; fetch('http://"+OTHER+"/foreign').catch(()=>{});"),
        }
        if self.path not in routes:
            self.send_error(404)
            return
        content_type, text = routes[self.path]
        payload = text.encode()
        self.send_response(200)
        self.send_header('Content-Type', content_type)
        self.send_header('Content-Length', str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

servers = [http.server.ThreadingHTTPServer((addr,80),Fixture) for addr in [SITE,OTHER]]
for server in servers:
    threading.Thread(target=server.serve_forever, daemon=True).start()
with socket.socket() as sock:
    sock.bind(('127.0.0.1',0))
    port = sock.getsockname()[1]
with tempfile.TemporaryDirectory(prefix='pirgano-public-fixture-') as tmp:
    token = 'isolated-public-fixture_token_001'
    env = dict(os.environ, PIRGANO_BROWSER_TOKEN=token, PIRGANO_BROWSER_ALLOW_ORIGINS='http://'+SITE,
               PIRGANO_BROWSER_PORT=str(port), PIRGANO_BROWSER_CHROMIUM=chromium,
               PIRGANO_DOCUMENT_RENDERER_URL=f'http://127.0.0.1:{port}/document-render/{token}',
               PIRGANO_CACHE_DIR=tmp, PIRGANO_KEYLESS='1')
    config = pathlib.Path(tmp)/'config.toml'
    config.write_text('[general]\nkeyless = true\n')
    renderer = subprocess.Popen(launch+[renderer_bin],env=env)
    try:
        for _ in range(50):
            if renderer.poll() is not None:
                raise RuntimeError(f'renderer exited {renderer.returncode}')
            try:
                with socket.create_connection(('127.0.0.1',port),0.1): pass
                break
            except OSError:
                time.sleep(0.1)
        request = {'urls':['http://'+SITE+'/'],'allow_js':True,'max_documents':1,'time_budget_ms':15000,'facets':{'history':['opened']}}
        proc = subprocess.run(launch+[pirgano_bin,'-c',str(config),'documents'],env=env,
                              input=json.dumps(request),text=True,capture_output=True,timeout=18,check=True)
        result = json.loads(proc.stdout)
        page = result['documents'][0]['page']
        print(json.dumps({k:page[k] for k in ('http','render','reason','evidence','timings')},indent=2))
        with lock:
            print('Observed fixture requests:', sorted(seen.items()))
            assert seen[(SITE,'/allowed.js')] == 1, seen
            assert seen[(SITE,'/robots-denied.js')] == 0, seen
            assert not any(addr == OTHER for addr,_ in seen), seen
        assert page['render'] == 'chromium', page
        assert page['reason'] is None
        assert any('opened in 1970' in e['excerpt'] for e in page['evidence'])
    finally:
        renderer.terminate()
        renderer.wait(timeout=5)
