# 23 — Skeleton/Skin Final Completion Checklist

This document tracks the remaining technical debt and architectural gaps identified after auditing the implementation of
[21_gear_skeleton_skin_design.md](21_gear_skeleton_skin_design.md).

## 1. Fix "Mixed" Replicated Components (Skeleton/Skin Split)

The following components previously mixed replicated state and local accumulators, or left skeleton systems coupled to
client-only skin components.

### Sage Bundle

- [x] `SageBundleSkin` created in `crates/ungearitems-core/src/components/sage.rs` (`burn_timer`, `smoke_produced`,
      `smoke_spawn_progress`).
- [x] `SageBundleData` holds only replicated `is_active: bool` and `consumed: bool`.
- [x] `update_sage_skeleton` in `crates/ungearitems-logic/src/systems/sage.rs` tracks burn duration via non-replicated
      `SageBurnTimer(Timer)` so burning finishes (`is_active = false; consumed = true;`) identically on dedicated servers
      without `SageBundleSkin`.
- [x] `SageBundleSkin` and `SageBurnTimer` are **not** replicated.

### Quartz Stone

- [x] `QuartzStoneSkin` created in `crates/ungearitems-core/src/components/quartz.rs` (`cracked_time`,
      `energy_absorbed`).
- [x] `QuartzStoneData` holds only replicated `cracks: u8`.
- [x] `update_quartz_skeleton` in `crates/ungearitems-logic/src/systems/equipment.rs` uses non-replicated
      `QuartzLogicState` and `Option<&mut QuartzStoneSkin>` instead of requiring `&mut QuartzStoneSkin`, so server-owned
      quartz stones crack on dedicated servers and mirror energy/cracked timers to `QuartzStoneSkin` when present.
- [x] `QuartzStoneSkin` and `QuartzLogicState` are **not** replicated.

---

## 2. Fix Export Data Loss & `ExportGearStateMessage`

The legacy `ExportGearStateMessage` (`status_level: u8` hack) has been replaced with generic `ExportClientComponent<T>`
messages in `crates/unreplicon-core/src/client_export.rs` and per-component sync systems in
`crates/ungearitems-plugin/src/net_state.rs`.

- [x] **Repellent Flask Fix:**
  - [x] Full `RepellentFlask` component (`liquid_content: Option<GhostType>`, `qty: i32` up to `MAX_QTY = 400`,
        `active: bool`) is synced via `ExportClientComponent<RepellentFlask>` without `u8` truncation.
  - [x] `handle_import_repellentflask` preserves `active` (validating `flask.active && flask.qty > 0 &&
        flask.liquid_content.is_some()`) instead of forcing `active = true`, and broadcasts `"sounds/spray.ogg"` via
        `ReplicatedSoundEvent` on closed-to-active transitions.
- [x] **Structural Replacement:**
  - [x] Replaced `ExportGearStateMessage` / `status_level: u8` with `ExportClientComponent<T>` mapped client messages for
        `Flashlight`, `UVTorch`, `RedTorch`, `RepellentFlask`, `SaltData`, `SageBundleData`, `QuartzStoneData`, and
        `Toggleable`.
  - [x] Client send systems (`is_pure_client`) and authority import handlers (`AuthorityRole`) live in
        `crates/ungearitems-plugin/src/net_state.rs`.

---

## 3. Server-Side Memory Cleanup (Skin removal from Authority)

Client-only skins and sensor buffers are omitted on dedicated servers while remaining attached on Standalone, PeerHost,
and hydrated Join clients.

- [x] **Parameterize `register_all_gear` by `dedicated`:** `UnhaunterGearItemsCorePlugin { pub dedicated: bool }` in
      `crates/ungearitems-plugin/src/plugin.rs` (wired from `unhaunter/src/app.rs`) passes `self.dedicated` into
      `register_all_gear(app, self.dedicated)` in `crates/ungearitems-plugin/src/registration.rs`, replacing the broken
      `AuthorityRole` resource lookup with `let skip_client_skins = dedicated;`.
- [x] **Gate all client-only skins & sensor buffers behind `if !skip_client_skins`:**
  - `Thermometer`, `EMFMeter`, `GeigerCounter`, `Recorder`, `SpiritBox`, `ThermalImager`, `EStaticMeter`, `Videocam`,
    `MotionSensor`, `IonMeter`, `Photocam`, `Compass`
  - `FlashlightSkin`, `UVTorchSkin`, `RedTorchSkin`, `QuartzStoneSkin`, `SageBundleSkin`
- [x] **Verify Hydration & PeerHost/Standalone:** `hydrate_gear_system` in `crates/ungear-plugin/src/net_state.rs` runs
      the same `GearSpawnerRegistry` builders on Join clients (where `dedicated == false`), and Standalone/PeerHost
      (`dedicated == false`) attach all sensor/skin components at spawn time. Dedicated servers (`dedicated == true`)
      omit all 17 client-only components (verified by unit test).

---

## 4. Feature Parity & Polishing

- [x] **Repellent Audio:** `play_repellent_effects_audio` in
      `crates/ungearitems-plugin/src/components/repellentflask.rs` plays `"sounds/spray.ogg"` via `LocalAudioEmitter`
      offline (`lobby_presence.is_none()`), broadcasts `ToClients<ReplicatedSoundEvent>` from PeerHost
      (`authority.is_some()`) using `resolve_gear_sound_origin`, and skips local duplicate playback on pure clients
      (which receive the server broadcast from `handle_import_repellentflask`).
- [x] **Repellent UI:** `update_repellentflask_skin` renders a 6-cell progress gauge (`[███░░░]`) in `StatusText` while
      emptying (`format!("Emptying flask... [{}] {} units left", gauge, remaining)`).

---

## Summary of Audit Findings

| Gear Item           | Skeleton Correct? |     Skin Split?     |  Network Sync?   | Server-Clean? |
| :------------------ | :---------------: | :-----------------: | :--------------: | :-----------: |
| Flashlight          |        ✅         |         ✅          |        ✅        |      ✅       |
| UV/Red Torch        |        ✅         |         ✅          |        ✅        |      ✅       |
| Repellent           |        ✅         |         ✅          |        ✅        |      ✅       |
| Sage                |        ✅         |         ✅          |        ✅        |      ✅       |
| Quartz              |        ✅         |         ✅          |        ✅        |      ✅       |
| Sensors (EMF, etc.) |        ✅         | ⚠️ (No Skin Struct) | ✅ (Toggle only) |      ✅       |
