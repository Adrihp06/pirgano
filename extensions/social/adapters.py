"""Opt-in local runners. Missing model files never initiate a download."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile

from captions import parse_captions


def executable(name):
    paths = os.pathsep.join(p for p in os.get_exec_path() if os.path.isabs(p))
    tool = shutil.which(name, path=paths)
    if not tool:
        raise ValueError(f"{name} is unavailable. No dependencies were installed.")
    return tool


def ocr(image):
    from local_ocr import recognize

    try:
        return recognize(image)
    except Exception as exc:
        raise ValueError("OCR requires a working local detector, recognizer and runtime") from exc


def transcribe(wav):
    model = Path(os.environ.get("PIRGANO_WHISPER_MODEL", ""))
    if not model.is_absolute() or not model.is_file():
        raise ValueError("PIRGANO_WHISPER_MODEL must point to a local whisper.cpp model")
    with tempfile.TemporaryDirectory(prefix="pirgano-voice-") as work:
        base = Path(work) / "speech"
        subprocess.run(
            [
                executable("whisper-cli"),
                "-m",
                str(model),
                "-l",
                "auto",
                "-t",
                "2",
                "-osrt",
                "-of",
                str(base),
                "-f",
                str(Path(wav).resolve()),
            ],
            cwd=work,
            check=True,
            timeout=300,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        result = base.with_suffix(".srt")
        if result.stat().st_size > 6 * 1024**2:
            raise ValueError("transcript exceeds size limit")
        return parse_captions(result.read_text(encoding="utf-8-sig"))
