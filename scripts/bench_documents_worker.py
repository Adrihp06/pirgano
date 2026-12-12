"""One-shot or persistent worker for the Python, LangChain and Playwright baselines.

Standard library only at the protocol layer. The selected mode imports its own
optional packages. It is driven by scripts/bench_documents.py.
"""
from __future__ import annotations

import argparse
import importlib.metadata
import io
import json
import platform
import re
import sys
import tomllib
from pathlib import Path
from urllib.parse import urljoin, urlsplit
from urllib.robotparser import RobotFileParser

HERE = Path(__file__).resolve().parent
PROJECT_ROOT = HERE.parent
EXAMPLES = PROJECT_ROOT / "examples" / "canarias"
PDF_SUFFIXES = (".pdf",)


def package_versions(mode: str) -> dict:
    names = ["requests", "beautifulsoup4", "pypdf"]
    if mode == "langchain":
        names.append("langchain-core")
    if mode == "playwright":
        names.append("playwright")
    versions = {"python": platform.python_version()}
    for name in names:
        try:
            versions[name] = importlib.metadata.version(name)
        except importlib.metadata.PackageNotFoundError:
            versions[name] = None
    return versions


def is_pdf(url: str) -> bool:
    return urlsplit(url).path.lower().endswith(PDF_SUFFIXES)


class PythonBaseline:
    def __init__(self, mode: str, recipe_path: Path):
        sys.path.insert(0, str(EXAMPLES))
        import bot
        from pypdf import PdfReader

        self.bot = bot
        self.PdfReader = PdfReader
        self.mode = mode
        self.cache = {}
        self.origin = None
        self.robots_ready = False
        bot.RECIPE = tomllib.loads(Path(recipe_path).read_text())
        bot.get = self.get
        if mode == "langchain":
            from langchain_core.runnables import RunnableLambda

            self.listing_chain = RunnableLambda(bot.listing) | RunnableLambda(bot.documents)
            self.pdf_chain = RunnableLambda(lambda url: [{"pdf": url}]) | RunnableLambda(bot.documents)
            self.run = self._run_chain
        else:
            self.run = self._run_plain

    def get(self, url: str) -> bytes:
        parts = urlsplit(url)
        origin = f"{parts.scheme}://{parts.netloc}"
        if origin != self.origin:
            self.origin = origin
            self.bot.ROBOTS = RobotFileParser()
            self.robots_ready = False
        if not self.robots_ready:
            response = self.bot.SESSION.get(origin + "/robots.txt", timeout=15,
                                            allow_redirects=False)
            if response.status_code != 200:
                raise ValueError(f"robots unavailable: HTTP {response.status_code}")
            self.bot.ROBOTS.parse(response.text.splitlines())
            self.robots_ready = True
        if not self.bot.ROBOTS.can_fetch("pirgano", url):
            raise ValueError(f"forbidden by robots: {url}")
        response = self.bot.SESSION.get(url, timeout=15, allow_redirects=False)
        if response.status_code != 200:
            raise ValueError(f"HTTP {response.status_code}")
        self.cache[url] = response.content
        return response.content

    def _run_plain(self, url: str) -> dict:
        if is_pdf(url):
            return self.bot.documents([{"pdf": url}])
        return self.bot.documents(self.bot.listing(url))

    def _run_chain(self, url: str) -> dict:
        return (self.pdf_chain if is_pdf(url) else self.listing_chain).invoke(url)

    def add_text(self, result: dict) -> None:
        for row in result.get("rows", []):
            data = self.cache.get(row.get("pdf"))
            if data is None:
                continue
            document = self.PdfReader(io.BytesIO(data))
            text = " ".join(" ".join(page.extract_text() or "" for page in document.pages).split())
            row["_pdf_text"] = text[:20000]


class PlaywrightBaseline:
    def __init__(self, recipe_path: Path, chrome: str):
        from playwright.sync_api import sync_playwright
        from pypdf import PdfReader

        self.PdfReader = PdfReader
        self.recipe = tomllib.loads(Path(recipe_path).read_text())
        self.fields = self.recipe.get("fields") or {}
        self.cache = {}
        self.origin = None
        self.robots = RobotFileParser()
        self.robots_ready = False
        self.pw = sync_playwright().start()
        self.browser = self.pw.chromium.launch(executable_path=chrome, headless=True)
        self.context = self.browser.new_context(user_agent="pirgano", java_script_enabled=False)
        self.page = self.context.new_page()
        self.page.route("**/*", lambda route: route.abort())

    def get(self, url: str) -> bytes:
        parts = urlsplit(url)
        origin = f"{parts.scheme}://{parts.netloc}"
        if origin != self.origin:
            self.origin = origin
            self.robots = RobotFileParser()
            self.robots_ready = False
        if not self.robots_ready:
            response = self.context.request.get(origin + "/robots.txt", timeout=15000,
                                                max_redirects=0)
            if response.status != 200:
                response.dispose()
                raise ValueError(f"robots unavailable: HTTP {response.status}")
            self.robots.parse(response.body().decode("utf-8").splitlines())
            response.dispose()
            self.robots_ready = True
        if not self.robots.can_fetch("pirgano", url):
            raise ValueError(f"forbidden by robots: {url}")
        response = self.context.request.get(url, timeout=15000, max_redirects=0)
        if response.status != 200:
            status = response.status
            response.dispose()
            raise ValueError(f"HTTP {status}")
        data = response.body()
        response.dispose()
        self.cache[url] = data
        return data

    def extract_pdf(self, data: bytes) -> str:
        document = self.PdfReader(io.BytesIO(data))
        return " ".join(" ".join(page.extract_text() or "" for page in document.pages).split())

    def capture(self, row: dict, text: str) -> None:
        row["_pdf_chars"] = str(len(text))
        row["_pdf_text_cache"] = text
        for key, pattern in (self.recipe.get("captures") or {}).items():
            match = re.search(pattern, text)
            if match:
                row[key] = match.group(1) if match.groups() else match.group(0)

    def listing(self, url: str) -> dict:
        page = self.get(url).decode("utf-8")
        self.page.set_content(page, wait_until="domcontentloaded")
        items = self.page.locator(self.recipe["item"]).evaluate_all(
            """(items, fields) => items.map(li => Object.fromEntries(
                Object.entries(fields).map(([key, rule]) => {
                    const [css, attr] = rule.split('@');
                    const node = li.querySelector(css);
                    let value = null;
                    if (node) value = attr ? node.getAttribute(attr) : node.textContent;
                    return [key, value];
                })
            ))""", self.fields)
        rows = []
        for item in items:
            row = {"_source": url}
            for key, value in item.items():
                if value is None:
                    continue
                row[key] = urljoin(url, value) if "@" in self.fields[key] else " ".join(value.split())
            if not re.search(self.recipe["filter"], row.get("titulo", "")):
                continue
            text = self.extract_pdf(self.get(row["pdf"]))
            self.capture(row, text)
            rows.append(row)
        return {"rows": rows}

    def pdf(self, url: str) -> dict:
        text = self.extract_pdf(self.get(url))
        row = {"_source": url, "pdf": url}
        self.capture(row, text)
        return {"rows": [row]}

    def run(self, url: str) -> dict:
        return self.pdf(url) if is_pdf(url) else self.listing(url)

    def add_text(self, result: dict) -> None:
        for row in result.get("rows", []):
            row["_pdf_text"] = row.pop("_pdf_text_cache", "")[:20000]

    def close(self) -> None:
        self.browser.close()
        self.pw.stop()


def execute(baseline, url: str, text: bool) -> dict:
    try:
        result = baseline.run(url)
        if text:
            baseline.add_text(result)
        else:
            for row in result.get("rows", []):
                row.pop("_pdf_text_cache", None)
        return {"ok": True, "result": result}
    except Exception as error:
        return {"ok": False, "error": f"{type(error).__name__}: {error}"}


def emit(payload: dict) -> None:
    print(json.dumps(payload, ensure_ascii=False, separators=(",", ":")), flush=True)


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--mode", required=True, choices=("python", "langchain", "playwright"))
    parser.add_argument("--recipe", type=Path, required=True)
    parser.add_argument("--chrome")
    parser.add_argument("--url", help="one-shot mode; omit for a persistent worker")
    parser.add_argument("--text", action="store_true", help="include extracted PDF text")
    parser.add_argument("--versions", action="store_true")
    args = parser.parse_args(argv)
    if args.versions:
        emit(package_versions(args.mode))
        return 0
    if args.mode == "playwright" and not args.chrome:
        parser.error("--chrome is required for playwright")
    if args.mode == "playwright":
        baseline = PlaywrightBaseline(args.recipe, args.chrome)
    else:
        baseline = PythonBaseline(args.mode, args.recipe)
    try:
        if args.url:
            emit(execute(baseline, args.url, args.text))
            return 0
        emit({"ready": True, "mode": args.mode, "versions": package_versions(args.mode)})
        for line in sys.stdin:
            line = line.strip()
            if not line:
                continue
            request = json.loads(line)
            emit(execute(baseline, request["url"], bool(request.get("text"))))
        return 0
    finally:
        if isinstance(baseline, PlaywrightBaseline):
            baseline.close()


if __name__ == "__main__":
    raise SystemExit(main())
