"""Opt-in integration tests. Use only already configured local model directories."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent / "reference"
CONFIGURED = all(os.getenv(key) for key in ("PIRGANO_OCR_DET", "PIRGANO_OCR_REC"))

# Use a fresh interpreter to catch probes during import and model construction.
# The hook checks Python networking. Use a network namespace for native code too.
RUNNER = """
import json, sys
attempts = []
def audit(event, args):
    if event in ("socket.connect", "socket.getaddrinfo", "socket.sendto"):
        attempts.append(event)
        raise RuntimeError("unexpected network operation")
sys.addaudithook(audit)
sys.path.insert(0, sys.argv[1])
from local_ocr import recognize
rows = [recognize(path) for path in sys.argv[2:]]
if attempts:
    raise RuntimeError(str(attempts))
print(json.dumps(rows, allow_nan=False))
"""


@unittest.skipUnless(CONFIGURED, "requires local PP-OCRv6 directories")
class LocalOCR(unittest.TestCase):
    def read(self, *images):
        result = subprocess.run(
            [sys.executable, "-I", "-B", "-c", RUNNER, ROOT, *images],
            capture_output=True,
            text=True,
            timeout=90,
        )
        self.assertEqual(result.returncode, 0, result.stderr[-1500:])
        return json.loads(result.stdout)

    def test_offline_blank(self):
        with tempfile.TemporaryDirectory() as work:
            image = Path(work) / "blank.pgm"
            image.write_bytes(b"P5\n320 160\n255\n" + bytes(320 * 160))
            self.assertEqual(self.read(image), [[]])

    @unittest.skipUnless(os.getenv("PIRGANO_TEST_JA_FONT"), "supply a Japanese font")
    def test_japanese_and_rotation(self):
        from PIL import Image, ImageDraw, ImageFont

        recognizer = Path(os.environ["PIRGANO_OCR_REC"]) / "inference.yml"
        if "PP-OCRv6_tiny_rec" in recognizer.read_text(encoding="utf-8")[:512]:
            self.skipTest("Tiny lacks Japanese")
        with tempfile.TemporaryDirectory() as work:
            horizontal = Path(work) / "horizontal.png"
            rotated = Path(work) / "rotated.png"
            image = Image.new("RGB", (480, 128), "white")
            font = ImageFont.truetype(os.environ["PIRGANO_TEST_JA_FONT"], 64)
            ImageDraw.Draw(image).text((40, 16), "東京駅入口", font=font, fill="black")
            image.save(horizontal)
            image.transpose(Image.Transpose.ROTATE_90).save(rotated)
            upright, sideways = self.read(horizontal, rotated)
            self.assertIn("東京駅", "".join(row["text"] for row in upright))
            # Orientation correction is disabled. Recognition can be empty.
            self.assertIsInstance(sideways, list)
