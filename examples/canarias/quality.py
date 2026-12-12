"""Measure coverage of five-word sequences from the official HTML in linked PDFs."""
import argparse
from collections import Counter
import io
import json
from pathlib import Path
import re
import subprocess
import tempfile
import unicodedata

from bs4 import BeautifulSoup
from pypdf import PdfReader

from bot import ORIGIN, ROBOTS, SESSION, get


def grams(text):
    words = re.findall(r"\w+", unicodedata.normalize("NFKC", text).casefold())
    return Counter(zip(*(words[i:] for i in range(5))))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin", default="pirgano")
    args = parser.parse_args()
    response = SESSION.get(ORIGIN + "/robots.txt", timeout=15, allow_redirects=False)
    if response.status_code != 200:
        raise RuntimeError("robots unavailable")
    ROBOTS.parse(response.text.splitlines())
    recipe = Path(__file__).with_name("boe.toml")
    with tempfile.TemporaryDirectory() as d:
        path = Path(d) / "quality.toml"
        path.write_text("text_chars=20000\n" + recipe.read_text())
        for day in ("19", "21", "30"):
            url = f"{ORIGIN}/boe/dias/2026/10/{day}/"
            raw = subprocess.check_output([args.bin, "scrape", url, "--recipe", path])
            row, = json.loads(raw)["rows"]
            if int(row["_pdf_chars"]) > len(row["_pdf_text"]):
                raise ValueError("Text truncated")
            html = BeautifulSoup(get(row["html"]), "html.parser")
            ref = grams(html.select_one("#textoxslt").get_text(" ", strip=True))
            if not ref:
                raise ValueError("Missing HTML body")
            doc = PdfReader(io.BytesIO(get(row["pdf"])))
            python = " ".join(page.extract_text() for page in doc.pages)
            print(json.dumps(dict(day=day, reference=ref.total(),
                                  pirgano=(ref & grams(row["_pdf_text"])).total(),
                                  pypdf=(ref & grams(python)).total())))


if __name__ == "__main__":
    main()
