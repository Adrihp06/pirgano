"""Optional local OCR. Load once per extraction, never at import time."""

import contextlib
from functools import lru_cache
from importlib import metadata
import os
from pathlib import Path
import re
import sys

VARIANTS = ("tiny", "small", "medium")
RUNTIME = ("paddleocr==3.8.0", "paddlex==3.8.0", "onnxruntime==1.32.0")


class ModelConfigError(ValueError):
    """Local setup error safe to display without exposing filesystem paths."""


def model_dir(role):
    key = f"PIRGANO_OCR_{role.upper()}"
    path = Path(os.environ.get(key, ""))
    if (
        not path.is_absolute()
        or not (path / "inference.yml").is_file()
        or not (path / "inference.onnx").is_file()
    ):
        raise ModelConfigError(f"{key} must point to a complete local ONNX model directory")
    # Official Paddle exports start with Global.model_name. Read just the
    # header, without importing a YAML parser or loading the character table.
    with (path / "inference.yml").open("rb") as stream:
        header = stream.read(1024).decode("utf-8-sig", errors="ignore")
    match = re.match(
        r"\s*Global:\s*\n[ \t]+model_name:[ \t]*PP-OCRv6_([a-z]+)_(det|rec)\s*(?:\n|$)", header
    )
    if not match or match[1] not in VARIANTS or match[2] != role:
        raise ModelConfigError(f"{key} must contain an official PP-OCRv6 {role} model")
    return str(path), match[1]


def load():
    det, variant = model_dir("det")
    rec, rec_variant = model_dir("rec")
    if variant != rec_variant:
        raise ModelConfigError("Select the same PP-OCRv6 variant for detection and recognition")
    return _load(det, rec, variant)


def runtime():
    hint = (
        "Check the active python3 -I environment. Reference CPU setup for Python 3.11+: "
        + " ".join(RUNTIME)
    )
    try:
        for package in ("paddleocr", "paddlex"):
            version = metadata.version(package)
            match = re.match(r"(\d+)\.(\d+)", version)
            if not match or tuple(map(int, match.groups())) < (3, 7):
                raise ModelConfigError(f"{package} {version} lacks the required OCR API. {hint}")
        import onnxruntime  # noqa: F401
        from paddleocr import PaddleOCR
    except (metadata.PackageNotFoundError, ImportError, OSError) as exc:
        raise ModelConfigError(f"OCR libraries unavailable. {hint}") from exc
    return PaddleOCR


@lru_cache(maxsize=1)
def _load(det, rec, variant):
    os.environ.update(
        PADDLE_PDX_DISABLE_MODEL_SOURCE_CHECK="True",
        HF_HUB_OFFLINE="1",
        OMP_NUM_THREADS="1",
        OPENBLAS_NUM_THREADS="1",
        OPENCV_FOR_THREADS_NUM="1",
    )
    PaddleOCR = runtime()

    return PaddleOCR(
        text_detection_model_name=f"PP-OCRv6_{variant}_det",
        text_recognition_model_name=f"PP-OCRv6_{variant}_rec",
        text_detection_model_dir=det,
        text_recognition_model_dir=rec,
        use_doc_orientation_classify=False,
        use_doc_unwarping=False,
        use_textline_orientation=False,
        engine="onnxruntime",
        engine_config={
            "intra_op_num_threads": 1,
            "inter_op_num_threads": 1,
            "execution_mode": "sequential",
            "enable_cpu_mem_arena": False,
        },
        device="cpu",
    )


def recognize(image):
    file = Path(image)
    if not file.is_file() or file.stat().st_size > 64 * 1024**2:
        raise ValueError("supply a local image up to 64 MiB")
    rows = []
    with contextlib.redirect_stdout(sys.stderr):
        engine = load()
        for result in engine.predict(str(file.resolve())):
            for text, score, box in zip(
                result["rec_texts"], result["rec_scores"], result["rec_polys"], strict=True
            ):
                if text.strip():
                    rows.append(
                        dict(
                            text=text,
                            confidence=float(score),
                            box=[[int(x), int(y)] for x, y in box],
                        )
                    )
    return rows
