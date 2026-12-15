"""Optional local OCR. Load once per extraction, never at import time."""

import contextlib
from functools import lru_cache
import os
from pathlib import Path
import sys


def model_dir(key):
    path = Path(os.environ.get(key, ""))
    if (
        not path.is_absolute()
        or not (path / "inference.yml").is_file()
        or not (path / "inference.onnx").is_file()
    ):
        raise ValueError(f"{key} must point to a complete local ONNX model directory")
    return str(path)


@lru_cache(maxsize=1)
def load():
    det, rec = model_dir("PIRGANO_OCR_DET"), model_dir("PIRGANO_OCR_REC")
    os.environ.update(
        PADDLE_PDX_DISABLE_MODEL_SOURCE_CHECK="True",
        HF_HUB_OFFLINE="1",
        OMP_NUM_THREADS="1",
        OPENBLAS_NUM_THREADS="1",
    )
    from paddleocr import PaddleOCR

    return PaddleOCR(
        text_detection_model_name="PP-OCRv6_small_det",
        text_recognition_model_name="PP-OCRv6_small_rec",
        text_detection_model_dir=det,
        text_recognition_model_dir=rec,
        use_doc_orientation_classify=False,
        use_doc_unwarping=False,
        use_textline_orientation=False,
        engine="onnxruntime",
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
