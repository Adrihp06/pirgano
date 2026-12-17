"""Opt-in local runners. Missing model files never initiate a download."""

import os
from pathlib import Path
import re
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
    from local_ocr import ModelConfigError, recognize

    try:
        return recognize(image)
    except ModelConfigError:
        raise
    except Exception as exc:
        raise ValueError("OCR requires a working local detector, recognizer and runtime") from exc


SPEECH_ENGINES = ("tinyasr", "whisper.cpp")


def voice_engine(requested=None):
    if requested is not None:
        if requested not in SPEECH_ENGINES:
            raise ValueError("Unsupported speech engine")
        return requested
    if "PIRGANO_WHISPER_MODEL" in os.environ and "PIRGANO_TINYASR_DIR" not in os.environ:
        return "whisper.cpp"
    return "tinyasr"


def tinyasr_models(language):
    models = Path(os.environ.get("PIRGANO_TINYASR_DIR", ""))
    if not models.is_absolute() or not models.is_dir():
        raise ValueError(
            "Set PIRGANO_TINYASR_DIR to an absolute local model directory. "
            "See pirgano extract --list-models for options."
        )
    required = ["silero_vad.onnx"]
    if language == "auto":
        required.append("tinylid.bin")
    if any(not (models / name).is_file() for name in required) or not any(
        p.is_file() for p in models.glob("*.tzf")
    ):
        raise ValueError("Missing tinyasr recognition, VAD or language identification files")
    return models


def tinyasr(wav, language):
    models = tinyasr_models(language)
    with tempfile.TemporaryDirectory(prefix="pirgano-voice-") as work:
        result = Path(work) / "speech.srt"
        with result.open("wb") as stream:
            proc = subprocess.run(
                [executable("tinyasr-srt"), str(models), str(Path(wav).resolve()), language],
                cwd=work,
                timeout=300,
                stdin=subprocess.DEVNULL,
                stdout=stream,
                stderr=subprocess.DEVNULL,
            )
        if proc.returncode:
            raise ValueError(
                "tinyasr-srt failed. Check local language groups or specify --speech-language."
            )
        return read_transcript(result, allow_silence=True)


def read_transcript(result, *, allow_silence=False):
    size = result.stat().st_size
    if size > 6 * 1024**2:
        raise ValueError("transcript exceeds size limit")
    if allow_silence and size == 0:
        return []
    return parse_captions(result.read_text(encoding="utf-8-sig"))


def whisper_model():
    model = Path(os.environ.get("PIRGANO_WHISPER_MODEL", ""))
    if not model.is_absolute() or not model.is_file():
        raise ValueError("Set PIRGANO_WHISPER_MODEL to an absolute local model file")
    return model


def check_voice(language, engine):
    if language != "auto" and not re.fullmatch(r"[a-z]{2,3}", language):
        raise ValueError("use auto or a lowercase language code such as es or ja")
    if voice_engine(engine) == "tinyasr":
        tinyasr_models(language)
        executable("tinyasr-srt")
    else:
        whisper_model()
        executable("whisper-cli")


def transcribe(wav, language="auto", engine=None):
    if language != "auto" and not re.fullmatch(r"[a-z]{2,3}", language):
        raise ValueError("use auto or a lowercase language code such as es or ja")
    if voice_engine(engine) == "tinyasr":
        return tinyasr(wav, language)
    model = whisper_model()
    with tempfile.TemporaryDirectory(prefix="pirgano-voice-") as work:
        base = Path(work) / "speech"
        subprocess.run(
            [
                executable("whisper-cli"),
                "-m",
                str(model),
                "-l",
                language,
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
        return read_transcript(base.with_suffix(".srt"))


def source_error(stderr):
    # Never pass a signed track URL or arbitrary subprocess diagnostics to an agent.
    message = stderr.lower()
    reason = next(
        (
            name
            for keyword, name in [
                (b"unsupported public media", "unsupported media URL"),
                (b"expected mp4", "not an MP4"),
                (b"robots.txt unavailable: http 403", "robots.txt unavailable, HTTP 403"),
                (b"robots.txt unavailable: http 429", "robots.txt unavailable, HTTP 429"),
                (b"robots.txt unavailable", "robots.txt unavailable"),
                (b"robots", "robots policy"),
                (b"cooldown", "cooldown"),
                (b"http 403", "HTTP 403"),
                (b"http 429", "HTTP 429"),
                (b"http 404", "HTTP 404"),
                (b"http 410", "HTTP 410"),
                (b"no readable public post", "no readable public post"),
                (b"unsupported public", "unsupported post or track"),
                (b"unrecognized subcommand", "rebuild pirgano with --features social-extract"),
            ]
            if keyword in message
        ),
        "unavailable, blocked or unreadable",
    )
    return f"public source failed ({reason})"
