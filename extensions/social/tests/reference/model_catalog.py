"""Static discovery only. No imports of optional runtimes, probes or downloads."""

from local_ocr import RUNTIME

# File names from the pinned tinyasr revision. A recognition group can cover
# more languages than the separate language detector knows.
GROUPS = """
am ar be bg-sr-hr-bs-sl-mk bn el en-es-it-pt en-fa en-km en-ru-uk fa fr-de
gu-bn-pa-si-or-as he hi-mr-ur hu-fi-et id-ms ja ka-hy kk-ky ko ku lt-lv mn my
nl-sv-no-da-is-af pl-cs-sk ro-sq ta-te-kn-ml tg th-lo tk tr-az tt-ba uz vi yue zh
""".split()
# Pinned Hugging Face revision, inference.onnx SHA-256 and file size in bytes.
OCR_FILES = {
    "tiny": {
        "det": [
            "2ba1506c0380b8f0b03dd142459aac66d4421f6c",
            "193bab7a04fca699a6c82e6abb5b81bdb28177f0abd4062552b04908dafb19f8",
            1780590,
        ],
        "rec": [
            "2612ab37152ae0a677521bae4e1e3d4fb4cf7c30",
            "9ef676d6ed3c88256a2d92c640c44f25b0c40947e111b14b8be8f594091563e6",
            4462639,
        ],
    },
    "small": {
        "det": [
            "28fe5895c24fd108c19eb3e8479f4ab385fbfc62",
            "d73e0058b7a8086bbd57f3d10b8bcd4ff95363f67e06e2762b5e814fe9c9410e",
            9880512,
        ],
        "rec": [
            "b8f84f0b80c529de40b4fbb3544b84fa7233a513",
            "5435fd747c9e0efe15a96d0b378d5bd157e9492ed8fd80edf08f30d02fa24634",
            21159378,
        ],
    },
    "medium": {
        "det": [
            "61323801669c338b7891481ec7bac61ce31b576a",
            "eb13b44b25bb36f89528b68720af8a61d9cf381176107f465db1757b65d086e1",
            62032837,
        ],
        "rec": [
            "50c7eacafc52fa7bcf4194e8cd08e46f8558504b",
            "9c09abf0957f7968c7586464b7397b84ad2387a0497a351af40e9acc71b673ba",
            76554979,
        ],
    },
}


def catalog():
    return {
        "installation": "Manual. Use absolute local paths. No models are bundled or downloaded.",
        "speech": {
            "default": "tinyasr",
            "selection": "--speech-engine overrides automatic selection. Whisper alone selects whisper.cpp.",
            "tinyasr": {
                "executable": "tinyasr-srt",
                "license": "GPL-3.0-or-later (separate converter)",
                "directory_env": "PIRGANO_TINYASR_DIR",
                "models": "https://github.com/dkaraush/tinyasr/tree/169abbc3984a909935e89b4b538fa70844863233/models",
                "instructions": "Decompress silero_vad.onnx.gz and one or more .tzf.gz groups. Add tinylid.bin for automatic language detection.",
                "language_detector": "https://github.com/dkaraush/tinylid/blob/64739ceb84a49d2b57bf2b017ac5a70cb6659a4f/tinylid.bin.gz",
                "groups": [name + ".tzf" for name in GROUPS],
                "tested_languages": ["de", "en", "es", "fr", "ja", "pt"],
                "tested_groups": ["en-es-it-pt.tzf", "fr-de.tzf", "ja.tzf"],
            },
            "whisper.cpp": {
                "executable": "whisper-cli",
                "runtime": "https://github.com/ggml-org/whisper.cpp",
                "file_env": "PIRGANO_WHISPER_MODEL",
                "models": "https://huggingface.co/ggerganov/whisper.cpp/tree/main",
                "tested_files": [f"ggml-{size}-q5_1.bin" for size in ("tiny", "base", "small")],
            },
        },
        "ocr": {
            "recommended": "small",
            "runtime": "PaddleOCR with ONNX Runtime (CPU)",
            "reference_packages": list(RUNTIME),
            "model_license": "Apache-2.0",
            "selection": "Use matching local directories. Variant detected from inference.yml.",
            "detector_env": "PIRGANO_OCR_DET",
            "recognizer_env": "PIRGANO_OCR_REC",
            "variants": {
                size: {
                    "japanese": size != "tiny",
                    "onnx_bytes": sum(file[2] for file in files.values()),
                    "onnx_sha256": {role: file[1] for role, file in files.items()},
                    **{
                        role: f"https://huggingface.co/PaddlePaddle/PP-OCRv6_{size}_{role}_onnx/tree/{file[0]}"
                        for role, file in files.items()
                    },
                }
                for size, files in OCR_FILES.items()
            },
        },
        "external_captions": {
            "usage": "Run separately and pass exported SRT or WebVTT with --captions FILE.",
            "benchmark_only": [
                "Moonshine Tiny Streaming",
                "TranscribePsy2-250M-EU-sub Q4_0",
                "OmniASR CTC 300M v2 Q4_K",
            ],
        },
    }
