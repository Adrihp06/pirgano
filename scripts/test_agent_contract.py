"""Exercise the installed skill and MCP interface as a client. No external traffic."""
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import threading
import unittest

from bench_agents import Mcp, ToolError
from test_scrape_cli import BIN, Handler


class AgentContract(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.env = dict(os.environ, HOME=tmp.name, XDG_CONFIG_HOME=tmp.name,
                        XDG_CACHE_HOME=tmp.name, PIRGANO_KEYLESS="1")
        self.env.pop("PIRGANO_CONFIG", None)
        self.env.pop("PIRGANO_CACHE_DIR", None)

    def start(self, *args):
        client = Mcp([BIN, *args], self.env, 15)
        client.start()
        self.addCleanup(client.p.stdout.close)
        self.addCleanup(client.p.stdin.close)
        self.addCleanup(client.close)
        tools = client.rpc("tools/list", {})["tools"]
        return client, {t["name"]: t["inputSchema"] for t in tools}

    def test_lite(self):
        mcp, tools = self.start("mcp")
        self.assertEqual(set(tools), {"web_search", "web_fetch", "pirgano_config"})
        self.assertEqual(tools["web_search"]["required"], ["query"])
        self.assertIn("Experimental", tools["web_search"]["properties"]["allow_domains"]["description"])
        for field in ("allow_domains", "deny_domains", "exclude_providers"):
            self.assertIn(field, tools["web_search"]["properties"])
        self.assertEqual(tools["web_fetch"]["required"], ["url"])
        self.assertFalse(tools["web_search"]["additionalProperties"])
        for args in [{"query": ""}, {"queries": ["Roma"]}, {"query": "Roma", "lat": 41},
                     {"query": "Roma", "lang": "italiano"}, {"query": "Roma", "fetch_top": 5},
                     {"query": "Roma", "max_results": 99}, {"query": "Roma", "categry": "news"}]:
            with self.subTest(args=args), self.assertRaises(ToolError):
                mcp.call("web_search", args)
        with self.assertRaisesRegex(ToolError, "(?i)ssrf"):
            mcp.call("web_fetch", {"url": "http://127.0.0.1/"})
        self.assertIsInstance(json.loads(mcp.call("pirgano_config", {})), dict)

    def test_full(self):
        mcp, tools = self.start("mcp", "--full")
        self.assertEqual(set(tools), {"web_search", "web_fetch", "web_scrape", "web_map",
                                      "web_research", "web_images", "web_capabilities"})
        self.assertIn("Experimental", tools["web_search"]["properties"]["providers"]["description"])
        for tool, field in [("web_search", "queries"), ("web_research", "queries"),
                            ("web_fetch", "urls")]:
            self.assertIn(field, tools[tool]["required"])
            for values in [[], [" "]]:
                with self.assertRaises(ToolError):
                    mcp.call(tool, {field: values})
        result = json.loads(mcp.call("web_fetch", {"urls": ["http://127.0.0.1/"]}))
        self.assertEqual(result["pages"][0]["status"], "ssrf_blocked")

    def test_installed_recipe_and_partial_results(self):
        subprocess.run([BIN, "install", "skill", "--dir", self.root], env=self.env,
                       check=True, capture_output=True, timeout=15)
        guide = (self.root / "pirgano/SKILL.md").read_text()
        source = Path(__file__).resolve().parents[1] / "integrations/skills/pirgano/SKILL.md"
        self.assertEqual(guide, source.read_text())
        obj = json.loads(re.search(r"```json\n(.*?)\n```", guide, re.S)[1])
        recipe = self.root / "listing.toml"
        recipe.write_text(re.search(r"```toml\n(.*?)\n```", guide, re.S)[1])
        config = self.root / "test.toml"
        config.write_text("[fetch]\nallow_private_ips=true\nper_domain_rps=100\n")
        srv = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.addCleanup(srv.server_close)
        srv.urls = []
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        self.addCleanup(srv.shutdown)
        obj["url"] = f"http://127.0.0.1:{srv.server_port}/"
        mcp, _ = self.start("-c", config, "mcp", "--full")
        result = json.loads(mcp.call("web_scrape", obj))
        self.assertEqual(result["rows"][0]["amount"], "12345")
        self.assertFalse(result["warnings"])
        partial = json.loads(mcp.call("web_scrape", dict(obj, url=obj["url"] + "bad")))
        self.assertIn("robots", partial["rows"][0]["_error"])
        self.assertNotIn("/hidden", srv.urls)
        for initial in [True, False]:
            poll = subprocess.run([BIN, "-c", config, "watch", obj["url"], "--recipe",
                                   recipe, "--key", "doc", "--changes-only"], env=self.env,
                                  capture_output=True, text=True, timeout=15, check=True)
            data = json.loads(poll.stdout)
            self.assertEqual(data["initial"], initial)
            self.assertEqual(len(data["changes"]), int(initial))


if __name__ == "__main__":
    unittest.main()
