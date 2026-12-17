#!/usr/bin/env bash
# Check the native worker interfaces without credentials, model weights or Python.
set -euo pipefail
binary=$(realpath "${1:?expected a pirgano executable with social-extract}")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
mkdir det rec voice bin
# Keep a previously built sibling OCR worker out of this PATH fixture.
cp "$binary" "$work/pirgano"
binary="$work/pirgano"
for dir in det rec; do
  printf 'Global:\n  model_name: PP-OCRv6_small_%s\n' "$dir" > "$dir/inference.yml"
done
for model in {det,rec}/inference.onnx voice/{silero_vad.onnx,tinylid.bin,es.tzf} whisper.bin; do
  printf 'fixture' > "$model"
done
cat >bin/pirgano-ocr <<'EOF'
#!/bin/sh
test -s "$1" || exit 1
echo '[{"text":"Cartel 東京","confidence":0.95}]'
EOF
cat >bin/tinyasr-srt <<'EOF'
#!/bin/sh
test -s "$2" && test "$3" = es || exit 1
printf '1\n00:00:00,000 --> 00:00:00,900\nPrueba Tiny\n'
EOF
cat >bin/whisper-cli <<'EOF'
#!/bin/sh
while [ "$#" -gt 1 ]; do
  if [ "$1" = -of ]; then
    printf '1\n00:00:00,000 --> 00:00:00,900\nPrueba Whisper\n' >"$2.srt"
    exit 0
  fi
  shift
done
exit 1
EOF
chmod +x bin/*
ln -s "$(command -v ffmpeg)" bin/ffmpeg
ln -s "$(command -v ffprobe)" bin/ffprobe
ffmpeg -v error -f lavfi -i testsrc2=size=320x240:rate=8:duration=2 -f lavfi -i sine=duration=2 \
  -c:v libvpx -threads 1 -c:a libopus -f webm clip.webm
for engine in tinyasr whisper.cpp; do
  env -i HOME="$work" PATH="$work/bin" PIRGANO_OCR_DET="$work/det" PIRGANO_OCR_REC="$work/rec" \
    PIRGANO_TINYASR_DIR="$work/voice" PIRGANO_WHISPER_MODEL="$work/whisper.bin" \
    "$binary" extract --media "$work/clip.webm" --ocr --transcribe --speech-engine "$engine" \
    --speech-language es >"$engine.json"
  grep -q 'Cartel 東京' "$engine.json"
  grep -q '"/ocr/' "$engine.json"
  grep -q '"/transcript/' "$engine.json"
done
grep -q 'Prueba Tiny' tinyasr.json
grep -q 'Prueba Whisper' whisper.cpp.json
