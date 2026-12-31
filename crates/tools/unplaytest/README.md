# `unplaytest` — Autonomous E2E Playtest Runner

Pure-Rust E2E playtest orchestrator for Unhaunter. Drives the real `unhaunter_game` binary over the `--features agent` HTTP bridge (`unagent-plugin`) using Theo (the autonomous investigator autopilot).

## Quick Start

Build the game binary with the `agent` feature, then run the full 15-mission campaign from a brand-new isolated profile (`XDG_CONFIG_HOME`):

```bash
cargo build -p unhaunter --features agent --bin unhaunter_game
cargo run -p unplaytest -- campaign-run
```

Your real `~/.config/unhaunter-game/` profile is **never touched** — `campaign-run` stores an isolated profile under `<artifacts-dir>/xdg_config/`.

## `campaign-run` Options

| Flag | Default | Description |
|------|---------|-------------|
| `--artifacts-dir <PATH>` | `./playtest_artifacts/campaign` | Output directory for reports, logs, screenshots, telemetry, and isolated profile |
| `--start-at <1..=15>` | `1` | First campaign mission index to run (`1` = `stage1a`, `15` = `stage5c`) |
| `--end-at <1..=15>` | `15` | Last campaign mission index to run |
| `--resume` | `false` | Keep existing `<artifacts-dir>/xdg_config` profile and prior `campaign_report.json` |
| `--agent-port <PORT>` | `13095` | Localhost port for the game's agent HTTP bridge |
| `--max-fps <N>` | `30` | Main loop FPS cap passed to `unhaunter_game` (`0` = uncapped) |
| `--full-graphics` | `false` | Disable `--low-graphics` (use for GPU machines) |
| `--game-bin <PATH>` | `./target/debug/unhaunter_game` | Path to the `unhaunter_game` binary built with `--features agent` |

## What `campaign-run` Does

1. Boots `unhaunter_game` inside `xvfb-run` (`1500x800x24`, `--mute`, `--agent-audio-capture`, `--low-graphics` unless `--full-graphics`) with an isolated `XDG_CONFIG_HOME`.
2. Clicks **Campaign** and runs missions `stage1a` through `stage5c` in order.
3. On `LoadoutStaging`:
   - Clicks **Auto-Pack Required** and **Fund Required** if needed.
   - If `Deploy Mission` still does not advance (missing unowned `[REQ]` equipment in Ch3–Ch5), buys missing required tools from the shop (`Recorder`, `Geiger Counter`, `Red Torch`, `Spirit Box`), auto-packs, funds coverage if needed, and deploys.
4. Starts `AutopilotGoal::WinMission` and records ~1 Hz telemetry CSV (`mXX_<stage>_telemetry.csv`), `timeline.json` (`mXX_<stage>_timeline.json`), key PNG screenshots (`screenshots/`), and `campaign_report.json`.
5. If a mission times out while still in-game, cleanly restarts the game process (keeping the same isolated profile) so subsequent missions continue.
6. Asserts/records panics from `game.log` and prints a concise summary table.

## Examples

Run only Chapter 3 using an existing isolated profile:

```bash
cargo run -p unplaytest -- campaign-run --start-at 7 --end-at 9 --resume
```

Run the full campaign on a GPU machine at 60 FPS:

```bash
cargo run -p unplaytest -- campaign-run --full-graphics --max-fps 60
```
