"""Isolated, concurrent profiles. Standard library only, no external traffic."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import unittest
import urllib.error
import urllib.request

from bench_agents import Mcp, ToolError
from bench_places_speed import free_port

BIN = os.environ.get("PIRGANO_BIN", "target/release/pirgano")


class Profiles(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        poison = self.root / "not-a-config.toml"
        poison.write_text("[invalid")
        self.env = dict(os.environ, HOME=tmp.name, XDG_CACHE_HOME=tmp.name,
                        XDG_CONFIG_HOME=tmp.name, PIRGANO_CONFIG=str(poison),
                        PIRGANO_CACHE_DIR=str(self.root / "global"),
                        PIRGANO_ENABLE_WEB_ENGINES="0")

    def start(self, name, *args):
        mcp = Mcp([BIN, "--profile", name, *args, "mcp"], self.env, 20)
        mcp.start()
        self.addCleanup(mcp.p.stdout.close)
        self.addCleanup(mcp.p.stdin.close)
        self.addCleanup(mcp.close)
        return mcp

    def tools(self, mcp):
        return {t["name"] for t in mcp.rpc("tools/list", {})["tools"]}

    def cli(self, name, *args):
        return subprocess.run([BIN, "--profile", name, *args], env=self.env,
                              capture_output=True, text=True, timeout=15)

    def test_tenders_profile(self):
        path = Path(__file__).resolve().parents[1] / "examples/profiles/tenders.toml"
        self.assertEqual(self.tools(self.start("tenders", "-c", path)), {"web_scrape"})
        invalid = self.root / "invalid.toml"
        invalid.write_text('[fetch]\nper_domain_burst = 0\n')
        self.assertNotEqual(self.cli("pdf", "-c", invalid, "config").returncode, 0)

    def test_document_executable(self):
        binary = Path(os.environ.get("PIRGANO_DOC_BIN", str(Path(BIN).with_name("pirgano-doc"))))
        if not binary.exists():
            self.skipTest("build pirgano-doc with MCP to check its stdio interface")
        client = Mcp([str(binary), "mcp"], self.env, 20)
        client.start()
        self.addCleanup(client.p.stdout.close)
        self.addCleanup(client.p.stdin.close)
        self.addCleanup(client.close)
        self.assertEqual(self.tools(client), {"web_scrape", "web_auto"})
        with self.assertRaises(ToolError):
            client.call("web_auto", {"url":"http://127.0.0.1/"})

    def test_two_servers(self):
        pdf = self.start("pdf")
        web = self.start("web")
        self.assertEqual(self.tools(pdf), {"web_scrape", "web_fetch"})
        self.assertEqual(self.tools(web), {"web_search"})
        for client, name, args in [(pdf, "web_search", {"query": "test"}),
                                   (web, "web_fetch", {"url": "https://example.org"}),
                                   (web, "web_search", {"query": "test", "fetch_top": 2})]:
            with self.assertRaises(ToolError):
                client.call(name, args)
        paths = []
        for name in ("web", "pdf"):
            cfg = json.loads(self.cli(name, "config").stdout)
            self.assertIn("pirgano-" + name, cfg["mcpServers"])
            folder = Path(cfg["cache_dir"])
            self.assertTrue((folder / "pirgano_cache.db").exists())
            paths.append(folder)
        self.assertNotEqual(*paths)
        self.assertFalse((self.root / "global").exists())

    def test_experimental_discovery_is_labelled_in_cli_and_mcp(self):
        help_text = self.cli("web", "search", "--help").stdout
        tools = self.start("web").rpc("tools/list", {})["tools"]
        search = next(t for t in tools if t["name"] == "web_search")
        domain_help = search["inputSchema"]["properties"]["allow_domains"]["description"]
        for text in (help_text, domain_help):
            for word in ("experimental", "people", "pages", "discussions"):
                self.assertIn(word, text.lower())

    def test_single_domain_search_rejects_invalid_scope(self):
        web = self.start("web")
        for mode, domains in [("people", []), ("discussions", []), ("pages", ["a.example", "b.example"]),
                              ("people", ["example.org OR site:elsewhere.example"])]:
            response = json.loads(web.call("web_search", {
                "query": "gardening", "providers": [mode], "allow_domains": domains,
            }))
            self.assertEqual(response["results"], [])
            self.assertIn("allow_domains", " ".join(response["warnings"]))

    def test_domain_and_engine_exclusions_apply_before_network(self):
        web = self.start("web")
        for extra, message in [({"deny_domains": ["example.org"]}, "allow_domains"),
                               ({"exclude_providers": ["web_engines"]}, "excluded providers")]:
            response = json.loads(web.call("web_search", {
                "query": "gardening", "providers": ["people"],
                "allow_domains": ["blog.example.org"], **extra,
            }))
            self.assertEqual(response["results"], [])
            self.assertIn(message, " ".join(response["warnings"]))

    def test_custom(self):
        conf = self.root / "custom.toml"
        conf.write_text('[profile]\nmodules = ["map", "scrape"]\n')
        custom = self.start("catalog", "-c", conf)
        self.assertEqual(self.tools(custom), {"web_map", "web_scrape"})
        self.assertEqual(self.tools(self.start("fetch")), {"web_fetch"})
        self.assertEqual(self.tools(self.start("scrape")), {"web_scrape"})
        self.assertEqual(self.tools(self.start("auto")), {"web_auto"})
        self.assertEqual(self.tools(self.start("watch")), {"web_watch"})
        conf.write_text('[profile]\nmodules = ["search_typo"]\n')
        self.assertNotEqual(self.cli("catalog", "-c", conf, "config").returncode, 0)
        self.assertNotEqual(self.cli("../escape", "config").returncode, 0)

    def test_cli_denials(self):
        for name, args in [("web", ["fetch", "https://example.org"]),
                           ("pdf", ["search", "test"]),
                           ("web", ["search", "test", "--fetch-top", "1"]),
                           ("web", ["config", "enable", "bluesky"]),
                           ("pdf", ["watch", "https://example.org", "--recipe", "unused.toml"]),
                           ("scrape", ["scrape", "https://example.org", "--auto"]),
                           ("web", ["mcp", "--full"])]:
            self.assertIn("not enabled", self.cli(name, *args).stderr)

    def test_http_routes(self):
        for name, disabled, enabled in [("pdf", "search", "scrape"), ("web", "scrape", "search")]:
            addr = f"127.0.0.1:{free_port()}"
            p = subprocess.Popen([BIN, "--profile", name, "serve", "--bind", addr],
                                 env=self.env, stdout=subprocess.DEVNULL)
            try:
                for _ in range(100):
                    try:
                        urllib.request.urlopen(f"http://{addr}/health", timeout=1).close()
                        break
                    except OSError:
                        time.sleep(.05)
                for route, status in [(disabled, 404), (enabled, 422), ("research", 404)]:
                    req = urllib.request.Request(f"http://{addr}/v1/{route}", b"{}",
                                                 {"Content-Type": "application/json"})
                    with self.assertRaises(urllib.error.HTTPError) as err:
                        urllib.request.urlopen(req, timeout=3).close()
                    self.assertEqual(err.exception.code, status)
            finally:
                p.terminate()
                p.wait()


if __name__ == "__main__":
    unittest.main()
