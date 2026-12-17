from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
import wave

sys.path.insert(0, str(Path(__file__).resolve().parent / "reference"))
from social_media import analyse_media, choose, quality


class Frames(unittest.TestCase):
    def test_quality_and_diversity(self):
        black, sig = quality(bytes(96 * 54))
        sharp, other = quality(bytes([20, 200]) * 48 * 54)
        self.assertEqual(black, 0)
        self.assertGreater(sharp, 0)
        candidates = [
            dict(score=black, signature=sig, start_ms=0),
            dict(score=sharp, signature=other, start_ms=100),
            dict(score=sharp / 2, signature=other, start_ms=200),
        ]
        self.assertEqual(choose(candidates, 3), [candidates[1]])

    def test_duplicate_winner_does_not_hide_another_scene(self):
        frames = [
            dict(start_ms=0, score=9, signature=(20,)),
            dict(start_ms=100, score=4, signature=(50,)),
            dict(start_ms=800, score=10, signature=(20,)),
            dict(start_ms=900, score=8, signature=(90,)),
        ]
        self.assertEqual([x["start_ms"] for x in choose(frames, 2)], [100, 800])

    @unittest.skipUnless(shutil.which("ffmpeg") and shutil.which("ffprobe"), "FFmpeg needed")
    def test_synthetic_media_audio_ocr_and_frames(self):
        with tempfile.TemporaryDirectory() as work:
            media = Path(work) / "clip.mp4"
            frames = Path(work) / "images"
            subprocess.run(
                [
                    "ffmpeg",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=480x320:rate=8:duration=3",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=600:duration=3",
                    "-c:v",
                    "mpeg4",
                    "-threads",
                    "1",
                    "-c:a",
                    "aac",
                    "-shortest",
                    str(media),
                ],
                check=True,
            )

            def voice(path):
                with wave.open(path) as wav:
                    self.assertEqual(
                        (wav.getframerate(), wav.getnchannels(), wav.getsampwidth()), (16000, 1, 2)
                    )
                return [{"text": "spoken", "start_ms": 0, "end_ms": 600}]

            def reader(path):
                self.assertTrue(Path(path).read_bytes().startswith(b"\x89PNG"))
                return [{"text": "八昌", "confidence": 0.95}]

            data = analyse_media(media, frame_dir=frames, limit=2, ocr=reader, transcribe=voice)
            self.assertEqual(len(data["ocr"]), 1)
            self.assertGreater(data["ocr"][0]["end_ms"], data["ocr"][0]["start_ms"])
            self.assertEqual(data["transcript"][0]["text"], "spoken")
            self.assertTrue(1 <= len(data["frames"]) <= 2)
            self.assertTrue(all(Path(f["path"]).is_file() for f in data["frames"]))
            self.assertFalse(any(Path(work).glob("*.wav")))
            self.assertFalse(analyse_media(media, transcribe=voice)["frames"])
            media.write_text("#EXTM3U\nhttps://invalid.example/test.ts\n")
            with self.assertRaises((ValueError, subprocess.CalledProcessError)):
                analyse_media(media)
