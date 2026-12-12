"""Historical BOE example. No model or credentials. Python 3.11+."""
import argparse
import io
import json
from pathlib import Path
import re
import sys
import tomllib
from urllib.parse import urljoin, urlsplit
from urllib.robotparser import RobotFileParser

import requests
from bs4 import BeautifulSoup
from pypdf import PdfReader

RECIPE = tomllib.loads(Path(__file__).with_name("boe.toml").read_text())
ORIGIN = "https://www.boe.es"
AGENT = "pirgano"
SESSION = requests.Session()
SESSION.headers["User-Agent"] = AGENT
ROBOTS = RobotFileParser()


def get(url):
    if urlsplit(url)[:2] != ("https", "www.boe.es") or not ROBOTS.can_fetch(AGENT, url):
        raise ValueError(f"Outside BOE or forbidden by robots: {url}")
    response = SESSION.get(url, timeout=15, allow_redirects=False)
    if response.status_code != 200:
        raise ValueError(f"HTTP {response.status_code}")
    return response.content


def listing(url):
    doc = BeautifulSoup(get(url), "html.parser")
    rows = []
    for item in doc.select(RECIPE["item"]):
        row = {"_source": url}
        for key, rule in RECIPE["fields"].items():
            css, _, attr = rule.partition("@")
            node = item.select_one(css)
            if node:
                row[key] = urljoin(url, node[attr]) if attr else node.get_text(" ", strip=True)
        if re.search(RECIPE["filter"], row.get("titulo", "")):
            rows.append(row)
    return rows


def documents(rows):
    for row in rows:
        pdf = PdfReader(io.BytesIO(get(row["pdf"])))
        text = " ".join(" ".join(page.extract_text() for page in pdf.pages).split())
        if not text:
            raise ValueError("No readable PDF text")
        row["_pdf_chars"] = str(len(text))
        for key, pattern in RECIPE["captures"].items():
            match = re.search(pattern, text)
            if match:
                row[key] = match[1]
    return {"rows": rows}


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("url")
    parser.add_argument("--plain", action="store_true")
    args = parser.parse_args()
    response = SESSION.get(ORIGIN + "/robots.txt", timeout=15, allow_redirects=False)
    if response.status_code != 200:
        sys.exit("robots unavailable")
    ROBOTS.parse(response.text.splitlines())
    if args.plain:
        result = documents(listing(args.url))
    else:
        from langchain_core.runnables import RunnableLambda
        chain = RunnableLambda(listing) | RunnableLambda(documents)
        result = chain.invoke(args.url)
    print(json.dumps(result, ensure_ascii=False))
