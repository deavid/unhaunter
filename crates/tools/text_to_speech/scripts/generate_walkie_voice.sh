#!/bin/bash
# Unhaunter Walkie-Talkie Voice Generation Script
#
# Arguments:
#   $1: Text to synthesize (passed to Kokoro)
#   $2: Temporary WAV output path (e.g., "temp_audio/filename.wav")
#   $3: Final OGG output path (e.g., "assets/walkie/generated/filename.ogg")

set -e

# Get the directory of this script
SCRIPT_DIR="$( cd "$( dirname "${BASH_SOURCE[0]}" )" &> /dev/null && pwd )"
VENV_ACTIVATE_PATH="$SCRIPT_DIR/../myenv/bin/activate"

# Activate Python virtual environment if it exists; otherwise expect `kokoro` on PATH.
if [ -f "$VENV_ACTIVATE_PATH" ]; then
  echo "Activating Python virtual environment: $VENV_ACTIVATE_PATH"
  source "$VENV_ACTIVATE_PATH"
elif ! command -v kokoro >/dev/null 2>&1; then
  echo "Error: Python virtual environment not found at $VENV_ACTIVATE_PATH and 'kokoro' is not on PATH." >&2
  exit 1
fi

TTS_TEXT="$1"
TEMP_WAV_PATH="$2"
FINAL_OGG_PATH="$3"

KOKORO_VOICE_MODEL="bf_emma"
KOKORO_SPEED="0.9"

# Step 1: Generate clean dry speech using Kokoro
echo "Kokoro: Synthesizing '$TTS_TEXT' -> $TEMP_WAV_PATH"
kokoro -l b -m "$KOKORO_VOICE_MODEL" --speed "$KOKORO_SPEED" -o "$TEMP_WAV_PATH" -t "$TTS_TEXT"
KOKORO_EXIT_CODE=$?
if [ $KOKORO_EXIT_CODE -ne 0 ]; then
  echo "Error: Kokoro TTS failed with exit code $KOKORO_EXIT_CODE for text: \"$TTS_TEXT\"" >&2
  exit $KOKORO_EXIT_CODE
fi

# Step 2: Clean dry 16 kHz mono speech with 0.25s trailing pad so real-time WalkieRadioDspNode
# can ring out its post-speaker room impulse and open-PTT carrier hiss before radio-off-zzt.ogg.
echo "FFmpeg: Processing $TEMP_WAV_PATH -> $FINAL_OGG_PATH"
ffmpeg -y -i "$TEMP_WAV_PATH" -af "highpass=f=85,aresample=16000,alimiter=limit=0.95:level=false,apad=pad_dur=0.25" -ac 1 -ar 16000 -c:a libvorbis -q:a 2 "$FINAL_OGG_PATH"
FFMPEG_EXIT_CODE=$?
if [ $FFMPEG_EXIT_CODE -ne 0 ]; then
  echo "Error: FFmpeg processing failed with exit code $FFMPEG_EXIT_CODE for $TEMP_WAV_PATH" >&2
  unlink "$FINAL_OGG_PATH"
  exit $FFMPEG_EXIT_CODE
fi

# Step 3: Cleanup temporary WAV file
unlink "$TEMP_WAV_PATH"

echo "Success: Generated $FINAL_OGG_PATH"
exit 0
