# CPU Profiling & Performance Capture

Guide for profiling Unhaunter CPU usage and measuring frame-time percentiles inside headless environments (e.g. `agent-box` with Mesa `llvmpipe`).

## 1. Running `unplaytest` with `FPS_STATS`

`unplaytest` enables `--low-graphics` (`VideoQuality::VeryLow`) by default. Pass `--full-graphics` (or set `UNPLAYTEST_FULL_GRAPHICS=1`) to run at normal player quality:

```bash
cargo build --bin unhaunter_game --features agent
cargo build --bin unplaytest
RUST_LOG=info,unfps_plugin=info ./target/debug/unplaytest win-mission \
  --map "Black Creek Animal Clinic" \
  --max-secs 120
```

Pass `--full-graphics` to `win-mission` (or `UNPLAYTEST_FULL_GRAPHICS=1` for any subcommand) to disable `--low-graphics`.

### Reading `FPS_STATS`
`crates/unfps-plugin/src/systems/limit.rs` logs one `INFO` line every 5 seconds:

```text
FPS_STATS: n=<frames> avg=<harmonic_fps> median=<fps> p10_worst=<fps> p1_worst=<fps> min=<fps> max=<fps> work_avg_ms=<ms>
```

- `avg`, `median`, `p10_worst`, `p1_worst`, `min`, `max` are computed from true **wall-clock frame-to-frame time** (including `FpsLimit` sleep), using the **harmonic mean** (`n * 1000 / sum_dt_ms`) for `avg`.
- `work_avg_ms` is the separate average CPU/render work time before sleeping.
- Pass `--max-fps <N>` to `unhaunter_game` to override the default 60 FPS cap (`0` = uncapped).

### Headless Capture Gotchas
- Always pass `--agent-audio-capture` when running `unhaunter_game` directly in a headless container without ALSA card 0 — otherwise `bevy_seedling` panics on `DeviceNotAvailable`.
- `unplaytest` spawns its own `xvfb-run` display and passes `--mute` in solo mode. To record video with live audio directly, launch `unhaunter_game` and `ffmpeg -f x11grab` inside the **same** `xvfb-run` display and snapshot the ~59s Firewheel ring buffer via `POST /audio/snap` (`{"seconds": <=58, "ogg_path": ..., "wav_path": ...}`).

## 2. `bevy/trace_chrome` CPU Profiling

```bash
cargo build --bin unhaunter_game --features agent,bevy/trace_chrome
```

Run with `LP_NUM_THREADS=3` under `xvfb-run` to avoid 16 `llvmpipe` threads oversubscribing an 8-CPU container:
- `trace-*.json` files are very large (~15–20 GB per 60s capture). Stream-aggregate and delete immediately.
- Separate software raster wait time (`RenderExtractApp`, `drop command buffer trackers`) from real-GPU CPU work:
  - `prepare_assets<CustomMaterial1>` (`create_bind_group`, `BindGroup::drop`, `create_buffer`)
  - `AssetChanged<MeshMaterial2d<CustomMaterial1>>` `par_for_each`
  - `un*` systems (`apply_lighting_to_tiles_system`, `unfog_plugin`, `step_embedded_server_system`)
  - `bevy_ui::layout::ui_layout_system` and `check_visibility`

## 3. Quality Tier Behavior

| Setting | High / Medium | Low | VeryLow (`--low-graphics`) |
|---|---|---|---|
| `CustomMaterial1` WGSL sampling | Pixel-perfect 4-tap at Native (+1.0); 1-tap at >=2x | Same as High/Medium | Fast 1-tap sign-bit sentinel (`-upscale_factor`) |
| Transparent pixel discard (`alpha < 0.005`) | Enabled | Enabled | Enabled |
| Tile material write budget | Uncapped | 28/frame (`delta * age` priority) | 28/frame (`delta * age` priority) |
| Tile draw-distance cull (presentation-only) | None (uncapped) | `14.0` tiles | `7.0` tiles |
| Tile lighting smoothing (`smooth_f`) | Full authored easing | Full authored easing | `0.2` (regular tiles only; ghosts/ectoplasm untouched) |
| Out-of-range tile hiding | 5%/frame decay | 5%/frame decay | Immediate hide outside `visibility_field` |
| Miasma sprites | Full (`target = 3`) | Scaled down | Sparse hazard-readable minimum (`target = 1`, max 1/cell) |
| Camera MSAA | Default | Default | `Msaa::Off` (live-toggled in `camera.rs`) |

## 4. Measured Baseline & `VeryLow` A/B Findings (`Black Creek`, `--low-graphics --max-fps 60`, `1500x800`, `llvmpipe`)

- MainMenu: `avg=44.7`, `median=59.8` (60 FPS cap), `work_avg_ms=13.01`
- In-game (active `explore_house`, sparse miasma on, `smooth_f=0.2` tiles, ghosts untouched, no `ffmpeg`):
  - Harmonic `avg`: **25.7–30.3 fps** (mean **27.9 fps**, peak **30.3 fps**)
  - Median: **36.3–44.1 fps**
  - Worst 10% (`p10`): **14.5–15.5 fps**
  - Worst 1% (`p1`): **13.1–13.9 fps**
  - `work_avg_ms`: **30.8–38.2 ms**

### 5-Way `VeryLow` A/B Ablation (with live `ffmpeg` H.264/AAC encoding)

| Variant | `avg` | `median` | `p10` | `p1` | `work_avg_ms` |
|---|---:|---:|---:|---:|---:|
| `full_verylow` | 25.5 | 36.5 | 14.4 | 13.0 | 39.17 |
| `pres_cull_only` (BFS uncapped, cull in `tiles.rs` only) | 25.7 | 36.9 | 14.3 | 13.0 | 38.34 |
| `no_fast_wgsl` (4-tap shader) | 24.0 | 30.8 | 13.6 | 12.3 | 43.09 |
| `no_msaa_off` (default MSAA) | 14.1 | 12.4 | 10.8 | 9.4 | 71.63 |
| `no_write_budget` (no 28-tile cap) | 25.8 | 37.3 | 14.6 | 13.1 | 38.27 |

- **`Msaa::Off`** is the largest `llvmpipe` lever (~1.8× faster: `25.5` vs `14.1` avg, `39.17` vs `71.63 ms`).
- **Presentation-only culling** matches BFS capping (`25.7` vs `25.5` avg) while leaving `VisibilityField` and `ActiveFlashlights` uncapped (zero audio LoS, miasma pushback, or evidence side effects).
- **Fast 1-tap WGSL** saves ~`3.9 ms/frame` (`+5.7` median fps) on `llvmpipe` and is live-reversible via the sign-bit sentinel.
- **28-tile write budget** is flat on `llvmpipe` (hidden behind raster wait) while remaining a real-GPU CPU win (`prepare_assets<CustomMaterial1>` / `create_bind_group` churn).

## 5. Long-Term Architectural Target
Move per-tile lighting out of ~27,000 per-entity `CustomMaterial1` assets into shared materials + per-instance lighting data to eliminate both the remaining `prepare_assets` churn and the `AssetChanged` specialization scan.
