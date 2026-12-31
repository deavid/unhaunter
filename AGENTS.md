# Unhaunter Agent & Contributor Rules

## Language & Tooling
- **No Python in Unhaunter.** This project is Rust. All tooling, automation, playtests, and E2E test runners belong in Rust inside the workspace (e.g., `crates/tools/unplaytest`).
- Do **not** write throwaway Python scripts (in `scratch/` or anywhere else) to drive playtests, parse telemetry, or automate E2E runs. If a test scenario doesn't exist yet, add it as a subcommand in `crates/tools/unplaytest` and document it in `crates/tools/unplaytest/README.md`.

## E2E Campaign Testing
- Build `unhaunter_game` with `--features agent` before running `unplaytest`:
  ```bash
  cargo build -p unhaunter --features agent --bin unhaunter_game
  cargo run -p unplaytest -- campaign-run
  ```
- See [crates/tools/unplaytest/README.md](crates/tools/unplaytest/README.md) for flags (`--start-at`, `--end-at`, `--resume`, `--artifacts-dir`, `--max-fps`, `--full-graphics`).

## Quality Gates
- Keep `cargo fmt --all`, `cargo clippy -- -D warnings`, and relevant `cargo test` green for crates you touch.
- Respect shared container limits (`CARGO_INCREMENTAL=0`, bounded `CARGO_BUILD_JOBS`).
