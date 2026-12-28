---
name: playtest-showcase
description: >-
  Run an autonomous Unhaunter playtest mission and deliver a high-quality,
  full-frame MP4 video (with game audio) plus structured telemetry (`timeline.json`
  and ~6 Hz `telemetry.csv`) for human review. Use whenever asked to playtest a
  mission, record gameplay, or demonstrate a feature/fix in action.
---

# Unhaunter Playtest & Video Showcase

Follow this procedure whenever recording an autonomous playtest of Unhaunter for review.

## Key Requirements
1. **Single high-quality video only:** Deliver **one `.mp4`** with muxed game audio (do **not** generate separate `.gif` or `.ogg` files unless explicitly requested).
2. **Full frame, zero clipping:** Desktop `unhaunter_game` defaults to **`1500x800`** (`800 * 15/8` from `crates/uncommon-app-core/src/platform.rs`). Always size `Xvfb` and `ffmpeg -video_size` to **`1500x800`** (or verify actual window geometry with `xwininfo`/`xdotool` if resolution flags were changed) so nothing is cut off on the right or bottom.
3. **High visual quality:** Encode H.264 with low compression:
   `-c:v libx264 -crf 18 -preset fast -pix_fmt yuv420p` at `15–30 fps` (match real-time `1x` speed unless asked for a timelapse).
4. **Real game audio:** Build/run `target/debug/unhaunter_game` with `--features agent` and `--agent-audio-capture`, **without `--mute`** (note: `unplaytest` passes `--mute` in solo mode, which silences capture). Mux the captured 48 kHz stereo audio (`-c:a aac -b:a 192k`) into `mission.mp4` and verify it is non-silent via `ffmpeg -af volumedetect`.
5. **Readable menu pacing:** Don't blitz through menus in 100 ms. Pause **~1.5–2s per menu screen** (use common sense — long enough for a human viewer to see the map chosen, difficulty, and Van kit selection) before starting or clicking through.
6. **Delegation & budget:** Run the playtest inside a `Model="flash"` subagent when possible, use a single game instance (respecting the shared 12 GiB RAM / 8 CPU container budget), and never leave stray `Xvfb`, `ffmpeg`, or `unhaunter_game` processes running.

## Telemetry Outputs
Save outputs in the conversation's `scratch/playtest_<label>/` directory:
- `mission.mp4` — High-quality full-frame `1500x800` video + muxed stereo audio.
- `timeline.json` — Event-driven flight recorder from `GET /timeline`.
- `telemetry.csv` — Compact **~6 Hz** time-series sampled from `GET /perception` during the run (`t_s,x,y,z,room,sanity,health,stamina,in_truck,active_tool,emf,temp_c,phase`) for exact trajectory and reading forensics. *(If a server/debug ghost-track CSV endpoint is available, also export `ghost_telemetry.csv` separately without feeding it to the autopilot.)*

## Capture Procedure
1. **Pick display & port:** Choose an unused Xvfb display (e.g., `:105`) and agent port (e.g., `13090`).
2. **Start full-frame Xvfb:**
   ```bash
   Xvfb :105 -screen 0 1500x800x24 -nolisten tcp &
   ```
3. **Launch `unhaunter_game` (unmuted, agent enabled, low graphics for `lavapipe`):**
   ```bash
   DISPLAY=:105 ./target/debug/unhaunter_game --low-graphics --agent-port 13090 --agent-audio-capture ...
   ```
   *(Pass `--low-graphics` for software-rendered `lavapipe` captures — it lowers `VideoQuality` to `Low` and `max_upscale_factor` to `Native (1x)` in-memory without touching `video_settings.ron`.)*
4. **Start `ffmpeg` capture & telemetry sampler:**
   - Video: `ffmpeg -y -f x11grab -video_size 1500x800 -framerate 20 -i :105.0 -c:v libx264 -crf 18 -preset fast -pix_fmt yuv420p raw_video.mp4`
   - Audio: poll `/audio/snap` chunks (or record PulseAudio null-sink monitor) and concatenate to WAV/FLAC.
   - Telemetry: poll `GET /perception` at ~6 Hz (`~167 ms` interval) and write `telemetry.csv`.
5. **Drive the mission:**
   - Pause ~1.5–2s on each menu/loadout screen so selections are legible.
   - Run the mission within the requested time budget, then fetch `GET /timeline` → `timeline.json`.
6. **Mux & verify:**
   - Stop `ffmpeg`, `unhaunter_game`, and `Xvfb` cleanly.
   - Mux `raw_video.mp4` + audio into `mission.mp4` (`-c:v copy -c:a aac -b:a 192k -shortest`).
   - Verify with `ffprobe` (confirm `1500x800`, non-zero duration, video + audio streams) and `ffmpeg -af volumedetect` (confirm non-silent audio), and verify `telemetry.csv` has rows.
7. **Report concisely:** Map, outcome/grade, ghost guessed vs actual, hunts/warnings, key timeline highlights, and clickable `file://` links to `mission.mp4`, `timeline.json`, and `telemetry.csv`.
